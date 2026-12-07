//! `signal.ypbpr` and `signal.rgb`: the component signal modules (SPEC §2.2).
//!
//! Each takes a YPbPr or RGB input, converts it to its own form, levels and sync where they
//! differ, and applies a component link's errors with [`crate::component::ComponentLink`]. One
//! field in gives one field out, with the same field index. Composite and S-Video inputs are
//! refused: they need a decoder (`convert.a2a`).

use std::sync::Arc;

use mrvs_core::module::{
    Category, Context, EnumOption, Macro, Module, ModuleDescriptor, ModuleError, Outputs,
    ParamSpec, ParamValue, Params, PortSpec, Ports, Preset, Unit, When, hint, levels, row,
};
use mrvs_core::signal::{Signal, SignalForm, SignalFormat, SignalKind, SyncType};

use super::opt;
use super::settings::{advanced, choice, float};
use crate::analog_out::Shape;
use crate::component::{
    Cable, CableKind, ChannelErrors, ComponentLevels, ComponentLink, ComponentSpec,
};

pub const YPBPR_TYPE_ID: &str = "signal.ypbpr";
pub const RGB_TYPE_ID: &str = "signal.rgb";

/// Which of the two modules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    YPbPr,
    Rgb,
}

impl Kind {
    fn form(self) -> SignalForm {
        match self {
            Kind::YPbPr => SignalForm::YPbPr,
            Kind::Rgb => SignalForm::Rgb,
        }
    }
}

pub(crate) const LEVELS: &[EnumOption] = &[
    opt("as_input", "As the input (N10 from RGB)"),
    opt("n10", "SMPTE/EBU N10 (700 mV, ±350 mV, no setup)"),
    opt("betacam_us", "Betacam, US (525: 7.5 IRE setup, ±466.7 mV)"),
    opt("betacam_japan", "Betacam, Japan (525: no setup, ±504.5 mV)"),
    opt("mii_us", "MII, US (525: 7.5% setup, ±323.75 mV)"),
];

pub(crate) const YPBPR_SYNCS: &[EnumOption] = &[
    opt(
        "as_input",
        "As the input (on Y if the input had sync on green)",
    ),
    opt("embedded", "On Y (bi-level on SD, tri-level on HD)"),
    opt("separate", "Separate composite sync channel"),
    opt("separate_hv", "Separate H and V sync channels"),
];

pub(crate) const RGB_SYNCS: &[EnumOption] = &[
    opt("as_input", "As the input"),
    opt(
        "embedded",
        "On R, G and B (bi-level on SD, tri-level on HD)",
    ),
    opt("sync_on_green", "Sync on green"),
    opt("separate", "Separate composite sync channel (RGBS)"),
    opt("separate_hv", "Separate H and V sync channels (RGBHV)"),
];

const SHAPES: &[EnumOption] = &[
    opt("gaussian", "Gaussian (no ringing)"),
    opt("sharp", "Sharp (flat, rings on edges)"),
];

const CABLES: &[EnumOption] = &[
    opt("rg59", "RG-59 (studio video coax)"),
    opt("rg6", "RG-6 (low-loss)"),
    opt("thin", "Thin consumer RCA lead"),
];

/// Parameter ids per channel: (bandwidth, delay, gain).
const YPBPR_IDS: [(&str, &str, &str); 3] = [
    ("y_bandwidth", "y_delay", "y_gain"),
    ("pb_bandwidth", "pb_delay", "pb_gain"),
    ("pr_bandwidth", "pr_delay", "pr_gain"),
];
const RGB_IDS: [(&str, &str, &str); 3] = [
    ("r_bandwidth", "r_delay", "r_gain"),
    ("g_bandwidth", "g_delay", "g_gain"),
    ("b_bandwidth", "b_delay", "b_gain"),
];

/// Display names per channel: (group, bandwidth, delay, gain).
const YPBPR_NAMES: [(&str, &str, &str, &str); 3] = [
    ("Y", "Y bandwidth", "Y delay", "Y gain"),
    ("Pb", "Pb bandwidth", "Pb delay", "Pb gain"),
    ("Pr", "Pr bandwidth", "Pr delay", "Pr gain"),
];
const RGB_NAMES: [(&str, &str, &str, &str); 3] = [
    ("R", "R bandwidth", "R delay", "R gain"),
    ("G", "G bandwidth", "G delay", "G gain"),
    ("B", "B bandwidth", "B delay", "B gain"),
];

fn ids(kind: Kind) -> [(&'static str, &'static str, &'static str); 3] {
    match kind {
        Kind::YPbPr => YPBPR_IDS,
        Kind::Rgb => RGB_IDS,
    }
}

fn params(kind: Kind) -> Vec<ParamSpec> {
    const FORMAT: &str = "Format";
    const ERR: &str = "Errors";
    let mut params = Vec::new();
    if kind == Kind::YPbPr {
        params.push(choice(
            "levels",
            "Levels",
            "The component levels. Betacam and MII had their own on 525 lines (with setup in \
             the US); on 625 lines and HD they used N10.",
            FORMAT,
            LEVELS,
            "as_input",
        ));
    }
    params.push(choice(
        "sync",
        "Sync",
        "How sync is carried. Embedded sync is bi-level on SD and tri-level on HD.",
        FORMAT,
        match kind {
            Kind::YPbPr => YPBPR_SYNCS,
            Kind::Rgb => RGB_SYNCS,
        },
        "as_input",
    ));
    let names = match kind {
        Kind::YPbPr => YPBPR_NAMES,
        Kind::Rgb => RGB_NAMES,
    };
    for ((bw, delay, gain), (group, bw_name, delay_name, gain_name)) in
        ids(kind).into_iter().zip(names)
    {
        params.push(float(
            bw,
            bw_name,
            "−3 dB bandwidth of the channel (0: as it comes).",
            group,
            (0.0, 40.0, Unit::MHz),
            0.0,
        ));
        params.push(float(
            delay,
            delay_name,
            "Delay of the channel (negative: earlier). A difference between channels is skew: \
             colour fringes on one side of edges.",
            group,
            (-1000.0, 1000.0, Unit::Nanoseconds),
            0.0,
        ));
        params.push(float(
            gain,
            gain_name,
            "Gain of the whole channel, its sync too.",
            group,
            (0.0, 200.0, Unit::Percent),
            100.0,
        ));
    }
    params.push(advanced(choice(
        "filter_shape",
        "Filter shape",
        "The shape of the channel bandwidth filters.",
        FORMAT,
        SHAPES,
        "gaussian",
    )));
    params.push(float(
        "link_bandwidth",
        "Link bandwidth",
        "Every channel's bandwidth as a share of the standard's (5.5 MHz for Y on SD, 30 MHz \
         on HD, half that for Pb and Pr), so it means the same on any raster; 100 %: as it \
         comes. A channel's own bandwidth, where narrower, applies instead.",
        ERR,
        (10.0, 100.0, Unit::Percent),
        100.0,
    ));
    params.push(choice(
        "cable",
        "Cable",
        "The coax the signal runs through: its loss grows as √f, so long runs soften edges \
         and leave a slow tail after them.",
        ERR,
        CABLES,
        "rg59",
    ));
    params.push(float(
        "cable_length",
        "Cable length",
        "Length of the cable (0: none).",
        ERR,
        (0.0, 500.0, Unit::Metres),
        0.0,
    ));
    params.push(float(
        "snr_db",
        "Noise (SNR)",
        "Unweighted signal-to-noise ratio of each channel against black-to-white, over \
         5.75 MHz on SD and 30 MHz on HD; 0 adds no noise.",
        ERR,
        (0.0, 80.0, Unit::Db),
        0.0,
    ));
    params
}

/// Simple mode's scale (#142): the cable and the link's noise, 0 studio to 7 ruined, in the
/// value guides' words. Level 0 is the default.
fn macros() -> Vec<Macro> {
    vec![quality_macro(), bandwidth_macro()]
}

/// The link's bandwidth as a share of the standard's, so a level looks the same on SD and HD.
fn bandwidth_macro() -> Macro {
    Macro {
        id: "bandwidth",
        name: "Bandwidth",
        description: "How much horizontal detail the link keeps, on every channel: the \
                      standard's full band down to a fifth of it, on SD and HD alike.",
        levels: levels([
            ("Full", "As it comes."),
            ("Fine", "Fine detail just softened."),
            ("Slightly soft", "Slightly soft fine detail."),
            ("Soft", "Soft: small text and fine detail blurred."),
            ("Softer", "Soft outlines; colour edges a little smeared."),
            (
                "VCR-like",
                "Like a VCR's playback: soft outlines, little fine detail, smeared colour.",
            ),
            ("Blurry", "Blurry outlines, the colour bleeding past them."),
            ("Very blurry", "Very soft: only large shapes stay sharp."),
        ]),
        params: &["link_bandwidth"],
        values: |p, level| {
            // 100 %: as it comes.
            const SHARE: [f64; 8] = [100.0, 85.0, 70.0, 60.0, 50.0, 40.0, 30.0, 20.0];
            row(p, &["link_bandwidth"], &[SHARE[level]])
        },
    }
}

/// The cable and the link's noise.
fn quality_macro() -> Macro {
    Macro {
        id: "quality",
        name: "Link quality",
        description: "The cable's length and the link's noise, from a patch lead to a long, \
                      noisy run.",
        levels: levels([
            ("Studio", "No cable loss, no noise."),
            ("Short run", "Ten metres of cable: unnoticeable."),
            ("Patched", "Practically clean."),
            ("Long run", "Hardly noticeable on SD."),
            (
                "Very long",
                "A little softer: a long studio run; faint grain.",
            ),
            ("Poor", "Softer, fine grain in flat areas."),
            ("Bad", "Soft with tails, grainy."),
            ("Ruined", "Smeared, with tails; grainy."),
        ]),
        params: QUALITY_MACRO,
        values: |p, level| {
            // Noise 0: none.
            const ROWS: [[f64; 2]; 8] = [
                [0.0, 0.0],
                [10.0, 0.0],
                [25.0, 60.0],
                [50.0, 55.0],
                [100.0, 50.0],
                [150.0, 45.0],
                [220.0, 40.0],
                [300.0, 35.0],
            ];
            row(p, QUALITY_MACRO, &ROWS[level])
        },
    }
}

const QUALITY_MACRO: &[&str] = &["cable_length", "snr_db"];

fn presets(kind: Kind) -> Vec<Preset> {
    let f = ParamValue::Float;
    let [(y, _, _), (pb, _, _), (pr, _, _)] = ids(kind);
    let mut presets = vec![Preset {
        id: "long_cable",
        name: "100 m of RG-59",
        description: "A long run of ordinary coax: the high frequencies roll off, so fine detail and edges soften.",
        values: vec![
            ("cable", ParamValue::Enum("rg59".into())),
            ("cable_length", f(100.0)),
        ],
    }];
    if kind == Kind::YPbPr {
        presets.push(Preset {
            id: "betacam_sp",
            name: "Betacam SP playback (4.1 MHz Y, 1.5 MHz Pb/Pr)",
            description: "A Betacam SP deck's component output: luma to 4.1 MHz, colour difference to 1.5 MHz.",
            values: vec![(y, f(4.1)), (pb, f(1.5)), (pr, f(1.5))],
        });
    }
    presets
}

pub fn descriptor(kind: Kind) -> ModuleDescriptor {
    let (type_id, name, description) = match kind {
        Kind::YPbPr => (
            YPBPR_TYPE_ID,
            "YPbPr",
            "Component YPbPr: converts a YPbPr or RGB signal (BT.601 on SD, BT.709 on HD) to \
             N10, Betacam or MII levels and any sync, with per-channel bandwidth, skew and \
             gain, cable loss and noise.",
        ),
        Kind::Rgb => (
            RGB_TYPE_ID,
            "RGB",
            "Component RGB at 700 mV: converts a YPbPr or RGB signal, with embedded, \
             sync-on-green, separate (RGBS) or H and V (RGBHV) sync, per-channel bandwidth, \
             skew and gain, cable loss and noise.",
        ),
    };
    ModuleDescriptor {
        type_id,
        name,
        category: Category::Signal,
        description,
        params: {
            let mut p = params(kind);
            hints(&mut p);
            p
        },
        presets: presets(kind),
        macros: macros(),
        factory: match kind {
            Kind::YPbPr => |p| factory(p, Kind::YPbPr),
            Kind::Rgb => |p| factory(p, Kind::Rgb),
        },
    }
}

/// The levels a `levels` option id names (`None`: as the input).
pub(crate) fn levels_of(id: &str) -> Option<ComponentLevels> {
    match id {
        "n10" => Some(ComponentLevels::N10),
        "betacam_us" => Some(ComponentLevels::BetacamUs),
        "betacam_japan" => Some(ComponentLevels::BetacamJapan),
        "mii_us" => Some(ComponentLevels::MiiUs),
        _ => None,
    }
}

/// The sync a `sync` option id names (`None`: as the input).
pub(crate) fn sync_of(id: &str) -> Option<SyncType> {
    match id {
        "embedded" => Some(SyncType::Embedded),
        "sync_on_green" => Some(SyncType::SyncOnGreen),
        "separate" => Some(SyncType::Separate),
        "separate_hv" => Some(SyncType::SeparateHv),
        _ => None,
    }
}

/// The link settings `params` describe.
pub fn component_spec(params: &Params, kind: Kind) -> Result<ComponentSpec, ModuleError> {
    let e = |id| params.enum_id(id);
    let levels = match kind {
        Kind::Rgb => None,
        Kind::YPbPr => levels_of(e("levels")),
    };
    let sync = sync_of(e("sync"));
    let channels = ids(kind).map(|(bw, delay, gain)| {
        let mhz = params.f64(bw);
        ChannelErrors {
            bandwidth_mhz: (mhz > 0.0).then_some(mhz),
            delay_ns: params.f64(delay),
            gain: params.f64(gain) / 100.0,
        }
    });
    let length_m = params.f64("cable_length");
    let snr = params.f64("snr_db");
    let share = params.f64("link_bandwidth") / 100.0;
    Ok(ComponentSpec {
        form: kind.form(),
        levels,
        sync,
        channels,
        shape: if e("filter_shape") == "sharp" {
            Shape::Sharp
        } else {
            Shape::Gaussian
        },
        cable: (length_m > 0.0).then(|| Cable {
            kind: match e("cable") {
                "rg6" => CableKind::Rg6,
                "thin" => CableKind::ThinLead,
                _ => CableKind::Rg59,
            },
            length_m,
        }),
        bandwidth_share: (share < 1.0).then_some(share),
        snr_db: (snr > 0.0).then_some(snr),
    })
}

fn factory(params: &Params, kind: Kind) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(ComponentModule {
        spec: component_spec(params, kind)?,
        link: None,
    }))
}

struct ComponentModule {
    spec: ComponentSpec,
    link: Option<ComponentLink>,
}

impl Module for ComponentModule {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("in", SignalKind::AnalogVideo)],
            outputs: vec![PortSpec::new("out", SignalKind::AnalogVideo)],
        }
    }

    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let [SignalFormat::AnalogVideo(input)] = inputs else {
            return Err(ModuleError::InvalidInput(
                "one [ANALOG-VIDEO] input (YPbPr or RGB)".into(),
            ));
        };
        let link = ComponentLink::new(*input, &self.spec)?;
        let out = link.format();
        self.link = Some(link);
        Ok(vec![SignalFormat::AnalogVideo(out)])
    }

    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        ctx: &Context,
    ) -> Result<(), ModuleError> {
        let link = self.link.as_ref().expect("configured");
        if link.passes_through() {
            out.push_shared(0, input);
            return Ok(());
        }
        let Signal::AnalogVideo(field) = &*input else {
            return Err(ModuleError::InvalidInput(
                "expected an [ANALOG-VIDEO] field".into(),
            ));
        };
        out.push(0, Signal::AnalogVideo(link.process(field, &ctx.seeder)?));
        Ok(())
    }
}

/// Each channel's bandwidth as it comes unless set; typical link errors; the cable only with a
/// length.
fn hints(p: &mut [ParamSpec]) {
    for (bandwidth, delay, gain) in [
        ("y_bandwidth", "y_delay", "y_gain"),
        ("pb_bandwidth", "pb_delay", "pb_gain"),
        ("pr_bandwidth", "pr_delay", "pr_gain"),
        ("r_bandwidth", "r_delay", "r_gain"),
        ("g_bandwidth", "g_delay", "g_gain"),
        ("b_bandwidth", "b_delay", "b_gain"),
    ] {
        if !p.iter().any(|s| s.id == bandwidth) {
            continue;
        }
        hint(p, &[bandwidth], |s| s.special(0.0, "as it comes"));
        hint(p, &[delay], |s| s.typical(-50.0, 50.0));
        hint(p, &[gain], |s| s.typical(90.0, 110.0));
    }
    hint(p, &["cable_length"], |s| {
        s.special(0.0, "none").typical(1.0, 100.0)
    });
    hint(p, &["cable"], |s| {
        s.only_when(When::Above("cable_length", 0.0))
    });
    hint(p, &["snr_db"], |s| {
        s.special(0.0, "no noise").typical(40.0, 65.0)
    });
    guide(p);
}

/// The link's guide: what each error looks like, its cause, and what some values look like.
fn guide(p: &mut [ParamSpec]) {
    hint(p, &["link_bandwidth"], |s| {
        s.special(100.0, "as it comes")
            .looks_like(
                "The whole picture goes soft, its colour edges first: Pb and Pr (or the colour \
                 in R, G and B) carry less detail than Y to begin with.",
            )
            .cause(
                "A narrow link: a cheap switcher or distribution amplifier, a consumer player's \
                 component output, a format's playback.",
            )
            .guide(&[
                (20.0, "very soft: only large shapes stay sharp"),
                (40.0, "like a VCR's playback"),
                (60.0, "soft: small text blurred"),
                (85.0, "fine detail just softened"),
            ])
    });
    let channels = [
        ("y_bandwidth", "y_delay", "y_gain"),
        ("pb_bandwidth", "pb_delay", "pb_gain"),
        ("pr_bandwidth", "pr_delay", "pr_gain"),
        ("r_bandwidth", "r_delay", "r_gain"),
        ("g_bandwidth", "g_delay", "g_gain"),
        ("b_bandwidth", "b_delay", "b_gain"),
    ];
    for (bandwidth, delay, gain) in channels {
        if !p.iter().any(|s| s.id == bandwidth) {
            continue;
        }
        hint(p, &[bandwidth], |s| {
            s.looks_like("The channel goes soft: on Y the picture's detail, on a colour channel its edges smear.")
                .cause("A narrow link, a format's playback (Betacam SP's colour), a long cable.")
                .guide(&[
                    (1.5, "very soft: Betacam SP's colour difference"),
                    (4.0, "soft"),
                    (5.75, "an SD link's full band"),
                ])
        });
        hint(p, &[delay], |s| {
            s.looks_like(
                "Skew: the channel arrives early or late against the others, so colour fringes \
                 on one side of edges.",
            )
            .cause("Cables of unequal length (about 5 ns a metre), or unmatched filters.")
            .guide(&[
                (-100.0, "fringes on the other side"),
                (20.0, "unnoticeable"),
                (50.0, "fine fringes on sharp edges"),
                (150.0, "colour fringes a couple of pixels wide"),
            ])
        });
        hint(p, &[gain], |s| {
            s.looks_like(
                "One channel too strong or weak: on Y the contrast, on a colour channel a \
                 colour cast over the whole picture.",
            )
            .cause("A misadjusted or failing amplifier, a poor connection, a wrong termination.")
            .guide(&[
                (50.0, "a strong cast: a channel on half"),
                (90.0, "a slight cast"),
                (100.0, "right"),
                (200.0, "unterminated: twice the level"),
            ])
        });
    }
    hint(p, &["cable_length"], |s| {
        s.looks_like(
            "Edges soften and smear to the right, with a slow tail after them; the longer the \
             cable, the more.",
        )
        .cause("Coax loses more at high frequencies (as √f): long runs in a studio or a building.")
        .guide(&[
            (10.0, "unnoticeable"),
            (50.0, "hardly noticeable on SD"),
            (100.0, "a little softer: a long studio run"),
            (300.0, "smeared, with tails"),
        ])
    });
    hint(p, &["cable"], |s| {
        s.looks_like("How lossy the cable is per metre: thin cable softens the picture soonest.")
            .cause("Studio RG-6, ordinary RG-59, or the thin coax of a consumer lead.")
    });
    hint(p, &["snr_db"], |s| {
        s.looks_like("Fine moving grain; on the colour channels, coloured blotches.")
            .cause("Every amplifier, cable and stage on the way adds a little noise.")
            .guide(&[
                (35.0, "grainy"),
                (45.0, "fine grain in flat areas"),
                (60.0, "practically clean"),
            ])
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
        for (id, kind) in [(YPBPR_TYPE_ID, Kind::YPbPr), (RGB_TYPE_ID, Kind::Rgb)] {
            let p = r.params_for(id, None, &[]).unwrap();
            assert_eq!(
                component_spec(&p, kind).unwrap(),
                ComponentSpec::new(kind.form())
            );
        }
        let e = |id: &str| ParamValue::Enum(id.into());
        let f = ParamValue::Float;
        let p = r
            .params_for(
                YPBPR_TYPE_ID,
                Some("betacam_sp"),
                &[
                    ("levels", e("betacam_us")),
                    ("sync", e("separate_hv")),
                    ("pb_delay", f(100.0)),
                    ("pr_gain", f(90.0)),
                    ("filter_shape", e("sharp")),
                    ("cable", e("thin")),
                    ("cable_length", f(10.0)),
                    ("snr_db", f(50.0)),
                ],
            )
            .unwrap();
        let s = component_spec(&p, Kind::YPbPr).unwrap();
        assert_eq!(s.levels, Some(ComponentLevels::BetacamUs));
        assert_eq!(s.sync, Some(SyncType::SeparateHv));
        assert_eq!(s.channels[0].bandwidth_mhz, Some(4.1));
        assert_eq!(s.channels[1].delay_ns, 100.0);
        assert_eq!(s.channels[2].gain, 0.9);
        assert_eq!(s.shape, Shape::Sharp);
        assert_eq!(
            s.cable,
            Some(Cable {
                kind: CableKind::ThinLead,
                length_m: 10.0
            })
        );
        assert_eq!(s.snr_db, Some(50.0));
        // Levels are YPbPr's; sync on green is RGB's.
        let has = |id, param| r.get(id).unwrap().params.iter().any(|p| p.id == param);
        assert!(has(YPBPR_TYPE_ID, "levels") && !has(RGB_TYPE_ID, "levels"));
        assert!(has(RGB_TYPE_ID, "g_gain") && has(YPBPR_TYPE_ID, "pb_gain"));
        assert!(
            r.params_for(YPBPR_TYPE_ID, None, &[("sync", e("sync_on_green"))])
                .is_err()
        );
        let p = r
            .params_for(RGB_TYPE_ID, None, &[("sync", e("sync_on_green"))])
            .unwrap();
        assert_eq!(
            component_spec(&p, Kind::Rgb).unwrap().sync,
            Some(SyncType::SyncOnGreen)
        );
    }
}
