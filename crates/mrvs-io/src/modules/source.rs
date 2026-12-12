//! `input.digital_video`: a video file as `[DIGITAL-VIDEO]` frames, optionally converted to a preset
//! or custom raster, format, aspect ratio and frame rate.
//!
//! Every conversion parameter defaults to keeping the file's own format, so a pipeline that only
//! sets the path gets the decoded frames untouched (as the first version of this module did).
//! The conversion itself is [`mrvs_video::digital::Converter`].

use mrvs_core::Rational;
use mrvs_core::module::{
    Category, Connections, Context, EnumOption, Flow, Module, ModuleDescriptor, ModuleError,
    Outputs, ParamHints, ParamKind, ParamSpec, ParamValue, Params, PortSpec, Ports, Preset, Setup,
    TimeRange, Unit, When, hint,
};
use mrvs_core::signal::{
    ChromaSiting, ColorModel, Colorimetry, FieldOrder, FrameFormat, Scan, Signal, SignalFormat,
    SignalKind, Subsampling,
};
use mrvs_video::digital::aspect::{ASPECT_4_3, ASPECT_16_9, par_for};
use mrvs_video::digital::shrink::shrink_factor;
use mrvs_video::digital::{Converter, Fit, Spec};
use mrvs_video::generate::{DIGITAL_RASTERS, DigitalRaster};

use super::file_source::{
    ASPECTS, COLORIMETRIES, Common, Reader, SourceAudio, aspect_of, audio_params, block_start,
    choice, colorimetry_of, convention_param, fit_of, opt, pan_param, scaling_param, scan_of,
    source_params, timing_params,
};

pub const TYPE_ID: &str = "input.digital_video";

/// `source`, the preset rasters (the ids of [`DIGITAL_RASTERS`]) and `custom`.
const RASTERS: &[EnumOption] = &[
    opt("source", "Source (keep the file's raster)"),
    opt("480i", "720×480 59.94i"),
    opt("480p", "720×480 59.94p"),
    opt("576i", "720×576 50i"),
    opt("576p", "720×576 50p"),
    opt("720p50", "1280×720 50p"),
    opt("720p59.94", "1280×720 59.94p"),
    opt("1080i50", "1920×1080 50i"),
    opt("1080i59.94", "1920×1080 59.94i"),
    opt("1080p23.976", "1920×1080 23.976p"),
    opt("1080p25", "1920×1080 25p"),
    opt("1080p29.97", "1920×1080 29.97p"),
    opt("1080p50", "1920×1080 50p"),
    opt("1080p59.94", "1920×1080 59.94p"),
    opt("custom", "Custom (width, height, rate, scan)"),
];

const RATES: &[EnumOption] = &[
    opt("source", "Source"),
    opt("23.976", "23.976"),
    opt("24", "24"),
    opt("25", "25"),
    opt("29.97", "29.97"),
    opt("50", "50"),
    opt("59.94", "59.94"),
];

const SCANS: &[EnumOption] = &[
    opt("source", "Source"),
    opt("progressive", "Progressive"),
    opt("tff", "Interlaced, top field first"),
    opt("bff", "Interlaced, bottom field first"),
];

const FIELD_ORDERS: &[EnumOption] = &[
    opt("raster", "The raster's"),
    opt("tff", "Top field first"),
    opt("bff", "Bottom field first"),
];

const FORMATS: &[EnumOption] = &[
    opt("source", "Source (keep the file's)"),
    opt("rgb", "R'G'B' 4:4:4"),
    opt("ycbcr444", "Y'CbCr 4:4:4"),
    opt("ycbcr422", "Y'CbCr 4:2:2"),
    opt("ycbcr411", "Y'CbCr 4:1:1"),
    opt("ycbcr420", "Y'CbCr 4:2:0"),
    opt("ycbcr410", "Y'CbCr 4:1:0"),
];

const BIT_DEPTHS: &[EnumOption] = &[
    opt("source", "Source"),
    opt("8", "8-bit"),
    opt("10", "10-bit"),
];

const FITS: &[EnumOption] = &[
    opt("pad", "Pad (letterbox or pillarbox)"),
    opt("crop", "Crop (centre-cut)"),
    opt("14_9", "14:9 (part crop, part pad)"),
    opt("stretch", "Stretch"),
];

fn int(id: &'static str, name: &'static str, description: &'static str, default: i64) -> ParamSpec {
    ParamSpec {
        id,
        name,
        description,
        group: "Raster",
        advanced: false,
        kind: ParamKind::Int {
            min: 16,
            max: 8192,
            unit: Unit::Samples,
        },
        default: ParamValue::Int(default),
        hints: ParamHints::default(),
    }
}

pub fn descriptor() -> ModuleDescriptor {
    let mut params = source_params();
    params.extend([
        choice(
            "raster",
            "Raster",
            "The output frame size, rate and scan: the file's own, a standard SD or HD raster, \
             or a custom one.",
            "Raster",
            false,
            RASTERS,
            "source",
        ),
        int(
            "width",
            "Width",
            "Custom raster: the width in samples.",
            720,
        ),
        int(
            "height",
            "Height",
            "Custom raster: the height in lines.",
            576,
        ),
        choice(
            "custom_rate",
            "Frame rate",
            "Custom raster: the frame rate.",
            "Raster",
            false,
            RATES,
            "source",
        ),
        choice(
            "custom_scan",
            "Scan",
            "Custom raster: progressive or interlaced.",
            "Raster",
            false,
            SCANS,
            "source",
        ),
        choice(
            "field_order",
            "Field order",
            "For interlaced output: the raster's field order (BFF for 480i, as DV; TFF \
             otherwise) or a forced one.",
            "Raster",
            false,
            FIELD_ORDERS,
            "raster",
        ),
        choice(
            "format",
            "Format",
            "Colour model and chroma subsampling. Decimation filters the chroma first.",
            "Format",
            false,
            FORMATS,
            "source",
        ),
        choice(
            "bit_depth",
            "Bit depth",
            "The material's bit depth, used when it is written out.",
            "Format",
            false,
            BIT_DEPTHS,
            "source",
        ),
        choice(
            "colorimetry",
            "Colorimetry",
            "Auto: the file's on its own raster, BT.601 for SD and BT.709 for HD otherwise. A \
             change converts the colour matrix (not the primaries), as broadcast converters \
             did.",
            "Format",
            false,
            COLORIMETRIES,
            "auto",
        ),
        scaling_param(),
        choice(
            "aspect",
            "Aspect",
            "The output picture's shape. Auto: the file's on its own raster, 4:3 on SD rasters, \
             16:9 on HD, and the nearer of the two on a custom raster. 16:9 on SD is \
             anamorphic.",
            "Scaling and aspect",
            false,
            ASPECTS,
            "auto",
        ),
        choice(
            "fit",
            "Fit",
            "How a picture of another shape fits: padded, cropped, the 14:9 broadcast \
             compromise, or stretched.",
            "Scaling and aspect",
            false,
            FITS,
            "pad",
        ),
        pan_param(),
        convention_param(),
    ]);
    params.extend(timing_params());
    params.extend(audio_params());
    let presets = DIGITAL_RASTERS
        .iter()
        .map(|r| Preset {
            id: r.id,
            name: r.label,
            description: "The file scaled to this raster, as full-resolution 4:4:4.",
            values: vec![
                ("raster", ParamValue::Enum(r.id.into())),
                ("format", ParamValue::Enum("ycbcr444".into())),
            ],
        })
        .collect();
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "Digital Video Source",
        category: Category::Input,
        description: "Reads a video file (anything FFmpeg decodes) as [DIGITAL-VIDEO] frames: in the \
                      file's own format, or converted to an SD or HD raster with a chosen \
                      subsampling, colorimetry, aspect ratio, frame rate and field order.",
        params: {
            hints(&mut params);
            params
        },
        presets,
        macros: Vec::new(),
        factory,
    }
}

/// The conversion settings, as chosen (resolved against the file in `configure`).
#[derive(Debug, Clone)]
struct Settings {
    common: Common,
    raster: String,
    width: u32,
    height: u32,
    custom_rate: Option<Rational>,
    custom_scan: Option<Scan>,
    field_order: Option<FieldOrder>,
    format: String,
    bit_depth: Option<u8>,
    colorimetry: Option<Colorimetry>,
    aspect: Option<Rational>,
    fit: Fit,
}

impl Settings {
    fn from_params(params: &Params) -> Settings {
        let e = |id| params.enum_id(id);
        Settings {
            common: Common::from_params(params),
            raster: e("raster").to_owned(),
            width: params.i64("width") as u32,
            height: params.i64("height") as u32,
            custom_rate: match e("custom_rate") {
                "23.976" => Some(Rational::NTSC_FILM),
                "24" => Some(Rational::integer(24)),
                "25" => Some(Rational::integer(25)),
                "29.97" => Some(Rational::NTSC_FRAME),
                "50" => Some(Rational::integer(50)),
                "59.94" => Some(Rational::NTSC_FIELD),
                _ => None,
            },
            custom_scan: scan_of(e("custom_scan")),
            field_order: match e("field_order") {
                "tff" => Some(FieldOrder::Tff),
                "bff" => Some(FieldOrder::Bff),
                _ => None,
            },
            format: e("format").to_owned(),
            bit_depth: e("bit_depth").parse().ok(),
            colorimetry: colorimetry_of(e("colorimetry")),
            aspect: aspect_of(e("aspect")),
            fit: fit_of(e("fit")).unwrap_or_default(),
        }
    }

    /// What to convert `src` to.
    fn spec(&self, src: &FrameFormat) -> Result<Spec, ModuleError> {
        let sd = |h: u32| matches!(h, 480 | 486 | 576);
        let (width, height, scan, frame_rate, colorimetry, aspect) = match self.raster.as_str() {
            "source" => (
                src.width,
                src.height,
                src.scan,
                src.frame_rate,
                src.colorimetry,
                None,
            ),
            "custom" => {
                let (w, h) = (self.width, self.height);
                let colorimetry = match h {
                    480 | 486 => Colorimetry::Bt601_525,
                    576 => Colorimetry::Bt601_625,
                    _ => Colorimetry::Bt709,
                };
                // The nearer of 4:3 and 16:9 to the source's shape.
                let shape = src.width as f64 * src.par.to_f64() / src.height as f64;
                let aspect = if shape < (4.0 / 3.0 + 16.0 / 9.0) / 2.0 {
                    ASPECT_4_3
                } else {
                    ASPECT_16_9
                };
                (
                    w,
                    h,
                    self.custom_scan.unwrap_or(src.scan),
                    self.custom_rate.unwrap_or(src.frame_rate),
                    colorimetry,
                    Some(aspect),
                )
            }
            id => {
                let r = DigitalRaster::find(id)
                    .ok_or_else(|| ModuleError::Other(format!("unknown raster `{id}`")))?;
                let aspect = if sd(r.height) {
                    ASPECT_4_3
                } else {
                    ASPECT_16_9
                };
                (
                    r.width,
                    r.height,
                    r.scan,
                    r.frame_rate,
                    r.colorimetry,
                    Some(aspect),
                )
            }
        };
        let scan = match (scan, self.field_order) {
            (Scan::Interlaced(_), Some(order)) => Scan::Interlaced(order),
            (scan, _) => scan,
        };
        let par = match self.aspect.or(aspect) {
            Some(aspect) => par_for(width, height, aspect, self.common.convention),
            // The source raster with an automatic aspect: keep the source's.
            None => src.par,
        };
        let (color_model, subsampling, siting) = match self.format.as_str() {
            "source" => (src.color_model, src.subsampling, src.siting),
            "rgb" => (ColorModel::Rgb, Subsampling::S444, ChromaSiting::Left),
            other => {
                let sub = match other {
                    "ycbcr422" => Subsampling::S422,
                    "ycbcr411" => Subsampling::S411,
                    "ycbcr420" => Subsampling::S420,
                    "ycbcr410" => Subsampling::S410,
                    _ => Subsampling::S444,
                };
                (ColorModel::YCbCr, sub, ChromaSiting::Left)
            }
        };
        Ok(Spec {
            width,
            height,
            scan,
            frame_rate,
            par,
            color_model,
            subsampling,
            siting,
            colorimetry: self.colorimetry.unwrap_or(colorimetry),
            bit_depth: self.bit_depth.unwrap_or(src.bit_depth),
            fit: self.fit,
            pan: self.common.pan,
            convention: self.common.convention,
            scaling: self.common.scaling,
            rate: self.common.rate,
            anti_flicker: self.common.anti_flicker,
            target_picture: None,
        })
    }
}

fn factory(params: &Params) -> Result<Box<dyn Module>, ModuleError> {
    let settings = Settings::from_params(params);
    Ok(Box::new(DigitalVideoSource {
        audio: SourceAudio::new(settings.common.audio.clone()),
        settings,
        range: None,
        reader: None,
        converter: None,
        drained: false,
    }))
}

struct DigitalVideoSource {
    settings: Settings,
    range: Option<TimeRange>,
    reader: Option<Reader>,
    converter: Option<Converter>,
    /// Whether every source frame has gone into the converter.
    drained: bool,
    audio: SourceAudio,
}

impl Module for DigitalVideoSource {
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
        self.range = setup.range;
    }

    fn connect(&mut self, connections: &Connections) {
        self.audio.connect(connections, 1);
    }

    fn configure(&mut self, _: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let mut reader = Reader::open(&self.settings.common)?;
        let spec = self.settings.spec(&reader.format())?;
        // A source far larger than the target is shrunk as it is read (#210).
        let k = shrink_factor(&reader.format(), (spec.width, spec.height), spec.scaling);
        reader.set_shrink(k)?;
        let source = reader.format();
        let converter = Converter::new(source, &spec)?;
        let output = converter.output();
        // The range is in the output's time when the frames are sped up.
        let timeline = spec.rate.source_rate(source.frame_rate, output.frame_rate);
        let first = reader.set_range(self.range, timeline)?;
        // A block per frame, cut at the source's own timing (which a speed-up changes).
        let block_rate = output.frame_rate.mul(source.frame_rate).div(timeline);
        let audio = self.audio.configure(
            &reader.path,
            block_rate,
            block_start(first, output.frame_rate, timeline),
        )?;
        self.reader = Some(reader);
        self.converter = Some(converter);
        Ok(vec![SignalFormat::DigitalVideo(output), audio])
    }

    fn generate(&mut self, out: &mut Outputs, ctx: &Context) -> Result<Flow, ModuleError> {
        let (Some(reader), Some(converter)) = (self.reader.as_mut(), self.converter.as_mut())
        else {
            return Err(ModuleError::Other("not configured".into()));
        };
        loop {
            if let Some(frame) = converter.pop()? {
                out.push(0, Signal::DigitalVideo(frame));
                if let Some(block) = self.audio.next_block()? {
                    out.push(1, block);
                }
                return Ok(Flow::Continue);
            }
            if self.drained {
                return Ok(Flow::Done);
            }
            match reader.next(ctx)? {
                Some(frame) => converter.push(frame)?,
                None => {
                    self.drained = true;
                    converter.finish();
                }
            }
        }
    }

    fn expected_units(&self) -> Option<u64> {
        let frames = self.reader.as_ref()?.expected_frames()?;
        Some(self.converter.as_ref()?.output_count(frames))
    }

    fn notices(&self) -> Vec<String> {
        self.audio.notices()
    }
}

/// The custom raster's settings for a custom raster, the pan when the picture is cropped; the
/// raster and format are the key modes.
fn hints(p: &mut [ParamSpec]) {
    hint(p, &["raster", "format"], |s| s.key());
    hint(p, &["width", "height", "custom_rate", "custom_scan"], |s| {
        s.only_when(When::Is("raster", &["custom"]))
    });
    hint(p, &["pan"], |s| {
        s.only_when(When::Is("fit", &["crop", "14_9"]))
    });
    hint(p, &["anti_flicker"], |s| s.special(0.0, "off"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raster_options_match_the_table() {
        let ids: Vec<&str> = RASTERS.iter().map(|o| o.id).collect();
        let table: Vec<&str> = DIGITAL_RASTERS.iter().map(|r| r.id).collect();
        assert_eq!(ids[0], "source");
        assert_eq!(*ids.last().unwrap(), "custom");
        assert_eq!(&ids[1..ids.len() - 1], table.as_slice());
        for (o, r) in RASTERS[1..].iter().zip(DIGITAL_RASTERS) {
            assert_eq!(o.label, r.label);
        }
    }

    #[test]
    fn defaults_keep_the_source() {
        let d = descriptor();
        let params = Params::defaults(&d.params);
        let settings = Settings::from_params(&params);
        let src = DigitalRaster::find("576i").unwrap().format(false, 8);
        let spec = settings.spec(&src).unwrap();
        let c = Converter::new(src, &spec).unwrap();
        assert!(c.is_passthrough());
        assert_eq!(c.output(), src);
    }
}
