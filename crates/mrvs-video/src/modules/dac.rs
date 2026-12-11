//! `convert.dac`: the DAC (SPEC §2.2), `[DIGITAL-VIDEO]` frames → `[ANALOG-VIDEO]` fields in any form.
//!
//! The picture is rendered as the Analog Video Source renders a file
//! ([`AnalogRenderer`], with the same options: [`super::analog`]); composite and S-Video are then
//! encoded with the encoder's settings, without errors. For RF, `signal.rf` modulates the output.
//!
//! The optional audio input (#201), cut at the frame rate or a whole multiple of it, goes out in
//! volts as the Audio DAC puts it out, with the "Audio" alignment, re-cut at the same speed into
//! a block per output field ([`Recut`]) as the analog modules downstream pair them, numbered as
//! the fields are (a ranged render's from the range's first field), and padded with silence to
//! the last field.

use std::sync::Arc;

use mrvs_core::module::{
    Category, Connections, Context, EnumOption, Module, ModuleDescriptor, ModuleError, Outputs,
    ParamSpec, Params, PortSpec, Ports, Quality, Setup, TimeRange, hint,
};
use mrvs_core::signal::audio::Alignment;
use mrvs_core::signal::{
    AnalogAudioFormat, AnalogFormat, AudioClock, ChannelLayout, FrameFormat, Recut, Scan, Signal,
    SignalForm, SignalFormat, SignalKind,
};
use mrvs_core::standards::{HdRate, HdScan, LineStandard};

use super::analog::{self, RASTERS};
use super::audio_convert::{alignment_of, alignment_param_as, to_volts};
use super::opt;
use super::settings::{self, encoder_params, encoding};
use crate::analog_out::AnalogRenderer;
use crate::composite::{Encoder, EncoderSpec};

pub const TYPE_ID: &str = "convert.dac";

const FORMS: &[EnumOption] = &[
    opt("ypbpr", "Component YPbPr"),
    opt("rgb", "RGB"),
    opt("composite", "Composite (CVBS)"),
    opt("svideo", "S-Video (Y/C)"),
];

/// "auto" and the Analog Video Source's rasters.
const DAC_RASTERS: &[EnumOption] = &[
    opt("auto", "Auto (from the input)"),
    RASTERS[0],
    RASTERS[1],
    RASTERS[2],
    RASTERS[3],
    RASTERS[4],
    RASTERS[5],
    RASTERS[6],
    RASTERS[7],
    RASTERS[8],
    RASTERS[9],
    RASTERS[10],
    RASTERS[11],
    RASTERS[12],
];

const VARIANT: analog::Variant = analog::Variant {
    rasters: DAC_RASTERS,
    default_raster: "auto",
    raster_description: "The line standard of the output. Auto follows the input: SD at 25 or \
                         50 Hz is 576i, at 29.97 or 59.94 Hz 480i; 720 and 1080 rows are HD at \
                         the input's rate and scan.",
    forms: FORMS,
    form_description: "Component YPbPr or RGB, or encoded as composite or S-Video (with the \
                       encoder settings). For RF, send the output through signal.rf.",
};

fn params() -> Vec<ParamSpec> {
    let mut params = analog::params(&VARIANT);
    let mut encoder = encoder_params("Encoder", "Encoder");
    encoder[0].description = "Composite or S-Video output: the colour encoding. Auto uses \
        NTSC-M on 525 lines and PAL on 625.";
    params.extend(encoder);
    settings::encoded_only(&mut params);
    hint(&mut params, &["system"], |s| s.only_when(settings::ENCODED));
    params.push(alignment_param_as(
        "audio_alignment",
        "Audio",
        Alignment::EbuR68,
    ));
    params
}

pub fn descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "DAC",
        category: Category::Converter,
        description: "Digital to analog: renders [DIGITAL-VIDEO] frames as a complete [ANALOG-VIDEO] signal \
                      with blanking and sync, with the Analog Video Source's options (pure \
                      analog bandwidth or a DAC's pixels at a dot clock), as YPbPr, RGB, \
                      composite or S-Video. Audio wired in with the video goes out as an Audio \
                      DAC would put it out, at the Audio alignment, a block per field.",
        params: params(),
        presets: Vec::new(),
        macros: analog::macros(),
        factory,
    }
}

fn form_of(params: &Params) -> SignalForm {
    match params.enum_id("form") {
        "rgb" => SignalForm::Rgb,
        "composite" => SignalForm::Composite,
        "svideo" => SignalForm::SVideo,
        _ => SignalForm::YPbPr,
    }
}

fn factory(params: &Params) -> Result<Box<dyn Module>, ModuleError> {
    let form = form_of(params);
    let encoder = encoding(params, form)?;
    // Settings errors show at once when the raster is fixed.
    if let Some(standard) = analog::standard(params) {
        analog::spec(params, standard, Quality::Full)?;
    }
    Ok(Box::new(DacModule {
        params: params.clone(),
        quality: Quality::Full,
        range: None,
        form,
        encoder,
        renderer: None,
        encode: None,
        alignment: alignment_of(params, "audio_alignment"),
        audio_in: false,
        audio_out: false,
        audio_format: None,
        recut: None,
        first_field: 0,
        fields_out: 0,
    }))
}

/// Whether `a` is within a thousandth of `b`.
fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-3
}

/// The line standard an `auto` raster picks for `input`.
pub fn auto_standard(input: &FrameFormat) -> Result<LineStandard, ModuleError> {
    let rate = input.frame_rate.to_f64();
    let interlaced = matches!(input.scan, Scan::Interlaced(_));
    let hd_rate = |r: f64| {
        [
            (23.976, HdRate::R23_976),
            (25.0, HdRate::R25),
            (29.97, HdRate::R29_97),
            (50.0, HdRate::R50),
            (59.94, HdRate::R59_94),
        ]
        .iter()
        .find(|(hz, _)| near(*hz, r))
        .map(|(_, rate)| *rate)
    };
    let standard = match input.height {
        720 => match hd_rate(rate) {
            Some(HdRate::R50) => Some(LineStandard::Hd720 { rate: HdRate::R50 }),
            Some(HdRate::R59_94) => Some(LineStandard::Hd720 {
                rate: HdRate::R59_94,
            }),
            _ => None,
        },
        1080 => hd_rate(rate).and_then(|rate| {
            let scan = if interlaced {
                HdScan::Interlaced
            } else {
                HdScan::Progressive
            };
            let ok = !interlaced || matches!(rate, HdRate::R25 | HdRate::R29_97);
            ok.then_some(LineStandard::Hd1080 { rate, scan })
        }),
        h if h <= 576 => {
            if near(rate, 25.0) || near(rate, 50.0) {
                Some(LineStandard::Sd625)
            } else if [23.976, 24.0, 29.97, 30.0, 59.94, 60.0]
                .iter()
                .any(|&hz| near(rate, hz))
            {
                Some(LineStandard::Sd525)
            } else {
                None
            }
        }
        _ => None,
    };
    standard.ok_or_else(|| {
        ModuleError::Other(format!(
            "no raster fits a {}×{} input at {rate:.3} Hz on its own; choose `raster`",
            input.width, input.height
        ))
    })
}

struct DacModule {
    params: Params,
    quality: Quality,
    range: Option<TimeRange>,
    form: SignalForm,
    encoder: EncoderSpec,
    renderer: Option<AnalogRenderer>,
    encode: Option<Encoder>,
    alignment: Alignment,
    audio_in: bool,
    audio_out: bool,
    /// The audio's volts before the re-cut (the input's clock), when the audio input is wired.
    audio_format: Option<AnalogAudioFormat>,
    /// The audio re-cut to the output's fields.
    recut: Option<Recut<AnalogAudioFormat>>,
    /// The first output field's index, which its audio block takes.
    first_field: u64,
    /// Fields sent so far.
    fields_out: u64,
}

impl DacModule {
    fn audio(&mut self, input: Arc<Signal>, out: &mut Outputs) -> Result<(), ModuleError> {
        let (Signal::DigitalAudio(block), Some(format), Some(recut)) =
            (&*input, self.audio_format, &mut self.recut)
        else {
            return Err(ModuleError::InvalidInput(format!(
                "a {} unit on the audio input",
                input.kind()
            )));
        };
        for b in recut.push(&to_volts(block, format, self.alignment)?)? {
            out.push(1, Signal::AnalogAudio(b));
        }
        Ok(())
    }

    /// Sends every field the renderer has ready.
    fn drain(&mut self, out: &mut Outputs, ctx: &Context) -> Result<(), ModuleError> {
        let renderer = self.renderer.as_mut().expect("configured");
        while let Some(field) = renderer.pop() {
            let field = match &self.encode {
                Some(e) => e.process(&field, &ctx.seeder)?,
                None => field,
            };
            out.push(0, Signal::AnalogVideo(field));
            self.fields_out += 1;
        }
        Ok(())
    }
}

impl Module for DacModule {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![
                PortSpec::new("in", SignalKind::DigitalVideo),
                PortSpec::optional("audio", SignalKind::DigitalAudio),
            ],
            outputs: vec![
                PortSpec::new("out", SignalKind::AnalogVideo),
                PortSpec::new("audio", SignalKind::AnalogAudio),
            ],
        }
    }

    fn setup(&mut self, setup: &Setup) {
        self.quality = setup.quality;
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
        let standard = match analog::standard(&self.params) {
            Some(s) => s,
            None => auto_standard(input)?,
        };
        let mut spec = analog::spec(&self.params, standard, self.quality)?;
        if self.form.is_encoded() {
            // The encoder takes YPbPr with sync on Y.
            spec.format.sync = AnalogFormat::component(standard, SignalForm::YPbPr, 1).sync;
        }
        let mut renderer = AnalogRenderer::new(*input, &spec)?;
        if let Some(range) = self.range {
            // The first frame in is the source's first inside the range (assuming the rate
            // hasn't changed on the way).
            let first = range.first_unit(input.frame_rate);
            renderer.start_at(first as f64 / input.frame_rate.to_f64());
        }
        let mut format = renderer.format();
        if self.form.is_encoded() {
            let e = Encoder::new(format, &self.encoder)?;
            format = e.format();
            self.encode = Some(e);
        }
        self.first_field = renderer.first_field();
        self.fields_out = 0;
        self.renderer = Some(renderer);
        let clock = AudioClock {
            block_rate: format.line_standard.field_rate(),
            ..audio.map_or(
                AudioClock::new(48_000, ChannelLayout::Mono, input.frame_rate),
                |a| a.clock,
            )
        };
        let audio_format = AnalogAudioFormat::new(clock).with_alignment(Some(self.alignment));
        self.audio_format =
            audio.map(|a| AnalogAudioFormat::new(a.clock).with_alignment(Some(self.alignment)));
        self.recut = audio.map(|_| Recut::new(audio_format, self.first_field));
        Ok(vec![
            SignalFormat::AnalogVideo(format),
            SignalFormat::AnalogAudio(audio_format),
        ])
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
        let Signal::DigitalVideo(frame) = Arc::unwrap_or_clone(input) else {
            return Err(ModuleError::InvalidInput(
                "expected a [DIGITAL-VIDEO] frame".into(),
            ));
        };
        self.renderer.as_mut().expect("configured").push(frame)?;
        self.drain(out, ctx)
    }

    fn finish(&mut self, out: &mut Outputs, ctx: &Context) -> Result<(), ModuleError> {
        self.renderer.as_mut().expect("configured").finish()?;
        self.drain(out, ctx)?;
        let end = self.first_field + self.fields_out;
        if let Some(recut) = &mut self.recut {
            for b in recut.finish_to(end)? {
                out.push(1, Signal::AnalogAudio(b));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use mrvs_core::Rational;
    use mrvs_core::module::{ParamValue, Registry};
    use mrvs_core::signal::FieldOrder;

    use super::*;
    use crate::generate::DigitalRaster;

    fn registry() -> Registry {
        let mut r = Registry::new();
        super::super::register(&mut r).unwrap();
        r
    }

    #[test]
    fn auto_rasters() {
        let fmt = |id| DigitalRaster::find(id).unwrap().format(false, 10);
        for (id, want) in [
            ("480i", LineStandard::Sd525),
            ("480p", LineStandard::Sd525),
            ("576i", LineStandard::Sd625),
            ("720p50", LineStandard::Hd720 { rate: HdRate::R50 }),
            (
                "1080i59.94",
                LineStandard::Hd1080 {
                    rate: HdRate::R29_97,
                    scan: HdScan::Interlaced,
                },
            ),
            (
                "1080p23.976",
                LineStandard::Hd1080 {
                    rate: HdRate::R23_976,
                    scan: HdScan::Progressive,
                },
            ),
        ] {
            assert_eq!(auto_standard(&fmt(id)).unwrap(), want, "{id}");
        }
        let odd = FrameFormat {
            width: 800,
            height: 600,
            ..fmt("576i")
        };
        assert!(
            auto_standard(&odd)
                .unwrap_err()
                .to_string()
                .contains("raster")
        );
        let odd_rate = FrameFormat {
            frame_rate: Rational::new(15, 1),
            scan: Scan::Interlaced(FieldOrder::Tff),
            ..fmt("576i")
        };
        assert!(auto_standard(&odd_rate).is_err());
    }

    #[test]
    fn shares_the_analog_source_settings() {
        let r = registry();
        let d = r.get(TYPE_ID).unwrap();
        assert_eq!(d.category, Category::Converter);
        let p = r
            .params_for(
                TYPE_ID,
                None,
                &[
                    ("raster", ParamValue::Enum("576i".into())),
                    ("mode", ParamValue::Enum("dac".into())),
                ],
            )
            .unwrap();
        let spec = analog::spec(&p, analog::standard(&p).unwrap(), Quality::Full).unwrap();
        let crate::analog_out::Horizontal::Dac(dac) = spec.horizontal else {
            panic!("a DAC spec");
        };
        assert_eq!(dac.width, 320);
        // A bad setting is refused when the module is made.
        let bad = r
            .params_for(
                TYPE_ID,
                None,
                &[
                    ("raster", ParamValue::Enum("576i".into())),
                    ("sync", ParamValue::Enum("sync_on_green".into())),
                ],
            )
            .unwrap();
        assert!(r.instantiate(TYPE_ID, &bad).is_err());
    }
}
