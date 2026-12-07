//! `utility.crop_pad`: pixel-exact cropping and padding of `[DIGITAL-VIDEO]` frames (SPEC §2.6),
//! around [`crate::digital::crop::CropPad`]. One frame in gives one frame out.

use std::sync::Arc;

use mrvs_core::module::{
    Category, Context, EnumOption, Module, ModuleDescriptor, ModuleError, Outputs, ParamSpec,
    ParamValue, Params, PortSpec, Ports, Preset, Unit, When, hint,
};
use mrvs_core::signal::{FrameFormat, Signal, SignalFormat, SignalKind};

use super::opt;
use super::settings::{choice, float, integer};
use crate::digital::ParConvention;
use crate::digital::aspect::{ASPECT_4_3, ASPECT_16_9, aspect_of};
use crate::digital::crop::{CropPad, alignment};

pub const TYPE_ID: &str = "utility.crop_pad";

/// What the left and right edges do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Shape {
    /// The crop and pad values as set.
    #[default]
    Custom,
    /// Crop the sides of a wider picture to 4:3 (centre-cut, with a pan).
    CentreCut,
    /// Pad the sides of a narrower picture out to 16:9 (pillarbox).
    Pillarbox,
}

/// What the parameters describe.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CropPadSpec {
    /// Crop, then pad, (left, right, top, bottom) in pixels.
    pub crop: [u32; 4],
    pub pad: [u32; 4],
    /// Replaces the left and right values when not custom.
    pub shape: Shape,
    /// Where a centre-cut is taken: −1 left, 0 centre, 1 right.
    pub pan: f64,
}

impl CropPadSpec {
    /// The crop and pad for an input of format `input`.
    pub fn resolve(&self, input: &FrameFormat) -> CropPad {
        let mut c = CropPad {
            crop: self.crop,
            pad: self.pad,
        };
        let aspect = aspect_of(input.width, input.height, input.par, ParConvention::Itu);
        let width = f64::from(input.width);
        // Both sides together in steps of two alignment units, so they stay equal.
        let (step, _) = alignment(input);
        let whole = |n: f64| (libm::round(n / f64::from(2 * step)) as u32) * 2 * step;
        match self.shape {
            Shape::Custom => {}
            Shape::CentreCut => {
                let keep = width * ASPECT_4_3.to_f64() / aspect;
                let total = whole((width - keep).max(0.0));
                let pan = self.pan.clamp(-1.0, 1.0);
                let left = (libm::round(f64::from(total) / 2.0 * (1.0 + pan) / f64::from(step))
                    as u32)
                    * step;
                c.crop[0] = left.min(total);
                c.crop[1] = total - c.crop[0];
                c.pad[0] = 0;
                c.pad[1] = 0;
            }
            Shape::Pillarbox => {
                let full = width * ASPECT_16_9.to_f64() / aspect;
                let total = whole((full - width).max(0.0));
                c.crop[0] = 0;
                c.crop[1] = 0;
                c.pad[0] = total / 2;
                c.pad[1] = total / 2;
            }
        }
        c
    }
}

const SHAPES: &[EnumOption] = &[
    opt("custom", "Custom (the values below)"),
    opt("centre_cut", "Centre-cut to 4:3"),
    opt("pillarbox", "Pillarbox to 16:9"),
];

const SIDES: [&str; 4] = ["left", "right", "top", "bottom"];

fn params() -> Vec<ParamSpec> {
    const SHAPE: &str = "Shape";
    const CROP: &str = "Crop";
    const PAD: &str = "Pad";
    let mut p = vec![
        choice(
            "shape",
            "Shape",
            "Custom uses the values below. Centre-cut crops the sides of a wider picture to 4:3, \
             pillarbox pads a narrower one out to 16:9 (both at the frame's pixel aspect ratio, \
             so nothing is rescaled); they replace the left and right values.",
            SHAPE,
            SHAPES,
            "custom",
        ),
        float(
            "pan",
            "Pan",
            "Where a centre-cut is taken: −1 left, 0 centre, 1 right.",
            SHAPE,
            (-1.0, 1.0, Unit::None),
            0.0,
        ),
    ];
    let ids = [
        ["crop_left", "crop_right", "crop_top", "crop_bottom"],
        ["pad_left", "pad_right", "pad_top", "pad_bottom"],
    ];
    let names = [
        ["Crop left", "Crop right", "Crop top", "Crop bottom"],
        ["Pad left", "Pad right", "Pad top", "Pad bottom"],
    ];
    for (k, group) in [CROP, PAD].into_iter().enumerate() {
        for side in 0..4 {
            let unit = if side < 2 { Unit::Samples } else { Unit::Lines };
            p.push(integer(
                ids[k][side],
                names[k][side],
                if k == 0 {
                    "Pixels cut off this side (first). Must fall on whole chroma samples: even on \
                     4:2:2 and 4:2:0, a multiple of 4 on 4:1:1; rows a multiple of 4 on \
                     interlaced 4:2:0. An odd number of rows on interlaced material swaps the \
                     field order."
                } else {
                    "Black pixels added on this side (after the crop), with the same steps as \
                     the crop."
                },
                group,
                (0, 8192, unit),
                0,
            ));
        }
    }
    p
}

fn presets() -> Vec<Preset> {
    let e = |s: &str| ParamValue::Enum(s.into());
    let i = ParamValue::Int;
    let custom = |crop: i64, pad: i64| {
        vec![
            ("shape", e("custom")),
            ("crop_left", i(crop)),
            ("crop_right", i(crop)),
            ("pad_left", i(pad)),
            ("pad_right", i(pad)),
        ]
    };
    vec![
        Preset {
            id: "itu_704",
            name: "720 → 704 (the BT.601 active picture)",
            description: "Cuts the 8 pixels each side a BT.601 line has beyond the 4:3 picture.",
            values: custom(8, 0),
        },
        Preset {
            id: "pad_720",
            name: "704 → 720",
            description: "Pads a 704-wide picture back to 720 with black at the sides.",
            values: custom(0, 8),
        },
        Preset {
            id: "centre_cut",
            name: "Centre-cut 16:9 → 4:3",
            description: "A widescreen picture with its sides cut off for a 4:3 TV, as broadcasters did.",
            values: vec![("shape", e("centre_cut")), ("pan", ParamValue::Float(0.0))],
        },
        Preset {
            id: "pillarbox",
            name: "Pillarbox 4:3 → 16:9",
            description: "A 4:3 picture in a 16:9 frame, with black bars at the sides.",
            values: vec![("shape", e("pillarbox"))],
        },
    ]
}

pub fn descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "Crop / Pad",
        category: Category::Utility,
        description: "Pixel-exact cropping and padding: samples are copied, never rescaled, and \
                      padding is black. The pixel aspect ratio is kept; an odd shift of an \
                      interlaced picture swaps its field order.",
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
pub fn crop_pad_spec(params: &Params) -> CropPadSpec {
    let side = |prefix: &str| {
        SIDES.map(|s| {
            let id = format!("{prefix}_{s}");
            params.i64(&id).max(0) as u32
        })
    };
    CropPadSpec {
        crop: side("crop"),
        pad: side("pad"),
        shape: match params.enum_id("shape") {
            "centre_cut" => Shape::CentreCut,
            "pillarbox" => Shape::Pillarbox,
            _ => Shape::Custom,
        },
        pan: params.f64("pan"),
    }
}

fn factory(params: &Params) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(CropPadModule {
        spec: crop_pad_spec(params),
        resolved: None,
    }))
}

struct CropPadModule {
    spec: CropPadSpec,
    /// The crop and pad, and the output format, once configured.
    resolved: Option<(CropPad, FrameFormat)>,
}

impl Module for CropPadModule {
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
        let c = self.spec.resolve(input);
        let output = c.output(input)?;
        self.resolved = Some((c, output));
        Ok(vec![SignalFormat::DigitalVideo(output)])
    }

    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        _: &Context,
    ) -> Result<(), ModuleError> {
        let (c, output) = self.resolved.as_ref().expect("configured");
        if c.is_identity() {
            out.push_shared(0, input);
            return Ok(());
        }
        let Signal::DigitalVideo(frame) = &*input else {
            return Err(ModuleError::InvalidInput(
                "expected a [DIGITAL-VIDEO] frame".into(),
            ));
        };
        out.push(0, Signal::DigitalVideo(c.apply(frame, *output)?));
        Ok(())
    }
}

/// The custom amounts for a custom shape, the pan for a centre cut.
fn hints(p: &mut [ParamSpec]) {
    hint(p, &["shape"], |s| s.key());
    hint(
        p,
        &[
            "crop_left",
            "crop_right",
            "crop_top",
            "crop_bottom",
            "pad_left",
            "pad_right",
            "pad_top",
            "pad_bottom",
        ],
        |s| s.only_when(When::Is("shape", &["custom"])),
    );
    hint(p, &["pan"], |s| {
        s.only_when(When::Is("shape", &["centre_cut"]))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::Rational;
    use mrvs_core::module::Registry;
    use mrvs_core::signal::{
        ChromaSiting, ColorModel, Colorimetry, FieldOrder, Range, Scan, Subsampling,
    };

    fn format(width: u32, height: u32, par: Rational) -> FrameFormat {
        FrameFormat {
            width,
            height,
            color_model: ColorModel::YCbCr,
            subsampling: Subsampling::S422,
            siting: ChromaSiting::Left,
            bit_depth: 8,
            range: Range::Limited,
            colorimetry: Colorimetry::Bt709,
            scan: Scan::Interlaced(FieldOrder::Tff),
            frame_rate: Rational::integer(25),
            par,
        }
    }

    #[test]
    fn parameters_map_to_the_spec() {
        let mut r = Registry::new();
        super::super::register(&mut r).unwrap();
        assert_eq!(r.get(TYPE_ID).unwrap().category, Category::Utility);
        let p = r.params_for(TYPE_ID, None, &[]).unwrap();
        assert_eq!(crop_pad_spec(&p), CropPadSpec::default());
        let p = r
            .params_for(
                TYPE_ID,
                None,
                &[
                    ("crop_left", ParamValue::Int(2)),
                    ("crop_bottom", ParamValue::Int(4)),
                    ("pad_right", ParamValue::Int(6)),
                    ("pad_top", ParamValue::Int(8)),
                    ("pan", ParamValue::Float(0.5)),
                ],
            )
            .unwrap();
        assert_eq!(
            crop_pad_spec(&p),
            CropPadSpec {
                crop: [2, 0, 0, 4],
                pad: [0, 6, 8, 0],
                shape: Shape::Custom,
                pan: 0.5,
            }
        );
        let p = r.params_for(TYPE_ID, Some("itu_704"), &[]).unwrap();
        assert_eq!(crop_pad_spec(&p).crop, [8, 8, 0, 0]);
        let p = r.params_for(TYPE_ID, Some("pad_720"), &[]).unwrap();
        assert_eq!(crop_pad_spec(&p).pad, [8, 8, 0, 0]);
    }

    #[test]
    fn shapes_follow_the_display_aspect() {
        let cut = CropPadSpec {
            shape: Shape::CentreCut,
            ..CropPadSpec::default()
        };
        // 1920×1080 square pixels: keep 1440.
        let hd = format(1920, 1080, Rational::integer(1));
        assert_eq!(cut.resolve(&hd).crop, [240, 240, 0, 0]);
        // Anamorphic 16:9 625 (PAR 16:11 on the 704-sample picture): keep 540 of 720.
        let sd = format(720, 576, Rational::new(16, 11));
        assert_eq!(cut.resolve(&sd).crop, [90, 90, 0, 0]);
        // Panned right, in whole chroma samples.
        let right = CropPadSpec { pan: 1.0, ..cut };
        assert_eq!(right.resolve(&hd).crop, [480, 0, 0, 0]);
        // Already 4:3: nothing to cut.
        assert_eq!(
            cut.resolve(&format(1440, 1080, Rational::integer(1))).crop,
            [0; 4]
        );

        let pillar = CropPadSpec {
            shape: Shape::Pillarbox,
            ..CropPadSpec::default()
        };
        assert_eq!(
            pillar
                .resolve(&format(1440, 1080, Rational::integer(1)))
                .pad,
            [240, 240, 0, 0]
        );
        assert_eq!(pillar.resolve(&hd).pad, [0; 4]);
    }
}
