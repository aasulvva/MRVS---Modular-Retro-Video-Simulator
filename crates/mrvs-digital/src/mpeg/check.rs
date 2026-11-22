//! Checking an MPEG-1 or MPEG-2 video stream against a format's rules (the DVD-Video Book's or
//! the Video CD's White Book, say): the syntax, rasters, frame rate, aspect ratios, profile and
//! level, chroma format, VBV buffer, bit rate, GOP length and closure, and the peak rate the VBV
//! buffer allows.

use std::fmt;

use super::es::{self, Picture};

/// The video syntax a format uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Syntax {
    /// MPEG-1 (ISO/IEC 11172-2): no sequence extension, 4:2:0.
    Mpeg1,
    /// MPEG-2 (ISO/IEC 13818-2) at this `profile_and_level_indication` and `chroma_format`
    /// (1 = 4:2:0).
    Mpeg2 {
        profile_level: u8,
        chroma_format: u8,
    },
}

/// A format's rules for its video stream.
#[derive(Debug, Clone, PartialEq)]
pub struct Limits {
    pub syntax: Syntax,
    /// The allowed `(width, height)` rasters.
    pub rasters: &'static [(u32, u32)],
    /// The allowed `frame_rate_code`s.
    pub frame_rate_codes: &'static [u8],
    /// The allowed `aspect_ratio_information` codes (MPEG-1: `pel_aspect_ratio`).
    pub aspects: &'static [u8],
    /// The widths where 16:9 (MPEG-2's code 3) is allowed.
    pub wide_widths: &'static [u32],
    /// The largest VBV buffer, bits.
    pub vbv_bits: u64,
    /// The highest video bit rate, bit/s.
    pub max_bitrate: u64,
    /// The longest GOP, in displayed fields (repeated fields included).
    pub max_gop_fields: u32,
    /// Whether every GOP must be closed (otherwise only the first).
    pub all_gops_closed: bool,
}

/// One rule broken.
#[derive(Debug, Clone, PartialEq)]
pub enum Violation {
    Raster {
        width: u32,
        height: u32,
    },
    FrameRate(u8),
    Aspect {
        width: u32,
        aspect: u8,
    },
    ProfileLevel(u8),
    ChromaFormat(u8),
    /// `vbv_buffer_size` in bits.
    Vbv(u64),
    /// The `bit_rate` field, bit/s.
    BitRate(u64),
    GopLength {
        gop: usize,
        fields: u32,
    },
    OpenGop(usize),
    NotMpeg2,
    /// An MPEG-2 sequence extension where MPEG-1 is wanted.
    NotMpeg1,
    /// More bits in a stretch of pictures than the peak rate and the VBV buffer allow.
    Peak {
        first: usize,
        pictures: usize,
        bits: u64,
        allowed: u64,
    },
    NoPictures,
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Violation::Raster { width, height } => write!(f, "raster {width}×{height}"),
            Violation::FrameRate(c) => write!(f, "frame_rate_code {c}"),
            Violation::Aspect { width, aspect } => {
                write!(f, "aspect_ratio_information {aspect} at width {width}")
            }
            Violation::ProfileLevel(p) => write!(f, "profile_and_level {p:#x}"),
            Violation::ChromaFormat(c) => write!(f, "chroma_format {c}"),
            Violation::Vbv(b) => write!(f, "VBV buffer of {b} bits"),
            Violation::BitRate(b) => write!(f, "bit_rate of {b} bit/s"),
            Violation::GopLength { gop, fields } => write!(f, "GOP {gop} is {fields} fields"),
            Violation::OpenGop(g) => write!(f, "GOP {g} is open"),
            Violation::NotMpeg2 => write!(f, "no MPEG-2 sequence extension"),
            Violation::NotMpeg1 => write!(f, "an MPEG-2 sequence extension in MPEG-1"),
            Violation::Peak {
                first,
                pictures,
                bits,
                allowed,
            } => write!(
                f,
                "pictures {first}..{} carry {bits} bits, {allowed} allowed",
                first + pictures
            ),
            Violation::NoPictures => write!(f, "no pictures"),
        }
    }
}

/// The longest stretch of pictures [`check`] looks at for the peak rate.
const PEAK_WINDOW: usize = 120;

/// Every rule `es` (a whole video elementary stream) breaks, each reported once.
pub fn check(es: &[u8], limits: &Limits) -> Vec<Violation> {
    let pictures = es::pictures(es);
    let mut out: Vec<Violation> = Vec::new();
    let mut report = |v: Violation| {
        if !out.contains(&v) {
            out.push(v);
        }
    };
    if pictures.is_empty() {
        report(Violation::NoPictures);
        return vec![Violation::NoPictures];
    }
    let mut field_rate = 0.0;
    for p in &pictures {
        let Some(s) = p.sequence else {
            report(match limits.syntax {
                Syntax::Mpeg1 => Violation::NotMpeg1,
                Syntax::Mpeg2 { .. } => Violation::NotMpeg2,
            });
            continue;
        };
        // The MPEG-2 extension's high bits of the rate and buffer, if it is MPEG-2.
        let (rate_ext, vbv_ext) = match (limits.syntax, p.sequence_extension) {
            (Syntax::Mpeg1, None) => (0, 0),
            (Syntax::Mpeg1, Some(_)) => {
                report(Violation::NotMpeg1);
                continue;
            }
            (Syntax::Mpeg2 { .. }, None) => {
                report(Violation::NotMpeg2);
                continue;
            }
            (
                Syntax::Mpeg2 {
                    profile_level,
                    chroma_format,
                },
                Some(x),
            ) => {
                if x.profile_level != profile_level {
                    report(Violation::ProfileLevel(x.profile_level));
                }
                if x.chroma_format != chroma_format {
                    report(Violation::ChromaFormat(x.chroma_format));
                }
                (x.bit_rate_ext, x.vbv_buffer_ext)
            }
        };
        if !limits.rasters.contains(&(s.width, s.height)) {
            report(Violation::Raster {
                width: s.width,
                height: s.height,
            });
        }
        if !limits.frame_rate_codes.contains(&s.frame_rate_code) {
            report(Violation::FrameRate(s.frame_rate_code));
        }
        if let Some((n, d)) = es::frame_rate(s.frame_rate_code) {
            field_rate = 2.0 * n as f64 / d as f64;
        }
        let wide_ok = s.aspect != 3 || limits.wide_widths.contains(&s.width);
        if !limits.aspects.contains(&s.aspect) || !wide_ok {
            report(Violation::Aspect {
                width: s.width,
                aspect: s.aspect,
            });
        }
        let vbv = u64::from(s.vbv_buffer | (vbv_ext << 10)) * 16_384;
        if vbv > limits.vbv_bits {
            report(Violation::Vbv(vbv));
        }
        let rate = u64::from(s.bit_rate | (rate_ext << 18)) * 400;
        if rate > limits.max_bitrate {
            report(Violation::BitRate(rate));
        }
    }
    for (gop, fields) in gop_fields(&pictures) {
        if fields > limits.max_gop_fields {
            report(Violation::GopLength { gop, fields });
        }
    }
    for p in pictures.iter().filter(|p| p.gop_start) {
        let closed = p.gop_header.is_some_and(|g| g.closed);
        if !closed && (p.gop == 0 || limits.all_gops_closed) {
            report(Violation::OpenGop(p.gop));
        }
    }
    if field_rate > 0.0 {
        if let Some(v) = peak(&pictures, field_rate, limits) {
            report(v);
        }
    }
    out
}

/// Each GOP's displayed length in fields.
pub fn gop_fields(pictures: &[Picture]) -> Vec<(usize, u32)> {
    let mut out: Vec<(usize, u32)> = Vec::new();
    for p in pictures {
        match out.last_mut() {
            Some((g, f)) if *g == p.gop => *f += p.fields(),
            _ => out.push((p.gop, p.fields())),
        }
    }
    out
}

/// The worst stretch of pictures over what the VBV model allows: bits arrive at no more than
/// the peak rate, so `n` pictures taking `t` seconds can hold at most `rate × t` bits plus a
/// full buffer.
fn peak(pictures: &[Picture], field_rate: f64, limits: &Limits) -> Option<Violation> {
    let mut worst: Option<(f64, Violation)> = None;
    for first in 0..pictures.len() {
        let (mut bits, mut fields) = (0u64, 0u32);
        for (n, p) in pictures[first..].iter().take(PEAK_WINDOW).enumerate() {
            bits += p.len as u64 * 8;
            fields += p.fields();
            let allowed = (limits.max_bitrate as f64 * f64::from(fields) / field_rate) as u64
                + limits.vbv_bits;
            if bits > allowed {
                let over = bits as f64 / allowed as f64;
                if worst.as_ref().is_none_or(|(w, _)| over > *w) {
                    worst = Some((
                        over,
                        Violation::Peak {
                            first,
                            pictures: n + 1,
                            bits,
                            allowed,
                        },
                    ));
                }
            }
        }
    }
    worst.map(|(_, v)| v)
}
