//! `convert.standards_converter`: the analog standards converter (SPEC §2.2), `[ANALOG-VIDEO]` →
//! `[ANALOG-VIDEO]` between NTSC, PAL and SECAM, as a broadcaster's or dubbing house's box did.
//!
//! The path follows the input's lines and the target colour system's:
//! - **the same lines** (PAL ↔ SECAM, NTSC-M ↔ PAL-M, PAL ↔ PAL-N): a colour transcode, run by
//!   the A2A (`a2a::A2a`): the decoder, then the encoder. One field in gives one field out, with the
//!   same field index, timing and dropouts;
//! - **another line count** (525/59.94 ↔ 625/50): the ADC's path (`adc::Digitiser`: receiver,
//!   decoder, [`Adc`](crate::adc::Adc)) into a field store of `store_bits`, #18's
//!   [`StandardsConverter`] (drop/repeat, field blend or motion-compensated; for the optical
//!   method field blend, then [`Optical`]: a camera filming a monitor), then the
//!   [`AnalogRenderer`] and the encoder (or [`ComponentLink`])
//!   on the target's lines. The output's field indices count from 0 at the target rate (in a
//!   ranged run from the range's first frame at that rate, as the DAC's do), and its sync is
//!   new: the input's timing errors and dropouts are not carried over.
//!
//! Like A2A, it adds no errors of its own beyond the decode, the store and the re-encode.
//!
//! The optional audio input (#199) goes out with the video: on the same lines untouched, across
//! line counts re-cut at the same speed into a block per output field ([`Recut`]), numbered as
//! the fields are, and padded with silence to the last field. Every method takes each output
//! field from the source at that field's time, so the audio needs no delay.

use std::sync::Arc;

use mrvs_core::CoreError;
use mrvs_core::module::{
    Category, Connections, Context, EnumOption, Macro, Module, ModuleDescriptor, ModuleError,
    Outputs, ParamSpec, ParamValue, Params, PortSpec, Ports, Preset, Setup, TimeRange, Unit, When,
    check_av_formats, hint, levels, row,
};
use mrvs_core::signal::{
    AnalogAudioFormat, AnalogField, AnalogFormat, AudioClock, ChannelLayout, Recut, Signal,
    SignalForm, SignalFormat, SignalKind,
};
use mrvs_core::standards::{ColorSystem, LineStandard};

use super::a2a::{self, A2a, FORMS, SYNCS, Stage};
use super::adc::Digitiser;
use super::component::LEVELS;
use super::opt;
use super::settings::{
    SYSTEMS, advanced, choice, decoder_params, encoder_params, float, receiver_params,
};
use super::standards::{METHODS, method_params, method_spec};
use crate::adc::AdcSpec;
use crate::analog_out::{AnalogRenderer, AnalogSpec, default_multiplier};
use crate::colour::Monochrome;
use crate::component::ComponentLink;
use crate::composite::{Encoder, EncoderSpec};
use crate::digital::optical::{Optical, OpticalSpec};
use crate::digital::standards::{StandardsConverter, StandardsSpec, Target};

pub const TYPE_ID: &str = "convert.standards_converter";

/// The encoder's systems, with `auto` meaning the other line standard.
const TARGET_SYSTEMS: &[EnumOption] = &[
    opt(
        "auto",
        "Auto (the other line standard: PAL from 525 lines, NTSC-M from 625; B/W stays B/W)",
    ),
    SYSTEMS[1],
    SYSTEMS[2],
    SYSTEMS[3],
    SYSTEMS[4],
    SYSTEMS[5],
    SYSTEMS[6],
    SYSTEMS[7],
    SYSTEMS[8],
    SYSTEMS[9],
    SYSTEMS[10],
    SYSTEMS[11],
];

const STORE_BITS: &[EnumOption] = &[
    opt("10", "10-bit (1990s digital converters)"),
    opt("8", "8-bit (1970s and 1980s field stores)"),
];

/// The digital converter's methods, and the optical one.
const ANALOG_METHODS: &[EnumOption] = &[
    opt(
        "optical",
        "Optical (1960s: a camera pointed at a monitor; soft, flickering, lagging)",
    ),
    METHODS[0],
    METHODS[1],
    METHODS[2],
];

const CONVERSION: &str = "Conversion";
const OPTICAL: &str = "Optical";

/// The optical method's settings (they do nothing for the others).
fn optical_params() -> Vec<ParamSpec> {
    let d = OpticalSpec::default();
    let mut p = vec![
        float(
            "phosphor_ms",
            "Monitor phosphor decay",
            "Optical method: the monitor phosphor's decay time constant. The camera stores the \
             light of each line over its own field, so how much it gets depends on when the \
             monitor last refreshed that line; that drifts at the difference of the rates (about \
             10 Hz) and rolls a dark band through the picture. A longer decay evens it out.",
            OPTICAL,
            (1.0, 40.0, Unit::Milliseconds),
            d.phosphor_ms,
        ),
        float(
            "flicker",
            "Flicker",
            "Optical method: how much of that beat shows (100%: as the phosphor gives it).",
            OPTICAL,
            (0.0, 100.0, Unit::Percent),
            d.flicker * 100.0,
        ),
        float(
            "lag",
            "Tube lag",
            "Optical method: how much of the last field the camera tube keeps, so moving \
             things smear.",
            OPTICAL,
            (0.0, 90.0, Unit::Percent),
            d.lag * 100.0,
        ),
        float(
            "optical_bandwidth",
            "Optical bandwidth",
            "Optical method: the softness of the monitor's spot and the lens, as a −3 dB \
             bandwidth across the picture (the same spot size down).",
            OPTICAL,
            (1.0, 5.5, Unit::MHz),
            d.bandwidth_mhz,
        ),
        float(
            "geometry",
            "Geometry",
            "Optical method: barrel distortion of the monitor and the lens, how far the corners \
             move in (negative: pincushion). The camera is framed on the monitor's \
             width, so the corners go dark.",
            OPTICAL,
            (-10.0, 10.0, Unit::Percent),
            d.geometry * 100.0,
        ),
    ];
    hint(
        &mut p,
        &[
            "phosphor_ms",
            "flicker",
            "lag",
            "optical_bandwidth",
            "geometry",
        ],
        |s| s.only_when(When::Is("method", &["optical"])),
    );
    const CAMERA: &str = "A camera filming a monitor on the other standard: early converters \
                          worked this way before field stores.";
    hint(&mut p, &["phosphor_ms", "flicker"], |s| {
        s.looks_like("A dark band rolling slowly through the picture, about ten times a second.")
            .cause(CAMERA)
    });
    hint(&mut p, &["lag"], |s| {
        s.looks_like("Moving things leave a smear behind them.")
            .cause(CAMERA)
            .guide(&[
                (10.0, "a short smear"),
                (30.0, "moving things trailing"),
                (85.0, "heavy trails behind all motion"),
            ])
    });
    hint(&mut p, &["optical_bandwidth"], |s| {
        s.looks_like("The whole picture soft, as through a lens slightly out of focus.")
            .cause(CAMERA)
            .guide(&[
                (1.0, "blurred"),
                (2.5, "soft"),
                (4.0, "sharp for the method"),
            ])
    });
    hint(&mut p, &["geometry"], |s| {
        s.looks_like("Straight lines bowed: barrel distortion, worst at the edges.")
            .cause(CAMERA)
            .guide(&[
                (0.0, "straight"),
                (3.0, "the edges slightly bowed"),
                (10.0, "the picture strongly bowed"),
            ])
    });
    p
}

fn params() -> Vec<ParamSpec> {
    const COMPONENT: &str = "Component output";
    let mut params = vec![choice(
        "form",
        "Output",
        "The signal form to send out. A component output takes the target system's lines.",
        "Output",
        FORMS,
        "composite",
    )];
    let mut encoder = encoder_params(CONVERSION, "Encoder");
    encoder[0] = choice(
        "system",
        "Target system",
        "The colour system to convert to. On the input's own lines it decodes and encodes \
         again (a transcoder: PAL ↔ SECAM, NTSC-M ↔ PAL-M, PAL ↔ PAL-N); on the other lines \
         (525/59.94 ↔ 625/50) it converts the standard with the method below.",
        CONVERSION,
        TARGET_SYSTEMS,
        "auto",
    );
    params.extend(encoder);
    params.extend(method_params(CONVERSION, ANALOG_METHODS));
    params.push(advanced(choice(
        "store_bits",
        "Field store",
        "Standards conversion: the quantisation of the converter's digital field store.",
        CONVERSION,
        STORE_BITS,
        "10",
    )));
    params.extend(optical_params());
    params.extend(decoder_params("Decoder"));
    params.extend(receiver_params("Receiver"));
    params.push(choice(
        "levels",
        "Levels",
        "YPbPr output: the component levels (Betacam and MII on 525 lines only).",
        COMPONENT,
        LEVELS,
        "as_input",
    ));
    params.push(choice(
        "sync",
        "Sync",
        "YPbPr or RGB output: how sync is carried.",
        COMPONENT,
        SYNCS,
        "as_input",
    ));
    super::settings::encoded_only(&mut params);
    super::settings::component_output_hints(&mut params);
    hint(&mut params, &["system", "form", "method"], |s| s.key());
    params
}

/// Simple mode's scale for the optical method (#142): a camera filming a monitor, from a
/// well-kept one to a worn one. Level 2 is the default.
fn optical_macro() -> Macro {
    Macro {
        id: "optical",
        name: "Optical converter",
        description: "With the optical method, the camera and monitor's condition: the rolling \
                      flicker band, the tube's smear, the spot's softness and the bowed \
                      geometry.",
        levels: levels([
            (
                "Well kept",
                "A faint rolling band, little smear, sharp for the method.",
            ),
            ("Good", "A light rolling band, a short smear behind motion."),
            (
                "Typical",
                "A rolling dark band, soft, moving things trailing.",
            ),
            (
                "Tired",
                "A clear band, softer, longer trails; the edges bowed.",
            ),
            ("Worn", "A strong band, soft, trails behind all motion."),
            ("Poor", "A deep band, blurry, smeared motion, bowed edges."),
            (
                "Bad",
                "A deep band, very soft, heavy trails, the picture bowed.",
            ),
            (
                "Ruined",
                "A dark band rolling through a blurred, smeared, bowed picture.",
            ),
        ]),
        params: OPTICAL_MACRO,
        values: |p, level| {
            const ROWS: [[f64; 5]; 8] = [
                [20.0, 20.0, 10.0, 4.0, 0.0],
                [15.0, 50.0, 20.0, 3.2, 1.5],
                [10.0, 100.0, 30.0, 2.5, 3.0],
                [8.0, 100.0, 40.0, 2.2, 4.0],
                [6.0, 100.0, 50.0, 2.0, 5.0],
                [5.0, 100.0, 60.0, 1.7, 6.0],
                [4.0, 100.0, 70.0, 1.4, 8.0],
                [3.0, 100.0, 85.0, 1.0, 10.0],
            ];
            row(p, OPTICAL_MACRO, &ROWS[level])
        },
    }
}

const OPTICAL_MACRO: &[&str] = &[
    "phosphor_ms",
    "flicker",
    "lag",
    "optical_bandwidth",
    "geometry",
];

fn presets() -> Vec<Preset> {
    let e = |s: &str| ParamValue::Enum(s.into());
    let preset = |id, name, description, method: &str, vertical: &str, bits: &str| Preset {
        id,
        name,
        description,
        values: vec![
            ("method", e(method)),
            ("vertical", e(vertical)),
            ("store_bits", e(bits)),
        ],
    };
    vec![
        preset(
            "optical_1960s",
            "1960s optical converter (a camera filming a monitor)",
            "A camera on one standard filming a monitor on the other, as early transatlantic links did: soft, with a smeared phosphor trail.",
            "optical",
            "2_line",
            "10",
        ),
        preset(
            "drop_repeat",
            "Early field drop/repeat converter",
            "The first digital converters: fields dropped or repeated, so motion judders.",
            "drop_repeat",
            "2_line",
            "8",
        ),
        preset(
            "field_store_1970s",
            "1970s electronic field-store converter",
            "A 1970s field-store converter: neighbouring fields blended, so motion is smooth but doubled.",
            "field_blend",
            "2_line",
            "8",
        ),
        preset(
            "motion_compensated_1990s",
            "Late-1990s motion-compensated converter",
            "A late-1990s converter that follows motion: smooth and sharp, with the odd artefact on fast action.",
            "motion_compensated",
            "6_line",
            "10",
        ),
    ]
}

pub fn descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "Analog Standards Converter",
        category: Category::Converter,
        description: "Converts an analog signal between NTSC, PAL and SECAM. On the same lines \
                      it transcodes the colour (decode, then encode again) and keeps every \
                      field; between 525/59.94 and 625/50 it decodes, converts the fields in a \
                      digital field store (drop/repeat, field blend or motion-compensated, or \
                      optically: a camera filming a monitor) and encodes on the other standard, \
                      with new sync. Composite, S-Video or \
                      component out; RF is received first. Audio wired in goes out with the \
                      video, re-cut to the new field rate at the same speed.",
        params: params(),
        presets: presets(),
        macros: vec![optical_macro(), super::settings::tuner_macro()],
        factory,
    }
}

/// What the converter does, from its params.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Settings {
    /// Output form, encoder (its `system` is the target, `None` for auto), decoder, receiver and
    /// component settings, as A2A's.
    a2a: a2a::Settings,
    /// The method and interpolation; the target follows the system.
    standards: StandardsSpec,
    /// The field store's quantisation.
    bits: u8,
    /// The optical method (field blend, then the camera and the monitor).
    optical: Option<OpticalSpec>,
}

fn settings(params: &Params) -> Result<Settings, ModuleError> {
    Ok(Settings {
        a2a: a2a::settings(params)?,
        standards: method_spec(params),
        bits: if params.enum_id("store_bits") == "8" {
            8
        } else {
            10
        },
        optical: (params.enum_id("method") == "optical").then(|| OpticalSpec {
            phosphor_ms: params.f64("phosphor_ms"),
            flicker: params.f64("flicker") / 100.0,
            lag: params.f64("lag") / 100.0,
            bandwidth_mhz: params.f64("optical_bandwidth"),
            geometry: params.f64("geometry") / 100.0,
        }),
    })
}

fn factory(params: &Params) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(ConverterModule {
        settings: settings(params)?,
        path: None,
        audio_in: false,
        audio_out: false,
        recut: None,
        range: None,
    }))
}

/// The system `input` converts to: `set`, or for auto the usual one on the other lines (B/W
/// stays B/W).
pub fn target_system(set: Option<ColorSystem>, input: &AnalogFormat) -> ColorSystem {
    if let Some(system) = set {
        return system;
    }
    match input.color_system {
        Some(ColorSystem::Mono525) => ColorSystem::Mono625,
        Some(ColorSystem::Mono625) => ColorSystem::Mono525,
        _ => match input.line_standard {
            LineStandard::Sd625 | LineStandard::P288 { .. } => ColorSystem::NtscM,
            _ => ColorSystem::Pal,
        },
    }
}

/// The digital path between line standards.
struct Conversion {
    digitiser: Digitiser,
    converter: StandardsConverter,
    /// The optical method's camera and monitor.
    optical: Option<Optical>,
    renderer: AnalogRenderer,
    stage: Stage,
    /// The index of the first field out.
    first_field: u64,
    /// Fields sent so far.
    fields_out: u64,
}

impl Conversion {
    fn new(
        input: AnalogFormat,
        target: ColorSystem,
        s: &Settings,
        range: Option<TimeRange>,
    ) -> Result<Self, CoreError> {
        let standard = target.line_standard();
        let source = input.line_standard;
        if !matches!(source, LineStandard::Sd525 | LineStandard::Sd625) {
            return Err(CoreError::Incompatible(format!(
                "the standards converter changes between 525/59.94 and 625/50 interlaced; the \
                 input has {} lines{}",
                source.total_lines(),
                if source.is_hd() {
                    " (HD)"
                } else {
                    ", progressive"
                }
            )));
        }
        let a = &s.a2a;
        let adc = AdcSpec {
            bits: s.bits,
            ..AdcSpec::default()
        };
        let digitiser = Digitiser::new(input, &adc, &a.decoder, &a.receiver)?;
        let spec = StandardsSpec {
            target: match standard {
                LineStandard::Sd625 => Target::Hz50,
                _ => Target::Hz59_94,
            },
            ..s.standards
        };
        let converter = StandardsConverter::new(digitiser.format(), &spec)?;
        let optical = match &s.optical {
            Some(o) => Some(Optical::new(converter.output(), source.field_rate(), o)?),
            None => None,
        };
        // Rendered as YPbPr with sync on Y, as the DAC does for its encoder.
        let format =
            AnalogFormat::component(standard, SignalForm::YPbPr, default_multiplier(standard));
        let mut render = AnalogSpec::new(format);
        if target.is_monochrome() {
            render.monochrome = Some(Monochrome::Luma);
        }
        let mut renderer = AnalogRenderer::new(converter.output(), &render)?;
        if let Some(range) = range {
            // The source's first frame inside the range, at the output's rate.
            let rate = converter.output().frame_rate;
            renderer.start_at(range.first_unit(rate) as f64 / rate.to_f64());
        }
        let first_field = renderer.first_field();
        let rendered = renderer.format();
        let stage = if a.form.is_encoded() {
            let spec = EncoderSpec {
                system: Some(target),
                ..a.encoder
            };
            Stage::Encode(Encoder::new(rendered, &spec)?)
        } else {
            Stage::Component(ComponentLink::new(rendered, &a.component)?)
        };
        Ok(Conversion {
            digitiser,
            converter,
            optical,
            renderer,
            stage,
            first_field,
            fields_out: 0,
        })
    }

    fn push(
        &mut self,
        field: &AnalogField,
        out: &mut Outputs,
        ctx: &Context,
    ) -> Result<(), ModuleError> {
        for frame in self.digitiser.push(field, &ctx.seeder)? {
            self.converter.push(frame)?;
        }
        self.drain(out, ctx)
    }

    fn finish(&mut self, out: &mut Outputs, ctx: &Context) -> Result<(), ModuleError> {
        for frame in self.digitiser.finish(&ctx.seeder)? {
            self.converter.push(frame)?;
        }
        self.converter.finish();
        self.drain(out, ctx)?;
        self.renderer.finish()?;
        self.drain(out, ctx)
    }

    /// Renders every converted frame and sends every field.
    fn drain(&mut self, out: &mut Outputs, ctx: &Context) -> Result<(), ModuleError> {
        while let Some(frame) = self.converter.pop()? {
            let frame = match &mut self.optical {
                Some(o) => o.process(frame),
                None => frame,
            };
            self.renderer.push(frame)?;
        }
        while let Some(field) = self.renderer.pop() {
            let field = if self.stage.passes_through() {
                field
            } else {
                self.stage.process(&field, ctx)?
            };
            out.push(0, Signal::AnalogVideo(field));
            self.fields_out += 1;
        }
        Ok(())
    }
}

enum Path {
    /// The same lines: the A2A transcodes.
    Transcode(Box<A2a>),
    Convert(Box<Conversion>),
}

struct ConverterModule {
    settings: Settings,
    path: Option<Path>,
    audio_in: bool,
    audio_out: bool,
    /// Across line counts, the audio re-cut to the output's fields.
    recut: Option<Recut<AnalogAudioFormat>>,
    /// A ranged run's range (`mrvs render --range`, a preview from a later frame).
    range: Option<TimeRange>,
}

impl ConverterModule {
    fn audio(&mut self, input: Arc<Signal>, out: &mut Outputs) -> Result<(), ModuleError> {
        let Signal::AnalogAudio(block) = &*input else {
            return Err(ModuleError::InvalidInput(format!(
                "a {} unit on the audio input",
                input.kind()
            )));
        };
        match &mut self.recut {
            // The same lines: field for field, as the video.
            None => out.push_shared(1, input),
            Some(recut) => {
                for b in recut.push(block)? {
                    out.push(1, Signal::AnalogAudio(b));
                }
            }
        }
        Ok(())
    }
}

impl Module for ConverterModule {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![
                PortSpec::new("in", SignalKind::AnalogVideo),
                PortSpec::optional("audio", SignalKind::AnalogAudio),
            ],
            outputs: vec![
                PortSpec::new("out", SignalKind::AnalogVideo),
                PortSpec::new("audio", SignalKind::AnalogAudio),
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
            [SignalFormat::AnalogVideo(input)] if !self.audio_in => (input, None),
            [
                video @ SignalFormat::AnalogVideo(input),
                audio @ SignalFormat::AnalogAudio(a),
            ] if self.audio_in => {
                check_av_formats(video, audio)?;
                (input, Some(*a))
            }
            _ => {
                return Err(ModuleError::InvalidInput(
                    "an [ANALOG-VIDEO] input, and [ANALOG-AUDIO] on the audio input if wired"
                        .into(),
                ));
            }
        };
        if self.audio_out && audio.is_none() {
            return Err(ModuleError::InvalidInput(
                "the audio output is wired but the audio input isn't: wire the audio in too".into(),
            ));
        }
        let mut outputs = self.configure_video(&inputs[..1], *input)?;
        let rate = outputs[0].unit_rate();
        let clock = AudioClock {
            block_rate: rate,
            ..audio.map_or(AudioClock::new(48_000, ChannelLayout::Mono, rate), |a| {
                a.clock
            })
        };
        let format = AnalogAudioFormat::new(clock).with_alignment(audio.and_then(|a| a.alignment));
        self.recut = match (&self.path, audio) {
            (Some(Path::Convert(c)), Some(_)) => Some(Recut::new(format, c.first_field)),
            _ => None,
        };
        outputs.push(SignalFormat::AnalogAudio(format));
        Ok(outputs)
    }

    fn process(
        &mut self,
        port: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        ctx: &Context,
    ) -> Result<(), ModuleError> {
        if port == 1 {
            return self.audio(input, out);
        }
        self.process_video(input, out, ctx)
    }

    fn finish(&mut self, out: &mut Outputs, ctx: &Context) -> Result<(), ModuleError> {
        match self.path.as_mut().expect("configured") {
            Path::Transcode(a2a) => a2a.finish(out, ctx),
            Path::Convert(c) => {
                c.finish(out, ctx)?;
                if let Some(recut) = &mut self.recut {
                    for b in recut.finish_to(c.first_field + c.fields_out)? {
                        out.push(1, Signal::AnalogAudio(b));
                    }
                }
                Ok(())
            }
        }
    }
}

impl ConverterModule {
    /// The video's path and output format.
    fn configure_video(
        &mut self,
        inputs: &[SignalFormat],
        input: AnalogFormat,
    ) -> Result<Vec<SignalFormat>, ModuleError> {
        let s = &self.settings;
        let target = target_system(s.a2a.encoder.system, &input);
        if target.supports(input.line_standard) {
            let mut a2a = A2a::new(a2a::Settings {
                encoder: EncoderSpec {
                    system: Some(target),
                    ..s.a2a.encoder
                },
                ..s.a2a
            });
            // The transcoder's video only: it has no RF input, so no sound.
            let out = a2a.configure(inputs)?;
            self.path = Some(Path::Transcode(Box::new(a2a)));
            return Ok(out.into_iter().take(1).collect());
        }
        let c = Conversion::new(input, target, s, self.range)?;
        let out = c.stage.format();
        self.path = Some(Path::Convert(Box::new(c)));
        Ok(vec![SignalFormat::AnalogVideo(out)])
    }

    fn process_video(
        &mut self,
        input: Arc<Signal>,
        out: &mut Outputs,
        ctx: &Context,
    ) -> Result<(), ModuleError> {
        match self.path.as_mut().expect("configured") {
            Path::Transcode(a2a) => a2a.process(0, input, out, ctx),
            Path::Convert(c) => {
                let Signal::AnalogVideo(field) = &*input else {
                    return Err(ModuleError::InvalidInput(
                        "expected an [ANALOG-VIDEO] field".into(),
                    ));
                };
                c.push(field, out, ctx)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use mrvs_core::module::Registry;

    use super::*;
    use crate::digital::Scaling;
    use crate::digital::standards::Method;

    fn registry() -> Registry {
        let mut r = Registry::new();
        super::super::register(&mut r).unwrap();
        r
    }

    #[test]
    fn defaults_and_presets() {
        let r = registry();
        assert_eq!(r.get(TYPE_ID).unwrap().category, Category::Converter);
        let p = r.params_for(TYPE_ID, None, &[]).unwrap();
        let s = settings(&p).unwrap();
        assert_eq!(s.a2a.form, SignalForm::Composite);
        assert_eq!(s.a2a.encoder.system, None);
        assert_eq!(s.standards, StandardsSpec::default());
        assert_eq!(s.bits, 10);
        let preset = |id| settings(&r.params_for(TYPE_ID, Some(id), &[]).unwrap()).unwrap();
        let s = preset("field_store_1970s");
        assert_eq!(
            (s.standards.method, s.standards.vertical, s.bits),
            (Method::FieldBlend, Scaling::Bilinear, 8)
        );
        let s = preset("motion_compensated_1990s");
        assert_eq!(
            (s.standards.method, s.standards.vertical, s.bits),
            (Method::MotionCompensated, Scaling::Lanczos, 10)
        );
        let s = preset("drop_repeat");
        assert_eq!(s.standards.method, Method::DropRepeat);
        assert_eq!(s.optical, None);
        let s = preset("optical_1960s");
        assert_eq!(
            (s.standards.method, s.standards.vertical, s.bits),
            (Method::FieldBlend, Scaling::Bilinear, 10)
        );
        assert_eq!(s.optical, Some(OpticalSpec::default()));
    }

    #[test]
    fn auto_targets_the_other_lines() {
        let composite = |s| AnalogFormat::composite(s, 4);
        for (from, to) in [
            (ColorSystem::Pal, ColorSystem::NtscM),
            (ColorSystem::Secam, ColorSystem::NtscM),
            (ColorSystem::PalN, ColorSystem::NtscM),
            (ColorSystem::NtscM, ColorSystem::Pal),
            (ColorSystem::PalM, ColorSystem::Pal),
            (ColorSystem::Mono525, ColorSystem::Mono625),
            (ColorSystem::Mono625, ColorSystem::Mono525),
        ] {
            assert_eq!(target_system(None, &composite(from)), to, "{from:?}");
        }
        let ypbpr = AnalogFormat::component(LineStandard::Sd525, SignalForm::YPbPr, 4);
        assert_eq!(target_system(None, &ypbpr), ColorSystem::Pal);
        let set = Some(ColorSystem::Secam);
        assert_eq!(
            target_system(set, &composite(ColorSystem::Pal)),
            ColorSystem::Secam
        );
    }
}
