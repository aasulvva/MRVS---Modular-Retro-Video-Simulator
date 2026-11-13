//! The only `unsafe` code in MRVS: a few fields `ffmpeg-the-third` has no safe accessors for.
//!
//! Everything else in `mrvs-io` uses the safe bindings. Each function touches plain data fields
//! of a structure the safe wrapper already owns and keeps valid.
#![allow(unsafe_code)]

use ffmpeg::ffi;
use ffmpeg::format::Pixel;
use ffmpeg_the_third as ffmpeg;
use mrvs_core::signal::FieldOrder;

/// A decoded frame's field order, or `None` if it isn't flagged interlaced.
pub(crate) fn interlaced(frame: &ffmpeg::frame::Video) -> Option<FieldOrder> {
    // SAFETY: as above; reading a plain int.
    let flags = unsafe { (*frame.as_ptr()).flags };
    if flags & ffi::AV_FRAME_FLAG_INTERLACED == 0 {
        None
    } else if flags & ffi::AV_FRAME_FLAG_TOP_FIELD_FIRST != 0 {
        Some(FieldOrder::Tff)
    } else {
        Some(FieldOrder::Bff)
    }
}

/// What MRVS needs from a pixel format's descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PixelInfo {
    /// Bits per component.
    pub depth: u8,
    /// R'G'B' (or palette) rather than Y'CbCr.
    pub rgb: bool,
    pub log2_chroma_w: u8,
    pub log2_chroma_h: u8,
}

pub(crate) fn pixel_info(pix: Pixel) -> Option<PixelInfo> {
    let desc = pix.descriptor()?;
    // SAFETY: descriptors point into libavutil's static, immutable table.
    let d = unsafe { &*desc.as_ptr() };
    let rgb_flags = (ffi::AV_PIX_FMT_FLAG_RGB | ffi::AV_PIX_FMT_FLAG_PAL) as u64;
    Some(PixelInfo {
        depth: u8::try_from(d.comp[0].depth).ok()?,
        rgb: d.flags & rgb_flags != 0,
        log2_chroma_w: d.log2_chroma_w,
        log2_chroma_h: d.log2_chroma_h,
    })
}
