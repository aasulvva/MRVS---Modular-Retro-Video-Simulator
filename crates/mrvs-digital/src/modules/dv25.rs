//! `format.minidv` and `format.digital8`: consumer DV25 decks (SPEC §2.4), around the DV engine
//! ([`crate::dv`]). Digital8 records the same DV25 bitstream as miniDV on Hi8/Video8 tape, so
//! the two modules share everything but their name.

use std::sync::Arc;

use mrvs_core::module::{
    Category, Context, EnumOption, Module, ModuleDescriptor, ModuleError, Outputs, ParamSpec,
    Params, PortSpec, Ports,
};
use mrvs_core::signal::{Signal, SignalFormat, SignalKind};
use mrvs_video::modules::opt;
use mrvs_video::modules::settings::choice;

use crate::dv::{Aspect, DvEngine, DvSpec, Played};
use crate::formats::dv25::DvSystem;

pub const MINIDV: &str = "format.minidv";
pub const DIGITAL8: &str = "format.digital8";

const STANDARDS: &[EnumOption] = &[
    opt("auto", "Auto (625/50 for 25 and 50 Hz input, else 525/60)"),
    opt("525", "525/60 (720×480, 4:1:1)"),
    opt("625", "625/50 (720×576, 4:2:0)"),
];

const ASPECTS: &[EnumOption] = &[
    opt("auto", "Auto (16:9 for wide input, else 4:3)"),
    opt("4_3", "4:3"),
    opt("16_9", "16:9 (squeezed, flagged wide)"),
];

const RECORDING: &str = "Recording";

fn params() -> Vec<ParamSpec> {
    vec![
        choice(
            "standard",
            "Standard",
            "The line system. Input at another raster or rate is converted to it first.",
            RECORDING,
            STANDARDS,
            "auto",
        ),
        choice(
            "aspect",
            "Aspect ratio",
            "The picture's shape. 16:9 is recorded anamorphically and flagged in the stream.",
            RECORDING,
            ASPECTS,
            "auto",
        ),
    ]
}

/// The miniDV module.
pub fn minidv() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: MINIDV,
        name: "miniDV",
        category: Category::Format,
        description: "A miniDV deck (IEC 61834, DV25) recording its input and playing it back: \
                      FFmpeg's dvvideo encoder (intra-frame DCT with adaptive 2-4-8 field \
                      coding, segment-based fixed-rate quantisation) at 720×480 4:1:1 or \
                      720×576 4:2:0 with DV's line-sequential chroma, 4:3 or 16:9. Outputs the \
                      decoded picture and the DIF stream (.dv).",
        params: params(),
        presets: Vec::new(),
        factory: |p| factory(p, "miniDV"),
    }
}

/// The Digital8 module.
pub fn digital8() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: DIGITAL8,
        name: "Digital8",
        category: Category::Format,
        description: "A Digital8 deck: the DV25 bitstream of miniDV (IEC 61834) recorded on \
                      Hi8/Video8 tape, at 720×480 4:1:1 or 720×576 4:2:0, 4:3 or 16:9. Outputs \
                      the decoded picture and the DIF stream (.dv).",
        params: params(),
        presets: Vec::new(),
        factory: |p| factory(p, "Digital8"),
    }
}

/// What the parameters ask for.
pub fn dv_spec(params: &Params) -> DvSpec {
    DvSpec {
        system: match params.enum_id("standard") {
            "525" => Some(DvSystem::Sys525),
            "625" => Some(DvSystem::Sys625),
            _ => None,
        },
        aspect: match params.enum_id("aspect") {
            "4_3" => Aspect::Standard,
            "16_9" => Aspect::Wide,
            _ => Aspect::Auto,
        },
    }
}

fn factory(params: &Params, name: &'static str) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(DvModule {
        name,
        spec: dv_spec(params),
        engine: None,
    }))
}

struct DvModule {
    name: &'static str,
    spec: DvSpec,
    engine: Option<DvEngine>,
}

fn emit(played: Vec<Played>, out: &mut Outputs) {
    for p in played {
        out.push(0, Signal::Digital(p.frame));
        out.push(1, Signal::RawDigital(p.packet));
    }
}

impl Module for DvModule {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("video", SignalKind::Digital)],
            outputs: vec![
                PortSpec::new("video", SignalKind::Digital),
                PortSpec::new("dv", SignalKind::RawDigital),
            ],
        }
    }

    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let [SignalFormat::Digital(input)] = inputs else {
            return Err(ModuleError::InvalidInput(format!(
                "{} records one [DIGITAL] input",
                self.name
            )));
        };
        let engine = DvEngine::new(*input, &self.spec)?;
        let outputs = vec![
            SignalFormat::Digital(engine.output()),
            SignalFormat::RawDigital(engine.stream().clone()),
        ];
        self.engine = Some(engine);
        Ok(outputs)
    }

    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        _: &Context,
    ) -> Result<(), ModuleError> {
        let engine = self.engine.as_mut().expect("configured");
        let Signal::Digital(frame) = Arc::unwrap_or_clone(input) else {
            return Err(ModuleError::InvalidInput(
                "expected a [DIGITAL] frame".into(),
            ));
        };
        emit(engine.push(frame)?, out);
        Ok(())
    }

    fn finish(&mut self, out: &mut Outputs, _: &Context) -> Result<(), ModuleError> {
        let engine = self.engine.as_mut().expect("configured");
        emit(engine.finish()?, out);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::module::{ParamValue, Registry};

    #[test]
    fn parameters_map_to_the_spec() {
        let mut r = Registry::new();
        super::super::register(&mut r).unwrap();
        for id in [MINIDV, DIGITAL8] {
            assert_eq!(r.get(id).unwrap().category, Category::Format);
            let p = r.params_for(id, None, &[]).unwrap();
            assert_eq!(dv_spec(&p), DvSpec::default());
            let e = |s: &str| ParamValue::Enum(s.into());
            let p = r
                .params_for(id, None, &[("standard", e("625")), ("aspect", e("16_9"))])
                .unwrap();
            assert_eq!(
                dv_spec(&p),
                DvSpec {
                    system: Some(DvSystem::Sys625),
                    aspect: Aspect::Wide,
                }
            );
        }
    }
}
