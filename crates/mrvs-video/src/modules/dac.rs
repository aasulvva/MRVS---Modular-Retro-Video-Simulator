//! `convert.dac`: the DAC (SPEC §2.2), `[DIGITAL-VIDEO]` frames → `[ANALOG-VIDEO]` fields in any form.
//!
//! The picture is rendered as the Analog Video Source renders a file
//! ([`AnalogRenderer`], with the same options: [`super::analog`]); composite and S-Video are then
//! encoded with the encoder's settings, without errors. For RF, `signal.rf` modulates the output.

use std::sync::Arc;

use mrvs_core::module::{
    Category, Context, EnumOption, Module, ModuleDescriptor, ModuleError, Outputs, ParamSpec,
    Params, PortSpec, Ports, Quality, Setup, TimeRange, hint,
};
use mrvs_core::signal::{
    AnalogFormat, FrameFormat, Scan, Signal, SignalForm, SignalFormat, SignalKind,
};
use mrvs_core::standards::{HdRate, HdScan, LineStandard};

use super::analog::{self, RASTERS};
use super::opt;
use super::settings::{self, encoder_params, encoding};
use crate::analog_out::AnalogRenderer;
use crate::composite::{Encoder, EncoderSpec};

pub const TYPE_ID: &str = "convert.dac";

const FORMS: &[EnumOption] = &[
    opt("ypbpr", "Component YPbPr"),
    opt("rgb", "RGB"),
    opt("composite", "Composite (CVBS)"),
    opt("svideo", "S-Video (Y/C)"),
];

/// "auto" and the Analog Video Source's rasters.
const DAC_RASTERS: &[EnumOption] = &[
    opt("auto", "Auto (from the input)"),
    RASTERS[0],
    RASTERS[1],
    RASTERS[2],
    RASTERS[3],
    RASTERS[4],
    RASTERS[5],
    RASTERS[6],
    RASTERS[7],
    RASTERS[8],
    RASTERS[9],
    RASTERS[10],
    RASTERS[11],
    RASTERS[12],
];

const VARIANT: analog::Variant = analog::Variant {
    rasters: DAC_RASTERS,
    default_raster: "auto",
    raster_description: "The line standard of the output. Auto follows the input: SD at 25 or \
                         50 Hz is 576i, at 29.97 or 59.94 Hz 480i; 720 and 1080 rows are HD at \
                         the input's rate and scan.",
    forms: FORMS,
    form_description: "Component YPbPr or RGB, or encoded as composite or S-Video (with the \
                       encoder settings). For RF, send the output through signal.rf.",
};

fn params() -> Vec<ParamSpec> {
    let mut params = analog::params(&VARIANT);
    let mut encoder = encoder_params("Encoder", "Encoder");
    encoder[0].description = "Composite or S-Video output: the colour encoding. Auto uses \
        NTSC-M on 525 lines and PAL on 625.";
    params.extend(encoder);
    settings::encoded_only(&mut params);
    hint(&mut params, &["system"], |s| s.only_when(settings::ENCODED));
    params
}

pub fn descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "DAC",
        category: Category::Converter,
        description: "Digital to analog: renders [DIGITAL-VIDEO] frames as a complete [ANALOG-VIDEO] signal \
                      with blanking and sync, with the Analog Video Source's options (pure \
                      analog bandwidth or a DAC's pixels at a dot clock), as YPbPr, RGB, \
                      composite or S-Video.",
        params: params(),
        presets: Vec::new(),
        macros: analog::macros(),
        factory,
    }
}

fn form_of(params: &Params) -> SignalForm {
    match params.enum_id("form") {
        "rgb" => SignalForm::Rgb,
        "composite" => SignalForm::Composite,
        "svideo" => SignalForm::SVideo,
        _ => SignalForm::YPbPr,
    }
}

fn factory(params: &Params) -> Result<Box<dyn Module>, ModuleError> {
    let form = form_of(params);
    let encoder = encoding(params, form)?;
    // Settings errors show at once when the raster is fixed.
    if let Some(standard) = analog::standard(params) {
        analog::spec(params, standard, Quality::Full)?;
    }
    Ok(Box::new(DacModule {
        params: params.clone(),
        quality: Quality::Full,
        range: None,
        form,
        encoder,
        renderer: None,
        encode: None,
    }))
}

/// Whether `a` is within a thousandth of `b`.
fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-3
}

/// The line standard an `auto` raster picks for `input`.
pub fn auto_standard(input: &FrameFormat) -> Result<LineStandard, ModuleError> {
    let rate = input.frame_rate.to_f64();
    let interlaced = matches!(input.scan, Scan::Interlaced(_));
    let hd_rate = |r: f64| {
        [
            (23.976, HdRate::R23_976),
            (25.0, HdRate::R25),
            (29.97, HdRate::R29_97),
            (50.0, HdRate::R50),
            (59.94, HdRate::R59_94),
        ]
        .iter()
        .find(|(hz, _)| near(*hz, r))
        .map(|(_, rate)| *rate)
    };
    let standard = match input.height {
        720 => match hd_rate(rate) {
            Some(HdRate::R50) => Some(LineStandard::Hd720 { rate: HdRate::R50 }),
            Some(HdRate::R59_94) => Some(LineStandard::Hd720 {
                rate: HdRate::R59_94,
            }),
            _ => None,
        },
        1080 => hd_rate(rate).and_then(|rate| {
            let scan = if interlaced {
                HdScan::Interlaced
            } else {
                HdScan::Progressive
            };
            let ok = !interlaced || matches!(rate, HdRate::R25 | HdRate::R29_97);
            ok.then_some(LineStandard::Hd1080 { rate, scan })
        }),
        h if h <= 576 => {
            if near(rate, 25.0) || near(rate, 50.0) {
                Some(LineStandard::Sd625)
            } else if [23.976, 24.0, 29.97, 30.0, 59.94, 60.0]
                .iter()
                .any(|&hz| near(rate, hz))
            {
                Some(LineStandard::Sd525)
            } else {
                None
            }
        }
        _ => None,
    };
    standard.ok_or_else(|| {
        ModuleError::Other(format!(
            "no raster fits a {}×{} input at {rate:.3} Hz on its own; choose `raster`",
            input.width, input.height
        ))
    })
}

struct DacModule {
    params: Params,
    quality: Quality,
    range: Option<TimeRange>,
    form: SignalForm,
    encoder: EncoderSpec,
    renderer: Option<AnalogRenderer>,
    encode: Option<Encoder>,
}

impl DacModule {
    /// Sends every field the renderer has ready.
    fn drain(&mut self, out: &mut Outputs, ctx: &Context) -> Result<(), ModuleError> {
        let renderer = self.renderer.as_mut().expect("configured");
        while let Some(field) = renderer.pop() {
            let field = match &self.encode {
                Some(e) => e.process(&field, &ctx.seeder)?,
                None => field,
            };
            out.push(0, Signal::AnalogVideo(field));
        }
        Ok(())
    }
}

impl Module for DacModule {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("in", SignalKind::DigitalVideo)],
            outputs: vec![PortSpec::new("out", SignalKind::AnalogVideo)],
        }
    }

    fn setup(&mut self, setup: &Setup) {
        self.quality = setup.quality;
        self.range = setup.range;
    }

    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let [SignalFormat::DigitalVideo(input)] = inputs else {
            return Err(ModuleError::InvalidInput(
                "one [DIGITAL-VIDEO] input".into(),
            ));
        };
        let standard = match analog::standard(&self.params) {
            Some(s) => s,
            None => auto_standard(input)?,
        };
        let mut spec = analog::spec(&self.params, standard, self.quality)?;
        if self.form.is_encoded() {
            // The encoder takes YPbPr with sync on Y.
            spec.format.sync = AnalogFormat::component(standard, SignalForm::YPbPr, 1).sync;
        }
        let mut renderer = AnalogRenderer::new(*input, &spec)?;
        if let Some(range) = self.range {
            // The first frame in is the source's first inside the range (assuming the rate
            // hasn't changed on the way).
            let first = range.first_unit(input.frame_rate);
            renderer.start_at(first as f64 / input.frame_rate.to_f64());
        }
        let mut format = renderer.format();
        if self.form.is_encoded() {
            let e = Encoder::new(format, &self.encoder)?;
            format = e.format();
            self.encode = Some(e);
        }
        self.renderer = Some(renderer);
        Ok(vec![SignalFormat::AnalogVideo(format)])
    }

    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        ctx: &Context,
    ) -> Result<(), ModuleError> {
        let Signal::DigitalVideo(frame) = Arc::unwrap_or_clone(input) else {
            return Err(ModuleError::InvalidInput(
                "expected a [DIGITAL-VIDEO] frame".into(),
            ));
        };
        self.renderer.as_mut().expect("configured").push(frame)?;
        self.drain(out, ctx)
    }

    fn finish(&mut self, out: &mut Outputs, ctx: &Context) -> Result<(), ModuleError> {
        self.renderer.as_mut().expect("configured").finish()?;
        self.drain(out, ctx)
    }
}

#[cfg(test)]
mod tests {
    use mrvs_core::Rational;
    use mrvs_core::module::{ParamValue, Registry};
    use mrvs_core::signal::FieldOrder;

    use super::*;
    use crate::generate::DigitalRaster;

    fn registry() -> Registry {
        let mut r = Registry::new();
        super::super::register(&mut r).unwrap();
        r
    }

    #[test]
    fn auto_rasters() {
        let fmt = |id| DigitalRaster::find(id).unwrap().format(false, 10);
        for (id, want) in [
            ("480i", LineStandard::Sd525),
            ("480p", LineStandard::Sd525),
            ("576i", LineStandard::Sd625),
            ("720p50", LineStandard::Hd720 { rate: HdRate::R50 }),
            (
                "1080i59.94",
                LineStandard::Hd1080 {
                    rate: HdRate::R29_97,
                    scan: HdScan::Interlaced,
                },
            ),
            (
                "1080p23.976",
                LineStandard::Hd1080 {
                    rate: HdRate::R23_976,
                    scan: HdScan::Progressive,
                },
            ),
        ] {
            assert_eq!(auto_standard(&fmt(id)).unwrap(), want, "{id}");
        }
        let odd = FrameFormat {
            width: 800,
            height: 600,
            ..fmt("576i")
        };
        assert!(
            auto_standard(&odd)
                .unwrap_err()
                .to_string()
                .contains("raster")
        );
        let odd_rate = FrameFormat {
            frame_rate: Rational::new(15, 1),
            scan: Scan::Interlaced(FieldOrder::Tff),
            ..fmt("576i")
        };
        assert!(auto_standard(&odd_rate).is_err());
    }

    #[test]
    fn shares_the_analog_source_settings() {
        let r = registry();
        let d = r.get(TYPE_ID).unwrap();
        assert_eq!(d.category, Category::Converter);
        let p = r
            .params_for(
                TYPE_ID,
                None,
                &[
                    ("raster", ParamValue::Enum("576i".into())),
                    ("mode", ParamValue::Enum("dac".into())),
                ],
            )
            .unwrap();
        let spec = analog::spec(&p, analog::standard(&p).unwrap(), Quality::Full).unwrap();
        let crate::analog_out::Horizontal::Dac(dac) = spec.horizontal else {
            panic!("a DAC spec");
        };
        assert_eq!(dac.width, 320);
        // A bad setting is refused when the module is made.
        let bad = r
            .params_for(
                TYPE_ID,
                None,
                &[
                    ("raster", ParamValue::Enum("576i".into())),
                    ("sync", ParamValue::Enum("sync_on_green".into())),
                ],
            )
            .unwrap();
        assert!(r.instantiate(TYPE_ID, &bad).is_err());
    }
}
