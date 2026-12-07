//! `utility.tbc`: the TBC / Frame Sync module (SPEC §2.4), around [`crate::tbc::Tbc`]. One
//! field in gives one field out, in order.

use std::sync::Arc;

use mrvs_core::module::{
    Category, Context, EnumOption, Module, ModuleDescriptor, ModuleError, Outputs, ParamSpec,
    ParamValue, Params, PortSpec, Ports, Preset, Unit, When, hint,
};
use mrvs_core::signal::{Signal, SignalFormat, SignalKind};

use super::opt;
use super::settings::{advanced, boolean, choice, float};
use crate::tbc::{BurstUse, SyncLoss, Tbc, TbcMode, TbcSpec};

pub const TYPE_ID: &str = "utility.tbc";

const MODES: &[EnumOption] = &[
    opt("none", "None (pass through)"),
    opt(
        "line",
        "Line TBC: per-line H correction from sync, as in high-end S-VHS decks",
    ),
    opt(
        "full",
        "Full TBC / frame sync: H and V against a fixed reference, sync and burst",
    ),
];

const BURST: &[EnumOption] = &[
    opt(
        "auto",
        "Auto: from the burst when it arrives with the lines, else sync only",
    ),
    opt(
        "direct",
        "Direct: from the burst (broadcast, camera, direct-colour VTR)",
    ),
    opt(
        "heterodyne",
        "Heterodyne: sync only (VHS, Video8, U-matic, Betamax playback)",
    ),
];

const SYNC_LOSS: &[EnumOption] = &[
    opt("freeze", "Freeze (repeat a stored field)"),
    opt("black", "Black"),
];

const BITS: &[EnumOption] = &[
    opt("off", "Off (analog)"),
    opt("8", "8 bits (1980s TBCs)"),
    opt("10", "10 bits"),
];

fn params() -> Vec<ParamSpec> {
    const TBC: &str = "Correction";
    const STORE: &str = "Frame store";
    const OUT: &str = "Output";
    let d = TbcSpec::default();
    vec![
        choice(
            "mode",
            "Mode",
            "What the TBC corrects. A line TBC takes out line-to-line jitter and head-switch \
             skew but follows the slow wander; a full TBC re-clocks everything to a fixed \
             reference.",
            TBC,
            MODES,
            "full",
        ),
        boolean(
            "velocity_compensation",
            "Velocity compensation",
            "Corrects the timing change along each line too. Off, an unstable source shows hue \
             banding: the colour drifts across each line.",
            TBC,
            d.velocity_compensation,
        ),
        float(
            "window_lines",
            "Correction window",
            "How far the TBC can correct, ± lines (0: the mode's own, 1 line for a line TBC, 16 \
             for a full one). Errors beyond it are left.",
            TBC,
            (0.0, 16.0, Unit::Lines),
            0.0,
        ),
        advanced(float(
            "reference_lines",
            "Line TBC reference",
            "How slowly a line TBC's reference follows the incoming timing (its time constant): \
             wander slower than this stays.",
            TBC,
            (1.0, 2000.0, Unit::Lines),
            d.reference_lines,
        )),
        choice(
            "burst",
            "Burst timing",
            "What the input is. A direct signal's burst moves with its line, so a full TBC times \
             the lines from it (to a fraction of a subcarrier cycle). A colour-under deck plays \
             its colour back on a steady crystal: the TBC times its lines from sync and its \
             colour corrector keeps the hue steady. Timing a deck's lines from its burst snaps \
             them to whole subcarrier cycles (a jagged picture); treating a direct signal as \
             heterodyne loses the burst's precision. Real TBCs had a heterodyne / direct switch \
             for it; Auto tells them apart.",
            TBC,
            BURST,
            "auto",
        ),
        boolean(
            "frame_store",
            "Frame store",
            "A full TBC's field memory: a field without sync is replaced by a stored one at the \
             same place in the colour sequence.",
            STORE,
            d.frame_store,
        ),
        choice(
            "on_sync_loss",
            "On sync loss",
            "What the frame store puts out when the input loses sync.",
            STORE,
            SYNC_LOSS,
            "freeze",
        ),
        boolean(
            "doc",
            "Dropout compensation",
            "Fills the dropouts the playback marked from an earlier line (1H, or 2H where the \
             colour needs it).",
            OUT,
            d.doc,
        ),
        choice(
            "bits",
            "Quantisation",
            "The TBC's sampling depth, on the 4fsc composite codes.",
            OUT,
            BITS,
            "off",
        ),
        advanced(boolean(
            "regenerate_sync",
            "Regenerate sync",
            "Replaces the input's sync and blanking with clean ones from the reference (the \
             burst and anything in the picture's time, VBI included, stay).",
            OUT,
            d.regenerate_sync,
        )),
    ]
}

fn presets() -> Vec<Preset> {
    let e = |s: &str| ParamValue::Enum(s.into());
    vec![
        Preset {
            id: "line_tbc",
            name: "In-deck line TBC (S-VHS)",
            description: "The line TBC of a 1990s high-end S-VHS deck: straightens each line within one line's window, no frame store.",
            values: vec![
                ("mode", e("line")),
                ("window_lines", ParamValue::Float(1.0)),
                ("frame_store", ParamValue::Bool(false)),
                ("doc", ParamValue::Bool(true)),
                ("bits", e("8")),
            ],
        },
        Preset {
            id: "broadcast_tbc",
            name: "1980s broadcast TBC",
            description: "A studio TBC fed by a U-matic or 1-inch deck: corrects the timing fully, fills dropouts.",
            values: vec![
                ("mode", e("full")),
                ("window_lines", ParamValue::Float(1.0)),
                ("frame_store", ParamValue::Bool(false)),
                ("doc", ParamValue::Bool(true)),
                ("bits", e("8")),
            ],
        },
        Preset {
            id: "frame_sync",
            name: "Frame synchroniser",
            description: "A frame synchroniser locking a wild feed to the studio: a full TBC with a frame store that freezes when the signal goes.",
            values: vec![
                ("mode", e("full")),
                ("window_lines", ParamValue::Float(16.0)),
                ("frame_store", ParamValue::Bool(true)),
                ("on_sync_loss", e("freeze")),
                ("doc", ParamValue::Bool(true)),
                ("bits", e("10")),
            ],
        },
    ]
}

pub fn descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "TBC / Frame Sync",
        category: Category::Utility,
        description: "Time-base corrector: takes the wobble, bending and jitter out of an \
                      unstable analog signal (tape playback), as far as a real one could: a \
                      line TBC leaves the slow wander, errors beyond its window stay, and \
                      without velocity compensation the colour bands. With dropout \
                      compensation, a frame store for sync loss, regenerated sync and 8- or \
                      10-bit quantisation.",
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
pub fn tbc_spec(params: &Params) -> TbcSpec {
    let window = params.f64("window_lines");
    TbcSpec {
        mode: match params.enum_id("mode") {
            "none" => TbcMode::None,
            "line" => TbcMode::Line,
            _ => TbcMode::Full,
        },
        velocity_compensation: params.bool("velocity_compensation"),
        window_lines: (window > 0.0).then_some(window),
        reference_lines: params.f64("reference_lines"),
        burst: match params.enum_id("burst") {
            "direct" => BurstUse::Direct,
            "heterodyne" => BurstUse::Heterodyne,
            _ => BurstUse::Auto,
        },
        frame_store: params.bool("frame_store"),
        on_sync_loss: if params.enum_id("on_sync_loss") == "black" {
            SyncLoss::Black
        } else {
            SyncLoss::Freeze
        },
        doc: params.bool("doc"),
        bits: match params.enum_id("bits") {
            "8" => Some(8),
            "10" => Some(10),
            _ => None,
        },
        regenerate_sync: params.bool("regenerate_sync"),
    }
}

fn factory(params: &Params) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(TbcModule {
        spec: tbc_spec(params),
        tbc: None,
    }))
}

struct TbcModule {
    spec: TbcSpec,
    tbc: Option<Tbc>,
}

impl Module for TbcModule {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("in", SignalKind::AnalogVideo)],
            outputs: vec![PortSpec::new("out", SignalKind::AnalogVideo)],
        }
    }

    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let [SignalFormat::AnalogVideo(input)] = inputs else {
            return Err(ModuleError::InvalidInput(
                "one [ANALOG-VIDEO] input (composite, S-Video or component)".into(),
            ));
        };
        let tbc = Tbc::new(*input, &self.spec)?;
        self.tbc = Some(tbc);
        Ok(vec![SignalFormat::AnalogVideo(*input)])
    }

    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        _: &Context,
    ) -> Result<(), ModuleError> {
        let tbc = self.tbc.as_mut().expect("configured");
        if tbc.passes_through() {
            out.push_shared(0, input);
            return Ok(());
        }
        let Signal::AnalogVideo(field) = &*input else {
            return Err(ModuleError::InvalidInput(
                "expected an [ANALOG-VIDEO] field".into(),
            ));
        };
        out.push(0, Signal::AnalogVideo(tbc.process(field)));
        Ok(())
    }
}

/// What applies to each mode; the mode is the key.
fn hints(p: &mut [ParamSpec]) {
    const CORRECTS: When = When::Not(&When::Is("mode", &["none"]));
    const FULL: When = When::Is("mode", &["full"]);
    hint(p, &["mode"], |s| s.key());
    hint(p, &["velocity_compensation", "window_lines"], |s| {
        s.only_when(CORRECTS)
    });
    hint(p, &["window_lines"], |s| s.special(0.0, "the mode's own"));
    hint(p, &["reference_lines"], |s| {
        s.only_when(When::Is("mode", &["line"]))
    });
    hint(p, &["frame_store"], |s| s.only_when(FULL));
    hint(p, &["burst"], |s| s.only_when(CORRECTS));
    hint(p, &["on_sync_loss"], |s| {
        s.only_when(When::All(&[FULL, When::Is("frame_store", &["true"])]))
    });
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
        assert_eq!(tbc_spec(&p), TbcSpec::default());
        let e = |s: &str| ParamValue::Enum(s.into());
        let p = r
            .params_for(
                TYPE_ID,
                None,
                &[
                    ("mode", e("line")),
                    ("velocity_compensation", ParamValue::Bool(false)),
                    ("window_lines", ParamValue::Float(0.5)),
                    ("reference_lines", ParamValue::Float(300.0)),
                    ("burst", e("heterodyne")),
                    ("frame_store", ParamValue::Bool(true)),
                    ("on_sync_loss", e("black")),
                    ("doc", ParamValue::Bool(false)),
                    ("bits", e("10")),
                    ("regenerate_sync", ParamValue::Bool(false)),
                ],
            )
            .unwrap();
        assert_eq!(
            tbc_spec(&p),
            TbcSpec {
                mode: TbcMode::Line,
                velocity_compensation: false,
                window_lines: Some(0.5),
                reference_lines: 300.0,
                burst: BurstUse::Heterodyne,
                frame_store: true,
                on_sync_loss: SyncLoss::Black,
                doc: false,
                bits: Some(10),
                regenerate_sync: false,
            }
        );
        let p = r.params_for(TYPE_ID, Some("frame_sync"), &[]).unwrap();
        let s = tbc_spec(&p);
        assert_eq!(
            (s.mode, s.window(), s.frame_store, s.bits),
            (TbcMode::Full, 16.0, true, Some(10))
        );
        let p = r.params_for(TYPE_ID, Some("line_tbc"), &[]).unwrap();
        let s = tbc_spec(&p);
        assert_eq!((s.mode, s.window(), s.bits), (TbcMode::Line, 1.0, Some(8)));
    }
}
