//! The modules of this crate, for the pipeline graph:
//!
//! - `input.test_pattern`: a pattern as `[DIGITAL-VIDEO]` frames on a digital raster.
//! - `input.analog_test_pattern`: a pattern as complete `[ANALOG-VIDEO]` fields (sync, blanking,
//!   burst and picture) in composite, S-Video, YPbPr or RGB.
//! - `signal.composite` and `signal.svideo` ([`composite`]): the composite and S-Video encoder
//!   and link.
//! - `signal.ypbpr` and `signal.rgb` ([`component`]): component conversion, levels, sync and
//!   link errors.
//! - `signal.rf` ([`rf`]): the RF modulator ([`crate::rf`]) and the channel's level.
//! - `convert.a2a` ([`a2a`]): any signal form to any other (RF receiver, encoder, Y/C
//!   separator, decoder, transcoder).
//! - `convert.adc` ([`adc`]): `[ANALOG-VIDEO]` to `[DIGITAL-VIDEO]` Y'CbCr 4:4:4 ([`crate::adc`]), receiving
//!   RF and decoding composite and S-Video first.
//! - `convert.standards_converter` ([`analog_standards`]): NTSC ↔ PAL ↔ SECAM, transcoding
//!   on the same lines or converting between 525/59.94 and 625/50 through a field store.
//! - `convert.dac` ([`dac`]): `[DIGITAL-VIDEO]` frames as an `[ANALOG-VIDEO]` signal in any form, with the
//!   Analog Video Source's settings ([`analog`]).
//! - `utility.tbc` ([`tbc`]): the time-base corrector and frame synchroniser ([`crate::tbc`]).
//! - `utility.crop_pad` ([`crop`]) and `utility.resize` ([`resize`]): pixel-exact cropping and
//!   padding, and scaling, of `[DIGITAL-VIDEO]` frames.
//! - `utility.standards_converter` ([`standards`]): 50 ↔ 59.94 Hz standards conversion
//!   ([`crate::digital::standards`]).
//! - `signal.audio_line` ([`audio_line`]): the analog audio cable between two machines: levels
//!   and their mismatch, clipping, polarity, crosstalk, mono summing, bandwidth, noise and hum.
//! - `utility.audio_conform` ([`audio_conform`]): audio re-cut to another video rate, played
//!   faster or slower (the PAL speed-up).
//!
//! The pattern sources draw the same continuous pattern definitions ([`crate::pattern`]), are
//! deterministic and know how many units they will produce. Each has an `audio` output with a
//! test tone ([`crate::tone`]) in blocks at its unit rate, made only when connected.

pub mod a2a;
pub mod adc;
pub mod analog;
pub mod analog_standards;
pub mod audio_conform;
pub mod audio_convert;
pub mod audio_line;
pub mod component;
pub mod composite;
pub mod crop;
pub mod dac;
mod pattern_audio;
pub mod resize;
pub mod rf;
pub mod settings;
pub mod standards;
pub mod tbc;

use mrvs_core::Rational;
use mrvs_core::module::{
    Category, Connections, Context, EnumOption, Flow, Module, ModuleDescriptor, ModuleError,
    Outputs, ParamHints, ParamKind, ParamSpec, ParamValue, Params, PortSpec, Ports, Registry,
    RegistryError, Setup, TimeRange, Unit, When, hint,
};
use mrvs_core::signal::{AnalogFormat, Signal, SignalForm, SignalFormat, SignalKind, SyncType};
use mrvs_core::standards::{ColorSystem, Levels, LineStandard, SampleRate};

use crate::generate::{DigitalRaster, check_analog, render_field, render_frame};
use crate::pattern::{Channel, Family, Pattern};
use crate::tone::Flash;
use pattern_audio::{PatternAudio, audio_params, flash_hint, flash_param, presets};

pub const DIGITAL_TYPE_ID: &str = "input.test_pattern";
pub const ANALOG_TYPE_ID: &str = "input.analog_test_pattern";

/// The analog test pattern's default sample rate, × 13.5 MHz.
const DEFAULT_MULTIPLIER: u32 = 4;

/// Registers the module types of this crate.
pub fn register(registry: &mut Registry) -> Result<(), RegistryError> {
    registry.register(digital_descriptor())?;
    registry.register(analog_descriptor())?;
    registry.register(composite::descriptor(composite::Kind::Composite))?;
    registry.register(composite::descriptor(composite::Kind::SVideo))?;
    registry.register(component::descriptor(component::Kind::YPbPr))?;
    registry.register(component::descriptor(component::Kind::Rgb))?;
    registry.register(rf::descriptor())?;
    registry.register(a2a::descriptor())?;
    registry.register(adc::descriptor())?;
    registry.register(dac::descriptor())?;
    registry.register(audio_convert::adc_descriptor())?;
    registry.register(audio_convert::dac_descriptor())?;
    registry.register(audio_line::descriptor())?;
    registry.register(analog_standards::descriptor())?;
    registry.register(tbc::descriptor())?;
    registry.register(crop::descriptor())?;
    registry.register(resize::descriptor())?;
    registry.register(standards::descriptor())?;
    registry.register(audio_conform::descriptor())?;
    Ok(())
}

/// An enum option, for [`ParamKind::Enum`] lists.
pub const fn opt(id: &'static str, label: &'static str) -> EnumOption {
    EnumOption { id, label }
}

const PATTERNS: &[EnumOption] = &[
    opt("smpte_bars", "SMPTE colour bars"),
    opt("ebu_bars", "EBU 100/0/75/0 bars"),
    opt("multiburst", "Multiburst (luma)"),
    opt("chroma_multiburst", "Multiburst (chroma)"),
    opt("sweep", "Sweep (luma)"),
    opt("chroma_sweep", "Sweep (chroma)"),
    opt("pulse_bar", "2T pulse, modulated pulse and bar"),
    opt("staircase", "Staircase"),
    opt("ramp", "Ramp"),
    opt("zone_plate", "Zone plate"),
    opt("flat", "Flat field"),
    opt("moving_edges", "Moving edges"),
    opt("flash", "Flash (A/V sync)"),
];

/// The digital raster options, in [`crate::generate::DIGITAL_RASTERS`] order (a test checks
/// they match).
const RASTERS: &[EnumOption] = &[
    opt("480i", "720×480 59.94i (BFF)"),
    opt("480p", "720×480 59.94p"),
    opt("576i", "720×576 50i (TFF)"),
    opt("576p", "720×576 50p"),
    opt("720p50", "1280×720 50p"),
    opt("720p59.94", "1280×720 59.94p"),
    opt("1080i50", "1920×1080 50i (TFF)"),
    opt("1080i59.94", "1920×1080 59.94i (TFF)"),
    opt("1080p23.976", "1920×1080 23.976p"),
    opt("1080p25", "1920×1080 25p"),
    opt("1080p29.97", "1920×1080 29.97p"),
    opt("1080p50", "1920×1080 50p"),
    opt("1080p59.94", "1920×1080 59.94p"),
];

const MODELS: &[EnumOption] = &[opt("ycbcr", "Y'CbCr 4:4:4"), opt("rgb", "R'G'B'")];

const STANDARDS: &[EnumOption] = &[
    opt("525", "525 lines, 59.94 Hz interlaced"),
    opt("625", "625 lines, 50 Hz interlaced"),
    opt("240p", "240p (262 lines, no half line)"),
    opt("288p", "288p (312 lines, no half line)"),
];

const FORMS: &[EnumOption] = &[
    opt("composite", "Composite (CVBS)"),
    opt("svideo", "S-Video (Y/C)"),
    opt("ypbpr", "Component YPbPr"),
    opt("rgb", "RGB"),
    opt("rf", "RF (system auto, 70 dBµV)"),
];

pub(crate) const SYSTEMS: &[EnumOption] = &[
    opt("ntsc_m", "NTSC-M (7.5 IRE setup)"),
    opt("ntsc_j", "NTSC-J (no setup)"),
    opt("pal", "PAL-B/G/D/K/I"),
    opt("pal_m", "PAL-M"),
    opt("pal_n", "PAL-N"),
    opt("pal_60", "PAL-60 (PAL at 4.43 MHz on 525 lines)"),
    opt("ntsc_443", "NTSC-4.43 (NTSC at 4.43 MHz on 525 lines)"),
    opt("ntsc_50", "NTSC-50 (NTSC at 3.58 MHz on 625 lines)"),
    opt("secam", "SECAM-B/G/D/K/L (625 lines)"),
    opt("mono_525", "B/W, 525 lines (RS-170, 7.5 IRE setup)"),
    opt("mono_625", "B/W, 625 lines"),
];

/// The colour system of a `system` option id.
pub(crate) fn system_of(id: &str) -> Option<ColorSystem> {
    Some(match id {
        "ntsc_m" => ColorSystem::NtscM,
        "ntsc_j" => ColorSystem::NtscJ,
        "pal" => ColorSystem::Pal,
        "pal_m" => ColorSystem::PalM,
        "pal_n" => ColorSystem::PalN,
        "pal_60" => ColorSystem::Pal60,
        "ntsc_443" => ColorSystem::Ntsc443,
        "ntsc_50" => ColorSystem::Ntsc50,
        "secam" => ColorSystem::Secam,
        "mono_525" => ColorSystem::Mono525,
        "mono_625" => ColorSystem::Mono625,
        _ => return None,
    })
}

const SYNCS: &[EnumOption] = &[
    opt("embedded", "On CVBS / Y / all of RGB"),
    opt("sync_on_green", "Sync on green (RGB)"),
    opt("separate", "Separate composite sync channel (RGBS)"),
    opt("separate_hv", "Separate H and V sync channels (RGBHV)"),
];

fn float(
    id: &'static str,
    name: &'static str,
    description: &'static str,
    (min, max, unit): (f64, f64, Unit),
    default: f64,
) -> ParamSpec {
    ParamSpec {
        id,
        name,
        description,
        group: "Pattern",
        advanced: false,
        kind: ParamKind::Float { min, max, unit },
        default: ParamValue::Float(default),
        hints: ParamHints::default(),
    }
}

fn choice(
    id: &'static str,
    name: &'static str,
    description: &'static str,
    group: &'static str,
    options: &'static [EnumOption],
    default: &str,
) -> ParamSpec {
    ParamSpec {
        id,
        name,
        description,
        group,
        advanced: false,
        kind: ParamKind::Enum { options },
        default: ParamValue::Enum(default.into()),
        hints: ParamHints::default(),
    }
}

/// The pattern and its parameters, shared by both sources. Every pattern's parameters are flat
/// (a pipeline file sets only those it needs); those of other patterns are ignored.
fn pattern_params() -> Vec<ParamSpec> {
    let mut params = vec![
        choice(
            "pattern",
            "Pattern",
            "The test signal.",
            "Pattern",
            PATTERNS,
            "smpte_bars",
        ),
        float(
            "sweep_max_mhz",
            "Sweep top",
            "Sweep: the frequency at the end of the line (0: 6 MHz SD, 30 MHz HD).",
            (0.0, 100.0, Unit::MHz),
            0.0,
        ),
        ParamSpec {
            id: "steps",
            name: "Steps",
            description: "Staircase: the number of steps from black to white.",
            group: "Pattern",
            advanced: false,
            kind: ParamKind::Int {
                min: 2,
                max: 20,
                unit: Unit::None,
            },
            default: ParamValue::Int(5),
            hints: ParamHints::default(),
        },
        ParamSpec {
            id: "modulated",
            name: "Modulated",
            description: "Staircase: add subcarrier (40 IRE p-p / 280 mV) on composite and \
                          S-Video, for differential gain and phase.",
            group: "Pattern",
            advanced: false,
            kind: ParamKind::Bool,
            default: ParamValue::Bool(false),
            hints: ParamHints::default(),
        },
        float(
            "zone_h_mhz",
            "Zone plate horizontal",
            "Zone plate: the frequency at the left and right edges (0: the video bandwidth).",
            (0.0, 100.0, Unit::MHz),
            0.0,
        ),
        float(
            "zone_v_cph",
            "Zone plate vertical",
            "Zone plate: cycles per picture height at the top and bottom (0: half the active \
             lines).",
            (0.0, 2000.0, Unit::None),
            0.0,
        ),
        float(
            "zone_speed",
            "Zone plate speed",
            "Zone plate: phase advance per field, in cycles (0: still).",
            (-1.0, 1.0, Unit::None),
            0.0,
        ),
        float(
            "flat_y",
            "Flat Y'",
            "Flat field: luma, 0 (black) to 1 (white).",
            (-0.1, 1.1, Unit::None),
            0.5,
        ),
        float(
            "flat_pb",
            "Flat Pb",
            "Flat field: blue colour difference, −0.5 to 0.5.",
            (-0.5, 0.5, Unit::None),
            0.0,
        ),
        float(
            "flat_pr",
            "Flat Pr",
            "Flat field: red colour difference, −0.5 to 0.5.",
            (-0.5, 0.5, Unit::None),
            0.0,
        ),
        float(
            "edge_speed_us",
            "Edge speed",
            "Moving edges: how far the edges move each field.",
            (-10.0, 10.0, Unit::Microseconds),
            0.5,
        ),
    ];
    params.push(flash_param());
    pattern_hints(&mut params);
    params
}

/// Each pattern's settings apply only to it; the pattern is the key mode.
fn pattern_hints(p: &mut [ParamSpec]) {
    let only = |pattern: &'static [&'static str]| {
        move |s: ParamSpec| s.only_when(When::Is("pattern", pattern))
    };
    hint(p, &["pattern"], |s| s.key());
    hint(p, &["sweep_max_mhz"], only(&["sweep", "chroma_sweep"]));
    hint(p, &["steps", "modulated"], only(&["staircase"]));
    hint(
        p,
        &["zone_h_mhz", "zone_v_cph", "zone_speed"],
        only(&["zone_plate"]),
    );
    hint(p, &["flat_y", "flat_pb", "flat_pr"], only(&["flat"]));
    hint(p, &["edge_speed_us"], only(&["moving_edges"]));
    flash_hint(p);
    hint(p, &["sweep_max_mhz"], |s| {
        s.special(0.0, "auto (6 MHz SD, 30 MHz HD)")
    });
    hint(p, &["zone_h_mhz"], |s| {
        s.special(0.0, "the video bandwidth")
    });
    hint(p, &["zone_v_cph"], |s| {
        s.special(0.0, "half the active lines")
    });
    hint(p, &["zone_speed"], |s| s.special(0.0, "still"));
}

fn duration_param() -> ParamSpec {
    ParamSpec {
        id: "duration_s",
        name: "Duration",
        description: "How long the pattern runs.",
        group: "Timing",
        advanced: false,
        kind: ParamKind::Float {
            min: 0.001,
            max: 86_400.0,
            unit: Unit::Seconds,
        },
        default: ParamValue::Float(10.0),
        hints: ParamHints::default(),
    }
}

/// The pattern `params` select, with automatic values resolved for `family` and `rows`.
pub fn pattern_from(params: &Params, family: Family, rows: u32) -> Pattern {
    let auto = |id: &str, default: f64| match params.f64(id) {
        0.0 => default,
        v => v,
    };
    match params.enum_id("pattern") {
        "ebu_bars" => Pattern::EbuBars,
        "multiburst" => Pattern::Multiburst(Channel::Luma),
        "chroma_multiburst" => Pattern::Multiburst(Channel::Chroma),
        id @ ("sweep" | "chroma_sweep") => Pattern::Sweep {
            channel: if id == "sweep" {
                Channel::Luma
            } else {
                Channel::Chroma
            },
            max_mhz: auto("sweep_max_mhz", family.sweep_max_mhz()),
        },
        "pulse_bar" => Pattern::PulseBar,
        "staircase" => Pattern::Staircase {
            steps: params.i64("steps") as u32,
            modulated: params.bool("modulated"),
        },
        "ramp" => Pattern::Ramp,
        "zone_plate" => Pattern::ZonePlate {
            h_mhz: auto("zone_h_mhz", family.video_bandwidth_mhz()),
            v_cph: auto("zone_v_cph", f64::from(rows) / 2.0),
            speed: params.f64("zone_speed"),
        },
        "flat" => Pattern::Flat {
            y: params.f64("flat_y"),
            pb: params.f64("flat_pb"),
            pr: params.f64("flat_pr"),
        },
        "moving_edges" => Pattern::MovingEdges {
            speed_us: params.f64("edge_speed_us"),
        },
        "flash" => FLASH_OFF,
        _ => Pattern::SmpteBars,
    }
}

const FLASH_OFF: Pattern = Pattern::Flat {
    y: 0.0,
    pb: 0.0,
    pr: 0.0,
};
const FLASH_ON: Pattern = Pattern::Flat {
    y: 1.0,
    pb: 0.0,
    pr: 0.0,
};

/// The flash, if `params` select it.
fn flash_from(params: &Params) -> Option<Flash> {
    (params.enum_id("pattern") == "flash").then(|| Flash {
        period_s: params.f64("flash_period_s"),
    })
}

/// The pattern of unit `k` at `rate` units/s: the flash's white or black, or `pattern`.
fn unit_pattern(pattern: &Pattern, flash: Option<Flash>, k: u64, rate: Rational) -> &Pattern {
    match flash {
        Some(f) if f.is_flash(k, rate.to_f64()) => &FLASH_ON,
        _ => pattern,
    }
}

/// Which units of a pattern `duration_s` long at `rate` units/s a render covers: unit `k` starts
/// at `k / rate` s and is rendered when that is inside the range (and the duration).
fn unit_span(
    duration_s: f64,
    range: Option<TimeRange>,
    rate: Rational,
) -> Result<(u64, u64), ModuleError> {
    let rate = rate.to_f64();
    // Tolerance for bounds given in rounded seconds.
    let unit = |t: f64| (t * rate - 1e-6).ceil().max(0.0) as u64;
    let total = unit(duration_s).max(1);
    let (first, end) = match range {
        None => (0, total),
        Some(r) => (unit(r.start), r.end.map_or(total, |e| unit(e).min(total))),
    };
    if end <= first {
        return Err(ModuleError::Other(format!(
            "the render range contains none of the pattern's {duration_s} s"
        )));
    }
    Ok((first, end))
}

/// Shared state of both sources: which units are left.
#[derive(Default)]
struct Run {
    range: Option<TimeRange>,
    next: u64,
    end: u64,
    first: u64,
}

impl Run {
    fn start(&mut self, duration_s: f64, rate: Rational) -> Result<(), ModuleError> {
        (self.first, self.end) = unit_span(duration_s, self.range, rate)?;
        self.next = self.first;
        Ok(())
    }

    fn take(&mut self, ctx: &Context) -> Option<u64> {
        if ctx.cancel.is_cancelled() || self.next >= self.end {
            return None;
        }
        self.next += 1;
        Some(self.next - 1)
    }

    fn expected(&self) -> Option<u64> {
        (self.end > 0).then(|| self.end - self.first)
    }
}

// --- [DIGITAL-VIDEO] -------------------------------------------------------------------------------

pub fn digital_descriptor() -> ModuleDescriptor {
    let mut params = pattern_params();
    params.extend([
        choice(
            "raster",
            "Raster",
            "The picture raster and rate. SD rasters use BT.601, HD BT.709.",
            "Format",
            RASTERS,
            "1080i59.94",
        ),
        choice(
            "model",
            "Colour model",
            "Y'CbCr 4:4:4 (limited range) or R'G'B' (full range).",
            "Format",
            MODELS,
            "ycbcr",
        ),
        ParamSpec {
            id: "bit_depth",
            name: "Bit depth",
            description: "The bit depth the frames are labelled with (samples are floats).",
            group: "Format",
            advanced: true,
            kind: ParamKind::Int {
                min: 8,
                max: 16,
                unit: Unit::None,
            },
            default: ParamValue::Int(10),
            hints: ParamHints::default(),
        },
        duration_param(),
    ]);
    params.extend(audio_params(true));
    ModuleDescriptor {
        type_id: DIGITAL_TYPE_ID,
        name: "Test Pattern",
        category: Category::Input,
        description: "Generates test patterns (bars, multiburst, sweep, pulse and bar, \
                      staircase, zone plate, …) as [DIGITAL-VIDEO] frames, band-limited so nothing \
                      aliases, with a test tone (line-up, idents, sweep, noise, sync beep) as \
                      [DIGITAL-AUDIO].",
        params: {
            hint(&mut params, &["raster", "model"], |s| s.key());
            params
        },
        presets: presets([&[("raster", "1080i50")], &[("raster", "1080i59.94")]]),
        macros: Vec::new(),
        factory: digital_factory,
    }
}

fn digital_factory(params: &Params) -> Result<Box<dyn Module>, ModuleError> {
    let raster = DigitalRaster::find(params.enum_id("raster"))
        .ok_or_else(|| ModuleError::Other("unknown raster".into()))?;
    Ok(Box::new(DigitalPatternSource {
        pattern: pattern_from(params, raster.family, raster.height),
        flash: flash_from(params),
        audio: PatternAudio::new(params, true, 1),
        raster,
        rgb: params.enum_id("model") == "rgb",
        bit_depth: params.i64("bit_depth") as u8,
        duration_s: params.f64("duration_s"),
        run: Run::default(),
    }))
}

struct DigitalPatternSource {
    pattern: Pattern,
    flash: Option<Flash>,
    audio: PatternAudio,
    raster: DigitalRaster,
    rgb: bool,
    bit_depth: u8,
    duration_s: f64,
    run: Run,
}

impl Module for DigitalPatternSource {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![],
            outputs: vec![
                PortSpec::new("video", SignalKind::DigitalVideo),
                PortSpec::new("audio", SignalKind::DigitalAudio),
            ],
        }
    }

    fn setup(&mut self, setup: &Setup) {
        self.run.range = setup.range;
    }

    fn connect(&mut self, connections: &Connections) {
        self.audio.connect(connections);
    }

    fn configure(&mut self, _: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let format = self.raster.format(self.rgb, self.bit_depth);
        format.validate()?;
        self.run.start(self.duration_s, format.frame_rate)?;
        let audio = self.audio.configure(format.frame_rate)?;
        Ok(vec![SignalFormat::DigitalVideo(format), audio])
    }

    fn generate(&mut self, out: &mut Outputs, ctx: &Context) -> Result<Flow, ModuleError> {
        let Some(k) = self.run.take(ctx) else {
            return Ok(Flow::Done);
        };
        let rate = self.raster.format(self.rgb, self.bit_depth).frame_rate;
        let pattern = unit_pattern(&self.pattern, self.flash, k, rate);
        let frame = render_frame(pattern, &self.raster, self.rgb, self.bit_depth, k)?;
        out.push(0, Signal::DigitalVideo(frame));
        if let Some(block) = self.audio.block(k, ctx)? {
            out.push(1, block);
        }
        Ok(Flow::Continue)
    }

    fn expected_units(&self) -> Option<u64> {
        self.run.expected()
    }
}

// --- [ANALOG-VIDEO] --------------------------------------------------------------------------------

pub fn analog_descriptor() -> ModuleDescriptor {
    let mut params = pattern_params();
    params.extend([
        choice(
            "standard",
            "Line standard",
            "The scanning standard. 240p and 288p are the console progressive modes.",
            "Format",
            STANDARDS,
            "525",
        ),
        choice(
            "form",
            "Signal form",
            "Composite and S-Video carry a colour subcarrier; YPbPr and RGB are component; RF \
             is composite on a vision carrier, from signal.rf's default modulator.",
            "Format",
            FORMS,
            "composite",
        ),
        choice(
            "system",
            "Colour system",
            "Composite and S-Video: the colour encoding. Must match the line standard \
             (NTSC-M/J, PAL-M, PAL-60, NTSC-4.43 and B/W 525 are 525-line; PAL, PAL-N, \
             NTSC-50, SECAM and B/W 625 625-line). SECAM is made by the SECAM encoder with its \
             default settings; B/W has no subcarrier and no burst.",
            "Format",
            SYSTEMS,
            "ntsc_m",
        ),
        choice(
            "sync",
            "Sync",
            "Where sync is carried.",
            "Format",
            SYNCS,
            "embedded",
        ),
        ParamSpec {
            id: "multiplier",
            name: "Sample rate",
            description: "The sample rate as a multiple of 13.5 MHz (4: 54 MHz).",
            group: "Format",
            advanced: true,
            kind: ParamKind::Int {
                min: 1,
                max: 16,
                unit: Unit::Multiplier,
            },
            default: ParamValue::Int(DEFAULT_MULTIPLIER as i64),
            hints: ParamHints::default(),
        },
        duration_param(),
    ]);
    params.extend(audio_params(false));
    ModuleDescriptor {
        type_id: ANALOG_TYPE_ID,
        name: "Analog Test Pattern",
        category: Category::Input,
        description: "Generates test patterns as complete [ANALOG-VIDEO] signals (sync, blanking, \
                      burst and picture) from an ideal encoder: composite, S-Video, YPbPr, RGB \
                      or RF, 525/625 lines or 240p/288p, with a test tone as [ANALOG-AUDIO] \
                      (line-up 0 dBu).",
        params: {
            analog_pattern_hints(&mut params);
            params
        },
        presets: presets([
            &[("standard", "625"), ("system", "pal")],
            &[("standard", "525"), ("system", "ntsc_m")],
        ]),
        macros: Vec::new(),
        factory: analog_factory,
    }
}

/// The analog pattern's format: the colour system for the encoded forms, with only the systems
/// of the standard's lines; sync on green for RGB and separate sync for component.
fn analog_pattern_hints(p: &mut [ParamSpec]) {
    const LINES_525: When = When::Is("standard", &["525", "240p"]);
    const LINES_625: When = When::Is("standard", &["625", "288p"]);
    hint(p, &["standard", "form", "system"], |s| s.key());
    hint(p, &["system"], |s| {
        let mut s = s.only_when(When::Is("form", &["composite", "svideo", "rf"]));
        for id in [
            "ntsc_m", "ntsc_j", "pal_m", "pal_60", "ntsc_443", "mono_525",
        ] {
            s = s.option_only_when(id, LINES_525);
        }
        for id in ["pal", "pal_n", "ntsc_50", "secam", "mono_625"] {
            s = s.option_only_when(id, LINES_625);
        }
        s
    });
    hint(p, &["modulated"], |s| {
        s.only_when(When::All(&[
            When::Is("pattern", &["staircase"]),
            When::Is("form", &["composite", "svideo", "rf"]),
        ]))
    });
    hint(p, &["sync"], |s| {
        s.option_only_when("sync_on_green", When::Is("form", &["rgb"]))
            .option_only_when("separate", When::Is("form", &["ypbpr", "rgb"]))
            .option_only_when("separate_hv", When::Is("form", &["ypbpr", "rgb"]))
    });
}

/// The analog format `params` describe.
pub fn analog_format(params: &Params) -> Result<AnalogFormat, ModuleError> {
    let line_standard = match params.enum_id("standard") {
        "625" => LineStandard::Sd625,
        "240p" => LineStandard::P240 { lines: 262 },
        "288p" => LineStandard::P288 { lines: 312 },
        _ => LineStandard::Sd525,
    };
    let base = if line_standard.total_lines() > 400 {
        line_standard
    } else if matches!(line_standard, LineStandard::P240 { .. }) {
        LineStandard::Sd525
    } else {
        LineStandard::Sd625
    };
    let form = match params.enum_id("form") {
        "svideo" => SignalForm::SVideo,
        "ypbpr" => SignalForm::YPbPr,
        "rgb" => SignalForm::Rgb,
        "rf" => SignalForm::Rf,
        _ => SignalForm::Composite,
    };
    let (color_system, levels) = if form.is_encoded() {
        let system = system_of(params.enum_id("system")).unwrap_or(ColorSystem::NtscM);
        if system.line_standard() != base {
            return Err(ModuleError::Other(format!(
                "{system:?} is a {}-line system: set `standard` to match",
                system.line_standard().total_lines()
            )));
        }
        (Some(system), Levels::for_system(system))
    } else {
        (None, Levels::component())
    };
    let sync = match params.enum_id("sync") {
        "sync_on_green" if form != SignalForm::Rgb => {
            return Err(ModuleError::Other("sync on green needs `form` rgb".into()));
        }
        "sync_on_green" => SyncType::SyncOnGreen,
        "separate" => SyncType::Separate,
        "separate_hv" => SyncType::SeparateHv,
        _ => SyncType::Embedded,
    };
    let format = AnalogFormat {
        line_standard,
        color_system,
        form,
        sync,
        sample_rate: SampleRate::for_standard(line_standard, params.i64("multiplier") as u32),
        levels,
    };
    format.validate()?;
    check_analog(&format)?;
    Ok(format)
}

fn analog_factory(params: &Params) -> Result<Box<dyn Module>, ModuleError> {
    let format = analog_format(params)?;
    let family = Family::of(format.line_standard);
    Ok(Box::new(AnalogPatternSource {
        pattern: pattern_from(params, family, format.line_standard.active_lines()),
        flash: flash_from(params),
        audio: PatternAudio::new(params, false, 1),
        format,
        duration_s: params.f64("duration_s"),
        run: Run::default(),
    }))
}

struct AnalogPatternSource {
    pattern: Pattern,
    flash: Option<Flash>,
    audio: PatternAudio,
    format: AnalogFormat,
    duration_s: f64,
    run: Run,
}

impl Module for AnalogPatternSource {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![],
            outputs: vec![
                PortSpec::new("video", SignalKind::AnalogVideo),
                PortSpec::new("audio", SignalKind::AnalogAudio),
            ],
        }
    }

    fn setup(&mut self, setup: &Setup) {
        self.run.range = setup.range;
        // A fast preview halves the default rate (a rate set to something else stays).
        let multiplier = self.format.sample_rate.multiplier;
        if multiplier == DEFAULT_MULTIPLIER {
            self.format.sample_rate = SampleRate::for_standard(
                self.format.line_standard,
                setup.quality.multiplier(multiplier),
            );
        }
    }

    fn connect(&mut self, connections: &Connections) {
        self.audio.connect(connections);
    }

    fn configure(&mut self, _: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        self.run
            .start(self.duration_s, self.format.line_standard.field_rate())?;
        let audio = self
            .audio
            .configure(self.format.line_standard.field_rate())?;
        Ok(vec![SignalFormat::AnalogVideo(self.format), audio])
    }

    fn generate(&mut self, out: &mut Outputs, ctx: &Context) -> Result<Flow, ModuleError> {
        let Some(k) = self.run.take(ctx) else {
            return Ok(Flow::Done);
        };
        let rate = self.format.line_standard.field_rate();
        let pattern = unit_pattern(&self.pattern, self.flash, k, rate);
        out.push(
            0,
            Signal::AnalogVideo(render_field(pattern, &self.format, k)?),
        );
        if let Some(block) = self.audio.block(k, ctx)? {
            out.push(1, block);
        }
        Ok(Flow::Continue)
    }

    fn expected_units(&self) -> Option<u64> {
        self.run.expected()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(descriptor: &ModuleDescriptor, set: &[(&str, ParamValue)]) -> Params {
        let mut p = Params::defaults(&descriptor.params);
        for (id, v) in set {
            p.set(id, v.clone()).unwrap();
        }
        p
    }

    fn e(id: &str) -> ParamValue {
        ParamValue::Enum(id.into())
    }

    #[test]
    fn raster_options_match_the_table() {
        let ids: Vec<_> = RASTERS.iter().map(|o| o.id).collect();
        let table: Vec<_> = crate::generate::DIGITAL_RASTERS
            .iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(ids, table);
    }

    #[test]
    fn every_pattern_option_maps() {
        let d = digital_descriptor();
        for o in PATTERNS {
            let p = pattern_from(&params(&d, &[("pattern", e(o.id))]), Family::Sd525, 486);
            assert!(o.id == "smpte_bars" || p != Pattern::SmpteBars, "{}", o.id);
        }
    }

    #[test]
    fn spans() {
        let pal = Rational::integer(50);
        assert_eq!(unit_span(1.0, None, pal).unwrap(), (0, 50));
        let r = |start, end| Some(TimeRange { start, end });
        assert_eq!(unit_span(1.0, r(0.5, None), pal).unwrap(), (25, 50));
        assert_eq!(unit_span(1.0, r(0.5, Some(3.0)), pal).unwrap(), (25, 50));
        assert!(unit_span(1.0, r(2.0, None), pal).is_err());
    }

    #[test]
    fn analog_formats() {
        let d = analog_descriptor();
        let f = analog_format(&params(&d, &[])).unwrap();
        assert_eq!(f, AnalogFormat::composite(ColorSystem::NtscM, 4));
        let pal = params(&d, &[("standard", e("625")), ("system", e("pal"))]);
        assert_eq!(
            analog_format(&pal).unwrap(),
            AnalogFormat::composite(ColorSystem::Pal, 4)
        );
        // A 625-line system on 525 lines is refused with a hint.
        let err = analog_format(&params(&d, &[("system", e("pal"))])).unwrap_err();
        assert!(err.to_string().contains("625-line"), "{err}");
        // Component ignores the system.
        let ypbpr = params(&d, &[("form", e("ypbpr")), ("system", e("pal"))]);
        assert_eq!(analog_format(&ypbpr).unwrap().color_system, None);
        let sog = params(&d, &[("sync", e("sync_on_green"))]);
        assert!(analog_format(&sog).is_err());
        let hv = params(&d, &[("form", e("rgb")), ("sync", e("separate_hv"))]);
        assert_eq!(analog_format(&hv).unwrap().channel_count(), 5);
        let hv = params(&d, &[("sync", e("separate_hv"))]);
        assert!(analog_format(&hv).is_err());
        let rf = params(&d, &[("form", e("rf"))]);
        assert_eq!(
            analog_format(&rf).unwrap(),
            AnalogFormat {
                form: SignalForm::Rf,
                ..AnalogFormat::composite(ColorSystem::NtscM, 4)
            }
        );
        let p240 = params(&d, &[("standard", e("240p"))]);
        assert_eq!(
            analog_format(&p240).unwrap().line_standard,
            LineStandard::P240 { lines: 262 }
        );
    }

    fn ctx() -> Context {
        Context {
            id: mrvs_core::graph::NodeId(1),
            node: 0,
            label: "Pattern".into(),
            cancel: mrvs_core::module::CancelToken::new(),
            seeder: mrvs_core::module::Seeder::new(0, mrvs_core::graph::NodeId(1)),
        }
    }

    /// Runs a source made from `set`, its audio connected if `audio`: each unit's mean of its
    /// first plane (luma, for a frame) and the audio's channels (empty if not connected).
    fn run(
        descriptor: &ModuleDescriptor,
        set: &[(&str, ParamValue)],
        audio: bool,
    ) -> (Vec<f64>, Vec<Vec<f32>>) {
        let mut m = (descriptor.factory)(&params(descriptor, set)).unwrap();
        m.setup(&Setup::default());
        m.connect(&Connections {
            inputs: vec![],
            outputs: vec![true, audio],
        });
        m.configure(&[]).unwrap();
        let (mut means, mut channels) = (Vec::new(), Vec::new());
        let mut out = Outputs::default();
        while let Flow::Continue = m.generate(&mut out, &ctx()).unwrap() {
            for (port, s) in out.take() {
                match (port, &*s) {
                    (0, Signal::DigitalVideo(f)) => {
                        let y = f.plane(0).data();
                        means.push(y.iter().map(|&v| f64::from(v)).sum::<f64>() / y.len() as f64);
                    }
                    (0, Signal::AnalogVideo(_)) => means.push(0.0),
                    (1, Signal::DigitalAudio(b)) => {
                        channels.resize(b.channel_count(), Vec::new());
                        for (c, ch) in channels.iter_mut().enumerate() {
                            ch.extend_from_slice(b.channel(c));
                        }
                    }
                    (1, Signal::AnalogAudio(b)) => {
                        channels.resize(b.channel_count(), Vec::new());
                        for (c, ch) in channels.iter_mut().enumerate() {
                            ch.extend_from_slice(b.channel(c));
                        }
                    }
                    other => panic!("unexpected output {}", other.0),
                }
            }
        }
        (means, channels)
    }

    #[test]
    fn the_flash_and_beep_line_up() {
        let (means, audio) = run(
            &digital_descriptor(),
            &[
                ("raster", e("576i")),
                ("model", e("rgb")),
                ("pattern", e("flash")),
                ("tone", e("beep")),
                ("duration_s", ParamValue::Float(3.2)),
            ],
            true,
        );
        let white: Vec<usize> = (0..means.len()).filter(|&k| means[k] > 0.5).collect();
        assert_eq!(white, [0, 25, 50, 75]);
        assert_eq!(audio.len(), 2);
        assert_eq!(audio[0].len(), 80 * 1920);
        let offset = mrvs_measure::audio::av_offset(
            &audio[1],
            48_000.0,
            &[1.0, 2.0, 3.0],
            1000.0,
            0.04,
            0.05,
        )
        .unwrap();
        assert!(offset.abs() < 1e-6, "{offset}");
    }

    #[test]
    fn line_up_tone_levels() {
        // −18 dBFS on 24 bits from the digital source.
        let (_, audio) = run(
            &digital_descriptor(),
            &[
                ("raster", e("576p")),
                ("duration_s", ParamValue::Float(0.5)),
            ],
            true,
        );
        let a = mrvs_measure::audio::tone_amplitude(&audio[0], 48_000.0, 1000.0);
        assert!((20.0 * a.log10() + 18.0).abs() < 0.001, "{a}");
        // 0 dBu (0.775 V r.m.s.) from the analog source, at 44.1 kHz mono.
        let (_, audio) = run(
            &analog_descriptor(),
            &[
                ("audio_rate", e("44100")),
                ("audio_channels", e("mono")),
                ("multiplier", ParamValue::Int(1)),
                ("duration_s", ParamValue::Float(0.5)),
            ],
            true,
        );
        assert_eq!(audio.len(), 1);
        let a = mrvs_measure::audio::tone_amplitude(&audio[0], 44_100.0, 1000.0);
        let volts = mrvs_core::signal::audio::DBU_VOLTS * std::f64::consts::SQRT_2;
        assert!((a / volts - 1.0).abs() < 1e-4, "{a}");
        // Nothing when nothing takes the audio.
        let (means, audio) = run(
            &digital_descriptor(),
            &[
                ("raster", e("576p")),
                ("duration_s", ParamValue::Float(0.1)),
            ],
            false,
        );
        assert_eq!((means.len(), audio.len()), (5, 0));
    }
}
