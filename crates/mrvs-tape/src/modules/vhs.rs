//! `format.vhs`: a VHS deck recording its input and playing it back (SPEC §2.4), around the
//! colour-under engine. Composite in is split into Y/C first; the output is composite.

use std::sync::Arc;

use mrvs_core::module::{
    Category, Context, EnumOption, Module, ModuleDescriptor, ModuleError, Outputs, ParamSpec,
    Params, PortSpec, Ports, Preset, Unit,
};
use mrvs_core::signal::{AnalogField, AnalogFormat, Signal, SignalForm, SignalFormat, SignalKind};
use mrvs_core::standards::{ColorSystem, LineStandard};
use mrvs_video::decode::{DEFAULT_TRANSFORM_THRESHOLD, Separation, YcSplitter};
use mrvs_video::modules::opt;
use mrvs_video::modules::settings::{advanced, boolean, choice, float};

use crate::colour_under::{ColourUnder, ColourUnderFormat, DeckSettings};
use crate::formats::vhs::vhs;

pub const TYPE_ID: &str = "format.vhs";

const SPEEDS: &[EnumOption] = &[
    opt("sp", "SP (standard play)"),
    opt("lp", "LP (long play: PAL's usual long speed, rare on NTSC)"),
    opt("ep", "EP / SLP (extended play, NTSC only)"),
];

const OUTPUTS: &[EnumOption] = &[
    opt("composite", "Composite (VHS decks' video out)"),
    opt(
        "svideo",
        "S-Video (hypothetical: VHS decks had none, S-VHS decks did)",
    ),
];

fn params() -> Vec<ParamSpec> {
    const TAPE: &str = "Tape";
    const DECK: &str = "Deck";
    let d = DeckSettings::default();
    vec![
        choice(
            "speed",
            "Tape speed",
            "Slower speeds pack narrower tracks: more noise and more crosstalk from the \
             neighbouring tracks.",
            TAPE,
            SPEEDS,
            "sp",
        ),
        choice(
            "output",
            "Output",
            "The deck's video output.",
            DECK,
            OUTPUTS,
            "composite",
        ),
        boolean(
            "hypothetical",
            "Hypothetical",
            "Allows what real VHS never did: EP on PAL, an S-Video output, and colour systems \
             VHS didn't record (PAL-60, NTSC-4.43 and the like).",
            DECK,
            false,
        ),
        advanced(boolean(
            "comb",
            "Playback comb",
            "The chroma comb that cancels the neighbouring track's colour crosstalk (and halves \
             the vertical chroma resolution).",
            DECK,
            d.comb,
        )),
        advanced(float(
            "noise",
            "Tape noise",
            "Scales the RF noise off the tape (0: none, 1: the format's).",
            TAPE,
            (0.0, 10.0, Unit::None),
            d.noise,
        )),
        advanced(float(
            "crosstalk",
            "Track crosstalk",
            "Scales what the head picks up from the neighbouring tracks (0: none).",
            TAPE,
            (0.0, 4.0, Unit::None),
            d.crosstalk,
        )),
    ]
}

pub fn descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "VHS",
        category: Category::Format,
        description: "A VHS deck (IEC 60774) recording its input and playing it back: luma \
                      FM-modulated with level-dependent emphasis, chroma heterodyned down to \
                      the colour-under carrier with the 90°-per-line phase shift, the tape's \
                      head losses, track crosstalk and noise, and playback through the \
                      crosstalk-cancelling comb. SP, LP and EP on NTSC (525) and PAL (625).",
        params: params(),
        presets: Vec::<Preset>::new(),
        factory,
    }
}

/// What the module's parameters describe.
#[derive(Debug, Clone, PartialEq)]
pub struct VhsSpec {
    pub speed: String,
    pub svideo_out: bool,
    pub hypothetical: bool,
    pub deck: DeckSettings,
}

pub fn vhs_spec(params: &Params) -> VhsSpec {
    VhsSpec {
        speed: params.enum_id("speed").to_owned(),
        svideo_out: params.enum_id("output") == "svideo",
        hypothetical: params.bool("hypothetical"),
        deck: DeckSettings {
            comb: params.bool("comb"),
            noise: params.f64("noise"),
            crosstalk: params.f64("crosstalk"),
        },
    }
}

fn factory(params: &Params) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(VhsModule {
        spec: vhs_spec(params),
        state: None,
    }))
}

/// The colour systems real VHS recorded here (PAL-M, PAL-N and MESECAM come with #20).
fn real_system(system: Option<ColorSystem>) -> bool {
    matches!(
        system,
        Some(
            ColorSystem::NtscM
                | ColorSystem::NtscJ
                | ColorSystem::Pal
                | ColorSystem::Mono525
                | ColorSystem::Mono625
        )
    )
}

struct State {
    splitter: Option<YcSplitter>,
    deck: ColourUnder,
    output: AnalogFormat,
}

impl State {
    fn new(input: AnalogFormat, spec: &VhsSpec) -> Result<State, ModuleError> {
        let refuse = |why: String| Err(ModuleError::InvalidInput(why));
        let splitter = match input.form {
            SignalForm::Composite => Some(YcSplitter::new(
                input,
                Separation::Notch,
                DEFAULT_TRANSFORM_THRESHOLD,
            )?),
            SignalForm::SVideo => None,
            other => {
                return refuse(format!(
                    "VHS records composite or S-Video, not {other:?} (encode it first)"
                ));
            }
        };
        if input.color_system == Some(ColorSystem::Secam) {
            return refuse("MESECAM (SECAM on VHS) isn't modelled yet".into());
        }
        if !real_system(input.color_system) && !spec.hypothetical {
            return refuse(format!(
                "VHS recorded NTSC, PAL and B/W here, not {:?} (set hypothetical to allow it)",
                input.color_system
            ));
        }
        let lines = match input.line_standard {
            LineStandard::Sd525 | LineStandard::P240 { .. } => 525,
            LineStandard::Sd625 | LineStandard::P288 { .. } => 625,
            _ => 0,
        };
        let Some(format) = vhs(lines) else {
            return refuse(format!(
                "VHS records standard definition, not {:?}",
                input.line_standard
            ));
        };
        let speed = speed_of(&format, spec)?;
        if spec.svideo_out && !format.svideo_out && !spec.hypothetical {
            return refuse("VHS decks had no S-Video output (set hypothetical to allow it)".into());
        }
        let svideo = AnalogFormat {
            form: SignalForm::SVideo,
            ..input
        };
        let deck = ColourUnder::new(svideo, &format, speed, &spec.deck)?;
        Ok(State {
            splitter,
            deck,
            output: AnalogFormat {
                form: if spec.svideo_out {
                    SignalForm::SVideo
                } else {
                    SignalForm::Composite
                },
                ..input
            },
        })
    }

    fn emit(
        &mut self,
        field: &AnalogField,
        out: &mut Outputs,
        ctx: &Context,
    ) -> Result<(), ModuleError> {
        let played = self.deck.process(field, &ctx.seeder)?;
        let field = if self.output.form == SignalForm::Composite {
            let mut composite = AnalogField::new(self.output, played.field_index())?;
            let cvbs = composite.channel_mut(0);
            for ((o, y), c) in cvbs
                .iter_mut()
                .zip(played.channel(0))
                .zip(played.channel(1))
            {
                *o = y + c;
            }
            composite.copy_playback_from(&played);
            composite
        } else {
            played
        };
        out.push(0, Signal::Analog(field));
        Ok(())
    }
}

fn speed_of<'a>(
    format: &'a ColourUnderFormat,
    spec: &VhsSpec,
) -> Result<&'a crate::colour_under::Speed, ModuleError> {
    let speed = format
        .speed(&spec.speed)
        .ok_or_else(|| ModuleError::InvalidInput(format!("no VHS speed {}", spec.speed)))?;
    if !speed.real && !spec.hypothetical {
        return Err(ModuleError::InvalidInput(format!(
            "VHS had no {} on {} lines (set hypothetical to allow it)",
            speed.name, format.lines
        )));
    }
    Ok(speed)
}

struct VhsModule {
    spec: VhsSpec,
    state: Option<State>,
}

impl Module for VhsModule {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("in", SignalKind::Analog)],
            outputs: vec![PortSpec::new("out", SignalKind::Analog)],
        }
    }

    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let [SignalFormat::Analog(input)] = inputs else {
            return Err(ModuleError::InvalidInput(
                "one [ANALOG] input (composite or S-Video)".into(),
            ));
        };
        let state = State::new(*input, &self.spec)?;
        let output = state.output;
        self.state = Some(state);
        Ok(vec![SignalFormat::Analog(output)])
    }

    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        ctx: &Context,
    ) -> Result<(), ModuleError> {
        let state = self.state.as_mut().expect("configured");
        let Signal::Analog(field) = Arc::unwrap_or_clone(input) else {
            return Err(ModuleError::InvalidInput(
                "expected an [ANALOG] field".into(),
            ));
        };
        let fields = match state.splitter.as_mut() {
            Some(s) => s.push(field),
            None => vec![field],
        };
        for f in &fields {
            state.emit(f, out, ctx)?;
        }
        Ok(())
    }

    fn finish(&mut self, out: &mut Outputs, ctx: &Context) -> Result<(), ModuleError> {
        let state = self.state.as_mut().expect("configured");
        let fields = state
            .splitter
            .as_mut()
            .map(YcSplitter::finish)
            .unwrap_or_default();
        for f in &fields {
            state.emit(f, out, ctx)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::module::{ParamValue, Registry};

    #[test]
    fn parameters_map_to_the_spec() {
        let mut r = Registry::new();
        super::super::register(&mut r).unwrap();
        assert_eq!(r.get(TYPE_ID).unwrap().category, Category::Format);
        let p = r.params_for(TYPE_ID, None, &[]).unwrap();
        assert_eq!(
            vhs_spec(&p),
            VhsSpec {
                speed: "sp".into(),
                svideo_out: false,
                hypothetical: false,
                deck: DeckSettings::default(),
            }
        );
        let e = |s: &str| ParamValue::Enum(s.into());
        let p = r
            .params_for(
                TYPE_ID,
                None,
                &[
                    ("speed", e("ep")),
                    ("output", e("svideo")),
                    ("hypothetical", ParamValue::Bool(true)),
                    ("comb", ParamValue::Bool(false)),
                    ("noise", ParamValue::Float(0.5)),
                    ("crosstalk", ParamValue::Float(2.0)),
                ],
            )
            .unwrap();
        assert_eq!(
            vhs_spec(&p),
            VhsSpec {
                speed: "ep".into(),
                svideo_out: true,
                hypothetical: true,
                deck: DeckSettings {
                    comb: false,
                    noise: 0.5,
                    crosstalk: 2.0,
                },
            }
        );
    }
}
