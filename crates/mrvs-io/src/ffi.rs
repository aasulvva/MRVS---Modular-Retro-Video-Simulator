//! The only `unsafe` code in MRVS: a few fields `ffmpeg-the-third` has no safe accessors for.
//!
//! Everything else in `mrvs-io` uses the safe bindings. Each function touches plain data fields
//! of a structure the safe wrapper already owns and keeps valid; [`Scaler`] marks an owned
//! swscale context as movable between threads.
#![allow(unsafe_code)]

use ffmpeg::ffi;
use ffmpeg::format::Pixel;
use ffmpeg_the_third as ffmpeg;
use mrvs_core::signal::FieldOrder;

/// Sets (or clears) a video frame's interlaced and top-field-first flags, which encoders read
/// to code fields.
pub(crate) fn set_interlaced(frame: &mut ffmpeg::frame::Video, order: Option<FieldOrder>) {
    // SAFETY: a `frame::Video` always wraps a valid, owned `AVFrame`; `flags` is a plain int.
    let f = unsafe { &mut *frame.as_mut_ptr() };
    f.flags &= !(ffi::AV_FRAME_FLAG_INTERLACED | ffi::AV_FRAME_FLAG_TOP_FIELD_FIRST);
    match order {
        Some(FieldOrder::Tff) => {
            f.flags |= ffi::AV_FRAME_FLAG_INTERLACED | ffi::AV_FRAME_FLAG_TOP_FIELD_FIRST
        }
        Some(FieldOrder::Bff) => f.flags |= ffi::AV_FRAME_FLAG_INTERLACED,
        None => {}
    }
}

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

/// Sets a video frame's chroma location and sample aspect ratio.
pub(crate) fn set_frame_geometry(
    frame: &mut ffmpeg::frame::Video,
    location: ffmpeg::chroma::Location,
    sar: ffmpeg::Rational,
) {
    // SAFETY: as above; both are plain value fields.
    let f = unsafe { &mut *frame.as_mut_ptr() };
    f.chroma_location = location.into();
    f.sample_aspect_ratio = sar.into();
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

/// Video stream parameters for packets MRVS didn't encode itself (raw DV/MPEG streams).
pub(crate) struct StreamParams<'a> {
    pub codec: ffmpeg::codec::Id,
    pub width: u32,
    pub height: u32,
    pub pixel: Pixel,
    pub sar: ffmpeg::Rational,
    pub field_order: ffmpeg::codec::field_order::FieldOrder,
    pub range: ffmpeg::color::Range,
    pub primaries: ffmpeg::color::Primaries,
    pub transfer: ffmpeg::color::TransferCharacteristic,
    pub space: ffmpeg::color::Space,
    pub location: ffmpeg::chroma::Location,
    pub bit_rate: i64,
    pub extradata: &'a [u8],
}

/// Fills a new output stream's codec parameters.
pub(crate) fn set_stream_params(
    stream: &mut ffmpeg::format::stream::StreamMut,
    p: &StreamParams,
) -> Result<(), ffmpeg::Error> {
    let mut params = stream.parameters_mut();
    // SAFETY: `params` borrows the stream's valid `AVCodecParameters`. Extradata is allocated
    // with `av_mallocz` (with the required zeroed padding) as libavformat expects, and any
    // previous buffer is released with `av_freep`.
    unsafe {
        let p_ = &mut *params.as_mut_ptr();
        p_.codec_type = ffmpeg::media::Type::Video.into();
        p_.codec_id = p.codec.into();
        p_.width = p.width as i32;
        p_.height = p.height as i32;
        p_.format = ffi::AVPixelFormat::from(p.pixel).0;
        p_.sample_aspect_ratio = p.sar.into();
        p_.field_order = p.field_order.into();
        p_.color_range = p.range.into();
        p_.color_primaries = p.primaries.into();
        p_.color_trc = p.transfer.into();
        p_.color_space = p.space.into();
        p_.chroma_location = p.location.into();
        p_.bit_rate = p.bit_rate;
        ffi::av_freep(std::ptr::addr_of_mut!(p_.extradata).cast());
        p_.extradata_size = 0;
        if !p.extradata.is_empty() {
            let size = p.extradata.len() + ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize;
            let buf = ffi::av_mallocz(size).cast::<u8>();
            if buf.is_null() {
                return Err(ffmpeg::Error::Other {
                    errno: libc::ENOMEM,
                });
            }
            std::ptr::copy_nonoverlapping(p.extradata.as_ptr(), buf, p.extradata.len());
            p_.extradata = buf;
            p_.extradata_size = p.extradata.len() as i32;
        }
    }
    Ok(())
}

/// Clears a copied stream's codec tag (a fourcc meaningful only in the source container).
pub(crate) fn clear_codec_tag(stream: &mut ffmpeg::format::stream::StreamMut) {
    let mut params = stream.parameters_mut();
    // SAFETY: `params` borrows the stream's valid `AVCodecParameters`; a plain int field.
    unsafe { (*params.as_mut_ptr()).codec_tag = 0 };
}

/// Copies codec setup data into a decoder context before it is opened.
pub(crate) fn set_extradata(
    ctx: &mut ffmpeg::codec::Context,
    data: &[u8],
) -> Result<(), ffmpeg::Error> {
    if data.is_empty() {
        return Ok(());
    }
    // SAFETY: `ctx` wraps a valid, not yet opened `AVCodecContext`; the buffer is allocated
    // with padding as libavcodec requires and is freed by libavcodec with the context.
    unsafe {
        let c = &mut *ctx.as_mut_ptr();
        ffi::av_freep(std::ptr::addr_of_mut!(c.extradata).cast());
        let size = data.len() + ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize;
        let buf = ffi::av_mallocz(size).cast::<u8>();
        if buf.is_null() {
            return Err(ffmpeg::Error::Other {
                errno: libc::ENOMEM,
            });
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), buf, data.len());
        c.extradata = buf;
        c.extradata_size = data.len() as i32;
    }
    Ok(())
}

/// Hands an encoder that isn't open yet the first pass's statistics. libavcodec parses them
/// while opening; call [`clear_stats_in`] right after.
pub(crate) fn set_stats_in(
    ctx: &mut ffmpeg::codec::Context,
    stats: &str,
) -> Result<(), ffmpeg::Error> {
    // SAFETY: `ctx` wraps a valid, not yet opened `AVCodecContext`. The string is copied into
    // an `av_malloc` buffer, NUL-terminated, which `clear_stats_in` frees.
    unsafe {
        let c = &mut *ctx.as_mut_ptr();
        ffi::av_freep(std::ptr::addr_of_mut!(c.stats_in).cast());
        let buf = ffi::av_mallocz(stats.len() + 1).cast::<u8>();
        if buf.is_null() {
            return Err(ffmpeg::Error::Other {
                errno: libc::ENOMEM,
            });
        }
        std::ptr::copy_nonoverlapping(stats.as_ptr(), buf, stats.len());
        c.stats_in = buf.cast();
    }
    Ok(())
}

/// Frees the statistics [`set_stats_in`] gave an encoder, once it is open (libavcodec reads them
/// only while opening, and leaves freeing them to the caller).
pub(crate) fn clear_stats_in(ctx: &mut ffmpeg::codec::Context) {
    // SAFETY: `ctx` wraps a valid `AVCodecContext`; `stats_in` is null or our `av_malloc`
    // buffer, and `av_freep` nulls it.
    unsafe {
        let c = &mut *ctx.as_mut_ptr();
        ffi::av_freep(std::ptr::addr_of_mut!(c.stats_in).cast());
    }
}

/// A first-pass encoder's statistics for the pictures it has just coded, if any.
pub(crate) fn stats_out(ctx: &ffmpeg::codec::Context) -> Option<String> {
    // SAFETY: `ctx` wraps a valid `AVCodecContext`; `stats_out` is null or a NUL-terminated
    // string owned by the encoder.
    unsafe {
        let c = &*ctx.as_ptr();
        if c.stats_out.is_null() {
            None
        } else {
            Some(
                std::ffi::CStr::from_ptr(c.stats_out)
                    .to_string_lossy()
                    .into_owned(),
            )
        }
    }
}

/// A codec context's bit rate (0 if unset).
pub(crate) fn bit_rate(ctx: &ffmpeg::codec::Context) -> i64 {
    // SAFETY: `ctx` wraps a valid `AVCodecContext`; a plain int field.
    unsafe { (*ctx.as_ptr()).bit_rate }
}

/// A codec context's extradata (for example MPEG sequence headers with global headers).
pub(crate) fn extradata(ctx: &ffmpeg::codec::Context) -> Vec<u8> {
    // SAFETY: `ctx` wraps a valid `AVCodecContext`; `extradata` is null or points to
    // `extradata_size` bytes.
    unsafe {
        let c = &*ctx.as_ptr();
        if c.extradata.is_null() || c.extradata_size <= 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(c.extradata, c.extradata_size as usize).to_vec()
        }
    }
}

/// An owned swscale context that can move between threads (modules are `Send`; the executor
/// may run a source on a worker thread).
pub(crate) struct Scaler(pub(crate) ffmpeg::software::scaling::Context);

// SAFETY: `scaling::Context` owns its `SwsContext` exclusively (it is not `Clone` and frees the
// context on drop). swscale contexts have no thread affinity: FFmpeg only forbids using one
// context from two threads at once, which `&mut` access already rules out. The binding lacks
// `Send` only because it holds a raw pointer.
unsafe impl Send for Scaler {}

/// The bytes of plane `index` of an audio frame: `bytes` per sample, `samples × bytes` of them.
/// The safe `data` sizes a plane by its `linesize`, which FFmpeg sets for the first plane only.
pub(crate) fn audio_plane(frame: &ffmpeg::frame::Audio, index: usize, len: usize) -> &[u8] {
    assert!(index < frame.planes(), "no audio plane {index}");
    let first = frame.data(0).len();
    assert!(
        len <= first,
        "an audio plane holds {first} bytes, not {len}"
    );
    // SAFETY: every plane of an audio frame is `linesize[0]` bytes long (FFmpeg allocates them
    // alike), and `index` is one of the frame's planes; the frame outlives the slice.
    unsafe { std::slice::from_raw_parts((*frame.as_ptr()).data[index], len) }
}
