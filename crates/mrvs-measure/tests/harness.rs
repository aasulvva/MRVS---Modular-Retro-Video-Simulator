//! The harness end to end: a test-only FIR low-pass module, in the digital and analog domains,
//! checked with `assert_response` against its designed response, and a failing check's message.

use std::sync::Arc;

use mrvs_core::module::{
    Category, Context, EnumOption, Module, ModuleDescriptor, ModuleError, Outputs, ParamHints,
    ParamKind, ParamSpec, ParamValue, Params, PortSpec, Ports, Registry, Unit,
};
use mrvs_core::signal::{Signal, SignalFormat, SignalKind};
use mrvs_dsp::fir::Fir;
use mrvs_dsp::response::FrequencyResponse;
use mrvs_measure::harness::{ResponsePoint, measure_response};
use mrvs_measure::{
    ResponseTest, Source, Stage, Stimulus, assert_response, capture, test_registry,
};
use mrvs_video::generate::{DigitalRaster, render_frame};
use mrvs_video::pattern::{Channel, Pattern};

const LOWPASS: &str = "test.lowpass";

const KINDS: &[EnumOption] = &[
    EnumOption {
        id: "digital",
        label: "[DIGITAL]",
    },
    EnumOption {
        id: "analog",
        label: "[ANALOG]",
    },
];

fn float(id: &'static str, default: f64) -> ParamSpec {
    ParamSpec {
        id,
        name: id,
        description: "",
        group: "Filter",
        advanced: false,
        kind: ParamKind::Float {
            min: 0.0,
            max: 1000.0,
            unit: Unit::MHz,
        },
        default: ParamValue::Float(default),
        hints: ParamHints::default(),
    }
}

/// A Kaiser low-pass on every plane (or channel), "same" mode.
struct Lowpass {
    kind: SignalKind,
    cutoff_mhz: f64,
    transition_mhz: f64,
    /// The digital sample rate (a frame doesn't carry one).
    fs_mhz: f64,
    fir: Option<Fir>,
}

impl Lowpass {
    fn design(cutoff_mhz: f64, transition_mhz: f64, fs_mhz: f64) -> Fir {
        Fir::lowpass(fs_mhz * 1e6, cutoff_mhz * 1e6, transition_mhz * 1e6, 50.0)
    }
}

impl Module for Lowpass {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("in", self.kind)],
            outputs: vec![PortSpec::new("out", self.kind)],
        }
    }

    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let fs = match &inputs[0] {
            SignalFormat::Analog(f) => f.sample_rate.hz().to_f64() / 1e6,
            _ => self.fs_mhz,
        };
        self.fir = Some(Lowpass::design(self.cutoff_mhz, self.transition_mhz, fs));
        Ok(inputs.to_vec())
    }

    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        _: &Context,
    ) -> Result<(), ModuleError> {
        let fir = self.fir.as_ref().expect("configured");
        let signal = match Arc::unwrap_or_clone(input) {
            Signal::Digital(mut frame) => {
                for p in 0..3 {
                    let plane = frame.plane_mut(p);
                    for r in 0..plane.height() as usize {
                        let row = fir.apply_vec(plane.row(r));
                        plane.row_mut(r).copy_from_slice(&row);
                    }
                }
                Signal::Digital(frame)
            }
            Signal::Analog(mut field) => {
                for ch in 0..field.format().channel_count() {
                    for n in 0..field.line_count() {
                        let line = fir.apply_vec(field.line(ch, n));
                        field.line_mut(ch, n).copy_from_slice(&line);
                    }
                }
                Signal::Analog(field)
            }
            other => other,
        };
        out.push(0, signal);
        Ok(())
    }
}

fn registry() -> Registry {
    let mut registry = test_registry();
    registry
        .register(ModuleDescriptor {
            type_id: LOWPASS,
            name: "Test Low-pass",
            category: Category::Signal,
            description: "Test-only FIR low-pass.",
            params: vec![
                ParamSpec {
                    id: "kind",
                    name: "kind",
                    description: "",
                    group: "Filter",
                    advanced: false,
                    kind: ParamKind::Enum { options: KINDS },
                    default: ParamValue::Enum("digital".into()),
                    hints: ParamHints::default(),
                },
                float("cutoff_mhz", 4.0),
                float("transition_mhz", 3.0),
                float("fs_mhz", 13.5),
            ],
            presets: vec![],
            macros: Vec::new(),
            factory: |p: &Params| {
                Ok(Box::new(Lowpass {
                    kind: if p.enum_id("kind") == "analog" {
                        SignalKind::Analog
                    } else {
                        SignalKind::Digital
                    },
                    cutoff_mhz: p.f64("cutoff_mhz"),
                    transition_mhz: p.f64("transition_mhz"),
                    fs_mhz: p.f64("fs_mhz"),
                    fir: None,
                }))
            },
        })
        .unwrap();
    registry
}

/// The designed response at `freqs`.
fn designed(cutoff: f64, transition: f64, fs_mhz: f64, freqs: &[f64]) -> Vec<(f64, f64)> {
    let fir = Lowpass::design(cutoff, transition, fs_mhz);
    freqs
        .iter()
        .map(|&f| (f, fir.magnitude_db(f * 1e6, fs_mhz * 1e6)))
        .collect()
}

#[test]
fn digital_luma_sweep() {
    let registry = registry();
    let expected = designed(4.0, 3.0, 13.5, &[0.5, 1.0, 2.0, 3.0, 4.0, 5.0]);
    assert_response(
        &registry,
        &ResponseTest {
            stage: Stage {
                module: LOWPASS,
                preset: None,
                params: &[],
            },
            source: Source::digital("576i"),
            stimulus: Stimulus::Sweep,
            channel: Channel::Luma,
            expected: &expected,
            tolerance_db: 0.1,
        },
    );
}

#[test]
fn analog_composite_and_component() {
    let registry = registry();
    let analog = ParamValue::Enum("analog".into());
    let params = [
        ("kind", analog),
        ("cutoff_mhz", ParamValue::Float(3.0)),
        ("transition_mhz", ParamValue::Float(2.5)),
    ];
    let stage = Stage {
        module: LOWPASS,
        preset: None,
        params: &params,
    };
    // Luma through CVBS at 54 MHz, by sweep (down to −14 dB, where the slope reaches the
    // sweep's 20 dB/MHz).
    let expected = designed(3.0, 2.5, 54.0, &[0.5, 1.0, 2.0, 2.5, 3.0, 3.5]);
    assert_response(
        &registry,
        &ResponseTest {
            stage,
            source: Source::NTSC,
            stimulus: Stimulus::Sweep,
            channel: Channel::Luma,
            expected: &expected,
            tolerance_db: 0.1,
        },
    );
    // Pb of 625-line YPbPr, by chroma multiburst.
    let expected = designed(3.0, 2.5, 54.0, &[0.5, 0.75, 1.0, 1.25, 1.5, 2.0]);
    assert_response(
        &registry,
        &ResponseTest {
            stage,
            source: Source::YPBPR_625,
            stimulus: Stimulus::Multiburst,
            channel: Channel::Chroma,
            expected: &expected,
            tolerance_db: 0.1,
        },
    );
}

#[test]
fn a_failing_response_explains_itself() {
    let registry = registry();
    // Claim the filter is flat to 5 MHz.
    let expected = [(1.0, 0.0), (5.0, 0.0)];
    let test = ResponseTest {
        stage: Stage {
            module: LOWPASS,
            preset: None,
            params: &[],
        },
        source: Source::digital("576i"),
        stimulus: Stimulus::Sweep,
        channel: Channel::Luma,
        expected: &expected,
        tolerance_db: 0.5,
    };
    let points = measure_response(&registry, &test);
    assert!(matches!(
        points[..],
        [
            ResponsePoint { mhz: 1.0, .. },
            ResponsePoint { mhz: 5.0, .. }
        ]
    ));
    assert!(points[0].measured_db.abs() < 0.1 && points[1].measured_db < -20.0);
    let panic = std::panic::catch_unwind(|| assert_response(&registry, &test)).unwrap_err();
    let message = panic.downcast_ref::<String>().unwrap();
    assert!(
        message.contains("test.lowpass: 1 of 2 response points off by more than ±0.5 dB"),
        "{message}"
    );
    assert!(
        message.contains("MHz   expected dB   measured dB"),
        "{message}"
    );
    assert!(
        message.lines().filter(|l| l.ends_with('✗')).count() == 1,
        "{message}"
    );
    // Multiburst points must be packet frequencies.
    let wrong = ResponseTest {
        stimulus: Stimulus::Multiburst,
        expected: &[(2.5, 0.0)],
        ..test
    };
    let panic = std::panic::catch_unwind(|| measure_response(&registry, &wrong)).unwrap_err();
    let message = panic.downcast_ref::<String>().unwrap();
    assert!(message.contains("no 2.5 MHz packet"), "{message}");
}

#[test]
fn capture_without_a_module_returns_the_pattern() {
    let registry = registry();
    let captured = capture(
        &registry,
        Source::digital("480p"),
        &[("pattern", ParamValue::Enum("ebu_bars".into()))],
        None,
    );
    let frames = captured.frames();
    assert_eq!(frames.len(), 1);
    let r = DigitalRaster::find("480p").unwrap();
    let expected = render_frame(&Pattern::EbuBars, &r, false, 10, 0).unwrap();
    assert_eq!(*frames[0], expected);
    assert_eq!(captured.lines(Channel::Luma).len(), 8);
    let analog = capture(&registry, Source::PAL, &[], None);
    assert_eq!(analog.fields().len(), 1);
    assert_eq!(analog.fields()[0].format().line_standard.total_lines(), 625);
}
