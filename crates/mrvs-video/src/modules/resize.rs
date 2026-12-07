//! `utility.resize`: scales `[DIGITAL-VIDEO]` frames to another size (SPEC §2.6), with the
//! [`Converter`]'s kernels. Interlaced material is scaled field by field unless that is turned
//! off. One frame in gives one frame out.

use std::sync::Arc;

use mrvs_core::Rational;
use mrvs_core::module::{
    Category, Context, EnumOption, Module, ModuleDescriptor, ModuleError, Outputs, ParamSpec,
    ParamValue, Params, PortSpec, Ports, Preset, Unit, hint,
};
use mrvs_core::signal::{Frame, FrameFormat, Scan, Signal, SignalFormat, SignalKind};

use super::analog::{scaling_of, scaling_param};
use super::opt;
use super::settings::{boolean, choice, integer};
use crate::digital::{Converter, Fit, ParConvention, Scaling, Spec};

pub const TYPE_ID: &str = "utility.resize";

/// What the parameters describe.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResizeSpec {
    /// 0 keeps the input's.
    pub width: u32,
    pub height: u32,
    pub scaling: Scaling,
    /// Whether the pixel aspect ratio changes so the picture keeps its shape (or is kept, so
    /// the picture stretches).
    pub keep_shape: bool,
    /// Whether interlaced material is scaled field by field (or as woven frames).
    pub field_aware: bool,
}

impl Default for ResizeSpec {
    fn default() -> Self {
        ResizeSpec {
            width: 0,
            height: 0,
            scaling: Scaling::Bicubic,
            keep_shape: true,
            field_aware: true,
        }
    }
}

impl ResizeSpec {
    /// The output format for `input`.
    pub fn output(&self, input: &FrameFormat) -> FrameFormat {
        let pick = |n: u32, keep: u32| if n == 0 { keep } else { n };
        let (w, h) = (
            pick(self.width, input.width),
            pick(self.height, input.height),
        );
        let par = if self.keep_shape {
            input.par.mul(Rational::new(
                i64::from(input.width) * i64::from(h),
                i64::from(w) * i64::from(input.height),
            ))
        } else {
            input.par
        };
        FrameFormat {
            width: w,
            height: h,
            par,
            ..*input
        }
    }
}

/// A resize of a stream of frames.
#[derive(Debug)]
pub struct Resizer {
    converter: Converter,
    /// The real output format, when frames go through the converter relabelled as
    /// progressive (field-unaware scaling of interlaced material).
    relabel: Option<(FrameFormat, FrameFormat)>,
}

impl Resizer {
    pub fn new(input: FrameFormat, spec: &ResizeSpec) -> Result<Resizer, ModuleError> {
        let output = spec.output(&input);
        output.validate()?;
        let woven = !spec.field_aware && input.scan != Scan::Progressive;
        let (source, target) = if woven {
            let p = |f: FrameFormat| FrameFormat {
                scan: Scan::Progressive,
                ..f
            };
            (p(input), p(output))
        } else {
            (input, output)
        };
        let converter = Converter::new(
            source,
            &Spec {
                width: target.width,
                height: target.height,
                par: target.par,
                // The whole frame is the picture, and it goes onto the whole frame.
                fit: Fit::Stretch,
                convention: ParConvention::Mpeg,
                scaling: spec.scaling,
                ..Spec::keep(&source)
            },
        )?;
        Ok(Resizer {
            converter,
            relabel: woven.then_some((source, output)),
        })
    }

    pub fn output(&self) -> FrameFormat {
        match self.relabel {
            Some((_, output)) => output,
            None => self.converter.output(),
        }
    }

    /// Whether frames pass through unchanged (the size stays).
    pub fn is_passthrough(&self) -> bool {
        self.converter.is_passthrough()
    }

    /// Resizes one frame.
    pub fn run(&mut self, frame: Frame) -> Result<Frame, ModuleError> {
        let frame = match self.relabel {
            Some((source, _)) => frame.with_format(source)?,
            None => frame,
        };
        self.converter.push(frame)?;
        let out = self
            .converter
            .pop()?
            .expect("one frame in gives one frame out at the same rate");
        Ok(match self.relabel {
            Some((_, output)) => out.with_format(output)?,
            None => out,
        })
    }
}

const ASPECTS: &[EnumOption] = &[
    opt(
        "keep_shape",
        "Keep the picture's shape (the pixel aspect ratio follows)",
    ),
    opt("keep_par", "Keep the pixel aspect ratio (stretch)"),
];

fn params() -> Vec<ParamSpec> {
    const SIZE: &str = "Size";
    const SCALING: &str = "Scaling and aspect";
    let d = ResizeSpec::default();
    vec![
        integer(
            "width",
            "Width",
            "The new width in samples (0 keeps the input's).",
            SIZE,
            (0, 8192, Unit::Samples),
            0,
        ),
        integer(
            "height",
            "Height",
            "The new height in lines (0 keeps the input's). Interlaced material needs an even \
             height.",
            SIZE,
            (0, 8192, Unit::Lines),
            0,
        ),
        scaling_param(),
        choice(
            "aspect",
            "Aspect",
            "Whether the picture keeps its shape (the pixel aspect ratio is set to match) or \
             the pixel aspect ratio stays and the picture stretches.",
            SCALING,
            ASPECTS,
            "keep_shape",
        ),
        boolean(
            "field_aware",
            "Field-aware",
            "Scales interlaced material field by field, as a broadcast scaler does. Off, the \
             woven frame is scaled as one picture, as cheap scalers did: the two fields bleed \
             into each other, and moving edges comb and smear.",
            SCALING,
            d.field_aware,
        ),
    ]
}

fn presets() -> Vec<Preset> {
    let i = ParamValue::Int;
    let size = |w: i64, h: i64| vec![("width", i(w)), ("height", i(h))];
    vec![
        Preset {
            id: "sd_576",
            name: "720×576",
            description: "Standard definition, 625 lines (PAL, SECAM) without its blanking.",
            values: size(720, 576),
        },
        Preset {
            id: "sd_480",
            name: "720×480",
            description: "Standard definition, 525 lines (NTSC) without its blanking.",
            values: size(720, 480),
        },
        Preset {
            id: "hd_720",
            name: "1280×720",
            description: "720-line HD, as a 720p broadcast or video file.",
            values: size(1280, 720),
        },
        Preset {
            id: "hd_1080",
            name: "1920×1080",
            description: "1080-line full HD, as Blu-ray or a 1080i broadcast.",
            values: size(1920, 1080),
        },
    ]
}

pub fn descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "Resize",
        category: Category::Utility,
        description: "Scales frames to another size with a point, bilinear, bicubic or Lanczos \
                      kernel, field by field for interlaced material. The picture keeps its \
                      shape unless set to stretch.",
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
pub fn resize_spec(params: &Params) -> ResizeSpec {
    ResizeSpec {
        width: params.i64("width").max(0) as u32,
        height: params.i64("height").max(0) as u32,
        scaling: scaling_of(params.enum_id("scaling")),
        keep_shape: params.enum_id("aspect") != "keep_par",
        field_aware: params.bool("field_aware"),
    }
}

fn factory(params: &Params) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(ResizeModule {
        spec: resize_spec(params),
        resizer: None,
    }))
}

struct ResizeModule {
    spec: ResizeSpec,
    resizer: Option<Resizer>,
}

impl Module for ResizeModule {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("in", SignalKind::DigitalVideo)],
            outputs: vec![PortSpec::new("out", SignalKind::DigitalVideo)],
        }
    }

    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let [SignalFormat::DigitalVideo(input)] = inputs else {
            return Err(ModuleError::InvalidInput(
                "one [DIGITAL-VIDEO] input".into(),
            ));
        };
        let resizer = Resizer::new(*input, &self.spec)?;
        let output = resizer.output();
        self.resizer = Some(resizer);
        Ok(vec![SignalFormat::DigitalVideo(output)])
    }

    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        _: &Context,
    ) -> Result<(), ModuleError> {
        let resizer = self.resizer.as_mut().expect("configured");
        if resizer.is_passthrough() {
            out.push_shared(0, input);
            return Ok(());
        }
        let Signal::DigitalVideo(frame) = Arc::unwrap_or_clone(input) else {
            return Err(ModuleError::InvalidInput(
                "expected a [DIGITAL-VIDEO] frame".into(),
            ));
        };
        out.push(0, Signal::DigitalVideo(resizer.run(frame)?));
        Ok(())
    }
}

/// 0 keeps the input's size.
fn hints(p: &mut [ParamSpec]) {
    hint(p, &["width", "height"], |s| s.special(0.0, "the input's"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::module::Registry;
    use mrvs_core::signal::{
        ChromaSiting, ColorModel, Colorimetry, FieldOrder, Range, Subsampling,
    };

    #[test]
    fn parameters_map_to_the_spec() {
        let mut r = Registry::new();
        super::super::register(&mut r).unwrap();
        assert_eq!(r.get(TYPE_ID).unwrap().category, Category::Utility);
        let p = r.params_for(TYPE_ID, None, &[]).unwrap();
        assert_eq!(resize_spec(&p), ResizeSpec::default());
        let e = |s: &str| ParamValue::Enum(s.into());
        let p = r
            .params_for(
                TYPE_ID,
                None,
                &[
                    ("width", ParamValue::Int(640)),
                    ("height", ParamValue::Int(480)),
                    ("scaling", e("lanczos")),
                    ("aspect", e("keep_par")),
                    ("field_aware", ParamValue::Bool(false)),
                ],
            )
            .unwrap();
        assert_eq!(
            resize_spec(&p),
            ResizeSpec {
                width: 640,
                height: 480,
                scaling: Scaling::Lanczos,
                keep_shape: false,
                field_aware: false,
            }
        );
        let p = r.params_for(TYPE_ID, Some("hd_1080"), &[]).unwrap();
        assert_eq!(
            (resize_spec(&p).width, resize_spec(&p).height),
            (1920, 1080)
        );
    }

    #[test]
    fn keeping_the_shape_sets_the_pixel_aspect_ratio() {
        let input = FrameFormat {
            width: 720,
            height: 576,
            color_model: ColorModel::YCbCr,
            subsampling: Subsampling::S422,
            siting: ChromaSiting::Left,
            bit_depth: 8,
            range: Range::Limited,
            colorimetry: Colorimetry::Bt601_625,
            scan: Scan::Interlaced(FieldOrder::Tff),
            frame_rate: Rational::integer(25),
            par: Rational::new(12, 11),
        };
        let spec = ResizeSpec {
            width: 1440,
            height: 1080,
            ..ResizeSpec::default()
        };
        // 12/11 · (720·1080)/(1440·576) = 12/11 · 15/16 = 45/44.
        assert_eq!(spec.output(&input).par, Rational::new(45, 44));
        let stretch = ResizeSpec {
            keep_shape: false,
            ..spec
        };
        assert_eq!(stretch.output(&input).par, input.par);
        // 0 keeps a side.
        let half = ResizeSpec {
            width: 360,
            ..ResizeSpec::default()
        };
        let out = half.output(&input);
        assert_eq!(
            (out.width, out.height, out.par),
            (360, 576, Rational::new(24, 11))
        );
    }
}
