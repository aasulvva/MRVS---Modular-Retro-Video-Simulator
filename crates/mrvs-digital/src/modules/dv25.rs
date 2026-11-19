//! `format.minidv` and `format.digital8`: consumer DV25 decks (SPEC §2.4), around the DV engine
//! ([`crate::dv`]): the recording, the tape's errors and the deck's concealment. Digital8 records
//! the same DV25 bitstream as miniDV on Hi8/Video8 tape, so the two modules share their
//! settings; Digital8 adds a preset for an old Video8 tape.

use std::sync::Arc;

use mrvs_core::module::{
    Category, Context, EnumOption, Module, ModuleDescriptor, ModuleError, Outputs, ParamSpec,
    ParamValue, Params, PortSpec, Ports, Preset, Unit, When, hint,
};
use mrvs_core::signal::{Signal, SignalFormat, SignalKind};
use mrvs_video::modules::opt;
use mrvs_video::modules::settings::{advanced, boolean, choice, float};

use crate::dv::conceal::{Concealment, DeckSpec, TotalLoss};
use crate::dv::tape::{SECTOR_BLOCKS, TapeSpec};
use crate::dv::{Aspect, DvEngine, DvSpec, Played};
use crate::formats::dv25::DvSystem;

pub const MINIDV: &str = "format.minidv";
pub const DIGITAL8: &str = "format.digital8";

const STANDARDS: &[EnumOption] = &[
    opt("auto", "Auto (625/50 for 25 and 50 Hz input, else 525/60)"),
    opt("525", "525/60 (720×480, 4:1:1)"),
    opt("625", "625/50 (720×576, 4:2:0)"),
];

const ASPECTS: &[EnumOption] = &[
    opt("auto", "Auto (16:9 for wide input, else 4:3)"),
    opt("4_3", "4:3"),
    opt("16_9", "16:9 (squeezed, flagged wide)"),
];

const CONCEALMENTS: &[EnumOption] = &[
    opt("previous", "Previous frame (as decks do)"),
    opt("grey", "None: errors flagged, shown as grey blocks"),
    opt("none", "None: errors flagged, decoded as they are"),
];

const TOTAL_LOSS: &[EnumOption] = &[
    opt("freeze", "Freeze the last picture"),
    opt("blue", "Blue screen"),
    opt("black", "Black screen"),
];

const RECORDING: &str = "Recording";
const TAPE: &str = "Tape";
const HEADS: &str = "Heads";
const DECK: &str = "Deck";

/// The module's default condition: a used tape, the odd error getting past the correction
/// (a few blocks every few seconds).
fn typical() -> TapeSpec {
    TapeSpec {
        errors_per_s: 1.0,
        burst_blocks: 6.0,
        ..TapeSpec::default()
    }
}

fn params() -> Vec<ParamSpec> {
    let t = typical();
    vec![
        choice(
            "standard",
            "Standard",
            "The line system. Input at another raster or rate is converted to it first.",
            RECORDING,
            STANDARDS,
            "auto",
        ),
        choice(
            "aspect",
            "Aspect ratio",
            "The picture's shape. 16:9 is recorded anamorphically and flagged in the stream.",
            RECORDING,
            ASPECTS,
            "auto",
        ),
        float(
            "errors",
            "Tape errors",
            "Error bursts per second: dropouts, scratches and dirt along the tracks. Short \
             bursts are corrected; longer ones lose blocks, which the deck conceals.",
            TAPE,
            (0.0, 1000.0, Unit::None),
            t.errors_per_s,
        ),
        float(
            "burst_length",
            "Burst length",
            "The median burst, in sync blocks along a track (they vary about tenfold either \
             way). The deck corrects up to 11 lost sync blocks per track.",
            TAPE,
            (1.0, SECTOR_BLOCKS as f64, Unit::None),
            t.burst_blocks,
        ),
        float(
            "clog",
            "Head clog",
            "The share of the time a head is clogged: every other track is lost, a mosaic of \
             old blocks over half the picture.",
            HEADS,
            (0.0, 1.0, Unit::None),
            t.clog,
        ),
        advanced(float(
            "clog_both",
            "Both heads",
            "The share of clogs that take both heads: the whole frame is lost.",
            HEADS,
            (0.0, 1.0, Unit::None),
            t.clog_both,
        )),
        choice(
            "concealment",
            "Concealment",
            "What the deck does with blocks it can't read.",
            DECK,
            CONCEALMENTS,
            "previous",
        ),
        choice(
            "total_loss",
            "Total loss",
            "What the deck shows when a whole frame is lost.",
            DECK,
            TOTAL_LOSS,
            "freeze",
        ),
        advanced(boolean(
            "ecc",
            "Error correction",
            "The deck's outer (C2) error correction, which fills short bursts.",
            DECK,
            t.ecc,
        )),
    ]
}

fn presets(digital8: bool) -> Vec<Preset> {
    let f = ParamValue::Float;
    let e = |id: &str| ParamValue::Enum(id.into());
    let mut presets = vec![
        Preset {
            id: "fresh",
            name: "Fresh tape, clean heads",
            values: vec![
                ("errors", f(0.1)),
                ("burst_length", f(3.0)),
                ("clog", f(0.0)),
            ],
        },
        Preset {
            id: "used",
            name: "Used tape",
            values: vec![
                ("errors", f(1.0)),
                ("burst_length", f(6.0)),
                ("clog", f(0.0)),
            ],
        },
        Preset {
            id: "worn",
            name: "Worn tape: frequent blocks",
            values: vec![
                ("errors", f(12.0)),
                ("burst_length", f(14.0)),
                ("clog", f(0.0)),
            ],
        },
        Preset {
            id: "clogged_head",
            name: "Clogging head",
            values: vec![
                ("errors", f(2.0)),
                ("burst_length", f(8.0)),
                ("clog", f(0.15)),
                ("clog_both", f(0.1)),
            ],
        },
        Preset {
            id: "dying",
            name: "Dying tape on a dirty deck, errors shown grey",
            values: vec![
                ("errors", f(60.0)),
                ("burst_length", f(30.0)),
                ("clog", f(0.3)),
                ("clog_both", f(0.4)),
                ("concealment", e("grey")),
                ("total_loss", e("blue")),
            ],
        },
    ];
    if digital8 {
        presets.push(Preset {
            id: "old_video8",
            name: "Recorded on an old Video8 tape",
            values: vec![
                ("errors", f(6.0)),
                ("burst_length", f(10.0)),
                ("clog", f(0.02)),
            ],
        });
    }
    presets
}

/// The miniDV module.
pub fn minidv() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: MINIDV,
        name: "miniDV",
        category: Category::Format,
        description: "A miniDV deck (IEC 61834, DV25) recording its input and playing it back: \
                      FFmpeg's dvvideo encoder (intra-frame DCT with adaptive 2-4-8 field \
                      coding, segment-based fixed-rate quantisation) at 720×480 4:1:1 or \
                      720×576 4:2:0 with DV's line-sequential chroma, 4:3 or 16:9. Outputs the \
                      decoded picture and the DIF stream (.dv). The tape loses blocks in bursts \
                      along its tracks and to clogged heads; the deck corrects short bursts and \
                      conceals the rest with the previous frame's macroblocks, scattered by DV's \
                      shuffling.",
        params: {
            let mut p = params();
            hints(&mut p);
            p
        },
        presets: presets(false),
        factory: |p| factory(p, "miniDV"),
    }
}

/// The Digital8 module.
pub fn digital8() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: DIGITAL8,
        name: "Digital8",
        category: Category::Format,
        description: "A Digital8 deck: the DV25 bitstream of miniDV (IEC 61834) recorded on \
                      Hi8/Video8 tape, at 720×480 4:1:1 or 720×576 4:2:0, 4:3 or 16:9, with the \
                      same tape errors, head clogs, error correction and concealment. Outputs \
                      the decoded picture and the DIF stream (.dv).",
        params: {
            let mut p = params();
            hints(&mut p);
            p
        },
        presets: presets(true),
        factory: |p| factory(p, "Digital8"),
    }
}

/// What the parameters ask for.
pub fn dv_spec(params: &Params) -> DvSpec {
    DvSpec {
        system: match params.enum_id("standard") {
            "525" => Some(DvSystem::Sys525),
            "625" => Some(DvSystem::Sys625),
            _ => None,
        },
        aspect: match params.enum_id("aspect") {
            "4_3" => Aspect::Standard,
            "16_9" => Aspect::Wide,
            _ => Aspect::Auto,
        },
        tape: TapeSpec {
            errors_per_s: params.f64("errors"),
            burst_blocks: params.f64("burst_length"),
            clog: params.f64("clog"),
            clog_both: params.f64("clog_both"),
            ecc: params.bool("ecc"),
        },
        deck: DeckSpec {
            concealment: match params.enum_id("concealment") {
                "grey" => Concealment::Grey,
                "none" => Concealment::None,
                _ => Concealment::PreviousFrame,
            },
            total_loss: match params.enum_id("total_loss") {
                "blue" => TotalLoss::Blue,
                "black" => TotalLoss::Black,
                _ => TotalLoss::Freeze,
            },
        },
    }
}

fn factory(params: &Params, name: &'static str) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(DvModule {
        name,
        spec: dv_spec(params),
        engine: None,
    }))
}

struct DvModule {
    name: &'static str,
    spec: DvSpec,
    engine: Option<DvEngine>,
}

fn emit(played: Vec<Played>, out: &mut Outputs) {
    for p in played {
        out.push(0, Signal::Digital(p.frame));
        out.push(1, Signal::RawDigital(p.packet));
    }
}

impl Module for DvModule {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("video", SignalKind::Digital)],
            outputs: vec![
                PortSpec::new("video", SignalKind::Digital),
                PortSpec::new("dv", SignalKind::RawDigital),
            ],
        }
    }

    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let [SignalFormat::Digital(input)] = inputs else {
            return Err(ModuleError::InvalidInput(format!(
                "{} records one [DIGITAL] input",
                self.name
            )));
        };
        let engine = DvEngine::new(*input, &self.spec)?;
        let outputs = vec![
            SignalFormat::Digital(engine.output()),
            SignalFormat::RawDigital(engine.stream().clone()),
        ];
        self.engine = Some(engine);
        Ok(outputs)
    }

    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        ctx: &Context,
    ) -> Result<(), ModuleError> {
        let engine = self.engine.as_mut().expect("configured");
        let Signal::Digital(frame) = Arc::unwrap_or_clone(input) else {
            return Err(ModuleError::InvalidInput(
                "expected a [DIGITAL] frame".into(),
            ));
        };
        emit(engine.push(frame, &ctx.seeder)?, out);
        Ok(())
    }

    fn finish(&mut self, out: &mut Outputs, ctx: &Context) -> Result<(), ModuleError> {
        let engine = self.engine.as_mut().expect("configured");
        emit(engine.finish(&ctx.seeder)?, out);
        Ok(())
    }
}

/// Both heads' clogs only with clogs; the standard is the key mode.
fn hints(p: &mut [ParamSpec]) {
    hint(p, &["standard"], |s| s.key());
    hint(p, &["clog_both"], |s| s.only_when(When::Above("clog", 0.0)));
    hint(p, &["errors"], |s| s.typical(0.0, 20.0));
    hint(p, &["clog"], |s| s.typical(0.0, 0.05));
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::module::Registry;

    #[test]
    fn parameters_map_to_the_spec() {
        let mut r = Registry::new();
        super::super::register(&mut r).unwrap();
        for id in [MINIDV, DIGITAL8] {
            assert_eq!(r.get(id).unwrap().category, Category::Format);
            let p = r.params_for(id, None, &[]).unwrap();
            assert_eq!(
                dv_spec(&p),
                DvSpec {
                    tape: typical(),
                    ..DvSpec::default()
                }
            );
            let e = |s: &str| ParamValue::Enum(s.into());
            let f = ParamValue::Float;
            let p = r
                .params_for(
                    id,
                    None,
                    &[
                        ("standard", e("625")),
                        ("aspect", e("16_9")),
                        ("errors", f(5.0)),
                        ("burst_length", f(20.0)),
                        ("clog", f(0.1)),
                        ("clog_both", f(0.5)),
                        ("ecc", ParamValue::Bool(false)),
                        ("concealment", e("grey")),
                        ("total_loss", e("blue")),
                    ],
                )
                .unwrap();
            assert_eq!(
                dv_spec(&p),
                DvSpec {
                    system: Some(DvSystem::Sys625),
                    aspect: Aspect::Wide,
                    tape: TapeSpec {
                        errors_per_s: 5.0,
                        burst_blocks: 20.0,
                        clog: 0.1,
                        clog_both: 0.5,
                        ecc: false,
                    },
                    deck: DeckSpec {
                        concealment: Concealment::Grey,
                        total_loss: TotalLoss::Blue,
                    },
                }
            );
        }
    }
}
