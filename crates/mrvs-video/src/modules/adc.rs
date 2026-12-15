//! `convert.adc`: the ADC (SPEC §2.2), `[ANALOG-VIDEO]` → `[DIGITAL-VIDEO]` Y'CbCr 4:4:4.
//!
//! RF is received first (with the receiver's settings), and composite and S-Video are decoded
//! (with the decoder's settings, so the Y/C separation shows in the picture); other component
//! signals (RGB, separate sync, Betacam or MII levels)
//! are converted to YPbPr at N10 levels. Then the [`Adc`] samples them.
//!
//! The optional audio input (#201), cut a block per field as the video it goes with, is
//! quantised as the Audio ADC does it, with the "Audio" settings, and goes out a block per field
//! (the output joins them into frames). With an RF input and the audio input unwired, the audio
//! output carries the received sound (#102), quantised the same way.

use std::sync::Arc;

use mrvs_core::CoreError;
use mrvs_core::module::{
    Category, Connections, Context, EnumOption, Module, ModuleDescriptor, ModuleError, Outputs,
    ParamSpec, Params, PortSpec, Ports, Seeder, Unit, When, check_av_formats, hint,
};
use mrvs_core::signal::{
    AnalogAudioFormat, AnalogField, AnalogFormat, AudioBlock, AudioClock, ChannelLayout,
    DigitalAudioFormat, Frame, FrameFormat, Signal, SignalForm, SignalFormat, SignalKind, SyncType,
};
use mrvs_core::standards::{ColorSystem, LineStandard};

use super::a2a::Front;
use super::audio_convert::{AudioAdcSpec, adc_audio_params, quantise};
use super::opt;
use super::settings::{
    advanced, boolean, choice, decoder_params, decoder_spec, float, receiver_params, receiver_spec,
    sound_params, sound_spec,
};
use crate::adc::{Adc, AdcSpec, Clock, Rows525, Width};
use crate::component::{ComponentLevels, ComponentLink, ComponentSpec};
use crate::decode::{Decoder, DecoderSpec};
use crate::rf::{ReceiverSpec, SoundSpec};

pub const TYPE_ID: &str = "convert.adc";

/// The audio's dither, apart from every stream the receiver and decoder draw from.
const AUDIO_STREAM: u32 = 0x4155;

const SAMPLE_RATES: &[EnumOption] = &[
    opt("rec601", "13.5 MHz (BT.601)"),
    opt(
        "4fsc",
        "4 × subcarrier (14.32 MHz NTSC, 17.73 MHz PAL and SECAM)",
    ),
    opt("custom", "Custom"),
];

const WIDTHS: &[EnumOption] = &[
    opt("720", "Digital active line (720 at 13.5 MHz)"),
    opt("704", "Nominal picture (704 at 13.5 MHz)"),
    opt("full", "Full raster (blanking and sync too)"),
];

const ROWS_525: &[EnumOption] = &[
    opt("480", "480 (DV, DVD)"),
    opt("486", "486 (all active lines)"),
];

const BITS: &[EnumOption] = &[opt("10", "10-bit"), opt("8", "8-bit")];

fn params() -> Vec<ParamSpec> {
    const SAMPLING: &str = "Sampling";
    const QUANTISATION: &str = "Quantisation";
    let mut params = vec![
        choice(
            "sample_rate",
            "Sample rate",
            "The line-locked sampling clock: BT.601's 13.5 MHz, four times the subcarrier (as \
             D2 and D3 and the laserdisc capture tools sample), or a custom clock. HD always \
             samples at its own clock.",
            SAMPLING,
            SAMPLE_RATES,
            "rec601",
        ),
        float(
            "sample_rate_mhz",
            "Custom rate",
            "The custom sampling clock. The line keeps the 720-sample window's span, so the \
             width follows the clock.",
            SAMPLING,
            (4.0, 100.0, Unit::MHz),
            13.5,
        ),
        choice(
            "active_width",
            "Width",
            "What of each line is kept: the digital active line (720 samples at 13.5 MHz, 768 \
             NTSC or 948 PAL at 4fsc), its middle 704 (the nominal picture), or the whole line \
             with every line of the field (sync and anything below black clip at the lowest \
             code).",
            SAMPLING,
            WIDTHS,
            "720",
        ),
        choice(
            "rows_525",
            "Rows (525)",
            "Picture rows kept on 525 lines: 480 (lines 23–262 and 285–524) or all 486.",
            SAMPLING,
            ROWS_525,
            "480",
        ),
        boolean(
            "anti_alias",
            "Anti-alias filter",
            "Filters each channel before sampling. Off, detail above half the sample rate \
             folds back as aliasing.",
            "Anti-alias",
            true,
        ),
        float(
            "anti_alias_strength",
            "Strength",
            "1 cuts at half the sample rate; lower settings open the filter up to twice that, \
             letting some aliasing through.",
            "Anti-alias",
            (0.0, 1.0, Unit::None),
            1.0,
        ),
        choice(
            "bits",
            "Bit depth",
            "Quantisation to 8 or 10 bits, limited range.",
            QUANTISATION,
            BITS,
            "10",
        ),
        boolean(
            "clamp",
            "Clamp",
            "Clamps each line's back porch to blanking, taking out DC shifts, hum and tilt.",
            QUANTISATION,
            true,
        ),
        advanced(boolean(
            "agc",
            "AGC",
            "Sets each field's gain from its sync depth, so a signal that came in too low or \
             too high is brought back to level.",
            QUANTISATION,
            false,
        )),
    ];
    params.extend(decoder_params("Decoder"));
    params.extend(receiver_params("Receiver"));
    params.extend(sound_params("Receiver"));
    params.extend(adc_audio_params("Audio"));
    params
}

pub fn descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "ADC",
        category: Category::Converter,
        description: "Analog to digital: samples an [ANALOG-VIDEO] signal into Y'CbCr 4:4:4 frames at \
                      13.5 MHz, 4fsc or a custom clock, with an anti-alias filter, back-porch \
                      clamp, AGC and 8- or 10-bit quantisation. RF is received and composite \
                      and S-Video decoded first, with the receiver's and decoder's settings. \
                      Audio wired in with the video is converted to PCM as an Audio ADC \
                      would, with the Audio settings.",
        params: {
            let mut p = params();
            hints(&mut p);
            p
        },
        presets: super::settings::receiver_presets(),
        macros: vec![super::settings::tuner_macro()],
        factory,
    }
}

/// The ADC settings `params` describe; `Clock::FourFsc` holds NTSC-M until the input's system
/// is known.
fn adc_spec(params: &Params) -> AdcSpec {
    let e = |id| params.enum_id(id);
    AdcSpec {
        clock: match e("sample_rate") {
            "4fsc" => Clock::FourFsc(ColorSystem::NtscM),
            "custom" => Clock::Custom(params.f64("sample_rate_mhz")),
            _ => Clock::Rec601,
        },
        width: match e("active_width") {
            "704" => Width::Nominal704,
            "full" => Width::FullRaster,
            _ => Width::Active,
        },
        rows_525: match e("rows_525") {
            "486" => Rows525::R486,
            _ => Rows525::R480,
        },
        anti_alias: params
            .bool("anti_alias")
            .then(|| params.f64("anti_alias_strength")),
        bits: if e("bits") == "8" { 8 } else { 10 },
        clamp: params.bool("clamp"),
        agc: params.bool("agc"),
    }
}

fn factory(params: &Params) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(AdcModule {
        spec: adc_spec(params),
        decoder: decoder_spec(params),
        receiver: receiver_spec(params),
        sound: sound_spec(params),
        audio: AudioAdcSpec::from_params(params),
        digitiser: None,
        audio_in: false,
        audio_out: false,
        audio_format: None,
    }))
}

/// The ADC's whole path: the receiver and decoder (if any), the link to N10 YPbPr, and the
/// [`Adc`]. `convert.standards_converter` digitises its input with one.
pub(crate) struct Digitiser {
    front: Front,
    /// To YPbPr at N10 levels with sync on Y, unless the signal already is.
    link: Option<ComponentLink>,
    adc: Adc,
}

impl Digitiser {
    pub(crate) fn new(
        input: AnalogFormat,
        spec: &AdcSpec,
        decoder: &DecoderSpec,
        receiver: &ReceiverSpec,
    ) -> Result<Digitiser, CoreError> {
        if input.form == SignalForm::Rf {
            let (front, (link, adc)) = Front::receive(input, receiver, |composite| {
                let d = Digitiser::new(composite, spec, decoder, receiver)?;
                Ok((d.front, (d.link, d.adc)))
            })?;
            return Ok(Digitiser { front, link, adc });
        }
        let (front, ypbpr) = if input.form.is_encoded() {
            let d = Decoder::new(input, decoder)?;
            let format = d.format();
            (Front::Decode(Box::new(d)), format)
        } else {
            (Front::None, input)
        };
        let link_spec = ComponentSpec {
            levels: Some(ComponentLevels::N10),
            sync: Some(SyncType::Embedded),
            ..ComponentSpec::new(SignalForm::YPbPr)
        };
        let link = ComponentLink::new(ypbpr, &link_spec)?;
        let sampled = link.format();
        let link = (!link.passes_through()).then_some(link);
        // SECAM has no single subcarrier: 4fsc is PAL's, as multi-standard digitisers had. B/W
        // has none at all: NTSC-M's on 525 lines, PAL's on 625.
        let clock = match spec.clock {
            Clock::FourFsc(_) => Clock::FourFsc(match input.color_system {
                Some(ColorSystem::Secam | ColorSystem::Mono625) => ColorSystem::Pal,
                Some(ColorSystem::Mono525) => ColorSystem::NtscM,
                Some(system) => system,
                None => match input.line_standard {
                    LineStandard::Sd625 | LineStandard::P288 { .. } => ColorSystem::Pal,
                    _ => ColorSystem::NtscM,
                },
            }),
            c => c,
        };
        let adc = Adc::new(sampled, &AdcSpec { clock, ..*spec })?;
        Ok(Digitiser { front, link, adc })
    }

    /// The frames' format.
    pub(crate) fn format(&self) -> FrameFormat {
        self.adc.format()
    }

    /// Samples one field; returns the frames it completes.
    pub(crate) fn push(
        &mut self,
        field: &AnalogField,
        seeder: &Seeder,
    ) -> Result<Vec<Frame>, CoreError> {
        let mut frames = Vec::new();
        if matches!(self.front, Front::None) {
            frames.extend(self.sample(field, seeder)?);
            return Ok(frames);
        }
        for f in self.front.push(field.clone(), seeder)? {
            frames.extend(self.sample(&f, seeder)?);
        }
        Ok(frames)
    }

    /// Marks the end of the input; returns the frames still held.
    pub(crate) fn finish(&mut self, seeder: &Seeder) -> Result<Vec<Frame>, CoreError> {
        let mut frames = Vec::new();
        for f in self.front.finish() {
            frames.extend(self.sample(&f, seeder)?);
        }
        frames.extend(self.adc.finish());
        Ok(frames)
    }

    /// The received sound's format, when the receiver has a sound output.
    pub(crate) fn sound_format(&self) -> Option<AnalogAudioFormat> {
        self.front.sound_format()
    }

    /// The received sound's blocks finished so far.
    pub(crate) fn take_audio(&mut self) -> Vec<AudioBlock<AnalogAudioFormat>> {
        self.front.take_audio()
    }

    /// The input is over: the received sound's last blocks.
    pub(crate) fn finish_audio(&mut self) -> Result<Vec<AudioBlock<AnalogAudioFormat>>, CoreError> {
        self.front.finish_audio()
    }

    fn sample(&mut self, field: &AnalogField, seeder: &Seeder) -> Result<Option<Frame>, CoreError> {
        match &self.link {
            Some(link) => self.adc.push(&link.process(field, seeder)?),
            None => self.adc.push(field),
        }
    }
}

struct AdcModule {
    spec: AdcSpec,
    decoder: DecoderSpec,
    receiver: ReceiverSpec,
    /// The received sound's settings, for an RF input with the audio input unwired.
    sound: SoundSpec,
    audio: AudioAdcSpec,
    digitiser: Option<Digitiser>,
    audio_in: bool,
    audio_out: bool,
    /// The audio output's format, when the audio input is wired.
    audio_format: Option<DigitalAudioFormat>,
}

impl AdcModule {
    /// Quantises an audio block (from the audio input or the receiver) and sends it.
    fn send_audio(
        &self,
        block: &AudioBlock<AnalogAudioFormat>,
        out: &mut Outputs,
        ctx: &Context,
    ) -> Result<(), ModuleError> {
        let format = self.audio_format.ok_or_else(|| {
            ModuleError::InvalidInput("audio with the audio input unwired".into())
        })?;
        let a = self.audio;
        let block = quantise(
            block,
            format,
            a.alignment,
            a.dither,
            &ctx.seeder.stream(AUDIO_STREAM),
        )?;
        out.push(1, Signal::DigitalAudio(block));
        Ok(())
    }
}

impl Module for AdcModule {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![
                PortSpec::new("in", SignalKind::AnalogVideo),
                PortSpec::optional("audio", SignalKind::AnalogAudio),
            ],
            outputs: vec![
                PortSpec::new("out", SignalKind::DigitalVideo),
                PortSpec::new("audio", SignalKind::DigitalAudio),
            ],
        }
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
        // Without an audio input, an RF input's sound is the audio.
        let received = self.audio_out && audio.is_none();
        if received && input.form != SignalForm::Rf {
            return Err(ModuleError::InvalidInput(
                "the audio output is wired but the audio input isn't: wire the audio in too (only \
                 an RF input brings its own sound)"
                    .into(),
            ));
        }
        let receiver = ReceiverSpec {
            sound: received.then_some(self.sound),
            ..self.receiver
        };
        let d = Digitiser::new(*input, &self.spec, &self.decoder, &receiver)?;
        let format = d.format();
        let audio = audio.or(d.sound_format());
        self.digitiser = Some(d);
        // The same clock, a block per field; unwired, a placeholder nothing is sent on.
        self.audio_format = audio.map(|a| DigitalAudioFormat::new(a.clock, self.audio.bits));
        let audio_format = self.audio_format.unwrap_or_else(|| {
            DigitalAudioFormat::new(
                AudioClock::new(
                    48_000,
                    ChannelLayout::Mono,
                    input.line_standard.field_rate(),
                ),
                self.audio.bits,
            )
        });
        Ok(vec![
            SignalFormat::DigitalVideo(format),
            SignalFormat::DigitalAudio(audio_format),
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
            let Signal::AnalogAudio(block) = &*input else {
                return Err(ModuleError::InvalidInput(format!(
                    "a {} unit on the audio input",
                    input.kind()
                )));
            };
            return self.send_audio(block, out, ctx);
        }
        let Signal::AnalogVideo(field) = &*input else {
            return Err(ModuleError::InvalidInput(
                "expected an [ANALOG-VIDEO] field".into(),
            ));
        };
        let d = self.digitiser.as_mut().expect("configured");
        for frame in d.push(field, &ctx.seeder)? {
            out.push(0, Signal::DigitalVideo(frame));
        }
        for block in d.take_audio() {
            self.send_audio(&block, out, ctx)?;
        }
        Ok(())
    }

    fn finish(&mut self, out: &mut Outputs, ctx: &Context) -> Result<(), ModuleError> {
        let d = self.digitiser.as_mut().expect("configured");
        for frame in d.finish(&ctx.seeder)? {
            out.push(0, Signal::DigitalVideo(frame));
        }
        for block in d.finish_audio()? {
            self.send_audio(&block, out, ctx)?;
        }
        Ok(())
    }
}

/// The custom clock with a custom clock, the filter's strength with the filter; the clock and
/// depth are the key modes.
fn hints(p: &mut [ParamSpec]) {
    hint(p, &["sample_rate", "bits"], |s| s.key());
    hint(p, &["sample_rate_mhz"], |s| {
        s.only_when(When::Is("sample_rate", &["custom"]))
    });
    hint(p, &["anti_alias_strength"], |s| {
        s.only_when(When::Is("anti_alias", &["true"]))
    });
}

#[cfg(test)]
mod tests {
    use mrvs_core::module::{ParamValue, Registry};

    use super::*;

    fn registry() -> Registry {
        let mut r = Registry::new();
        super::super::register(&mut r).unwrap();
        r
    }

    #[test]
    fn defaults_and_settings() {
        let r = registry();
        assert_eq!(r.get(TYPE_ID).unwrap().category, Category::Converter);
        let p = r.params_for(TYPE_ID, None, &[]).unwrap();
        assert_eq!(adc_spec(&p), AdcSpec::default());
        assert_eq!(decoder_spec(&p), DecoderSpec::default());
        assert_eq!(receiver_spec(&p), ReceiverSpec::default());
        let e = |id: &str| ParamValue::Enum(id.into());
        let p = r
            .params_for(
                TYPE_ID,
                None,
                &[
                    ("sample_rate", e("custom")),
                    ("sample_rate_mhz", ParamValue::Float(18.0)),
                    ("active_width", e("full")),
                    ("rows_525", e("486")),
                    ("anti_alias_strength", ParamValue::Float(0.5)),
                    ("bits", e("8")),
                    ("clamp", ParamValue::Bool(false)),
                    ("agc", ParamValue::Bool(true)),
                ],
            )
            .unwrap();
        assert_eq!(
            adc_spec(&p),
            AdcSpec {
                clock: Clock::Custom(18.0),
                width: Width::FullRaster,
                rows_525: Rows525::R486,
                anti_alias: Some(0.5),
                bits: 8,
                clamp: false,
                agc: true,
            }
        );
        let p = r
            .params_for(TYPE_ID, None, &[("anti_alias", ParamValue::Bool(false))])
            .unwrap();
        assert_eq!(adc_spec(&p).anti_alias, None);
    }
}
