//! `convert.a2a`: the A2A converter (SPEC §2.2), `[ANALOG-VIDEO]` → `[ANALOG-VIDEO]` of any other form, as
//! an encoder, decoder, comb-filter or transcoder box did.
//!
//! The path follows the input's and output's forms:
//! - RF: the [`Receiver`] first, then on from composite;
//! - component → component: [`ComponentLink`] (form, levels and sync only);
//! - component → composite or S-Video: the [`Encoder`];
//! - composite → S-Video: the [`YcSplitter`];
//! - S-Video → composite: the encoder's link (Y + C);
//! - composite or S-Video → component: the [`Decoder`], then [`ComponentLink`];
//! - composite or S-Video → another colour system on the same lines: the decoder, then the
//!   encoder (a transcoder).
//!
//! An RF input's sound comes out on the `audio` output (#102) when it is wired: the receiver's
//! sound channel, a block per field, a field or two behind the video.
//!
//! It adds no errors: those belong to the signal modules. One field in gives one field out, with
//! the same field index; the decoder and the separator hold a few back and send them at the end.

use std::sync::Arc;

use mrvs_core::CoreError;
use mrvs_core::module::{
    Category, Connections, Context, EnumOption, Module, ModuleDescriptor, ModuleError, Outputs,
    ParamSpec, Params, PortSpec, Ports, Seeder, hint,
};
use mrvs_core::signal::{
    AnalogAudioFormat, AnalogField, AnalogFormat, AudioBlock, AudioClock, ChannelLayout, Signal,
    SignalForm, SignalFormat, SignalKind,
};

use super::component::{LEVELS, levels_of, sync_of};
use super::opt;
use super::settings::{
    choice, decoder_params, decoder_spec, encoder_params, encoding, receiver_params, receiver_spec,
    sound_params, sound_spec,
};
use crate::component::{ComponentLink, ComponentSpec};
use crate::composite::{Encoder, EncoderSpec};
use crate::decode::{Decoder, DecoderSpec, YcSplitter};
use crate::rf::{Receiver, ReceiverSpec, SoundSpec};

pub const TYPE_ID: &str = "convert.a2a";

pub(crate) const FORMS: &[EnumOption] = &[
    opt("ypbpr", "YPbPr"),
    opt("rgb", "RGB"),
    opt("composite", "Composite (CVBS)"),
    opt("svideo", "S-Video (Y/C)"),
];

pub(crate) const SYNCS: &[EnumOption] = &[
    opt(
        "as_input",
        "As the input (embedded from composite and S-Video)",
    ),
    opt("embedded", "Embedded (bi-level on SD, tri-level on HD)"),
    opt("sync_on_green", "Sync on green (RGB only)"),
    opt("separate", "Separate composite sync channel (RGBS)"),
    opt("separate_hv", "Separate H and V sync channels (RGBHV)"),
];

fn params() -> Vec<ParamSpec> {
    const COMPONENT: &str = "Component output";
    let mut params = vec![choice(
        "form",
        "Output",
        "The signal form to convert to.",
        "Output",
        FORMS,
        "ypbpr",
    )];
    let mut encoder = encoder_params("Encoder", "Encoder");
    encoder[0].description = "Composite or S-Video output: the colour encoding. Auto keeps an \
        encoded input's system, or uses NTSC-M on 525 lines and PAL on 625. Another system on \
        the same lines decodes and encodes again (a transcoder); another line count needs the \
        analog standards converter (convert.standards_converter).";
    params.extend(encoder);
    params.extend(decoder_params("Decoder"));
    params.extend(receiver_params("Receiver"));
    params.extend(sound_params("Receiver"));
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
    hint(&mut params, &["system"], |s| {
        s.only_when(super::settings::ENCODED)
    });
    hint(&mut params, &["form"], |s| s.key());
    params
}

pub fn descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "A2A",
        category: Category::Converter,
        description: "Analog to analog: converts any signal form to any other, as a box would. \
                      Component to composite or S-Video encodes; composite to S-Video separates \
                      Y/C; composite or S-Video to component decodes (with the decoder's \
                      settings); between colour systems on the same lines it decodes and \
                      encodes again. RF is received first, as a TV's tuner did (with the \
                      receiver's settings); its sound comes out on the audio output.",
        params: params(),
        presets: super::settings::receiver_presets(),
        macros: vec![super::settings::tuner_macro()],
        factory,
    }
}

/// What the A2A does, from its params.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Settings {
    pub(crate) form: SignalForm,
    /// Encoding settings with no errors, of `form` (if encoded).
    pub(crate) encoder: EncoderSpec,
    pub(crate) decoder: DecoderSpec,
    pub(crate) receiver: ReceiverSpec,
    /// Levels and sync of a component output.
    pub(crate) component: ComponentSpec,
}

pub(crate) fn settings(params: &Params) -> Result<Settings, ModuleError> {
    let form = match params.enum_id("form") {
        "rgb" => SignalForm::Rgb,
        "composite" => SignalForm::Composite,
        "svideo" => SignalForm::SVideo,
        _ => SignalForm::YPbPr,
    };
    let levels = match form {
        SignalForm::YPbPr => levels_of(params.enum_id("levels")),
        _ => None,
    };
    Ok(Settings {
        form,
        encoder: encoding(params, form)?,
        decoder: decoder_spec(params),
        receiver: receiver_spec(params),
        component: ComponentSpec {
            levels,
            sync: sync_of(params.enum_id("sync")),
            ..ComponentSpec::new(form)
        },
    })
}

fn factory(params: &Params) -> Result<Box<dyn Module>, ModuleError> {
    let mut a2a = A2a::new(settings(params)?);
    a2a.sound = Some(sound_spec(params));
    Ok(Box::new(a2a))
}

/// The stateful first step, if any: it may hold fields back.
pub(crate) enum Front {
    None,
    Split(Box<YcSplitter>),
    Decode(Box<Decoder>),
    /// RF: the receiver, then the step for its composite output.
    Receive {
        receiver: Box<Receiver>,
        then: Box<Front>,
    },
}

/// The receiver's noise stream, apart from any other in the module.
const RECEIVER_STREAM: u32 = 0x5246;

impl Front {
    /// RF `input` to composite, then `route` the composite on.
    pub(crate) fn receive<T>(
        input: AnalogFormat,
        spec: &ReceiverSpec,
        route: impl FnOnce(AnalogFormat) -> Result<(Front, T), CoreError>,
    ) -> Result<(Front, T), CoreError> {
        let receiver = Box::new(Receiver::new(input, spec)?);
        let (then, rest) = route(receiver.format())?;
        let then = Box::new(then);
        Ok((Front::Receive { receiver, then }, rest))
    }

    pub(crate) fn push(
        &mut self,
        field: AnalogField,
        seeder: &Seeder,
    ) -> Result<Vec<AnalogField>, CoreError> {
        Ok(match self {
            Front::None => vec![field],
            Front::Split(s) => s.push(field),
            Front::Decode(d) => d.push(field),
            Front::Receive { receiver, then } => {
                let received = receiver.process(&field, &seeder.stream(RECEIVER_STREAM))?;
                then.push(received, seeder)?
            }
        })
    }

    pub(crate) fn finish(&mut self) -> Vec<AnalogField> {
        match self {
            Front::None => Vec::new(),
            Front::Split(s) => s.finish(),
            Front::Decode(d) => d.finish(),
            Front::Receive { then, .. } => then.finish(),
        }
    }

    /// The receiver's sound format, when it has a sound output.
    pub(crate) fn sound_format(&self) -> Option<AnalogAudioFormat> {
        match self {
            Front::Receive { receiver, .. } => receiver.sound_format(),
            _ => None,
        }
    }

    /// The received sound's blocks finished so far.
    pub(crate) fn take_audio(&mut self) -> Vec<AudioBlock<AnalogAudioFormat>> {
        match self {
            Front::Receive { receiver, .. } => receiver.take_audio(),
            _ => Vec::new(),
        }
    }

    /// The input is over: the received sound's last blocks.
    pub(crate) fn finish_audio(&mut self) -> Result<Vec<AudioBlock<AnalogAudioFormat>>, CoreError> {
        match self {
            Front::Receive { receiver, .. } => receiver.finish_audio(),
            _ => Ok(Vec::new()),
        }
    }
}

/// The stateless last step.
pub(crate) enum Stage {
    Encode(Encoder),
    Component(ComponentLink),
}

impl Stage {
    pub(crate) fn format(&self) -> AnalogFormat {
        match self {
            Stage::Encode(e) => e.format(),
            Stage::Component(c) => c.format(),
        }
    }

    pub(crate) fn passes_through(&self) -> bool {
        match self {
            Stage::Encode(e) => e.passes_through(),
            Stage::Component(c) => c.passes_through(),
        }
    }

    pub(crate) fn process(
        &self,
        field: &AnalogField,
        ctx: &Context,
    ) -> Result<AnalogField, CoreError> {
        match self {
            Stage::Encode(e) => e.process(field, &ctx.seeder),
            Stage::Component(c) => c.process(field, &ctx.seeder),
        }
    }
}

/// The A2A converter; `convert.standards_converter` runs one for its transcodes.
pub(crate) struct A2a {
    settings: Settings,
    /// The received sound's settings (the module's own A2A; a transcoder's has none).
    sound: Option<SoundSpec>,
    /// Whether the audio output is wired.
    audio_out: bool,
    front: Front,
    stage: Option<Stage>,
}

impl A2a {
    pub(crate) fn new(settings: Settings) -> A2a {
        A2a {
            settings,
            sound: None,
            audio_out: false,
            front: Front::None,
            stage: None,
        }
    }

    fn send_audio(&mut self, blocks: Vec<AudioBlock<AnalogAudioFormat>>, out: &mut Outputs) {
        for block in blocks {
            out.push(1, Signal::AnalogAudio(block));
        }
    }

    /// Chooses the path from `input` to the output form.
    fn route(&self, input: AnalogFormat) -> Result<(Front, Stage), CoreError> {
        let s = &self.settings;
        if input.form == SignalForm::Rf {
            return Front::receive(input, &s.receiver, |composite| self.route(composite));
        }
        let decoder = || Decoder::new(input, &s.decoder).map(Box::new);
        let (front, stage) = match (input.form.is_encoded(), s.form.is_encoded()) {
            (false, false) => (
                Front::None,
                Stage::Component(ComponentLink::new(input, &s.component)?),
            ),
            (false, true) => (Front::None, Stage::Encode(Encoder::new(input, &s.encoder)?)),
            (true, false) => {
                let d = decoder()?;
                let link = ComponentLink::new(d.format(), &s.component)?;
                (Front::Decode(d), Stage::Component(link))
            }
            (true, true) => {
                let own = input.color_system.expect("validated");
                let target = s.encoder.system.unwrap_or(own);
                if target.line_standard() != own.line_standard() {
                    return Err(CoreError::Incompatible(format!(
                        "{target:?} is a {}-line system and the input ({own:?}) has {} lines; \
                         changing the line count needs the analog standards converter \
                         (convert.standards_converter)",
                        target.line_standard().total_lines(),
                        own.line_standard().total_lines()
                    )));
                }
                // A decoder set to another system misreads the input before it is encoded.
                let misread = s.decoder.system.is_some_and(|forced| forced != own);
                if target != own || misread {
                    // A transcoder: decode, then encode in the other system (or the same one,
                    // after a misread).
                    let d = decoder()?;
                    let spec = EncoderSpec {
                        system: Some(target),
                        ..s.encoder
                    };
                    let e = Encoder::new(d.format(), &spec)?;
                    (Front::Decode(d), Stage::Encode(e))
                } else {
                    // The same system: split, sum or pass through, with no encoding.
                    let link = EncoderSpec::new(s.form);
                    if input.form == SignalForm::Composite && s.form == SignalForm::SVideo {
                        let thr = s.decoder.transform_threshold;
                        // The encoder's refusals (RF) ahead of the separator's.
                        Encoder::new(input, &EncoderSpec::new(SignalForm::Composite))?;
                        let split = Box::new(YcSplitter::new(input, s.decoder.separation, thr)?);
                        let e = Encoder::new(split.format(), &link)?;
                        (Front::Split(split), Stage::Encode(e))
                    } else {
                        (Front::None, Stage::Encode(Encoder::new(input, &link)?))
                    }
                }
            }
        };
        Ok((front, stage))
    }

    /// Sends one field through the last step (or on as it is, when it changes nothing).
    fn emit(
        &self,
        field: Arc<Signal>,
        out: &mut Outputs,
        ctx: &Context,
    ) -> Result<(), ModuleError> {
        let stage = self.stage.as_ref().expect("configured");
        if stage.passes_through() {
            out.push_shared(0, field);
            return Ok(());
        }
        let Signal::AnalogVideo(field) = &*field else {
            return Err(ModuleError::InvalidInput(
                "expected an [ANALOG-VIDEO] field".into(),
            ));
        };
        out.push(0, Signal::AnalogVideo(stage.process(field, ctx)?));
        Ok(())
    }
}

impl Module for A2a {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("in", SignalKind::AnalogVideo)],
            outputs: vec![
                PortSpec::new("out", SignalKind::AnalogVideo),
                PortSpec::new("audio", SignalKind::AnalogAudio),
            ],
        }
    }

    fn connect(&mut self, connections: &Connections) {
        self.audio_out = connections.output(1);
    }

    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let [SignalFormat::AnalogVideo(input)] = inputs else {
            return Err(ModuleError::InvalidInput("one [ANALOG-VIDEO] input".into()));
        };
        if self.audio_out {
            if input.form != SignalForm::Rf {
                return Err(ModuleError::InvalidInput(format!(
                    "the audio output carries the sound received from an RF input, and this \
                     input is {:?}: leave the audio output unwired",
                    input.form
                )));
            }
            self.settings.receiver.sound = self.sound;
        }
        let (front, stage) = self.route(*input)?;
        let out = stage.format();
        // Unwired, a placeholder nothing is sent on.
        let audio = front.sound_format().unwrap_or_else(|| {
            AnalogAudioFormat::new(AudioClock::new(
                48_000,
                ChannelLayout::Mono,
                input.line_standard.field_rate(),
            ))
        });
        self.front = front;
        self.stage = Some(stage);
        Ok(vec![
            SignalFormat::AnalogVideo(out),
            SignalFormat::AnalogAudio(audio),
        ])
    }

    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        ctx: &Context,
    ) -> Result<(), ModuleError> {
        if matches!(self.front, Front::None) {
            return self.emit(input, out, ctx);
        }
        let Signal::AnalogVideo(field) = &*input else {
            return Err(ModuleError::InvalidInput(
                "expected an [ANALOG-VIDEO] field".into(),
            ));
        };
        for f in self.front.push(field.clone(), &ctx.seeder)? {
            self.emit(Arc::new(Signal::AnalogVideo(f)), out, ctx)?;
        }
        let audio = self.front.take_audio();
        self.send_audio(audio, out);
        Ok(())
    }

    fn finish(&mut self, out: &mut Outputs, ctx: &Context) -> Result<(), ModuleError> {
        for f in self.front.finish() {
            self.emit(Arc::new(Signal::AnalogVideo(f)), out, ctx)?;
        }
        let audio = self.front.finish_audio()?;
        self.send_audio(audio, out);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composite::Axes;
    use crate::decode::{PalMode, SecamDecode, SecamIdent, Separation};
    use crate::modules::settings::separation;
    use mrvs_core::module::{ParamValue, Registry};
    use mrvs_core::signal::SyncType;
    use mrvs_core::standards::ColorSystem;

    fn registry() -> Registry {
        let mut r = Registry::new();
        super::super::register(&mut r).unwrap();
        r
    }

    #[test]
    fn defaults_are_the_engines_defaults() {
        let r = registry();
        let p = r.params_for(TYPE_ID, None, &[]).unwrap();
        let s = settings(&p).unwrap();
        assert_eq!(s.form, SignalForm::YPbPr);
        assert_eq!(s.decoder, DecoderSpec::default());
        assert_eq!(s.receiver, ReceiverSpec::default());
        assert_eq!(s.encoder, EncoderSpec::new(SignalForm::YPbPr));
        assert_eq!(s.component, ComponentSpec::new(SignalForm::YPbPr));
        assert_eq!(separation(&p), Separation::Comb3Line);
        assert_eq!(r.get(TYPE_ID).unwrap().category, Category::Converter);
    }

    #[test]
    fn every_setting_maps() {
        let r = registry();
        let e = |id: &str| ParamValue::Enum(id.into());
        let f = ParamValue::Float;
        let p = r
            .params_for(
                TYPE_ID,
                None,
                &[
                    ("form", e("rgb")),
                    ("system", e("pal_m")),
                    ("chroma_axes", e("iq")),
                    ("luma_notch", ParamValue::Bool(true)),
                    ("setup", e("off")),
                    ("decoder_system", e("pal_60")),
                    ("separation", e("transform_pal_3d")),
                    ("transform_threshold", f(0.6)),
                    ("pal_decoder", e("simple")),
                    ("demod_axes", e("iq")),
                    ("demod_bandwidth", f(1.0)),
                    ("demod_q_bandwidth", f(0.4)),
                    ("decoder_setup", e("on")),
                    ("burst_pll", f(2000.0)),
                    ("burst_pull", f(800.0)),
                    ("acc", ParamValue::Bool(false)),
                    ("killer", f(0.0)),
                    ("killer_noise", f(6.0)),
                    ("killer_hysteresis", f(50.0)),
                    ("h_pll", f(5.0)),
                    ("v_integrator", f(30.0)),
                    ("motion_threshold", f(4.0)),
                    ("secam_ident", e("vertical")),
                    ("secam_cloche_q", f(12.0)),
                    ("rf_system", e("i")),
                    ("fine_tuning_khz", f(-250.0)),
                    ("detector", e("envelope")),
                    ("agc_ms", f(100.0)),
                    ("sensitivity_dbuv", f(50.0)),
                    ("noise_figure_db", f(9.0)),
                    ("overload_dbuv", f(85.0)),
                    ("selectivity_db", f(40.0)),
                    ("levels", e("betacam_us")),
                    ("sync", e("separate_hv")),
                ],
            )
            .unwrap();
        let s = settings(&p).unwrap();
        assert_eq!(s.form, SignalForm::Rgb);
        assert_eq!(s.encoder.system, Some(ColorSystem::PalM));
        assert_eq!(
            (s.encoder.axes, s.encoder.luma_notch, s.encoder.setup),
            (Axes::Iq, true, Some(false))
        );
        let want = DecoderSpec {
            system: Some(ColorSystem::Pal60),
            separation: Separation::TransformPal3D,
            pal: PalMode::Simple,
            axes: Axes::Iq,
            chroma_bandwidth_mhz: 1.0,
            q_bandwidth_mhz: 0.4,
            setup: Some(true),
            burst_pll_hz: 2000.0,
            burst_pull_hz: 800.0,
            acc: false,
            killer_percent: 0.0,
            killer_noise_db: 6.0,
            killer_hysteresis_percent: 50.0,
            h_pll_lines: 5.0,
            v_integrator_us: 30.0,
            motion_threshold_percent: 4.0,
            transform_threshold: 0.6,
            secam: SecamDecode {
                ident: SecamIdent::Vertical,
                cloche_q: 12.0,
            },
        };
        assert_eq!(s.decoder, want);
        let want = ReceiverSpec {
            system: Some(crate::rf::RfSystem::I),
            fine_tuning_hz: -250.0e3,
            detector: crate::rf::Detector::Envelope,
            agc_ms: 100.0,
            sensitivity_dbuv: 50.0,
            noise_figure_db: 9.0,
            overload_dbuv: 85.0,
            selectivity_db: 40.0,
            sound: None,
        };
        assert_eq!(s.receiver, want);
        // Levels are YPbPr's; RGB ignores them.
        assert_eq!(s.component.levels, None);
        assert_eq!(s.component.sync, Some(SyncType::SeparateHv));
    }
}
