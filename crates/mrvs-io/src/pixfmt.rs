//! Pixel formats: the planar FFmpeg formats MRVS reads and writes bit-exactly, the fallback for
//! everything else, and copying between FFmpeg frames and `[DIGITAL-VIDEO]` frames.

use ffmpeg::format::Pixel;
use ffmpeg_the_third as ffmpeg;
use mrvs_core::signal::{CodeMap, ColorModel, Frame, FrameFormat, Subsampling};
use mrvs_video::digital::shrink::Shrinker;

use crate::error::{Result, unsupported};
use crate::ffi;

/// A planar FFmpeg pixel format MRVS copies to and from directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Planar {
    pub pix: Pixel,
    pub model: ColorModel,
    pub subsampling: Subsampling,
    pub depth: u8,
    /// A `yuvj*` format: full range by definition.
    pub full_range: bool,
}

const fn yuv(pix: Pixel, subsampling: Subsampling, depth: u8) -> Planar {
    Planar {
        pix,
        model: ColorModel::YCbCr,
        subsampling,
        depth,
        full_range: false,
    }
}

const fn yuvj(pix: Pixel, subsampling: Subsampling) -> Planar {
    Planar {
        full_range: true,
        ..yuv(pix, subsampling, 8)
    }
}

const fn gbr(pix: Pixel, depth: u8) -> Planar {
    Planar {
        pix,
        model: ColorModel::Rgb,
        subsampling: Subsampling::S444,
        depth,
        full_range: false,
    }
}

use Subsampling::{S410, S411, S420, S422, S444};

/// Every directly supported format, in increasing depth for each layout. 9–16-bit formats are
/// little-endian.
const PLANAR: &[Planar] = &[
    yuv(Pixel::YUV420P, S420, 8),
    yuv(Pixel::YUV422P, S422, 8),
    yuv(Pixel::YUV444P, S444, 8),
    yuv(Pixel::YUV411P, S411, 8),
    yuv(Pixel::YUV410P, S410, 8),
    yuvj(Pixel::YUVJ420P, S420),
    yuvj(Pixel::YUVJ422P, S422),
    yuvj(Pixel::YUVJ444P, S444),
    yuvj(Pixel::YUVJ411P, S411),
    gbr(Pixel::GBRP, 8),
    yuv(Pixel::YUV420P9LE, S420, 9),
    yuv(Pixel::YUV422P9LE, S422, 9),
    yuv(Pixel::YUV444P9LE, S444, 9),
    gbr(Pixel::GBRP9LE, 9),
    yuv(Pixel::YUV420P10LE, S420, 10),
    yuv(Pixel::YUV422P10LE, S422, 10),
    yuv(Pixel::YUV444P10LE, S444, 10),
    gbr(Pixel::GBRP10LE, 10),
    yuv(Pixel::YUV420P12LE, S420, 12),
    yuv(Pixel::YUV422P12LE, S422, 12),
    yuv(Pixel::YUV444P12LE, S444, 12),
    gbr(Pixel::GBRP12LE, 12),
    yuv(Pixel::YUV420P14LE, S420, 14),
    yuv(Pixel::YUV422P14LE, S422, 14),
    yuv(Pixel::YUV444P14LE, S444, 14),
    gbr(Pixel::GBRP14LE, 14),
    yuv(Pixel::YUV420P16LE, S420, 16),
    yuv(Pixel::YUV422P16LE, S422, 16),
    yuv(Pixel::YUV444P16LE, S444, 16),
    gbr(Pixel::GBRP16LE, 16),
];

/// The directly supported format `pix`, if it is one.
pub(crate) fn planar(pix: Pixel) -> Option<Planar> {
    PLANAR.iter().copied().find(|p| p.pix == pix)
}

/// The format a decoded `pix` frame is imported as: itself if it's directly supported, else
/// the planar format with the same layout and the next supported depth up (reached through
/// swscale). Formats subsampled only vertically (4:4:0) become 4:4:4.
pub(crate) fn import_target(pix: Pixel) -> Option<Planar> {
    if let Some(p) = planar(pix) {
        return Some(p);
    }
    let info = ffi::pixel_info(pix)?;
    let (model, subsampling) = if info.rgb {
        (ColorModel::Rgb, S444)
    } else {
        let s = match (info.log2_chroma_w, info.log2_chroma_h) {
            (1, 0) => S422,
            (1, 1) => S420,
            (2, 0) => S411,
            (2, 1) => S410,
            _ => S444,
        };
        (ColorModel::YCbCr, s)
    };
    layouts(model, subsampling)
        .find(|p| p.depth >= info.depth)
        .or_else(|| layouts(model, subsampling).last())
}

/// The limited-range (non-`yuvj`) formats of one layout, in increasing depth.
fn layouts(model: ColorModel, subsampling: Subsampling) -> impl DoubleEndedIterator<Item = Planar> {
    PLANAR
        .iter()
        .copied()
        .filter(move |p| p.model == model && p.subsampling == subsampling && !p.full_range)
}

/// The planar pixel format for a frame format's layout and depth (rounded up), if any.
pub(crate) fn layouts_pixel(format: &FrameFormat) -> Option<Pixel> {
    layouts(format.color_model, format.subsampling)
        .find(|p| p.depth >= format.bit_depth)
        .map(|p| p.pix)
}

/// The pixel format to encode `format` with: one `encoder` supports, with the frame's layout,
/// and the smallest depth that holds the frame's (else the deepest available).
pub(crate) fn for_encoder(encoder: ffmpeg::Codec, format: &FrameFormat) -> Result<Planar> {
    let video = encoder
        .video()
        .ok_or_else(|| unsupported(format!("{} is not a video encoder", encoder.name())))?;
    let supported: Vec<Planar> = layouts(format.color_model, format.subsampling)
        .filter(|p| video.supports_format(p.pix))
        .collect();
    supported
        .iter()
        .copied()
        .find(|p| p.depth >= format.bit_depth)
        .or_else(|| supported.last().copied())
        .ok_or_else(|| {
            let mut names: Vec<&str> = PLANAR
                .iter()
                .filter(|p| !p.full_range && video.supports_format(p.pix))
                .filter_map(|p| p.pix.descriptor().map(|d| d.name()))
                .collect();
            names.dedup();
            unsupported(format!(
                "{} can't store {:?} {:?} frames (it takes {}); convert them first",
                encoder.name(),
                format.color_model,
                format.subsampling,
                if names.is_empty() {
                    "no planar formats MRVS writes".to_string()
                } else {
                    names.join(", ")
                }
            ))
        })
}

/// FFmpeg plane holding MRVS plane `i`. GBR formats store G, B, R; MRVS stores R, G, B.
fn ffmpeg_plane(model: ColorModel, i: usize) -> usize {
    match model {
        ColorModel::Rgb => [2, 0, 1][i],
        ColorModel::YCbCr => i,
    }
}

/// Copies a decoded frame in the planar format `p` into a `[DIGITAL-VIDEO]` frame of `format` (whose
/// size and layout must match; its range decides the code mapping).
pub(crate) fn import(
    video: &ffmpeg::frame::Video,
    p: &Planar,
    format: FrameFormat,
) -> Result<Frame> {
    check_size(video, p, &format)?;
    let mut frame = Frame::new(format)?;
    let wide = p.depth > 8;
    for i in 0..3 {
        let kind = format.plane_kind(i);
        let src = ffmpeg_plane(p.model, i);
        let stride = video.stride(src);
        let data = video.data(src);
        let plane = frame.plane_mut(i);
        let (w, h) = (plane.width() as usize, plane.height() as usize);
        let mut codes = Vec::with_capacity(w * h);
        for y in 0..h {
            let row = &data[y * stride..];
            if wide {
                codes.extend(
                    row[..2 * w]
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|b| u16::from_le_bytes([b[0], b[1]])),
                );
            } else {
                codes.extend(row[..w].iter().map(|&b| u16::from(b)));
            }
        }
        plane.import_u16(&codes, kind, p.depth, format.range);
    }
    Ok(frame)
}

/// Like [`import`], shrinking the picture with `shrinker` (whose source format is the
/// picture's) as it is read: the full-size float frame never exists.
pub(crate) fn import_shrunk(
    video: &ffmpeg::frame::Video,
    p: &Planar,
    shrinker: &Shrinker,
) -> Result<Frame> {
    let format = *shrinker.source();
    check_size(video, p, &format)?;
    let wide = p.depth > 8;
    let planes = [0, 1, 2].map(|i| {
        let src = ffmpeg_plane(p.model, i);
        let map = CodeMap::new(format.plane_kind(i), p.depth, format.range);
        (video.data(src), video.stride(src), map)
    });
    Ok(shrinker.run(|i, y, row| {
        let (data, stride, map) = &planes[i];
        let line = &data[y * stride..];
        if wide {
            for (v, b) in row.iter_mut().zip(line.as_chunks::<2>().0) {
                *v = map.to_value(u16::from_le_bytes(*b));
            }
        } else {
            for (v, &b) in row.iter_mut().zip(line) {
                *v = map.to_value(u16::from(b));
            }
        }
    }))
}

/// Checks that a decoded picture still has the stream's size.
fn check_size(video: &ffmpeg::frame::Video, p: &Planar, format: &FrameFormat) -> Result<()> {
    debug_assert_eq!(video.format(), p.pix);
    if video.width() != format.width || video.height() != format.height {
        return Err(unsupported(format!(
            "frame size changed mid-stream ({}×{} → {}×{})",
            format.width,
            format.height,
            video.width(),
            video.height()
        )));
    }
    Ok(())
}

/// Copies a `[DIGITAL-VIDEO]` frame into a new FFmpeg frame of the planar format `p`, quantising to
/// its depth (which may differ from the frame's nominal one), with an ordered dither if
/// `dither` (see [`mrvs_core::signal::Plane::export_u16_dithered`]).
pub(crate) fn export(frame: &Frame, p: &Planar, dither: bool) -> ffmpeg::frame::Video {
    let format = frame.format();
    let mut video = ffmpeg::frame::Video::new(p.pix, format.width, format.height);
    for i in 0..3 {
        let plane = frame.plane(i);
        let (kind, range) = (format.plane_kind(i), format.range);
        let codes = if dither {
            plane.export_u16_dithered(kind, p.depth, range)
        } else {
            plane.export_u16(kind, p.depth, range)
        };
        let w = frame.plane(i).width() as usize;
        let dst = ffmpeg_plane(p.model, i);
        let stride = video.stride(dst);
        let data = video.data_mut(dst);
        for (y, row) in codes.chunks_exact(w).enumerate() {
            let out = &mut data[y * stride..];
            if p.depth > 8 {
                for (o, c) in out.as_chunks_mut::<2>().0.iter_mut().zip(row) {
                    o.copy_from_slice(&c.to_le_bytes());
                }
            } else {
                for (o, &c) in out.iter_mut().zip(row) {
                    *o = c as u8;
                }
            }
        }
    }
    video
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::Rational;
    use mrvs_core::signal::{ChromaSiting, Colorimetry, Range, Scan};

    fn format(model: ColorModel, subsampling: Subsampling, bit_depth: u8) -> FrameFormat {
        FrameFormat {
            width: 16,
            height: 8,
            color_model: model,
            subsampling,
            siting: ChromaSiting::Left,
            bit_depth,
            range: Range::Limited,
            colorimetry: Colorimetry::Bt709,
            scan: Scan::Progressive,
            frame_rate: Rational::integer(25),
            par: Rational::ONE,
        }
    }

    #[test]
    fn fallback_targets() {
        let t = |pix| import_target(pix).map(|p| p.pix);
        assert_eq!(t(Pixel::YUVJ422P), Some(Pixel::YUVJ422P));
        assert_eq!(t(Pixel::NV12), Some(Pixel::YUV420P));
        assert_eq!(t(Pixel::P010LE), Some(Pixel::YUV420P10LE));
        assert_eq!(t(Pixel::YUYV422), Some(Pixel::YUV422P));
        assert_eq!(t(Pixel::UYYVYY411), Some(Pixel::YUV411P));
        assert_eq!(t(Pixel::RGB24), Some(Pixel::GBRP));
        assert_eq!(t(Pixel::RGB48LE), Some(Pixel::GBRP16LE));
        assert_eq!(t(Pixel::GRAY8), Some(Pixel::YUV444P));
        assert_eq!(t(Pixel::YUV420P10BE), Some(Pixel::YUV420P10LE));
        assert_eq!(t(Pixel::YUV440P), Some(Pixel::YUV444P));
    }

    #[test]
    fn export_import_is_exact() {
        for (pix, model, sub, depth) in [
            (Pixel::YUV411P, ColorModel::YCbCr, S411, 8),
            (Pixel::YUV422P10LE, ColorModel::YCbCr, S422, 10),
            (Pixel::GBRP12LE, ColorModel::Rgb, S444, 12),
        ] {
            let f = format(model, sub, depth);
            let mut frame = Frame::new(f).unwrap();
            for i in 0..3 {
                let plane = frame.plane_mut(i);
                let n = plane.data().len();
                let kind = f.plane_kind(i);
                let codes: Vec<u16> = (0..n)
                    .map(|k| ((k * 37 + i * 11) % 200 + 20) as u16 * (1 << (depth - 8)))
                    .collect();
                plane.import_u16(&codes, kind, depth, Range::Limited);
            }
            let p = planar(pix).unwrap();
            let video = export(&frame, &p, false);
            assert_eq!(video.format(), pix);
            assert_eq!(import(&video, &p, f).unwrap(), frame, "{pix:?}");
        }
    }

    #[test]
    fn encoder_formats() {
        crate::init().unwrap();
        let mpeg2 = ffmpeg::encoder::find_by_name("mpeg2video").unwrap();
        let f = format(ColorModel::YCbCr, S422, 8);
        assert_eq!(for_encoder(mpeg2, &f).unwrap().pix, Pixel::YUV422P);
        // Deeper than the codec: the deepest it takes.
        let f10 = format(ColorModel::YCbCr, S420, 10);
        assert_eq!(for_encoder(mpeg2, &f10).unwrap().pix, Pixel::YUV420P);
        let rgb = format(ColorModel::Rgb, S444, 8);
        let err = for_encoder(mpeg2, &rgb).unwrap_err().to_string();
        assert!(err.contains("mpeg2video can't store Rgb"), "{err}");
    }
}
