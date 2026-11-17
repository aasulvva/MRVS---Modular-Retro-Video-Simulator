//! The two-pass spool: converted frames kept on disk between the passes.
//!
//! Frames are stored as their 8-bit codes, plane after plane, in a temporary file that is
//! removed when the spool is dropped. The encoder quantises to 8 bits anyway, so the second
//! pass codes exactly what the first saw. SD 4:2:0 takes 518 400 (480 lines) or 622 080 (576)
//! bytes a frame: about 0.9 GB a minute.

use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use mrvs_core::module::ModuleError;
use mrvs_core::signal::{Frame, FrameFormat};

fn io(e: std::io::Error) -> ModuleError {
    ModuleError::Other(format!("two-pass spool: {e}"))
}

/// Frames written once, then read back in order.
pub struct Spool {
    path: PathBuf,
    format: FrameFormat,
    writer: Option<BufWriter<File>>,
    reader: Option<BufReader<File>>,
    frames: u64,
    read: u64,
}

impl Spool {
    /// A new, empty spool for frames of `format` (8-bit), in the system's temporary directory.
    pub fn new(format: FrameFormat) -> Result<Spool, ModuleError> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        if format.bit_depth != 8 {
            return Err(ModuleError::Other(
                "two-pass spool: frames must be 8-bit".into(),
            ));
        }
        let path = std::env::temp_dir().join(format!(
            "mrvs-spool-{}-{}.yuv",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let file = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(io)?;
        Ok(Spool {
            path,
            format,
            writer: Some(BufWriter::new(file)),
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

    pub fn push(&mut self, frame: &Frame) -> Result<(), ModuleError> {
        let writer = self.writer.as_mut().ok_or_else(|| {
            ModuleError::Other("two-pass spool: written after reading started".into())
        })?;
        let f = &self.format;
        let mut bytes = Vec::new();
        for p in 0..3 {
            let codes = frame.plane(p).export_u16(f.plane_kind(p), 8, f.range);
            bytes.extend(codes.into_iter().map(|c| c as u8));
        }
        writer.write_all(&bytes).map_err(io)?;
        self.frames += 1;
        Ok(())
    }

    /// The next frame, reading from the start; `None` after the last.
    pub fn read(&mut self) -> Result<Option<Frame>, ModuleError> {
        if let Some(writer) = self.writer.take() {
            let mut file = writer.into_inner().map_err(|e| io(e.into_error()))?;
            file.seek(SeekFrom::Start(0)).map_err(io)?;
            self.reader = Some(BufReader::new(file));
        }
        if self.read == self.frames {
            return Ok(None);
        }
        let reader = self.reader.as_mut().expect("reading");
        let mut frame = Frame::new(self.format)?;
        for p in 0..3 {
            let kind = self.format.plane_kind(p);
            let plane = frame.plane_mut(p);
            let mut codes = vec![0u8; plane.data().len()];
            reader.read_exact(&mut codes).map_err(io)?;
            plane.import_u8(&codes, kind, self.format.range);
        }
        self.read += 1;
        Ok(Some(frame))
    }
}

impl Drop for Spool {
    fn drop(&mut self) {
        self.writer = None;
        self.reader = None;
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::Rational;
    use mrvs_core::signal::{
        ChromaSiting, ColorModel, Colorimetry, FieldOrder, Range, Scan, Subsampling,
    };

    #[test]
    fn frames_come_back_exactly_and_the_file_goes() {
        let format = FrameFormat {
            width: 16,
            height: 8,
            color_model: ColorModel::YCbCr,
            subsampling: Subsampling::S420,
            siting: ChromaSiting::Left,
            bit_depth: 8,
            range: Range::Limited,
            colorimetry: Colorimetry::Bt601_525,
            scan: Scan::Interlaced(FieldOrder::Tff),
            frame_rate: Rational::NTSC_FRAME,
            par: Rational::new(10, 11),
        };
        let mut spool = Spool::new(format).unwrap();
        let path = spool.path.clone();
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
                let codes = f.plane(p).export_u16(format.plane_kind(p), 8, format.range);
                let codes: Vec<u8> = codes.into_iter().map(|c| c as u8).collect();
                q.plane_mut(p)
                    .import_u8(&codes, format.plane_kind(p), format.range);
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
