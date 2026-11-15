//! `input.digital_video`: a video file as `[DIGITAL]` frames, optionally converted to a preset
//! or custom raster, format, aspect ratio and frame rate.
//!
//! Every conversion parameter defaults to keeping the file's own format, so a pipeline that only
//! sets the path gets the decoded frames untouched (as the first version of this module did).
//! The conversion itself is [`mrvs_video::digital::Converter`].

use std::path::PathBuf;

use mrvs_core::Rational;
use mrvs_core::module::{
    Category, Context, EnumOption, Flow, Module, ModuleDescriptor, ModuleError, Outputs, ParamKind,
    ParamSpec, ParamValue, Params, PathRole, PortSpec, Ports, Preset, Setup, TimeRange, Unit,
};
use mrvs_core::signal::{
    ChromaSiting, ColorModel, Colorimetry, FieldOrder, FrameFormat, Scan, Signal, SignalFormat,
    SignalKind, Subsampling,
};
use mrvs_video::digital::aspect::{ASPECT_4_3, ASPECT_16_9, par_for};
use mrvs_video::digital::{Converter, Fit, ParConvention, RateMode, Scaling, Spec};
use mrvs_video::generate::{DIGITAL_RASTERS, DigitalRaster};

use super::frame_span;
use crate::{Input, InputOverrides};

pub const TYPE_ID: &str = "input.digital_video";

const fn opt(id: &'static str, label: &'static str) -> EnumOption {
    EnumOption { id, label }
}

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

const SOURCE_SCANS: &[EnumOption] = &[
    opt("auto", "As the file says"),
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

const COLORIMETRIES: &[EnumOption] = &[
    opt("auto", "Auto"),
    opt("bt601_525", "BT.601 (525 lines)"),
    opt("bt601_625", "BT.601 (625 lines)"),
    opt("bt709", "BT.709"),
];

const SCALINGS: &[EnumOption] = &[
    opt("bicubic", "Bicubic"),
    opt("bilinear", "Bilinear"),
    opt("nearest", "Nearest"),
];

const ASPECTS: &[EnumOption] = &[opt("auto", "Auto"), opt("4_3", "4:3"), opt("16_9", "16:9")];

const FITS: &[EnumOption] = &[
    opt("pad", "Pad (letterbox or pillarbox)"),
    opt("crop", "Crop (centre-cut)"),
    opt("14_9", "14:9 (part crop, part pad)"),
    opt("stretch", "Stretch"),
];

const CONVENTIONS: &[EnumOption] = &[
    opt("itu", "ITU: 704 active samples (BT.601)"),
    opt("mpeg", "MPEG/DVD: all 720 samples"),
];

const RATE_MODES: &[EnumOption] = &[
    opt("drop_dup", "Drop or repeat frames"),
    opt("blend", "Blend neighbouring frames"),
    opt("pulldown", "Per field (2:3 pulldown, bob)"),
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
    }
}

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
    }
}

fn float(
    id: &'static str,
    name: &'static str,
    description: &'static str,
    group: &'static str,
    (min, max): (f64, f64),
    default: f64,
) -> ParamSpec {
    ParamSpec {
        id,
        name,
        description,
        group,
        advanced: false,
        kind: ParamKind::Float {
            min,
            max,
            unit: Unit::None,
        },
        default: ParamValue::Float(default),
    }
}

pub fn descriptor() -> ModuleDescriptor {
    let params = vec![
        ParamSpec {
            id: "path",
            name: "File",
            description: "The video file to read. `mrvs render -i` sets it.",
            group: "Source",
            advanced: false,
            kind: ParamKind::Path {
                role: PathRole::Input,
            },
            default: ParamValue::Path(String::new()),
        },
        choice(
            "source_scan",
            "Source scan",
            "Overrides the file's progressive/interlaced flag and field order, for files that \
             are flagged wrongly.",
            "Source",
            true,
            SOURCE_SCANS,
            "auto",
        ),
        choice(
            "source_aspect",
            "Source aspect",
            "The shape of the file's picture: as its flags say, or forced 4:3 or 16:9 (for \
             anamorphic files flagged 4:3, for example).",
            "Source",
            true,
            ASPECTS,
            "auto",
        ),
        choice(
            "source_colorimetry",
            "Source colorimetry",
            "Overrides the file's colour matrix.",
            "Source",
            true,
            COLORIMETRIES,
            "auto",
        ),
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
        choice(
            "scaling",
            "Scaling",
            "The resampling kernel. Bilinear and bicubic are widened when downscaling, so \
             nothing aliases; nearest doesn't filter.",
            "Scaling and aspect",
            false,
            SCALINGS,
            "bicubic",
        ),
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
        float(
            "pan",
            "Pan",
            "Where a crop is taken: −1 left or top, 0 centre, 1 right or bottom.",
            "Scaling and aspect",
            (-1.0, 1.0),
            0.0,
        ),
        choice(
            "par_convention",
            "SD pixel aspect",
            "Which part of a 720-sample SD line the aspect ratio refers to: the 704-sample \
             active picture (BT.601, so a 4:3 picture is 704 wide) or all 720 (MPEG and DVD).",
            "Scaling and aspect",
            false,
            CONVENTIONS,
            "itu",
        ),
        choice(
            "rate_conversion",
            "Rate conversion",
            "How frames are made at another frame rate or scan: drop or repeat whole frames, \
             blend neighbours, or per field (2:3 pulldown for 23.976 → 59.94i; one field per \
             frame for interlaced → progressive).",
            "Timing",
            false,
            RATE_MODES,
            "drop_dup",
        ),
        float(
            "anti_flicker",
            "Anti-flicker",
            "Vertical filtering when fields are cut from progressive frames (0 off, 1 full), \
             against interline twitter.",
            "Timing",
            (0.0, 1.0),
            0.5,
        ),
    ];
    let presets = DIGITAL_RASTERS
        .iter()
        .map(|r| Preset {
            id: r.id,
            name: r.label,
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
        description: "Reads a video file (anything FFmpeg decodes) as [DIGITAL] frames: in the \
                      file's own format, or converted to an SD or HD raster with a chosen \
                      subsampling, colorimetry, aspect ratio, frame rate and field order.",
        params,
        presets,
        factory,
    }
}

/// The conversion settings, as chosen (resolved against the file in `configure`).
#[derive(Debug, Clone)]
struct Settings {
    source_scan: Option<Scan>,
    source_aspect: Option<Rational>,
    source_colorimetry: Option<Colorimetry>,
    raster: String,
    width: u32,
    height: u32,
    custom_rate: Option<Rational>,
    custom_scan: Option<Scan>,
    field_order: Option<FieldOrder>,
    format: String,
    bit_depth: Option<u8>,
    colorimetry: Option<Colorimetry>,
    scaling: Scaling,
    aspect: Option<Rational>,
    fit: Fit,
    pan: f64,
    convention: ParConvention,
    rate: RateMode,
    anti_flicker: f64,
}

fn scan_of(id: &str) -> Option<Scan> {
    match id {
        "progressive" => Some(Scan::Progressive),
        "tff" => Some(Scan::Interlaced(FieldOrder::Tff)),
        "bff" => Some(Scan::Interlaced(FieldOrder::Bff)),
        _ => None,
    }
}

fn aspect_of(id: &str) -> Option<Rational> {
    match id {
        "4_3" => Some(ASPECT_4_3),
        "16_9" => Some(ASPECT_16_9),
        _ => None,
    }
}

fn colorimetry_of(id: &str) -> Option<Colorimetry> {
    match id {
        "bt601_525" => Some(Colorimetry::Bt601_525),
        "bt601_625" => Some(Colorimetry::Bt601_625),
        "bt709" => Some(Colorimetry::Bt709),
        _ => None,
    }
}

impl Settings {
    fn from_params(params: &Params) -> Settings {
        let e = |id| params.enum_id(id);
        Settings {
            source_scan: scan_of(e("source_scan")),
            source_aspect: aspect_of(e("source_aspect")),
            source_colorimetry: colorimetry_of(e("source_colorimetry")),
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
            scaling: match e("scaling") {
                "nearest" => Scaling::Nearest,
                "bilinear" => Scaling::Bilinear,
                _ => Scaling::Bicubic,
            },
            aspect: aspect_of(e("aspect")),
            fit: match e("fit") {
                "crop" => Fit::Crop,
                "14_9" => Fit::Pad14x9,
                "stretch" => Fit::Stretch,
                _ => Fit::Pad,
            },
            pan: params.f64("pan"),
            convention: if e("par_convention") == "mpeg" {
                ParConvention::Mpeg
            } else {
                ParConvention::Itu
            },
            rate: match e("rate_conversion") {
                "blend" => RateMode::Blend,
                "pulldown" => RateMode::PerField,
                _ => RateMode::DropDup,
            },
            anti_flicker: params.f64("anti_flicker"),
        }
    }

    fn overrides(&self) -> InputOverrides {
        InputOverrides {
            scan: self.source_scan,
            colorimetry: self.source_colorimetry,
            ..InputOverrides::default()
        }
    }

    /// The source format as the conversion sees it (with a forced aspect ratio).
    fn source(&self, file: FrameFormat) -> FrameFormat {
        match self.source_aspect {
            Some(aspect) => FrameFormat {
                par: par_for(file.width, file.height, aspect, self.convention),
                ..file
            },
            None => file,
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
            Some(aspect) => par_for(width, height, aspect, self.convention),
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
            pan: self.pan,
            convention: self.convention,
            scaling: self.scaling,
            rate: self.rate,
            anti_flicker: self.anti_flicker,
            target_picture: None,
        })
    }
}

fn factory(params: &Params) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(DigitalVideoSource {
        path: params.path("path").map(PathBuf::from),
        settings: Settings::from_params(params),
        range: None,
        input: None,
        converter: None,
        first: 0,
        end: None,
        next: 0,
        drained: false,
    }))
}

struct DigitalVideoSource {
    path: Option<PathBuf>,
    settings: Settings,
    range: Option<TimeRange>,
    input: Option<Input>,
    converter: Option<Converter>,
    /// Index of the first source frame to use.
    first: u64,
    /// Index of the first source frame not to use.
    end: Option<u64>,
    /// Index in the file of the next frame to decode.
    next: u64,
    /// Whether every source frame has gone into the converter.
    drained: bool,
}

impl DigitalVideoSource {
    /// The next source frame in the range, or `None` at its end.
    fn next_source(
        &mut self,
        ctx: &Context,
    ) -> Result<Option<mrvs_core::signal::Frame>, ModuleError> {
        let input = self
            .input
            .as_mut()
            .ok_or_else(|| ModuleError::Other("not configured".into()))?;
        while self.next < self.first {
            if ctx.cancel.is_cancelled() || !input.skip_frame()? {
                return Ok(None);
            }
            self.next += 1;
        }
        if self.end.is_some_and(|end| self.next >= end) {
            return Ok(None);
        }
        let frame = input.next_frame()?;
        self.next += u64::from(frame.is_some());
        Ok(frame)
    }
}

impl Module for DigitalVideoSource {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![],
            outputs: vec![PortSpec::new("video", SignalKind::Digital)],
        }
    }

    fn setup(&mut self, setup: &Setup) {
        self.range = setup.range;
    }

    fn configure(&mut self, _: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let path = self.path.as_ref().ok_or_else(|| {
            ModuleError::Other("no input file: pass -i or set the `path` parameter".into())
        })?;
        let input = Input::open(path, &self.settings.overrides())?;
        let source = self.settings.source(*input.format());
        (self.first, self.end) = frame_span(self.range, source.frame_rate);
        if let Some(range) = self.range {
            let fps = source.frame_rate.to_f64();
            if self.end.is_some_and(|end| end <= self.first) {
                return Err(ModuleError::Other(format!(
                    "the range {} contains no frames at {fps:.3} fps",
                    describe(range)
                )));
            }
            if let Some(total) = input.expected_frames().filter(|&t| t <= self.first) {
                return Err(ModuleError::Other(format!(
                    "the range starts at {} s, after the end of {} ({:.3} s)",
                    range.start,
                    path.display(),
                    total as f64 / fps
                )));
            }
        }
        let spec = self.settings.spec(&source)?;
        let converter = Converter::new(source, &spec)?;
        let output = converter.output();
        self.input = Some(input);
        self.converter = Some(converter);
        Ok(vec![SignalFormat::Digital(output)])
    }

    fn generate(&mut self, out: &mut Outputs, ctx: &Context) -> Result<Flow, ModuleError> {
        loop {
            let converter = self
                .converter
                .as_mut()
                .ok_or_else(|| ModuleError::Other("not configured".into()))?;
            if let Some(frame) = converter.pop()? {
                out.push(0, Signal::Digital(frame));
                return Ok(Flow::Continue);
            }
            if self.drained {
                return Ok(Flow::Done);
            }
            match self.next_source(ctx)? {
                Some(frame) => self.converter.as_mut().expect("configured").push(frame)?,
                None => {
                    self.drained = true;
                    self.converter.as_mut().expect("configured").finish();
                }
            }
        }
    }

    fn expected_units(&self) -> Option<u64> {
        let total = self.input.as_ref()?.expected_frames()?;
        let end = self.end.map_or(total, |end| end.min(total));
        let frames = end.saturating_sub(self.first);
        Some(self.converter.as_ref()?.output_count(frames))
    }
}

fn describe(range: TimeRange) -> String {
    match range.end {
        Some(end) => format!("{}–{} s", range.start, end),
        None => format!("from {} s", range.start),
    }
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
