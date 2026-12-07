//! `utility.standards_converter`: 50 ↔ 59.94 Hz standards conversion of `[DIGITAL-VIDEO]` frames
//! (SPEC §2.6), around [`StandardsConverter`]. Frames go in in order; the output keeps the
//! running time, so it has about 6/5 (or 5/6) as many.

use std::sync::Arc;

use mrvs_core::module::{
    Category, Context, EnumOption, Module, ModuleDescriptor, ModuleError, Outputs, ParamSpec,
    ParamValue, Params, PortSpec, Ports, Preset, Unit, When, hint,
};
use mrvs_core::signal::{Signal, SignalFormat, SignalKind};

use super::opt;
use super::settings::{advanced, choice, integer};
use crate::digital::Scaling;
use crate::digital::standards::{Method, StandardsConverter, StandardsSpec, Target};

pub const TYPE_ID: &str = "utility.standards_converter";

const TARGETS: &[EnumOption] = &[
    opt("auto", "Auto (the other one)"),
    opt("625_50", "625 lines, 50 Hz (576 lines; 50i, 25p or 50p)"),
    opt(
        "525_59.94",
        "525 lines, 59.94 Hz (480 lines; 59.94i, 29.97p or 59.94p)",
    ),
];

pub(crate) const METHODS: &[EnumOption] = &[
    opt(
        "drop_repeat",
        "Field drop/repeat (the oldest: sharp, but motion judders)",
    ),
    opt(
        "field_blend",
        "Field blend (1980s electronic converters: smooth, double image on motion)",
    ),
    opt(
        "motion_compensated",
        "Motion-compensated (late 1990s: moving objects stay whole)",
    ),
];

const VERTICAL: &[EnumOption] = &[
    opt("line_repeat", "Line repeat (no interpolation, jagged)"),
    opt("2_line", "2-line (linear, soft)"),
    opt("4_line", "4-line (cubic)"),
    opt("6_line", "6-line (Lanczos, sharpest)"),
];

fn params() -> Vec<ParamSpec> {
    const CONVERSION: &str = "Conversion";
    let mut params = vec![choice(
        "target",
        "Target",
        "The standard to convert to. SD changes between 576 and 480 lines (486 counts as 480); \
         other sizes only change their rate.",
        CONVERSION,
        TARGETS,
        "auto",
    )];
    params.extend(method_params(CONVERSION, METHODS));
    params
}

/// `method`, `vertical` and `search_range`, in `group` (shared with
/// `convert.standards_converter`; [`standards_spec`] reads them).
pub(crate) fn method_params(group: &'static str, methods: &'static [EnumOption]) -> Vec<ParamSpec> {
    let d = StandardsSpec::default();
    let mut p = vec![
        choice(
            "method",
            "Method",
            "How each output field is made from the source fields around its time.",
            group,
            methods,
            "field_blend",
        ),
        choice(
            "vertical",
            "Vertical interpolation",
            "How fields are moved onto the other standard's lines: more lines in the \
             interpolator keep more vertical detail.",
            group,
            VERTICAL,
            "4_line",
        ),
        advanced(integer(
            "search_range",
            "Motion search range",
            "How far the motion-compensated converter looks for moving objects, ± samples \
             across per field (half that down). Faster motion falls back to a blend.",
            group,
            (4, 96, Unit::Samples),
            i64::from(d.search_range),
        )),
    ];
    hint(&mut p, &["search_range"], |s| {
        s.only_when(When::Is("method", &["motion_compensated"]))
    });
    hint(&mut p, &["method"], |s| s.key());
    p
}

fn presets() -> Vec<Preset> {
    let e = |s: &str| ParamValue::Enum(s.into());
    let preset = |id, name, description, method: &str, vertical: &str| Preset {
        id,
        name,
        description,
        values: vec![("method", e(method)), ("vertical", e(vertical))],
    };
    vec![
        preset(
            "drop_repeat",
            "Early field drop/repeat converter",
            "The first digital converters: fields dropped or repeated, so motion judders.",
            "drop_repeat",
            "2_line",
        ),
        preset(
            "electronic_1980s",
            "1980s electronic converter",
            "A 1980s broadcast converter: neighbouring fields blended, so motion is smooth but doubled.",
            "field_blend",
            "4_line",
        ),
        preset(
            "motion_compensated_1990s",
            "Late-1990s motion-compensated converter",
            "A late-1990s converter that follows motion: smooth and sharp, with the odd artefact on fast action.",
            "motion_compensated",
            "6_line",
        ),
    ]
}

pub fn descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "Standards Converter",
        category: Category::Utility,
        description: "Converts between 50 Hz (625 lines) and 59.94 Hz (525 lines), field by \
                      field, as period converters did: drop/repeat judders, field blending \
                      leaves a double image on motion, and motion compensation keeps moving \
                      objects whole. The running time is kept.",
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
pub fn standards_spec(params: &Params) -> StandardsSpec {
    StandardsSpec {
        target: match params.enum_id("target") {
            "625_50" => Target::Hz50,
            "525_59.94" => Target::Hz59_94,
            _ => Target::Auto,
        },
        ..method_spec(params)
    }
}

/// What [`method_params`] describe, with an automatic target.
pub(crate) fn method_spec(params: &Params) -> StandardsSpec {
    StandardsSpec {
        target: Target::Auto,
        method: match params.enum_id("method") {
            "drop_repeat" => Method::DropRepeat,
            "motion_compensated" => Method::MotionCompensated,
            _ => Method::FieldBlend,
        },
        vertical: match params.enum_id("vertical") {
            "line_repeat" => Scaling::Nearest,
            "2_line" => Scaling::Bilinear,
            "6_line" => Scaling::Lanczos,
            _ => Scaling::Bicubic,
        },
        search_range: params.i64("search_range").clamp(1, 1024) as u32,
    }
}

fn factory(params: &Params) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(StandardsModule {
        spec: standards_spec(params),
        converter: None,
    }))
}

struct StandardsModule {
    spec: StandardsSpec,
    converter: Option<StandardsConverter>,
}

impl StandardsModule {
    fn drain(&mut self, out: &mut Outputs) -> Result<(), ModuleError> {
        let c = self.converter.as_mut().expect("configured");
        while let Some(frame) = c.pop()? {
            out.push(0, Signal::DigitalVideo(frame));
        }
        Ok(())
    }
}

impl Module for StandardsModule {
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
        let c = StandardsConverter::new(*input, &self.spec)?;
        let output = c.output();
        self.converter = Some(c);
        Ok(vec![SignalFormat::DigitalVideo(output)])
    }

    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        _: &Context,
    ) -> Result<(), ModuleError> {
        let Signal::DigitalVideo(frame) = Arc::unwrap_or_clone(input) else {
            return Err(ModuleError::InvalidInput(
                "expected a [DIGITAL-VIDEO] frame".into(),
            ));
        };
        self.converter.as_mut().expect("configured").push(frame)?;
        self.drain(out)
    }

    fn finish(&mut self, out: &mut Outputs, _: &Context) -> Result<(), ModuleError> {
        self.converter.as_mut().expect("configured").finish();
        self.drain(out)
    }
}

/// The target is a key mode (the method's hints come with [`method_params`]).
fn hints(p: &mut [ParamSpec]) {
    hint(p, &["target"], |s| s.key());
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
        assert_eq!(standards_spec(&p), StandardsSpec::default());
        let e = |s: &str| ParamValue::Enum(s.into());
        let p = r
            .params_for(
                TYPE_ID,
                None,
                &[
                    ("target", e("525_59.94")),
                    ("method", e("motion_compensated")),
                    ("vertical", e("line_repeat")),
                    ("search_range", ParamValue::Int(16)),
                ],
            )
            .unwrap();
        assert_eq!(
            standards_spec(&p),
            StandardsSpec {
                target: Target::Hz59_94,
                method: Method::MotionCompensated,
                vertical: Scaling::Nearest,
                search_range: 16,
            }
        );
        for (preset, method, vertical) in [
            ("drop_repeat", Method::DropRepeat, Scaling::Bilinear),
            ("electronic_1980s", Method::FieldBlend, Scaling::Bicubic),
            (
                "motion_compensated_1990s",
                Method::MotionCompensated,
                Scaling::Lanczos,
            ),
        ] {
            let s = standards_spec(&r.params_for(TYPE_ID, Some(preset), &[]).unwrap());
            assert_eq!((s.method, s.vertical), (method, vertical), "{preset}");
        }
    }
}
