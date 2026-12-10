//! `utility.standards_converter`: 50 ↔ 59.94 Hz standards conversion of `[DIGITAL-VIDEO]` frames
//! (SPEC §2.6), around [`StandardsConverter`]. Frames go in in order; the output keeps the
//! running time, so it has about 6/5 (or 5/6) as many.
//!
//! The optional audio input (#199), cut at the frame rate or a whole multiple of it (an analog
//! chain's field blocks), goes out re-cut at the same speed into a block per output frame
//! ([`Recut`]) and padded with silence to the last frame. Every method takes each output frame
//! from the source at its own time, so the audio needs no delay. A ranged render's blocks count
//! from the range's first frame at the output rate, where the DAC starts its fields.

use std::sync::Arc;

use mrvs_core::module::{
    Category, Connections, Context, EnumOption, Module, ModuleDescriptor, ModuleError, Outputs,
    ParamSpec, ParamValue, Params, PortSpec, Ports, Preset, Setup, TimeRange, Unit, When, hint,
};
use mrvs_core::signal::{
    AudioClock, ChannelLayout, DigitalAudioFormat, Recut, Signal, SignalFormat, SignalKind,
};

use super::opt;
use super::settings::{advanced, choice, integer};
use crate::digital::Scaling;
use crate::digital::standards::{Method, StandardsConverter, StandardsSpec, Target};

pub const TYPE_ID: &str = "utility.standards_converter";

const TARGETS: &[EnumOption] = &[
    opt("auto", "Auto (the other one)"),
    opt("625_50", "625 lines, 50 Hz (576 lines; 50i, 25p or 50p)"),
    opt(
        "525_59.94",
        "525 lines, 59.94 Hz (480 lines; 59.94i, 29.97p or 59.94p)",
    ),
];

pub(crate) const METHODS: &[EnumOption] = &[
    opt(
        "drop_repeat",
        "Field drop/repeat (the oldest: sharp, but motion judders)",
    ),
    opt(
        "field_blend",
        "Field blend (1980s electronic converters: smooth, double image on motion)",
    ),
    opt(
        "motion_compensated",
        "Motion-compensated (late 1990s: moving objects stay whole)",
    ),
];

const VERTICAL: &[EnumOption] = &[
    opt("line_repeat", "Line repeat (no interpolation, jagged)"),
    opt("2_line", "2-line (linear, soft)"),
    opt("4_line", "4-line (cubic)"),
    opt("6_line", "6-line (Lanczos, sharpest)"),
];

fn params() -> Vec<ParamSpec> {
    const CONVERSION: &str = "Conversion";
    let mut params = vec![choice(
        "target",
        "Target",
        "The standard to convert to. SD changes between 576 and 480 lines (486 counts as 480); \
         other sizes only change their rate.",
        CONVERSION,
        TARGETS,
        "auto",
    )];
    params.extend(method_params(CONVERSION, METHODS));
    params
}

/// `method`, `vertical` and `search_range`, in `group` (shared with
/// `convert.standards_converter`; [`standards_spec`] reads them).
pub(crate) fn method_params(group: &'static str, methods: &'static [EnumOption]) -> Vec<ParamSpec> {
    let d = StandardsSpec::default();
    let mut p = vec![
        choice(
            "method",
            "Method",
            "How each output field is made from the source fields around its time.",
            group,
            methods,
            "field_blend",
        ),
        choice(
            "vertical",
            "Vertical interpolation",
            "How fields are moved onto the other standard's lines: more lines in the \
             interpolator keep more vertical detail.",
            group,
            VERTICAL,
            "4_line",
        ),
        advanced(integer(
            "search_range",
            "Motion search range",
            "How far the motion-compensated converter looks for moving objects, ± samples \
             across per field (half that down). Faster motion falls back to a blend.",
            group,
            (4, 96, Unit::Samples),
            i64::from(d.search_range),
        )),
    ];
    hint(&mut p, &["search_range"], |s| {
        s.only_when(When::Is("method", &["motion_compensated"]))
    });
    hint(&mut p, &["method"], |s| s.key());
    p
}

fn presets() -> Vec<Preset> {
    let e = |s: &str| ParamValue::Enum(s.into());
    let preset = |id, name, description, method: &str, vertical: &str| Preset {
        id,
        name,
        description,
        values: vec![("method", e(method)), ("vertical", e(vertical))],
    };
    vec![
        preset(
            "drop_repeat",
            "Early field drop/repeat converter",
            "The first digital converters: fields dropped or repeated, so motion judders.",
            "drop_repeat",
            "2_line",
        ),
        preset(
            "electronic_1980s",
            "1980s electronic converter",
            "A 1980s broadcast converter: neighbouring fields blended, so motion is smooth but doubled.",
            "field_blend",
            "4_line",
        ),
        preset(
            "motion_compensated_1990s",
            "Late-1990s motion-compensated converter",
            "A late-1990s converter that follows motion: smooth and sharp, with the odd artefact on fast action.",
            "motion_compensated",
            "6_line",
        ),
    ]
}

pub fn descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "Standards Converter",
        category: Category::Utility,
        description: "Converts between 50 Hz (625 lines) and 59.94 Hz (525 lines), field by \
                      field, as period converters did: drop/repeat judders, field blending \
                      leaves a double image on motion, and motion compensation keeps moving \
                      objects whole. The running time is kept, and audio wired in goes out \
                      with the video, re-cut to the new frame rate at the same speed.",
        params: {
            let mut p = params();
            hints(&mut p);
            p
        },
        presets: presets(),
        macros: Vec::new(),
        factory,
    }
}

/// What `params` describe.
pub fn standards_spec(params: &Params) -> StandardsSpec {
    StandardsSpec {
        target: match params.enum_id("target") {
            "625_50" => Target::Hz50,
            "525_59.94" => Target::Hz59_94,
            _ => Target::Auto,
        },
        ..method_spec(params)
    }
}

/// What [`method_params`] describe, with an automatic target.
pub(crate) fn method_spec(params: &Params) -> StandardsSpec {
    StandardsSpec {
        target: Target::Auto,
        method: match params.enum_id("method") {
            "drop_repeat" => Method::DropRepeat,
            "motion_compensated" => Method::MotionCompensated,
            _ => Method::FieldBlend,
        },
        vertical: match params.enum_id("vertical") {
            "line_repeat" => Scaling::Nearest,
            "2_line" => Scaling::Bilinear,
            "6_line" => Scaling::Lanczos,
            _ => Scaling::Bicubic,
        },
        search_range: params.i64("search_range").clamp(1, 1024) as u32,
    }
}

fn factory(params: &Params) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(StandardsModule {
        spec: standards_spec(params),
        converter: None,
        range: None,
        audio_in: false,
        audio_out: false,
        recut: None,
        first_block: 0,
        frames_out: 0,
    }))
}

struct StandardsModule {
    spec: StandardsSpec,
    converter: Option<StandardsConverter>,
    range: Option<TimeRange>,
    audio_in: bool,
    audio_out: bool,
    /// The audio re-cut to the output's frames.
    recut: Option<Recut<DigitalAudioFormat>>,
    /// The first output frame's index, which its audio block takes.
    first_block: u64,
    /// Frames sent so far.
    frames_out: u64,
}

impl StandardsModule {
    fn drain(&mut self, out: &mut Outputs) -> Result<(), ModuleError> {
        let c = self.converter.as_mut().expect("configured");
        while let Some(frame) = c.pop()? {
            out.push(0, Signal::DigitalVideo(frame));
            self.frames_out += 1;
        }
        Ok(())
    }
}

impl Module for StandardsModule {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![
                PortSpec::new("in", SignalKind::DigitalVideo),
                PortSpec::optional("audio", SignalKind::DigitalAudio),
            ],
            outputs: vec![
                PortSpec::new("out", SignalKind::DigitalVideo),
                PortSpec::new("audio", SignalKind::DigitalAudio),
            ],
        }
    }

    fn setup(&mut self, setup: &Setup) {
        self.range = setup.range;
    }

    fn connect(&mut self, connections: &Connections) {
        self.audio_in = connections.input(1);
        self.audio_out = connections.output(1);
    }

    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let (input, audio) = match inputs {
            [SignalFormat::DigitalVideo(input)] if !self.audio_in => (input, None),
            [
                SignalFormat::DigitalVideo(input),
                SignalFormat::DigitalAudio(a),
            ] if self.audio_in => {
                let ratio = a.clock.block_rate.div(input.frame_rate);
                if ratio.den() != 1 || ratio.num() < 1 {
                    return Err(ModuleError::InvalidInput(format!(
                        "the audio's blocks come at {}/s, the frames at {}/s: they must be cut \
                         to the video they go with, a block per frame or per field",
                        a.clock.block_rate, input.frame_rate
                    )));
                }
                (input, Some(*a))
            }
            _ => {
                return Err(ModuleError::InvalidInput(
                    "a [DIGITAL-VIDEO] input, and [DIGITAL-AUDIO] on the audio input if wired"
                        .into(),
                ));
            }
        };
        if self.audio_out && audio.is_none() {
            return Err(ModuleError::InvalidInput(
                "the audio output is wired but the audio input isn't: wire the audio in too".into(),
            ));
        }
        let c = StandardsConverter::new(*input, &self.spec)?;
        let output = c.output();
        self.converter = Some(c);
        let rate = output.frame_rate;
        let format = match audio {
            Some(a) => DigitalAudioFormat {
                clock: AudioClock {
                    block_rate: rate,
                    ..a.clock
                },
                ..a
            },
            None => {
                DigitalAudioFormat::new(AudioClock::new(48_000, ChannelLayout::Stereo, rate), 24)
            }
        };
        self.first_block = self.range.map_or(0, |r| r.first_unit(rate));
        self.recut = audio.map(|_| Recut::new(format, self.first_block));
        Ok(vec![
            SignalFormat::DigitalVideo(output),
            SignalFormat::DigitalAudio(format),
        ])
    }

    fn process(
        &mut self,
        port: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        _: &Context,
    ) -> Result<(), ModuleError> {
        if port == 1 {
            let (Signal::DigitalAudio(block), Some(recut)) = (&*input, &mut self.recut) else {
                return Err(ModuleError::InvalidInput(format!(
                    "a {} unit on the audio input",
                    input.kind()
                )));
            };
            for b in recut.push(block)? {
                out.push(1, Signal::DigitalAudio(b));
            }
            return Ok(());
        }
        let Signal::DigitalVideo(frame) = Arc::unwrap_or_clone(input) else {
            return Err(ModuleError::InvalidInput(
                "expected a [DIGITAL-VIDEO] frame".into(),
            ));
        };
        self.converter.as_mut().expect("configured").push(frame)?;
        self.drain(out)
    }

    fn finish(&mut self, out: &mut Outputs, _: &Context) -> Result<(), ModuleError> {
        self.converter.as_mut().expect("configured").finish();
        self.drain(out)?;
        let end = self.first_block + self.frames_out;
        if let Some(recut) = &mut self.recut {
            for b in recut.finish_to(end)? {
                out.push(1, Signal::DigitalAudio(b));
            }
        }
        Ok(())
    }
}

/// The target is a key mode (the method's hints come with [`method_params`]).
fn hints(p: &mut [ParamSpec]) {
    hint(p, &["target"], |s| s.key());
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::module::Registry;

    #[test]
    fn parameters_map_to_the_spec() {
        let mut r = Registry::new();
        super::super::register(&mut r).unwrap();
        assert_eq!(r.get(TYPE_ID).unwrap().category, Category::Utility);
        let p = r.params_for(TYPE_ID, None, &[]).unwrap();
        assert_eq!(standards_spec(&p), StandardsSpec::default());
        let e = |s: &str| ParamValue::Enum(s.into());
        let p = r
            .params_for(
                TYPE_ID,
                None,
                &[
                    ("target", e("525_59.94")),
                    ("method", e("motion_compensated")),
                    ("vertical", e("line_repeat")),
                    ("search_range", ParamValue::Int(16)),
                ],
            )
            .unwrap();
        assert_eq!(
            standards_spec(&p),
            StandardsSpec {
                target: Target::Hz59_94,
                method: Method::MotionCompensated,
                vertical: Scaling::Nearest,
                search_range: 16,
            }
        );
        for (preset, method, vertical) in [
            ("drop_repeat", Method::DropRepeat, Scaling::Bilinear),
            ("electronic_1980s", Method::FieldBlend, Scaling::Bicubic),
            (
                "motion_compensated_1990s",
                Method::MotionCompensated,
                Scaling::Lanczos,
            ),
        ] {
            let s = standards_spec(&r.params_for(TYPE_ID, Some(preset), &[]).unwrap());
            assert_eq!((s.method, s.vertical), (method, vertical), "{preset}");
        }
    }
}
