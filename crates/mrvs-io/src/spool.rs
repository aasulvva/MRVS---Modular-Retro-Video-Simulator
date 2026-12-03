//! The two-pass spool: frames kept on disk between the passes of a two-pass encode.
//!
//! Frames are stored as the codes the encoder sees (at the depth it codes, rounded or dithered
//! as it quantises), plane after plane, in a temporary file that is removed when the spool is
//! dropped, so the second pass codes exactly what the first saw. 8-bit codes take a byte,
//! deeper ones two (little-endian): SD 4:2:0 8-bit is 518 400 (480 lines) or 622 080 (576)
//! bytes a frame, about 0.9 GB a minute; 1080 4:2:2 10-bit about 8 MB a frame.

use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};

use mrvs_core::signal::{Frame, FrameFormat};

use crate::encode::TempFile;
use crate::error::{IoError, Result};

fn io(e: std::io::Error) -> IoError {
    IoError::Unsupported(format!("two-pass spool: {e}"))
}

/// Frames written once, then read back in order.
pub struct Spool {
    file: TempFile,
    format: FrameFormat,
    dither: bool,
    writer: Option<BufWriter<File>>,
    reader: Option<BufReader<File>>,
    frames: u64,
    read: u64,
}

impl Spool {
    /// A new, empty spool for frames quantised to `format`'s depth (with an ordered dither if
    /// `dither`), in the system's temporary directory.
    pub fn new(format: FrameFormat, dither: bool) -> Result<Spool> {
        format.validate()?;
        let file = TempFile::new("spool", "yuv");
        let handle = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(file.path())
            .map_err(io)?;
        Ok(Spool {
            file,
            format,
            dither,
            writer: Some(BufWriter::new(handle)),
            reader: None,
            frames: 0,
            read: 0,
        })
    }

    /// Frames written.
    pub fn len(&self) -> u64 {
        self.frames
    }

    pub fn is_empty(&self) -> bool {
        self.frames == 0
    }

    pub fn push(&mut self, frame: &Frame) -> Result<()> {
        let writer = self.writer.as_mut().ok_or_else(|| {
            IoError::Unsupported("two-pass spool: written after reading started".into())
        })?;
        let f = &self.format;
        let mut bytes = Vec::new();
        for p in 0..3 {
            let (kind, plane) = (f.plane_kind(p), frame.plane(p));
            let codes = if self.dither {
                plane.export_u16_dithered(kind, f.bit_depth, f.range)
            } else {
                plane.export_u16(kind, f.bit_depth, f.range)
            };
            if f.bit_depth > 8 {
                bytes.extend(codes.into_iter().flat_map(u16::to_le_bytes));
            } else {
                bytes.extend(codes.into_iter().map(|c| c as u8));
            }
        }
        writer.write_all(&bytes).map_err(io)?;
        self.frames += 1;
        Ok(())
    }

    /// The next frame, reading from the start; `None` after the last.
    pub fn read(&mut self) -> Result<Option<Frame>> {
        if let Some(writer) = self.writer.take() {
            let mut file = writer.into_inner().map_err(|e| io(e.into_error()))?;
            file.seek(SeekFrom::Start(0)).map_err(io)?;
            self.reader = Some(BufReader::new(file));
        }
        if self.read == self.frames {
            return Ok(None);
        }
        let reader = self.reader.as_mut().expect("reading");
        let f = self.format;
        let mut frame = Frame::new(f)?;
        for p in 0..3 {
            let kind = f.plane_kind(p);
            let plane = frame.plane_mut(p);
            let n = plane.data().len();
            if f.bit_depth > 8 {
                let mut bytes = vec![0u8; 2 * n];
                reader.read_exact(&mut bytes).map_err(io)?;
                let codes: Vec<u16> = bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| u16::from_le_bytes([b[0], b[1]]))
                    .collect();
                plane.import_u16(&codes, kind, f.bit_depth, f.range);
            } else {
                let mut codes = vec![0u8; n];
                reader.read_exact(&mut codes).map_err(io)?;
                plane.import_u8(&codes, kind, f.range);
            }
        }
        self.read += 1;
        Ok(Some(frame))
    }
}

impl Drop for Spool {
    fn drop(&mut self) {
        // Close the file before `file` removes it.
        self.writer = None;
        self.reader = None;
    }
}

impl std::fmt::Debug for Spool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Spool")
            .field("path", &self.file.path())
            .field("frames", &self.frames)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::Rational;
    use mrvs_core::signal::{
        ChromaSiting, ColorModel, Colorimetry, FieldOrder, Range, Scan, Subsampling,
    };

    fn format(bit_depth: u8) -> FrameFormat {
        FrameFormat {
            width: 16,
            height: 8,
            color_model: ColorModel::YCbCr,
            subsampling: Subsampling::S420,
            siting: ChromaSiting::Left,
            bit_depth,
            range: Range::Limited,
            colorimetry: Colorimetry::Bt601_525,
            scan: Scan::Interlaced(FieldOrder::Tff),
            frame_rate: Rational::NTSC_FRAME,
            par: Rational::new(10, 11),
        }
    }

    #[test]
    fn frames_come_back_exactly_and_the_file_goes() {
        for (depth, dither) in [(8, false), (10, false), (8, true)] {
            spool_round_trip(format(depth), dither);
        }
    }

    fn spool_round_trip(format: FrameFormat, dither: bool) {
        let mut spool = Spool::new(format, dither).unwrap();
        let path = spool.file.path().to_path_buf();
        let mut frames = Vec::new();
        for i in 0..3 {
            let mut f = Frame::new(format).unwrap();
            for (j, v) in f.plane_mut(0).data_mut().iter_mut().enumerate() {
                *v = ((i * 37 + j * 11) % 220) as f32 / 219.0;
            }
            f.plane_mut(1).data_mut().fill(-0.25);
            // Through the codes once, as the encoder sees it.
            let mut q = Frame::new(format).unwrap();
            for p in 0..3 {
                let (kind, d, r) = (format.plane_kind(p), format.bit_depth, format.range);
                let codes = if dither {
                    f.plane(p).export_u16_dithered(kind, d, r)
                } else {
                    f.plane(p).export_u16(kind, d, r)
                };
                q.plane_mut(p).import_u16(&codes, kind, d, r);
            }
            spool.push(&f).unwrap();
            frames.push(q);
        }
        assert_eq!(spool.len(), 3);
        for f in &frames {
            let back = spool.read().unwrap().unwrap();
            for p in 0..3 {
                assert_eq!(back.plane(p).data(), f.plane(p).data());
            }
        }
        assert!(spool.read().unwrap().is_none());
        assert!(path.exists());
        drop(spool);
        assert!(!path.exists());
    }
}
