//! The settings of a component analog output built by [`AnalogRenderer`](crate::analog_out::AnalogRenderer):
//! the raster, signal form and sync, the horizontal detail (pure analog or a DAC's pixels),
//! the aspect, the scaling and the rate conversion.
//!
//! `input.analog_video` (in mrvs-io) and `convert.dac` both use them, so a DAC box has the same
//! options as the Analog Video Source.

use mrvs_core::Rational;
use mrvs_core::module::{
    EnumOption, LEVELS, Macro, ModuleError, ParamHints, ParamKind, ParamSpec, ParamValue, Params,
    Quality, Unit, When, hint, levels, row,
};
use mrvs_core::signal::{AnalogFormat, SignalForm, SyncType};
use mrvs_core::standards::{HdRate, HdScan, LineStandard, SampleRate};

use super::opt;
use crate::analog_out::{
    AnalogSpec, Dac, Horizontal, Shape, default_bandwidths, default_multiplier,
};
use crate::colour::Monochrome;
use crate::digital::aspect::{ASPECT_4_3, ASPECT_16_9};
use crate::digital::{Fit, ParConvention, RateMode, Scaling};

/// The rasters: the digital source's SD/HD presets that have an analog line standard, and the
/// 15 kHz progressive ones.
pub const RASTERS: &[EnumOption] = &[
    opt("480i", "525 lines, 59.94i (480i)"),
    opt("576i", "625 lines, 50i (576i)"),
    opt("240p", "240p (262 lines, 60.05 Hz)"),
    opt("288p", "288p (312 lines, 50.08 Hz)"),
    opt("720p50", "720p 50"),
    opt("720p59.94", "720p 59.94"),
    opt("1080i50", "1080i 50"),
    opt("1080i59.94", "1080i 59.94"),
    opt("1080p23.976", "1080p 23.976"),
    opt("1080p25", "1080p 25"),
    opt("1080p29.97", "1080p 29.97"),
    opt("1080p50", "1080p 50"),
    opt("1080p59.94", "1080p 59.94"),
];

const SAMPLE_RATES: &[EnumOption] = &[
    opt("auto", "Auto (×4 SD, ×2 HD)"),
    opt("1", "×1 (13.5 / 74.25 MHz)"),
    opt("2", "×2"),
    opt("4", "×4"),
    opt("8", "×8"),
];

const SYNCS: &[EnumOption] = &[
    opt("embedded", "On Y / all of RGB (tri-level on HD)"),
    opt("sync_on_green", "Sync on green (RGB)"),
    opt("separate", "Separate composite sync channel (RGBS)"),
    opt("separate_hv", "Separate H and V sync channels (RGBHV)"),
];

const MONOCHROME: &[EnumOption] = &[
    opt("off", "Off (colour)"),
    opt("luma", "B/W: luma (BT.601 / BT.709)"),
    opt(
        "orthochromatic",
        "B/W: orthochromatic (red-blind, approximate)",
    ),
    opt("panchromatic", "B/W: panchromatic (approximate)"),
    opt("custom", "B/W: custom weights"),
];

const MODES: &[EnumOption] = &[
    opt("analog", "Pure analog (bandwidth only)"),
    opt("dac", "DAC (pixels at a dot clock)"),
];

const FILTERS: &[EnumOption] = &[
    opt("gaussian", "Gaussian (no ringing)"),
    opt("sharp", "Sharp (rings on edges)"),
];

/// DAC presets: (id, label, width, dot clock in MHz). `hd` uses the raster's own clock.
const DOT_CLOCKS: &[(&str, &str, u32, f64)] = &[
    ("256", "256 px at 5.37 MHz", 256, 5.369_317_5),
    ("320", "320 px at 6.71 MHz", 320, 6.711_646_9),
    ("384", "384 px at 8.00 MHz", 384, 8.0),
    ("512", "512 px at 10.74 MHz", 512, 10.738_635),
    (
        "640",
        "640 px at 12.27 MHz (square pixels, 525)",
        640,
        12.272_727,
    ),
    ("720", "720 px at 13.5 MHz", 720, 13.5),
    ("hd", "HD: every sample at 74.25 MHz", 0, 0.0),
    ("custom", "Custom (width and dot clock)", 0, 0.0),
];

const DOT_CLOCK_OPTIONS: &[EnumOption] = &[
    opt(DOT_CLOCKS[0].0, DOT_CLOCKS[0].1),
    opt(DOT_CLOCKS[1].0, DOT_CLOCKS[1].1),
    opt(DOT_CLOCKS[2].0, DOT_CLOCKS[2].1),
    opt(DOT_CLOCKS[3].0, DOT_CLOCKS[3].1),
    opt(DOT_CLOCKS[4].0, DOT_CLOCKS[4].1),
    opt(DOT_CLOCKS[5].0, DOT_CLOCKS[5].1),
    opt(DOT_CLOCKS[6].0, DOT_CLOCKS[6].1),
    opt(DOT_CLOCKS[7].0, DOT_CLOCKS[7].1),
];

pub const ASPECTS: &[EnumOption] = &[opt("auto", "Auto"), opt("4_3", "4:3"), opt("16_9", "16:9")];

const FITS: &[EnumOption] = &[
    opt("auto", "Auto (pad; a DAC fills its pixels)"),
    opt("pad", "Pad (letterbox or pillarbox)"),
    opt("crop", "Crop (centre-cut)"),
    opt("14_9", "14:9 (part crop, part pad)"),
    opt("stretch", "Stretch"),
];

const SCALINGS: &[EnumOption] = &[
    opt("bicubic", "Bicubic"),
    opt("bilinear", "Bilinear"),
    opt("nearest", "Nearest"),
    opt("lanczos", "Lanczos (3 lobes)"),
];

const CONVENTIONS: &[EnumOption] = &[
    opt("itu", "ITU: 704 active samples (BT.601)"),
    opt("mpeg", "MPEG/DVD: all 720 samples"),
];

const RATE_MODES: &[EnumOption] = &[
    opt("drop_dup", "Drop or repeat frames"),
    opt("blend", "Blend neighbouring frames"),
    opt("pulldown", "Per field (2:3 pulldown, bob)"),
    opt("speed", "Keep every frame (speed up or slow down)"),
];

fn choice(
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

fn number(
    id: &'static str,
    name: &'static str,
    description: &'static str,
    group: &'static str,
    advanced: bool,
    (min, max, unit): (f64, f64, Unit),
    default: f64,
) -> ParamSpec {
    ParamSpec {
        id,
        name,
        description,
        group,
        advanced,
        kind: ParamKind::Float { min, max, unit },
        default: ParamValue::Float(default),
        hints: ParamHints::default(),
    }
}

fn int(
    id: &'static str,
    name: &'static str,
    description: &'static str,
    group: &'static str,
    advanced: bool,
    (min, max, unit): (i64, i64, Unit),
    default: i64,
) -> ParamSpec {
    ParamSpec {
        id,
        name,
        description,
        group,
        advanced,
        kind: ParamKind::Int { min, max, unit },
        default: ParamValue::Int(default),
        hints: ParamHints::default(),
    }
}

fn bandwidth(id: &'static str, name: &'static str) -> ParamSpec {
    number(
        id,
        name,
        "The −3 dB bandwidth (0: auto, 5.5 MHz luma and 2.75 MHz colour difference on SD, 30 \
         and 15 MHz on HD, 60 and 30 on 1080p50/60; R, G and B get the luma figure).",
        "Horizontal",
        false,
        (0.0, 100.0, Unit::MHz),
        0.0,
    )
}

pub fn scaling_param() -> ParamSpec {
    choice(
        "scaling",
        "Scaling",
        "The resampling kernel. Bilinear, bicubic and Lanczos are widened when downscaling, so \
         nothing aliases; nearest doesn't filter. Lanczos is the sharpest and rings a little.",
        "Scaling and aspect",
        false,
        SCALINGS,
        "bicubic",
    )
}

pub fn pan_param() -> ParamSpec {
    number(
        "pan",
        "Pan",
        "Where a crop is taken: −1 left or top, 0 centre, 1 right or bottom.",
        "Scaling and aspect",
        false,
        (-1.0, 1.0, Unit::None),
        0.0,
    )
}

pub fn convention_param() -> ParamSpec {
    choice(
        "par_convention",
        "SD pixel aspect",
        "Which part of a 720-sample SD line the aspect ratio refers to: the 704-sample active \
         picture (BT.601, so a 4:3 picture is 704 wide) or all 720 (MPEG and DVD).",
        "Scaling and aspect",
        false,
        CONVENTIONS,
        "itu",
    )
}

/// `rate_conversion` and `anti_flicker`.
pub fn timing_params() -> Vec<ParamSpec> {
    vec![
        choice(
            "rate_conversion",
            "Rate conversion",
            "How frames are made at another frame rate or scan: drop or repeat whole frames, \
             blend neighbours, per field (2:3 pulldown for 23.976 → 59.94i; one field per \
             frame for interlaced → progressive), or keep every frame and play it at the new \
             rate (PAL speed-up: 24 → 25 runs 4% fast).",
            "Timing",
            false,
            RATE_MODES,
            "drop_dup",
        ),
        number(
            "anti_flicker",
            "Anti-flicker",
            "Vertical filtering when fields are cut from progressive frames (0 off, 1 full), \
             against interline twitter.",
            "Timing",
            false,
            (0.0, 1.0, Unit::None),
            0.5,
        ),
    ]
}

pub fn aspect_of(id: &str) -> Option<Rational> {
    match id {
        "4_3" => Some(ASPECT_4_3),
        "16_9" => Some(ASPECT_16_9),
        _ => None,
    }
}

pub fn fit_of(id: &str) -> Option<Fit> {
    match id {
        "pad" => Some(Fit::Pad),
        "crop" => Some(Fit::Crop),
        "14_9" => Some(Fit::Pad14x9),
        "stretch" => Some(Fit::Stretch),
        _ => None,
    }
}

pub fn scaling_of(id: &str) -> Scaling {
    match id {
        "nearest" => Scaling::Nearest,
        "bilinear" => Scaling::Bilinear,
        "lanczos" => Scaling::Lanczos,
        _ => Scaling::Bicubic,
    }
}

pub fn convention_of(id: &str) -> ParConvention {
    if id == "mpeg" {
        ParConvention::Mpeg
    } else {
        ParConvention::Itu
    }
}

pub fn rate_of(id: &str) -> RateMode {
    match id {
        "blend" => RateMode::Blend,
        "pulldown" => RateMode::PerField,
        "speed" => RateMode::Speed,
        _ => RateMode::DropDup,
    }
}

/// What differs between the modules that use [`params`].
#[derive(Debug, Clone, Copy)]
pub struct Variant {
    /// The `raster` options and default.
    pub rasters: &'static [EnumOption],
    pub default_raster: &'static str,
    pub raster_description: &'static str,
    /// The `form` options (the default is the first) and their description.
    pub forms: &'static [EnumOption],
    pub form_description: &'static str,
}

/// The parameters from `raster` to `anti_flicker`.
pub fn params(variant: &Variant) -> Vec<ParamSpec> {
    let mut params = vec![
        choice(
            "raster",
            "Raster",
            variant.raster_description,
            "Raster",
            false,
            variant.rasters,
            variant.default_raster,
        ),
        int(
            "lines",
            "Lines (240p/288p)",
            "Lines per frame for 240p (250–270, normally 262) and 288p (300–320, normally \
             312); 0 is the normal count.",
            "Raster",
            true,
            (0, 320, Unit::Lines),
            0,
        ),
        choice(
            "sample_rate",
            "Sample rate",
            "Samples per second of the analog signal, as a multiple of 13.5 MHz (SD) or the HD \
             clock. A bandwidth needs at least four times its value.",
            "Raster",
            true,
            SAMPLE_RATES,
            "auto",
        ),
        choice(
            "form",
            "Signal",
            variant.form_description,
            "Signal",
            false,
            variant.forms,
            variant.forms[0].id,
        ),
        choice(
            "sync",
            "Sync",
            "Where sync goes: on Y (all of R, G, B; tri-level on every channel for HD), on \
             green only, or on a separate channel.",
            "Signal",
            false,
            SYNCS,
            "embedded",
        ),
        choice(
            "monochrome",
            "Black and white",
            "Renders the picture in B/W: luma only (Pb = Pr = 0, or R = G = B). Luma is a colour \
             signal with its colour taken away; orthochromatic and panchromatic weigh the \
             scene's light as early tubes and film did (orthochromatic is blind to red, so reds \
             go dark and blues light). Encode it with a B/W system for a burst-less signal.",
            "Signal",
            false,
            MONOCHROME,
            "off",
        ),
        number(
            "mono_red",
            "B/W weight: red",
            "Custom B/W: the weight of the scene's red light (the three are scaled to sum to 1).",
            "Signal",
            true,
            (0.0, 1.0, Unit::None),
            0.2126,
        ),
        number(
            "mono_green",
            "B/W weight: green",
            "Custom B/W: the weight of the scene's green light.",
            "Signal",
            true,
            (0.0, 1.0, Unit::None),
            0.7152,
        ),
        number(
            "mono_blue",
            "B/W weight: blue",
            "Custom B/W: the weight of the scene's blue light.",
            "Signal",
            true,
            (0.0, 1.0, Unit::None),
            0.0722,
        ),
        choice(
            "mode",
            "Horizontal",
            "Pure analog: no pixels, only bandwidth. DAC: a digital picture of a set width at a \
             dot clock, held and filtered; with enough bandwidth the pixels stay visible.",
            "Horizontal",
            false,
            MODES,
            "analog",
        ),
        bandwidth("bandwidth_1", "Bandwidth Y / R"),
        bandwidth("bandwidth_2", "Bandwidth Pb / G"),
        bandwidth("bandwidth_3", "Bandwidth Pr / B"),
        number(
            "bandwidth_share",
            "Bandwidth share",
            "Every channel's bandwidth as a share of the standard's (the auto figures), so it \
             means the same on SD and HD; 100 %: the standard's. A channel's own bandwidth, \
             where narrower, applies instead.",
            "Horizontal",
            false,
            (10.0, 100.0, Unit::Percent),
            100.0,
        ),
        choice(
            "filter",
            "Filter shape",
            "Gaussian rolls off gently without ringing; sharp is a steep reconstruction filter \
             that rings on edges.",
            "Horizontal",
            false,
            FILTERS,
            "gaussian",
        ),
        choice(
            "dot_clock",
            "DAC pixels",
            "The DAC's width and dot clock (custom: set them below).",
            "DAC",
            false,
            DOT_CLOCK_OPTIONS,
            "320",
        ),
        int(
            "dac_width",
            "Width",
            "Custom DAC: pixels per line.",
            "DAC",
            false,
            (16, 4096, Unit::Samples),
            320,
        ),
        number(
            "dot_clock_mhz",
            "Dot clock",
            "Custom DAC: the pixel clock.",
            "DAC",
            false,
            (1.0, 150.0, Unit::MHz),
            6.711_646_9,
        ),
        int(
            "dac_height",
            "Height",
            "Picture rows, centred in the active lines (0: all of them).",
            "DAC",
            false,
            (0, 1080, Unit::Lines),
            0,
        ),
        number(
            "h_offset_us",
            "Horizontal position",
            "Moves the picture right (or left, negative) from the centre of the line.",
            "DAC",
            true,
            (-10.0, 10.0, Unit::Microseconds),
            0.0,
        ),
        int(
            "dac_bits",
            "Bit depth",
            "Quantises each channel to this many bits (0: ideal).",
            "DAC",
            true,
            (0, 12, Unit::None),
            0,
        ),
        number(
            "level_error_pct",
            "Level error",
            "The DAC's output level error: white comes out this much too high (or low).",
            "DAC",
            true,
            (-20.0, 20.0, Unit::Percent),
            0.0,
        ),
        number(
            "glitch_pvs",
            "Glitch energy (pV·s)",
            "The impulse at a code transition where every bit toggles; others scale with the \
             bits that change.",
            "DAC",
            true,
            (0.0, 10_000.0, Unit::None),
            0.0,
        ),
        choice(
            "aspect",
            "Aspect",
            "The picture's shape on the line: 4:3, or 16:9 (anamorphic on SD). Auto: 4:3 on SD, \
             16:9 on HD (HD is always 16:9).",
            "Scaling and aspect",
            false,
            ASPECTS,
            "auto",
        ),
        choice(
            "fit",
            "Fit",
            "How a picture of another shape fits: padded, cropped, the 14:9 broadcast \
             compromise, or stretched. Auto pads, except that a DAC's picture fills its pixels.",
            "Scaling and aspect",
            false,
            FITS,
            "auto",
        ),
        scaling_param(),
        pan_param(),
        convention_param(),
    ];
    params.extend(timing_params());
    hints(&mut params);
    params
}

/// When the analog parameters apply: the DAC's in DAC mode (its width and clock only for a
/// custom DAC), the custom B/W weights for custom B/W, the line count on 240p and 288p, the pan
/// when the picture is cropped; and what their 0s mean.
fn hints(p: &mut [ParamSpec]) {
    const DAC: When = When::Is("mode", &["dac"]);
    const CUSTOM_DAC: When = When::All(&[DAC, When::Is("dot_clock", &["custom"])]);
    hint(p, &["raster", "form", "mode"], |s| s.key());
    hint(
        p,
        &[
            "dot_clock",
            "dac_height",
            "h_offset_us",
            "dac_bits",
            "level_error_pct",
            "glitch_pvs",
        ],
        |s| s.only_when(DAC),
    );
    hint(p, &["dot_clock"], |s| s.key());
    hint(p, &["dac_width", "dot_clock_mhz"], |s| {
        s.only_when(CUSTOM_DAC)
    });
    hint(p, &["mono_red", "mono_green", "mono_blue"], |s| {
        s.only_when(When::Is("monochrome", &["custom"]))
    });
    // The DAC's auto raster may be 240p or 288p, from its input.
    let auto = p.iter().any(|s| {
        s.id == "raster" && matches!(s.kind, ParamKind::Enum { options } if options.iter().any(|o| o.id == "auto"))
    });
    let low = if auto {
        When::Is("raster", &["auto", "240p", "288p"])
    } else {
        When::Is("raster", &["240p", "288p"])
    };
    hint(p, &["lines"], |s| {
        s.only_when(low).special(0.0, "the normal count")
    });
    hint(p, &["bandwidth_1", "bandwidth_2", "bandwidth_3"], |s| {
        s.special(0.0, "auto")
    });
    hint(p, &["bandwidth_share"], |s| {
        s.special(100.0, "the standard's")
            .looks_like("The whole picture goes soft: outlines, then everything but large shapes.")
            .cause(
                "A source with little detail to give: a VCR's playback, a cheap camera or \
                 converter, a long or poor link.",
            )
            .guide(&[
                (20.0, "very soft: only large shapes stay sharp"),
                (40.0, "like a VCR's playback"),
                (60.0, "soft: small text blurred"),
                (85.0, "fine detail just softened"),
            ])
    });
    hint(p, &["dac_height"], |s| {
        s.special(0.0, "all the active lines")
    });
    const DAC_CAUSE: &str = "The converter in a console, home computer or graphics card: early \
                             ones had few bits and no deglitching.";
    hint(p, &["dac_bits"], |s| {
        s.special(0.0, "ideal")
            .typical(4.0, 10.0)
            .looks_like("Smooth gradients break into flat steps (banding).")
            .cause(DAC_CAUSE)
            .guide(&[
                (3.0, "a few flat steps for every gradient"),
                (5.0, "banding in gradients"),
                (7.0, "smooth"),
            ])
    });
    hint(p, &["level_error_pct"], |s| {
        s.typical(-5.0, 5.0)
            .looks_like("The whole picture too bright (whites hot) or too dim.")
            .cause(DAC_CAUSE)
    });
    hint(p, &["glitch_pvs"], |s| {
        s.looks_like("Fine ticks along gradients, where many bits change at once.")
            .cause(DAC_CAUSE)
            .guide(&[
                (1000.0, "nothing to see"),
                (3000.0, "faint ticks along gradients"),
                (10000.0, "gradients striped with glitches"),
            ])
    });
    hint(p, &["pan"], |s| {
        s.only_when(When::Is("fit", &["crop", "14_9"]))
    });
    hint(p, &["anti_flicker"], |s| s.special(0.0, "off"));
    // Sync on green needs RGB; separate sync channels need a component signal.
    hint(p, &["sync"], |s| {
        s.option_only_when("sync_on_green", When::Is("form", &["rgb"]))
            .option_only_when("separate", When::Is("form", &["ypbpr", "rgb"]))
            .option_only_when("separate_hv", When::Is("form", &["ypbpr", "rgb"]))
    });
}

/// Simple mode's scales (#142): the bandwidth and the DAC's quality.
pub fn macros() -> Vec<Macro> {
    vec![bandwidth_macro(), dac_macro()]
}

/// The bandwidth as a share of the standard's, so a level means the same on SD and HD (and on
/// the DAC's `auto` raster, unknown until the input arrives).
fn bandwidth_macro() -> Macro {
    Macro {
        id: "bandwidth",
        name: "Bandwidth",
        description: "How much horizontal detail the signal keeps: the standard's full band, \
                      down to a fifth of it (on SD, 5.5 MHz down to 1.1 MHz).",
        levels: levels([
            ("Full", "The standard's full band: as sharp as it gets."),
            ("Fine", "Fine detail just softened."),
            ("Slightly soft", "Slightly soft fine detail."),
            ("Soft", "Soft: small text and fine detail blurred."),
            ("Softer", "Soft outlines."),
            (
                "VCR-like",
                "Like a VCR's playback: soft outlines, little fine detail.",
            ),
            ("Blurry", "Blurry outlines."),
            ("Very blurry", "Very soft: only large shapes stay sharp."),
        ]),
        params: &["bandwidth_share"],
        values: |params, level| {
            // 100 %: the standard's (or the channels' own).
            const SHARE: [f64; LEVELS] = [100.0, 85.0, 70.0, 60.0, 50.0, 40.0, 30.0, 20.0];
            row(params, &["bandwidth_share"], &[SHARE[level]])
        },
    }
}

/// The DAC's own faults, with the DAC horizontal mode: too few bits, a level error and
/// glitches at code transitions. Level 0 is the default (ideal).
fn dac_macro() -> Macro {
    Macro {
        id: "dac",
        name: "DAC quality",
        description: "With the DAC horizontal mode, the converter's own faults: too few bits \
                      (banding), a level error (whites too bright) and glitches where codes \
                      change (ticks along gradients), from an ideal one to an early home \
                      computer's.",
        levels: levels([
            ("Ideal", "No faults."),
            ("Studio", "10 bits: no visible banding."),
            ("Good", "8 bits: smooth."),
            ("Consumer", "Smooth; whites a little bright."),
            ("Cheap", "Faint banding in the smoothest gradients."),
            (
                "Early",
                "Banding in gradients, faint ticks along them; whites too bright.",
            ),
            ("Crude", "Clear steps in every gradient, ticks along them."),
            (
                "Ruined",
                "A few flat steps for every gradient, striped with glitches; black tinted.",
            ),
        ]),
        params: DAC_MACRO,
        values: |p, level| {
            // Bits 0: ideal. Glitches show from about 3000 pV·s, along gradients.
            const ROWS: [[f64; 3]; LEVELS] = [
                [0.0, 0.0, 0.0],
                [10.0, 0.0, 0.0],
                [8.0, 1.0, 0.0],
                [7.0, 2.0, 300.0],
                [6.0, 3.0, 1000.0],
                [5.0, 5.0, 2500.0],
                [4.0, 7.0, 5000.0],
                [3.0, 10.0, 10000.0],
            ];
            row(p, DAC_MACRO, &ROWS[level])
        },
    }
}

const DAC_MACRO: &[&str] = &["dac_bits", "level_error_pct", "glitch_pvs"];

/// The line standard the `raster` and `lines` params name; `None` for a raster id that isn't
/// one of [`RASTERS`] (such as the DAC's `auto`).
pub fn standard(params: &Params) -> Option<LineStandard> {
    standard_of(params.enum_id("raster"), params.i64("lines"))
}

fn standard_of(id: &str, lines: i64) -> Option<LineStandard> {
    let hd1080 = |rate, scan| LineStandard::Hd1080 { rate, scan };
    let custom = |default: u16| if lines > 0 { lines as u16 } else { default };
    Some(match id {
        "480i" => LineStandard::Sd525,
        "576i" => LineStandard::Sd625,
        "240p" => LineStandard::P240 { lines: custom(262) },
        "288p" => LineStandard::P288 { lines: custom(312) },
        "720p50" => LineStandard::Hd720 { rate: HdRate::R50 },
        "720p59.94" => LineStandard::Hd720 {
            rate: HdRate::R59_94,
        },
        "1080i50" => hd1080(HdRate::R25, HdScan::Interlaced),
        "1080i59.94" => hd1080(HdRate::R29_97, HdScan::Interlaced),
        "1080p23.976" => hd1080(HdRate::R23_976, HdScan::Progressive),
        "1080p25" => hd1080(HdRate::R25, HdScan::Progressive),
        "1080p29.97" => hd1080(HdRate::R29_97, HdScan::Progressive),
        "1080p50" => hd1080(HdRate::R50, HdScan::Progressive),
        "1080p59.94" => hd1080(HdRate::R59_94, HdScan::Progressive),
        _ => return None,
    })
}

/// The analog spec `params` describe on `standard`. `form` `rgb` renders RGB; any other
/// renders YPbPr. An `auto` sample rate follows `quality` ([`Quality::multiplier`]).
pub fn spec(
    params: &Params,
    standard: LineStandard,
    quality: Quality,
) -> Result<AnalogSpec, ModuleError> {
    let e = |id| params.enum_id(id);
    standard.validate()?;
    let form = match e("form") {
        "rgb" => SignalForm::Rgb,
        _ => SignalForm::YPbPr,
    };
    let base = AnalogFormat::component(standard, form, 1);
    let sync = match e("sync") {
        "sync_on_green" if form != SignalForm::Rgb => {
            return Err(ModuleError::Other("sync on green needs `form` rgb".into()));
        }
        "sync_on_green" => SyncType::SyncOnGreen,
        "separate" => SyncType::Separate,
        "separate_hv" => SyncType::SeparateHv,
        _ => base.sync,
    };
    let multiplier = e("sample_rate")
        .parse()
        .unwrap_or_else(|_| quality.multiplier(default_multiplier(standard)));
    let format = AnalogFormat {
        sync,
        sample_rate: SampleRate::for_standard(standard, multiplier),
        ..base
    };
    format.validate()?;
    let defaults = default_bandwidths(standard, form);
    let mut bandwidth_mhz = defaults;
    for (k, id) in ["bandwidth_1", "bandwidth_2", "bandwidth_3"]
        .iter()
        .enumerate()
    {
        let v = params.f64(id);
        if v > 0.0 {
            bandwidth_mhz[k] = v;
        }
    }
    // Below 100 % only, so a channel set wider than the standard keeps its figure.
    let share = params.f64("bandwidth_share") / 100.0;
    if share < 1.0 {
        for (b, d) in bandwidth_mhz.iter_mut().zip(defaults) {
            *b = b.min(d * share);
        }
    }
    let horizontal = match e("mode") {
        "dac" => {
            let (width, dot_clock_mhz) = match e("dot_clock") {
                "custom" => (params.i64("dac_width") as u32, params.f64("dot_clock_mhz")),
                "hd" => {
                    let d = standard.digital_timing();
                    (d.active, standard.native_clock().hz().to_f64() / 1e6)
                }
                id => DOT_CLOCKS
                    .iter()
                    .find(|c| c.0 == id)
                    .map(|c| (c.2, c.3))
                    .ok_or_else(|| ModuleError::Other(format!("unknown dot clock `{id}`")))?,
            };
            let height = params.i64("dac_height");
            Horizontal::Dac(Dac {
                width,
                height: (height > 0).then_some(height as u32),
                dot_clock_mhz,
                h_offset_us: params.f64("h_offset_us"),
                bits: params.i64("dac_bits") as u8,
                level_error: params.f64("level_error_pct") / 100.0,
                glitch_pvs: params.f64("glitch_pvs"),
            })
        }
        _ => Horizontal::Analog,
    };
    let aspect = match aspect_of(e("aspect")) {
        Some(a) => a,
        None if standard.is_hd() => ASPECT_16_9,
        None => ASPECT_4_3,
    };
    Ok(AnalogSpec {
        format,
        horizontal,
        bandwidth_mhz,
        shape: match e("filter") {
            "sharp" => Shape::Sharp,
            _ => Shape::Gaussian,
        },
        aspect,
        fit: fit_of(e("fit")),
        pan: params.f64("pan"),
        convention: convention_of(e("par_convention")),
        scaling: scaling_of(e("scaling")),
        rate: rate_of(e("rate_conversion")),
        anti_flicker: params.f64("anti_flicker"),
        monochrome: monochrome(params)?,
    })
}

/// The B/W rendering `params` set (`None`: colour).
fn monochrome(params: &Params) -> Result<Option<Monochrome>, ModuleError> {
    let spectral = |w| {
        Monochrome::spectral(w)
            .map(Some)
            .map_err(ModuleError::Other)
    };
    match params.enum_id("monochrome") {
        "luma" => Ok(Some(Monochrome::Luma)),
        "orthochromatic" => spectral(Monochrome::ORTHOCHROMATIC),
        "panchromatic" => spectral(Monochrome::PANCHROMATIC),
        "custom" => spectral([
            params.f64("mono_red"),
            params.f64("mono_green"),
            params.f64("mono_blue"),
        ]),
        _ => Ok(None),
    }
}
