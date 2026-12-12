//! What the file sources (`input.digital_video`, `input.analog_video`) share: the parameters
//! that describe the file and how it is scaled and retimed, the reader that decodes the frames of
//! a render range, and the audio output ([`SourceAudio`]: a block for each unit of video).

use std::path::{Path, PathBuf};

use mrvs_core::Rational;
use mrvs_core::module::{
    Connections, Context, EnumOption, ModuleError, ParamHints, ParamKind, ParamSpec, ParamValue,
    Params, PathRole, TimeRange, Unit,
};
use mrvs_core::signal::{
    AudioBlock, AudioClock, AudioFormat, ChannelLayout, Colorimetry, DigitalAudioFormat,
    FieldOrder, Frame, FrameFormat, Scan, Signal, SignalFormat,
};
use mrvs_video::digital::aspect::par_for;
use mrvs_video::digital::{ParConvention, RateMode, Scaling};
pub(super) use mrvs_video::modules::analog::{
    ASPECTS, aspect_of, convention_param, fit_of, pan_param, scaling_param, timing_params,
};
use mrvs_video::modules::analog::{convention_of, rate_of, scaling_of};

use super::frame_span;
use crate::{AudioReader, AudioSettings, Input, InputOverrides};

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
    pub audio: AudioSettings,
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
            audio: AudioSettings {
                stream: params.i64("audio_stream").max(0) as usize,
                layout: if e("audio_channels") == "mono" {
                    ChannelLayout::Mono
                } else {
                    ChannelLayout::Stereo
                },
                rate: e("audio_rate").parse().ok(),
            },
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

const AUDIO_CHANNELS: &[EnumOption] = &[opt("stereo", "Stereo"), opt("mono", "Mono")];

const AUDIO_RATES: &[EnumOption] = &[
    opt("48000", "48 kHz"),
    opt("44100", "44.1 kHz"),
    opt("32000", "32 kHz"),
    opt("source", "As the file"),
];

/// The audio output's parameters.
pub(super) fn audio_params() -> Vec<ParamSpec> {
    const GROUP: &str = "Audio";
    vec![
        ParamSpec {
            id: "audio_stream",
            name: "Audio stream",
            description: "Which of the file's audio streams the audio output carries: 0 for the \
                          main one, or 1, 2, … for the first, second, … in the file.",
            group: GROUP,
            advanced: true,
            kind: ParamKind::Int {
                min: 0,
                max: 64,
                unit: Unit::None,
            },
            default: ParamValue::Int(0),
            hints: ParamHints::default(),
        }
        .special(0.0, "the main one"),
        choice(
            "audio_channels",
            "Audio channels",
            "Stereo, or mono (left and right mixed). Surround is folded down to stereo first, \
             the centre and surrounds at −3 dB.",
            GROUP,
            false,
            AUDIO_CHANNELS,
            "stereo",
        ),
        choice(
            "audio_rate",
            "Audio rate",
            "The sample rate the audio is converted to (48 kHz is video's; 44.1 kHz CD's; 32 kHz \
             DAT's long play and NICAM's), or the file's own.",
            GROUP,
            false,
            AUDIO_RATES,
            "48000",
        ),
    ]
}

/// A file source's audio output: a block of the file's audio for each unit of video, decoded
/// only when the output is connected.
pub(super) struct SourceAudio {
    settings: AudioSettings,
    /// Whether anything takes the audio.
    wanted: bool,
    reader: Option<AudioReader>,
    format: Option<DigitalAudioFormat>,
    /// The next block's index.
    next: u64,
    notice: Option<String>,
}

impl SourceAudio {
    pub fn new(settings: AudioSettings) -> SourceAudio {
        SourceAudio {
            settings,
            wanted: false,
            reader: None,
            format: None,
            next: 0,
            notice: None,
        }
    }

    /// Output `port` is the audio.
    pub fn connect(&mut self, connections: &Connections, port: usize) {
        self.wanted = connections.output(port);
    }

    /// Opens the audio of `path` if it is wanted, cut in blocks at `block_rate`, the first
    /// being block `first`. The output's format.
    pub fn configure(
        &mut self,
        path: &std::path::Path,
        block_rate: Rational,
        first: u64,
    ) -> Result<SignalFormat, ModuleError> {
        self.next = first;
        self.reader = if self.wanted {
            AudioReader::open(path, &self.settings)?
        } else {
            None
        };
        if self.wanted && self.reader.is_none() {
            self.notice = Some(format!(
                "{} has no audio: the audio output is silent",
                path.display()
            ));
        }
        let (rate, bits) = match &self.reader {
            Some(r) => (r.rate(), r.bits()),
            None => (self.settings.rate.unwrap_or(48_000), 16),
        };
        let format = DigitalAudioFormat::new(
            AudioClock::new(rate, self.settings.layout, block_rate),
            bits,
        );
        format.validate()?;
        self.format = Some(format);
        Ok(SignalFormat::DigitalAudio(format))
    }

    /// Block `k`, if anything takes the audio. Blocks must be asked for in order.
    pub fn block(&mut self, k: u64) -> Result<Option<Signal>, ModuleError> {
        if !self.wanted {
            return Ok(None);
        }
        let format = self.format.expect("configured");
        let mut block = AudioBlock::new(format, k)?;
        if let Some(reader) = self.reader.as_mut() {
            let start = block.first_sample();
            let mut channels: Vec<&mut [f32]> = block
                .channels_mut()
                .iter_mut()
                .map(Vec::as_mut_slice)
                .collect();
            reader.read(start, &mut channels)?;
        }
        self.next = k + 1;
        Ok(Some(Signal::DigitalAudio(block)))
    }

    /// The block after the last one given.
    pub fn next_block(&mut self) -> Result<Option<Signal>, ModuleError> {
        self.block(self.next)
    }

    pub fn notices(&self) -> Vec<String> {
        self.notice.iter().cloned().collect()
    }
}

/// The index of the first output unit when the first source frame read is `first`, timed at
/// `timeline` units/s, and the output runs at `rate`: `round(first · rate / timeline)`, so a
/// ranged run's units (and their audio blocks) are numbered as in the whole run.
pub(super) fn block_start(first: u64, rate: Rational, timeline: Rational) -> u64 {
    let num = i128::from(first) * i128::from(rate.num()) * i128::from(timeline.den());
    let den = i128::from(rate.den()) * i128::from(timeline.num());
    ((2 * num + den) / (2 * den)) as u64
}

/// Seek rather than decode the frames before a range that starts at least this many frames in.
const SEEK_AFTER: u64 = 48;

/// Decodes the frames of a render range.
pub(super) struct Reader {
    input: Input,
    pub path: PathBuf,
    overrides: InputOverrides,
    format: FrameFormat,
    /// The whole factor pictures are shrunk by on import (1: not at all).
    shrink: u32,
    /// Index of the first source frame to use.
    first: u64,
    /// Index of the first source frame not to use.
    end: Option<u64>,
    /// Index in the file of the next frame to decode.
    next: u64,
}

impl Reader {
    /// Opens the file, to read all of it until [`Reader::set_range`].
    pub fn open(common: &Common) -> Result<Reader, ModuleError> {
        let path: &Path = common.path.as_deref().ok_or_else(|| {
            ModuleError::Other("no input file: pass -i or set the `path` parameter".into())
        })?;
        let input = Input::open(path, &common.overrides())?;
        let format = common.source(*input.format());
        Ok(Reader {
            input,
            path: path.to_path_buf(),
            overrides: common.overrides(),
            format,
            shrink: 1,
            first: 0,
            end: None,
            next: 0,
        })
    }

    /// Shrinks every picture by the whole factor `k` on import (see
    /// [`mrvs_video::digital::shrink::shrink_factor`]); [`Reader::format`] then has the shrunk
    /// size, and the same pixel aspect ratio.
    pub fn set_shrink(&mut self, k: u32) -> Result<(), ModuleError> {
        self.input.set_shrink(k)?;
        let shrunk = self.input.format();
        (self.format.width, self.format.height) = (shrunk.width, shrunk.height);
        self.shrink = k;
        Ok(())
    }

    /// Reads only `range`, with the source's frames timed at `rate` (the file's own, or the
    /// output's when the frames are sped up), and checks it against the file. The index of the
    /// first frame read.
    pub fn set_range(
        &mut self,
        range: Option<TimeRange>,
        rate: Rational,
    ) -> Result<u64, ModuleError> {
        let (first, end) = frame_span(range, rate);
        if let Some(range) = range {
            let fps = rate.to_f64();
            if end.is_some_and(|end| end <= first) {
                return Err(ModuleError::Other(format!(
                    "the range {} contains no frames at {fps:.3} fps",
                    describe(range)
                )));
            }
            if let Some(total) = self.input.expected_frames().filter(|&t| t <= first) {
                return Err(ModuleError::Other(format!(
                    "the range starts at {} s, after the end of {} ({:.3} s)",
                    range.start,
                    self.path.display(),
                    total as f64 / fps
                )));
            }
        }
        (self.first, self.end) = (first, end);
        Ok(first)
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
                self.input.set_shrink(self.shrink)?;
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
