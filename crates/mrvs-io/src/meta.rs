//! Mappings between MRVS's frame metadata and FFmpeg's, and the guesses used when a stream
//! doesn't say.

use ffmpeg::chroma::Location;
use ffmpeg::codec::field_order::FieldOrder as FfFieldOrder;
use ffmpeg::color::{Primaries, Range as FfRange, Space, TransferCharacteristic};
use ffmpeg_the_third as ffmpeg;
use mrvs_core::Rational;
use mrvs_core::signal::{
    ChromaSiting, ColorModel, Colorimetry, FieldOrder, FrameFormat, Range, Scan, Subsampling,
};

/// FFmpeg's primaries, transfer and matrix for a colorimetry. BT.601 uses the BT.709 transfer
/// curve, which FFmpeg calls `smpte170m`.
pub fn colorimetry_to_ffmpeg(c: Colorimetry) -> (Primaries, TransferCharacteristic, Space) {
    match c {
        Colorimetry::Bt601_525 => (
            Primaries::SMPTE170M,
            TransferCharacteristic::SMPTE170M,
            Space::SMPTE170M,
        ),
        Colorimetry::Bt601_625 => (
            Primaries::BT470BG,
            TransferCharacteristic::SMPTE170M,
            Space::BT470BG,
        ),
        Colorimetry::Bt709 => (
            Primaries::BT709,
            TransferCharacteristic::BT709,
            Space::BT709,
        ),
    }
}

/// The colorimetry a stream declares: its primaries if they're specific, else its matrix.
pub fn colorimetry_from_ffmpeg(primaries: Primaries, space: Space) -> Option<Colorimetry> {
    match primaries {
        Primaries::SMPTE170M | Primaries::SMPTE240M => return Some(Colorimetry::Bt601_525),
        Primaries::BT470BG | Primaries::BT470M => return Some(Colorimetry::Bt601_625),
        Primaries::BT709 => return Some(Colorimetry::Bt709),
        _ => {}
    }
    match space {
        Space::SMPTE170M | Space::SMPTE240M | Space::FCC => Some(Colorimetry::Bt601_525),
        Space::BT470BG => Some(Colorimetry::Bt601_625),
        Space::BT709 => Some(Colorimetry::Bt709),
        _ => None,
    }
}

/// The usual colorimetry for a frame height: 480/486 lines → 525, 576 → 625, else BT.709.
pub fn guess_colorimetry(height: u32) -> Colorimetry {
    match height {
        480 | 486 | 488 => Colorimetry::Bt601_525,
        576 | 608 => Colorimetry::Bt601_625,
        _ => Colorimetry::Bt709,
    }
}

pub fn range_to_ffmpeg(r: Range) -> FfRange {
    match r {
        Range::Limited => FfRange::MPEG,
        Range::Full => FfRange::JPEG,
    }
}

pub fn range_from_ffmpeg(r: FfRange) -> Option<Range> {
    match r {
        FfRange::MPEG => Some(Range::Limited),
        FfRange::JPEG => Some(Range::Full),
        _ => None,
    }
}

/// FFmpeg's chroma location for a siting. DV 625-line 4:2:0 (Cb and Cr on alternate lines)
/// has no FFmpeg equivalent; co-sited is closest.
pub fn siting_to_ffmpeg(s: ChromaSiting) -> Location {
    match s {
        ChromaSiting::Left => Location::Left,
        ChromaSiting::Center => Location::Center,
        ChromaSiting::TopLeft | ChromaSiting::DvPal420 => Location::TopLeft,
    }
}

pub fn siting_from_ffmpeg(l: Location) -> Option<ChromaSiting> {
    match l {
        Location::Left => Some(ChromaSiting::Left),
        Location::Center => Some(ChromaSiting::Center),
        Location::TopLeft => Some(ChromaSiting::TopLeft),
        _ => None,
    }
}

/// The siting a codec uses when the stream doesn't say: DV 4:2:0 is DV PAL's own, MPEG-1 is
/// centred, everything else (MPEG-2, H.264, HEVC) is left.
pub fn default_siting(codec: ffmpeg::codec::Id, subsampling: Subsampling) -> ChromaSiting {
    match (codec, subsampling) {
        (ffmpeg::codec::Id::DVVIDEO, Subsampling::S420) => ChromaSiting::DvPal420,
        (ffmpeg::codec::Id::MPEG1VIDEO | ffmpeg::codec::Id::MJPEG, _) => ChromaSiting::Center,
        _ => ChromaSiting::Left,
    }
}

pub fn scan_to_ffmpeg(s: Scan) -> FfFieldOrder {
    match s {
        Scan::Progressive => FfFieldOrder::Progressive,
        Scan::Interlaced(FieldOrder::Tff) => FfFieldOrder::TT,
        Scan::Interlaced(FieldOrder::Bff) => FfFieldOrder::BB,
    }
}

/// The temporal field order of an FFmpeg field order. `TB` is "top coded first, bottom
/// displayed first", so bottom field first in time.
pub fn scan_from_ffmpeg(f: FfFieldOrder) -> Option<Scan> {
    match f {
        FfFieldOrder::Progressive => Some(Scan::Progressive),
        FfFieldOrder::TT | FfFieldOrder::BT => Some(Scan::Interlaced(FieldOrder::Tff)),
        FfFieldOrder::BB | FfFieldOrder::TB => Some(Scan::Interlaced(FieldOrder::Bff)),
        FfFieldOrder::Unknown => None,
    }
}

pub fn rational_to_ffmpeg(r: Rational) -> ffmpeg::Rational {
    ffmpeg::Rational::new(r.num() as i32, r.den() as i32)
}

/// A positive FFmpeg rational as MRVS's, or `None` for 0/x, x/0 and negatives.
pub fn rational_from_ffmpeg(r: ffmpeg::Rational) -> Option<Rational> {
    (r.numerator() > 0 && r.denominator() > 0)
        .then(|| Rational::new(r.numerator().into(), r.denominator().into()))
}

/// A stream's frame rate from its average and "real" (r_frame_rate) rates. The average is
/// usually right (the real rate can be the field rate); when it's more than 10% away from the
/// real rate it's a demuxer's guess (raw DV reports 60000/1) and the real rate wins.
pub fn stream_frame_rate(avg: Option<Rational>, real: Option<Rational>) -> Option<Rational> {
    match (avg, real) {
        (Some(a), Some(r)) => {
            let ratio = a.to_f64() / r.to_f64();
            Some(if (0.45..=1.1).contains(&ratio) { a } else { r })
        }
        (a, r) => a.or(r),
    }
}

/// The AVOptions that make an encoder write a frame format's metadata (VUI or equivalent):
/// primaries, transfer, matrix, range, chroma location and field order. They're passed when
/// the encoder opens, since `ffmpeg-the-third` has no setters for most of them.
pub fn encoder_options(format: &FrameFormat) -> Vec<(&'static str, &'static str)> {
    let (primaries, trc, matrix) = match format.colorimetry {
        Colorimetry::Bt601_525 => ("smpte170m", "smpte170m", "smpte170m"),
        Colorimetry::Bt601_625 => ("bt470bg", "smpte170m", "bt470bg"),
        Colorimetry::Bt709 => ("bt709", "bt709", "bt709"),
    };
    let matrix = match format.color_model {
        ColorModel::Rgb => "rgb",
        ColorModel::YCbCr => matrix,
    };
    let range = match format.range {
        Range::Limited => "tv",
        Range::Full => "pc",
    };
    let location = match format.siting {
        ChromaSiting::Left => "left",
        ChromaSiting::Center => "center",
        ChromaSiting::TopLeft | ChromaSiting::DvPal420 => "topleft",
    };
    let field_order = match format.scan {
        Scan::Progressive => "progressive",
        Scan::Interlaced(FieldOrder::Tff) => "tt",
        Scan::Interlaced(FieldOrder::Bff) => "bb",
    };
    vec![
        ("color_primaries", primaries),
        ("color_trc", trc),
        ("colorspace", matrix),
        ("color_range", range),
        ("chroma_sample_location", location),
        ("field_order", field_order),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colorimetry_round_trips() {
        for c in [
            Colorimetry::Bt601_525,
            Colorimetry::Bt601_625,
            Colorimetry::Bt709,
        ] {
            let (p, _, s) = colorimetry_to_ffmpeg(c);
            assert_eq!(colorimetry_from_ffmpeg(p, s), Some(c));
            assert_eq!(colorimetry_from_ffmpeg(Primaries::Unspecified, s), Some(c));
        }
        assert_eq!(
            colorimetry_from_ffmpeg(Primaries::Unspecified, Space::Unspecified),
            None
        );
        assert_eq!(guess_colorimetry(480), Colorimetry::Bt601_525);
        assert_eq!(guess_colorimetry(576), Colorimetry::Bt601_625);
        assert_eq!(guess_colorimetry(1080), Colorimetry::Bt709);
    }

    #[test]
    fn field_orders() {
        for s in [
            Scan::Progressive,
            Scan::Interlaced(FieldOrder::Tff),
            Scan::Interlaced(FieldOrder::Bff),
        ] {
            assert_eq!(scan_from_ffmpeg(scan_to_ffmpeg(s)), Some(s));
        }
        // Coded order differs from display order: display order wins.
        assert_eq!(
            scan_from_ffmpeg(FfFieldOrder::TB),
            Some(Scan::Interlaced(FieldOrder::Bff))
        );
        assert_eq!(scan_from_ffmpeg(FfFieldOrder::Unknown), None);
    }

    #[test]
    fn ranges_sitings_and_rationals() {
        for r in [Range::Limited, Range::Full] {
            assert_eq!(range_from_ffmpeg(range_to_ffmpeg(r)), Some(r));
        }
        for s in [
            ChromaSiting::Left,
            ChromaSiting::Center,
            ChromaSiting::TopLeft,
        ] {
            assert_eq!(siting_from_ffmpeg(siting_to_ffmpeg(s)), Some(s));
        }
        assert_eq!(
            default_siting(ffmpeg::codec::Id::DVVIDEO, Subsampling::S420),
            ChromaSiting::DvPal420
        );
        assert_eq!(
            default_siting(ffmpeg::codec::Id::DVVIDEO, Subsampling::S411),
            ChromaSiting::Left
        );
        let r = Rational::NTSC_FRAME;
        assert_eq!(rational_from_ffmpeg(rational_to_ffmpeg(r)), Some(r));
        assert_eq!(rational_from_ffmpeg(ffmpeg::Rational::new(0, 1)), None);
        let (ntsc, field) = (Some(Rational::NTSC_FRAME), Some(Rational::NTSC_FIELD));
        assert_eq!(stream_frame_rate(ntsc, field), ntsc);
        assert_eq!(
            stream_frame_rate(Some(Rational::integer(60000)), ntsc),
            ntsc
        );
        assert_eq!(stream_frame_rate(None, ntsc), ntsc);
    }
}
