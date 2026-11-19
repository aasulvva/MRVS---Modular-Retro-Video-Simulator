//! What the file sources (`input.digital_video`, `input.analog_video`) share: the parameters
//! that describe the file and how it is scaled and retimed, and the reader that decodes the
//! frames of a render range.

use std::path::{Path, PathBuf};

use mrvs_core::Rational;
use mrvs_core::module::{
    Context, EnumOption, ModuleError, ParamHints, ParamKind, ParamSpec, ParamValue, Params,
    PathRole, TimeRange,
};
use mrvs_core::signal::{Colorimetry, FieldOrder, Frame, FrameFormat, Scan};
use mrvs_video::digital::aspect::par_for;
use mrvs_video::digital::{ParConvention, RateMode, Scaling};
pub(super) use mrvs_video::modules::analog::{
    ASPECTS, aspect_of, convention_param, fit_of, pan_param, scaling_param, timing_params,
};
use mrvs_video::modules::analog::{convention_of, rate_of, scaling_of};

use super::frame_span;
use crate::{Input, InputOverrides};

pub(super) const fn opt(id: &'static str, label: &'static str) -> EnumOption {
    EnumOption { id, label }
}

const SOURCE_SCANS: &[EnumOption] = &[
    opt("auto", "As the file says"),
    opt("progressive", "Progressive"),
    opt("tff", "Interlaced, top field first"),
    opt("bff", "Interlaced, bottom field first"),
];

pub(super) const COLORIMETRIES: &[EnumOption] = &[
    opt("auto", "Auto"),
    opt("bt601_525", "BT.601 (525 lines)"),
    opt("bt601_625", "BT.601 (625 lines)"),
    opt("bt709", "BT.709"),
];

pub(super) fn choice(
    id: &'static str,
    name: &'static str,
    description: &'static str,
    group: &'static str,
    advanced: bool,
    options: &'static [EnumOption],
    default: &str,
) -> ParamSpec {
    ParamSpec {
        id,
        name,
        description,
        group,
        advanced,
        kind: ParamKind::Enum { options },
        default: ParamValue::Enum(default.into()),
        hints: ParamHints::default(),
    }
}

/// `path` and the advanced overrides of what the file says about itself.
pub(super) fn source_params() -> Vec<ParamSpec> {
    vec![
        ParamSpec {
            id: "path",
            name: "File",
            description: "The video file to read. `mrvs render -i` sets it.",
            group: "Source",
            advanced: false,
            kind: ParamKind::Path {
                role: PathRole::Input,
                extensions: &[],
            },
            default: ParamValue::Path(String::new()),
            hints: ParamHints::default(),
        },
        choice(
            "source_scan",
            "Source scan",
            "Overrides the file's progressive/interlaced flag and field order, for files that \
             are flagged wrongly.",
            "Source",
            true,
            SOURCE_SCANS,
            "auto",
        ),
        choice(
            "source_aspect",
            "Source aspect",
            "The shape of the file's picture: as its flags say, or forced 4:3 or 16:9 (for \
             anamorphic files flagged 4:3, for example).",
            "Source",
            true,
            ASPECTS,
            "auto",
        ),
        choice(
            "source_colorimetry",
            "Source colorimetry",
            "Overrides the file's colour matrix.",
            "Source",
            true,
            COLORIMETRIES,
            "auto",
        ),
    ]
}

pub(super) fn scan_of(id: &str) -> Option<Scan> {
    match id {
        "progressive" => Some(Scan::Progressive),
        "tff" => Some(Scan::Interlaced(FieldOrder::Tff)),
        "bff" => Some(Scan::Interlaced(FieldOrder::Bff)),
        _ => None,
    }
}

pub(super) fn colorimetry_of(id: &str) -> Option<Colorimetry> {
    match id {
        "bt601_525" => Some(Colorimetry::Bt601_525),
        "bt601_625" => Some(Colorimetry::Bt601_625),
        "bt709" => Some(Colorimetry::Bt709),
        _ => None,
    }
}

/// The parameters every file source shares, as chosen.
#[derive(Debug, Clone)]
pub(super) struct Common {
    pub path: Option<PathBuf>,
    pub source_scan: Option<Scan>,
    pub source_aspect: Option<Rational>,
    pub source_colorimetry: Option<Colorimetry>,
    pub scaling: Scaling,
    pub pan: f64,
    pub convention: ParConvention,
    pub rate: RateMode,
    pub anti_flicker: f64,
}

impl Common {
    pub fn from_params(params: &Params) -> Common {
        let e = |id| params.enum_id(id);
        Common {
            path: params.path("path").map(PathBuf::from),
            source_scan: scan_of(e("source_scan")),
            source_aspect: aspect_of(e("source_aspect")),
            source_colorimetry: colorimetry_of(e("source_colorimetry")),
            scaling: scaling_of(e("scaling")),
            pan: params.f64("pan"),
            convention: convention_of(e("par_convention")),
            rate: rate_of(e("rate_conversion")),
            anti_flicker: params.f64("anti_flicker"),
        }
    }

    fn overrides(&self) -> InputOverrides {
        InputOverrides {
            scan: self.source_scan,
            colorimetry: self.source_colorimetry,
            ..InputOverrides::default()
        }
    }

    /// The source format as the conversion sees it (with a forced aspect ratio).
    pub fn source(&self, file: FrameFormat) -> FrameFormat {
        match self.source_aspect {
            Some(aspect) => FrameFormat {
                par: par_for(file.width, file.height, aspect, self.convention),
                ..file
            },
            None => file,
        }
    }
}

/// Seek rather than decode the frames before a range that starts at least this many frames in.
const SEEK_AFTER: u64 = 48;

/// Decodes the frames of a render range.
pub(super) struct Reader {
    input: Input,
    path: PathBuf,
    overrides: InputOverrides,
    format: FrameFormat,
    /// Index of the first source frame to use.
    first: u64,
    /// Index of the first source frame not to use.
    end: Option<u64>,
    /// Index in the file of the next frame to decode.
    next: u64,
}

impl Reader {
    /// Opens the file and checks the range against it.
    pub fn open(common: &Common, range: Option<TimeRange>) -> Result<Reader, ModuleError> {
        let path: &Path = common.path.as_deref().ok_or_else(|| {
            ModuleError::Other("no input file: pass -i or set the `path` parameter".into())
        })?;
        let input = Input::open(path, &common.overrides())?;
        let format = common.source(*input.format());
        let (first, end) = frame_span(range, format.frame_rate);
        if let Some(range) = range {
            let fps = format.frame_rate.to_f64();
            if end.is_some_and(|end| end <= first) {
                return Err(ModuleError::Other(format!(
                    "the range {} contains no frames at {fps:.3} fps",
                    describe(range)
                )));
            }
            if let Some(total) = input.expected_frames().filter(|&t| t <= first) {
                return Err(ModuleError::Other(format!(
                    "the range starts at {} s, after the end of {} ({:.3} s)",
                    range.start,
                    path.display(),
                    total as f64 / fps
                )));
            }
        }
        Ok(Reader {
            input,
            path: path.to_path_buf(),
            overrides: common.overrides(),
            format,
            first,
            end,
            next: 0,
        })
    }

    /// The source format, with any forced aspect ratio.
    pub fn format(&self) -> FrameFormat {
        self.format
    }

    /// Source frames in the range, if the file says how many it has.
    pub fn expected_frames(&self) -> Option<u64> {
        let total = self.input.expected_frames()?;
        let end = self.end.map_or(total, |end| end.min(total));
        Some(end.saturating_sub(self.first))
    }

    /// The next source frame in the range, or `None` at its end.
    pub fn next(&mut self, ctx: &Context) -> Result<Option<Frame>, ModuleError> {
        if self.next == 0 && self.first >= SEEK_AFTER {
            if self.input.seek_to_frame(self.first)? {
                self.next = self.first;
            } else {
                // Back to the start, to skip there frame by frame.
                self.input = Input::open(&self.path, &self.overrides)?;
            }
        }
        while self.next < self.first {
            if ctx.cancel.is_cancelled() || !self.input.skip_frame()? {
                return Ok(None);
            }
            self.next += 1;
        }
        if self.end.is_some_and(|end| self.next >= end) {
            return Ok(None);
        }
        let frame = self.input.next_frame()?;
        self.next += u64::from(frame.is_some());
        Ok(frame)
    }
}

fn describe(range: TimeRange) -> String {
    match range.end {
        Some(end) => format!("{}–{} s", range.start, end),
        None => format!("from {} s", range.start),
    }
}
