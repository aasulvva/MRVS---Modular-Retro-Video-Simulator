//! Pixel formats: the planar FFmpeg formats MRVS reads and writes bit-exactly, the fallback for
//! everything else, and copying between FFmpeg frames and `[DIGITAL]` frames.

use ffmpeg::format::Pixel;
use ffmpeg_the_third as ffmpeg;
use mrvs_core::signal::{ColorModel, Frame, FrameFormat, Subsampling};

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

/// FFmpeg plane holding MRVS plane `i`. GBR formats store G, B, R; MRVS stores R, G, B.
fn ffmpeg_plane(model: ColorModel, i: usize) -> usize {
    match model {
        ColorModel::Rgb => [2, 0, 1][i],
        ColorModel::YCbCr => i,
    }
}

/// Copies a decoded frame in the planar format `p` into a `[DIGITAL]` frame of `format` (whose
/// size and layout must match; its range decides the code mapping).
pub(crate) fn import(
    video: &ffmpeg::frame::Video,
    p: &Planar,
    format: FrameFormat,
) -> Result<Frame> {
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
                        .chunks_exact(2)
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
