//! `input.analog_video`: a video file as a complete component `[ANALOG]` signal (YPbPr or RGB,
//! with blanking and sync), on an SD, 240p/288p or HD raster.
//!
//! The horizontal detail is set in one of two ways: **pure analog** (the picture is sampled on
//! the analog grid and low-passed at a bandwidth per channel, with no pixel structure) or
//! **DAC** (a digital width at a dot clock, held and filtered, as a game console or computer
//! outputs it). The rendering is [`mrvs_video::analog_out::AnalogRenderer`].

use mrvs_core::module::{
    Category, Context, EnumOption, Flow, Module, ModuleDescriptor, ModuleError, Outputs, ParamKind,
    ParamSpec, ParamValue, Params, PortSpec, Ports, Preset, Setup, TimeRange, Unit,
};
use mrvs_core::signal::{AnalogFormat, Signal, SignalForm, SignalFormat, SignalKind, SyncType};
use mrvs_core::standards::{HdRate, HdScan, LineStandard, SampleRate};
use mrvs_video::analog_out::{
    AnalogRenderer, AnalogSpec, Dac, Horizontal, Shape, default_bandwidths, default_multiplier,
};
use mrvs_video::digital::aspect::{ASPECT_4_3, ASPECT_16_9};

use super::file_source::{
    ASPECTS, Common, Reader, aspect_of, choice, convention_param, fit_of, opt, pan_param,
    scaling_param, source_params, timing_params,
};

pub const TYPE_ID: &str = "input.analog_video";

/// The rasters: the digital source's SD/HD presets that have an analog line standard, and the
/// 15 kHz progressive ones.
const RASTERS: &[EnumOption] = &[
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

const FORMS: &[EnumOption] = &[opt("ypbpr", "Component YPbPr"), opt("rgb", "RGB")];

const SYNCS: &[EnumOption] = &[
    opt("embedded", "On Y / all of RGB (tri-level on HD)"),
    opt("sync_on_green", "Sync on green (RGB)"),
    opt("separate", "Separate composite sync channel (RGBS)"),
    opt("separate_hv", "Separate H and V sync channels (RGBHV)"),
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

const FITS: &[EnumOption] = &[
    opt("auto", "Auto (pad; a DAC fills its pixels)"),
    opt("pad", "Pad (letterbox or pillarbox)"),
    opt("crop", "Crop (centre-cut)"),
    opt("14_9", "14:9 (part crop, part pad)"),
    opt("stretch", "Stretch"),
];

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

pub fn descriptor() -> ModuleDescriptor {
    let mut params = source_params();
    params.extend([
        choice(
            "raster",
            "Raster",
            "The line standard: 525 or 625 lines, the 15 kHz progressive 240p/288p of game \
             consoles, or HD.",
            "Raster",
            false,
            RASTERS,
            "480i",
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
            "Component YPbPr or RGB.",
            "Signal",
            false,
            FORMS,
            "ypbpr",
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
    ]);
    params.extend(timing_params());
    let mut presets: Vec<Preset> = RASTERS
        .iter()
        .map(|r| Preset {
            id: r.id,
            name: r.label,
            values: vec![("raster", ParamValue::Enum(r.id.into()))],
        })
        .collect();
    for (id, name, raster) in [
        ("console_240p", "Console 240p: RGB, 320 px DAC", "240p"),
        ("console_288p", "Console 288p: RGB, 320 px DAC", "288p"),
    ] {
        presets.push(Preset {
            id,
            name,
            values: vec![
                ("raster", ParamValue::Enum(raster.into())),
                ("form", ParamValue::Enum("rgb".into())),
                ("mode", ParamValue::Enum("dac".into())),
                ("dot_clock", ParamValue::Enum("320".into())),
            ],
        });
    }
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "Analog Video Source",
        category: Category::Input,
        description: "Reads a video file (anything FFmpeg decodes) as a complete component \
                      [ANALOG] signal: YPbPr or RGB with blanking and sync, on 525/625 lines, \
                      240p/288p or HD. Horizontal detail comes from a bandwidth (pure analog) \
                      or from a DAC's pixels and dot clock.",
        params,
        presets,
        factory,
    }
}

/// The line standard of a raster id.
fn standard_of(id: &str, lines: i64) -> Result<LineStandard, ModuleError> {
    let hd1080 = |rate, scan| LineStandard::Hd1080 { rate, scan };
    let custom = |default: u16| if lines > 0 { lines as u16 } else { default };
    Ok(match id {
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
        other => return Err(ModuleError::Other(format!("unknown raster `{other}`"))),
    })
}

/// The analog spec `params` describe, without the file.
fn spec_from(params: &Params, common: &Common) -> Result<AnalogSpec, ModuleError> {
    let e = |id| params.enum_id(id);
    let standard = standard_of(e("raster"), params.i64("lines"))?;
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
        .unwrap_or_else(|_| default_multiplier(standard));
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
        pan: common.pan,
        convention: common.convention,
        scaling: common.scaling,
        rate: common.rate,
        anti_flicker: common.anti_flicker,
    })
}

fn factory(params: &Params) -> Result<Box<dyn Module>, ModuleError> {
    let common = Common::from_params(params);
    let spec = spec_from(params, &common)?;
    Ok(Box::new(AnalogVideoSource {
        common,
        spec,
        range: None,
        reader: None,
        renderer: None,
        drained: false,
    }))
}

struct AnalogVideoSource {
    common: Common,
    spec: AnalogSpec,
    range: Option<TimeRange>,
    reader: Option<Reader>,
    renderer: Option<AnalogRenderer>,
    /// Whether every source frame has gone into the renderer.
    drained: bool,
}

impl Module for AnalogVideoSource {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![],
            outputs: vec![PortSpec::new("video", SignalKind::Analog)],
        }
    }

    fn setup(&mut self, setup: &Setup) {
        self.range = setup.range;
    }

    fn configure(&mut self, _: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let reader = Reader::open(&self.common, self.range)?;
        let renderer = AnalogRenderer::new(reader.format(), &self.spec)?;
        let format = renderer.format();
        self.reader = Some(reader);
        self.renderer = Some(renderer);
        Ok(vec![SignalFormat::Analog(format)])
    }

    fn generate(&mut self, out: &mut Outputs, ctx: &Context) -> Result<Flow, ModuleError> {
        let (Some(reader), Some(renderer)) = (self.reader.as_mut(), self.renderer.as_mut()) else {
            return Err(ModuleError::Other("not configured".into()));
        };
        loop {
            if let Some(field) = renderer.pop() {
                out.push(0, Signal::Analog(field));
                return Ok(Flow::Continue);
            }
            if self.drained {
                return Ok(Flow::Done);
            }
            match reader.next(ctx)? {
                Some(frame) => renderer.push(frame)?,
                None => {
                    self.drained = true;
                    renderer.finish()?;
                }
            }
        }
    }

    fn expected_units(&self) -> Option<u64> {
        let frames = self.reader.as_ref()?.expected_frames()?;
        Some(self.renderer.as_ref()?.output_count(frames))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(set: &[(&str, ParamValue)]) -> Params {
        let d = descriptor();
        let mut p = Params::defaults(&d.params);
        for (id, v) in set {
            p.set(id, v.clone()).unwrap();
        }
        p
    }

    fn e(id: &str) -> ParamValue {
        ParamValue::Enum(id.into())
    }

    #[test]
    fn every_raster_has_a_standard_and_a_format() {
        for r in RASTERS {
            let p = params(&[("raster", e(r.id))]);
            let spec = spec_from(&p, &Common::from_params(&p)).unwrap();
            spec.format.validate().unwrap();
            assert_eq!(
                spec.format.sync == SyncType::TriLevel,
                spec.format.line_standard.is_hd()
            );
        }
    }

    #[test]
    fn dac_options() {
        let p = params(&[("mode", e("dac")), ("dot_clock", e("640"))]);
        let spec = spec_from(&p, &Common::from_params(&p)).unwrap();
        let Horizontal::Dac(dac) = spec.horizontal else {
            panic!()
        };
        assert_eq!(dac.width, 640);
        let p = params(&[
            ("raster", e("1080i50")),
            ("mode", e("dac")),
            ("dot_clock", e("hd")),
        ]);
        let spec = spec_from(&p, &Common::from_params(&p)).unwrap();
        let Horizontal::Dac(dac) = spec.horizontal else {
            panic!()
        };
        assert_eq!((dac.width, dac.dot_clock_mhz), (1920, 74.25));
    }

    #[test]
    fn refused_settings() {
        let p = params(&[("sync", e("sync_on_green"))]);
        assert!(spec_from(&p, &Common::from_params(&p)).is_err());
        let p = params(&[("raster", e("240p")), ("lines", ParamValue::Int(280))]);
        assert!(spec_from(&p, &Common::from_params(&p)).is_err());
    }
}
