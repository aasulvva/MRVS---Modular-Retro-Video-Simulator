//! `signal.composite` and `signal.svideo`: the Composite and S-Video signal modules (SPEC §2.2).
//!
//! A component input (YPbPr or RGB) is encoded by [`crate::composite::Encoder`]; a composite or
//! S-Video input gets the link errors only, and S-Video can be summed into composite.
//! `signal.svideo` splits a composite input with [`crate::decode::YcSplitter`] first. One unit
//! in gives one unit out, with the same field index (the adaptive comb holds a few back and
//! sends them at the end).

use std::sync::Arc;

use mrvs_core::module::{
    Category, Context, Macro, Module, ModuleDescriptor, ModuleError, Outputs, ParamSpec,
    ParamValue, Params, PortSpec, Ports, Preset, Unit, hint, levels, row,
};
use mrvs_core::signal::{Signal, SignalForm, SignalFormat, SignalKind};

use super::settings::{self, encoder_params, encoding, float, separation_params};
use crate::composite::{Encoder, EncoderSpec, Errors};
use crate::decode::{Separation, YcSplitter};

pub const COMPOSITE_TYPE_ID: &str = "signal.composite";
pub const SVIDEO_TYPE_ID: &str = "signal.svideo";

/// Which of the two modules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Composite,
    SVideo,
}

impl Kind {
    fn form(self) -> SignalForm {
        match self {
            Kind::Composite => SignalForm::Composite,
            Kind::SVideo => SignalForm::SVideo,
        }
    }
}

fn params(kind: Kind) -> Vec<ParamSpec> {
    const ERR: &str = "Errors";
    let mut params = encoder_params("System", "Encoder");
    params.extend([
        float(
            "video_level",
            "Video level",
            "Gain of the active video against blanking.",
            ERR,
            (0.0, 200.0, Unit::Percent),
            100.0,
        ),
        float(
            "black_level",
            "Black level",
            "Black level offset.",
            ERR,
            (-20.0, 20.0, Unit::Ire),
            0.0,
        ),
        float(
            "chroma_level",
            "Chroma level",
            "Chroma gain against the burst (saturation).",
            ERR,
            (0.0, 200.0, Unit::Percent),
            100.0,
        ),
        float(
            "hue",
            "Chroma phase",
            "Chroma phase against the burst: a hue error on NTSC; on PAL the V switch turns it \
             into a saturation loss (or Hanover bars on a simple decoder).",
            ERR,
            (-180.0, 180.0, Unit::Degrees),
            0.0,
        ),
        float(
            "chroma_delay",
            "Chroma/luma delay",
            "Chroma later than luma (negative: earlier), as unequal filter delays in an encoder \
             or link gave: colour bleeds to one side of edges. The hue stays.",
            ERR,
            (-1000.0, 1000.0, Unit::Nanoseconds),
            0.0,
        ),
        float(
            "burst_level",
            "Burst level",
            "Burst gain.",
            ERR,
            (0.0, 200.0, Unit::Percent),
            100.0,
        ),
        float(
            "sync_level",
            "Sync level",
            "Sync gain.",
            ERR,
            (0.0, 200.0, Unit::Percent),
            100.0,
        ),
        float(
            "snr_db",
            "Noise (SNR)",
            "Unweighted signal-to-noise ratio in the video band (4.2 MHz on 525 lines, 5.0 on \
             625); 0 adds no noise.",
            ERR,
            (0.0, 80.0, Unit::Db),
            0.0,
        ),
    ]);
    if kind == Kind::SVideo {
        let [separation, threshold] = separation_params("Encoder");
        params.insert(1, separation);
        params.insert(2, threshold);
    }
    params
}

/// The Y/C separation `params` choose (`signal.svideo` only).
pub fn separation(params: &Params) -> Separation {
    settings::separation(params)
}

/// Simple mode's scales (#142): the link's quality and its bandwidth, 0 studio to 7 ruined, in
/// the value guides' words. Level 0 is the default.
fn macros() -> Vec<Macro> {
    vec![quality_macro(), bandwidth_macro()]
}

fn quality_macro() -> Macro {
    Macro {
        id: "quality",
        name: "Signal quality",
        description: "The link's noise and colour timing, from a studio feed to a tired VCR's \
                      output.",
        levels: levels([
            ("Studio", "A clean signal."),
            ("Good", "Practically clean."),
            ("Broadcast", "Faint grain in flat areas."),
            ("Consumer", "Faint grain over the picture."),
            ("VCR", "Grain you notice: an old VCR's output."),
            (
                "Old VCR",
                "Grain you notice, the colour a pixel off the outlines.",
            ),
            ("Poor", "Grainy, the colour a couple of pixels right."),
            ("Ruined", "Very grainy, the colour well off the outlines."),
        ]),
        params: QUALITY_MACRO,
        values: |p, level| {
            // Noise 0: none.
            const ROWS: [[f64; 2]; 8] = [
                [0.0, 0.0],
                [55.0, 0.0],
                [50.0, 20.0],
                [46.0, 50.0],
                [42.0, 80.0],
                [40.0, 120.0],
                [35.0, 150.0],
                [30.0, 250.0],
            ];
            row(p, QUALITY_MACRO, &ROWS[level])
        },
    }
}

const QUALITY_MACRO: &[&str] = &["snr_db", "chroma_delay"];

/// Luma's and the colour's bandwidth. The colour's applies when the node encodes; on an encoded
/// input luma's limits the whole signal, the colour with it.
fn bandwidth_macro() -> Macro {
    Macro {
        id: "bandwidth",
        name: "Bandwidth",
        description: "How much detail luma and the colour keep, from a broadcast encoder's to a \
                      toy's. The colour's applies when the node encodes; on a composite input \
                      the luma bandwidth limits the whole signal, the colour's subcarrier \
                      too.",
        levels: levels([
            (
                "Full",
                "Luma as it comes, the colour at 1.3 MHz: most encoders.",
            ),
            (
                "Broadcast",
                "A PAL broadcast's luma: fine detail just softened.",
            ),
            ("NTSC broadcast", "An NTSC broadcast's luma; slightly soft."),
            ("Consumer", "Slightly soft, the colour a little smeared."),
            ("Soft", "Soft outlines, smeared colour."),
            (
                "VCR-like",
                "A VCR's playback: soft, the colour smeared well past the outlines.",
            ),
            ("Blurry", "Blurry, the colour in broad smears."),
            ("Very blurry", "Very soft, the colour only in large areas."),
        ]),
        params: BANDWIDTH_MACRO,
        values: |p, level| {
            // Luma 0: as it comes. Levels 1 and 2 are the PAL and NTSC broadcast presets. Q,
            // on the I/Q axes, keeps to its usual share of I.
            const ROWS: [[f64; 2]; 8] = [
                [0.0, 1.3],
                [5.0, 1.3],
                [4.2, 1.3],
                [3.8, 1.0],
                [3.2, 0.8],
                [3.0, 0.5],
                [2.2, 0.4],
                [1.5, 0.3],
            ];
            let [luma, chroma] = ROWS[level];
            let mut values = row(p, &BANDWIDTH_MACRO[..2], &[luma, chroma]);
            if p.enum_id("chroma_axes") == "iq" {
                let q = ((chroma * 0.4 * 20.0).round() / 20.0).max(0.1);
                values.extend(row(p, &BANDWIDTH_MACRO[2..], &[q]));
            }
            values
        },
    }
}

const BANDWIDTH_MACRO: &[&str] = &["luma_bandwidth", "chroma_bandwidth", "q_bandwidth"];

fn presets() -> Vec<Preset> {
    let f = ParamValue::Float;
    let e = |id: &str| ParamValue::Enum(id.into());
    vec![
        Preset {
            id: "consumer",
            name: "Consumer encoder (equiband 1.3 MHz)",
            description: "The encoder chip in a VCR, camcorder, console or computer: equiband colour, no luma filtering.",
            values: vec![
                ("chroma_axes", e("uv")),
                ("chroma_bandwidth", f(1.3)),
                ("luma_bandwidth", f(0.0)),
                ("luma_notch", ParamValue::Bool(false)),
            ],
        },
        Preset {
            id: "broadcast_ntsc",
            name: "NTSC broadcast encoder (I/Q 1.3/0.5 MHz, 4.2 MHz luma, notch)",
            description: "An NTSC studio encoder by the book: wide I and narrow Q, luma cut at 4.2 MHz and notched under the colour.",
            values: vec![
                ("chroma_axes", e("iq")),
                ("chroma_bandwidth", f(1.3)),
                ("q_bandwidth", f(0.5)),
                ("luma_bandwidth", f(4.2)),
                ("luma_notch", ParamValue::Bool(true)),
            ],
        },
        Preset {
            id: "broadcast_pal",
            name: "PAL broadcast encoder (1.3 MHz, 5.0 MHz luma, notch)",
            description: "A PAL studio encoder: luma cut at 5 MHz and notched under the colour, against cross-colour.",
            values: vec![
                ("chroma_axes", e("uv")),
                ("chroma_bandwidth", f(1.3)),
                ("luma_bandwidth", f(5.0)),
                ("luma_notch", ParamValue::Bool(true)),
            ],
        },
        Preset {
            id: "budget",
            name: "Budget encoder (0.6 MHz chroma, 3 MHz luma)",
            description: "A cheap encoder (an early home computer, a toy camera): soft luma and smeared colour.",
            values: vec![
                ("chroma_axes", e("uv")),
                ("chroma_bandwidth", f(0.6)),
                ("luma_bandwidth", f(3.0)),
                ("luma_notch", ParamValue::Bool(false)),
            ],
        },
    ]
}

pub fn descriptor(kind: Kind) -> ModuleDescriptor {
    let (type_id, name, description) = match kind {
        Kind::Composite => (
            COMPOSITE_TYPE_ID,
            "Composite",
            "Composite video (CVBS): encodes a YPbPr or RGB signal as NTSC or PAL with \
             realistic filters, setup, burst and errors, or applies level, chroma, bandwidth \
             and noise errors to a composite or S-Video signal.",
        ),
        Kind::SVideo => (
            SVIDEO_TYPE_ID,
            "S-Video",
            "S-Video (Y/C): encodes a YPbPr or RGB signal as NTSC or PAL with luma and chroma \
             kept apart, or applies level, chroma, bandwidth and noise errors to an S-Video \
             signal.",
        ),
    };
    ModuleDescriptor {
        type_id,
        name,
        category: Category::Signal,
        description,
        params: {
            let mut p = params(kind);
            hints(&mut p);
            p
        },
        presets: presets(),
        macros: macros(),
        factory: match kind {
            Kind::Composite => |p| factory(p, Kind::Composite),
            Kind::SVideo => |p| factory(p, Kind::SVideo),
        },
    }
}

/// The encoder settings `params` describe.
pub fn encoder_spec(params: &Params, kind: Kind) -> Result<EncoderSpec, ModuleError> {
    let pct = |id| params.f64(id) / 100.0;
    let snr = params.f64("snr_db");
    Ok(EncoderSpec {
        errors: Errors {
            video_level: pct("video_level"),
            black_level_ire: params.f64("black_level"),
            chroma_level: pct("chroma_level"),
            hue_deg: params.f64("hue"),
            chroma_delay_ns: params.f64("chroma_delay"),
            burst_level: pct("burst_level"),
            sync_level: pct("sync_level"),
            snr_db: (snr > 0.0).then_some(snr),
        },
        ..encoding(params, kind.form())?
    })
}

fn factory(params: &Params, kind: Kind) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(SignalModule {
        spec: encoder_spec(params, kind)?,
        separation: (kind == Kind::SVideo)
            .then(|| (separation(params), params.f64("transform_threshold"))),
        splitter: None,
        encoder: None,
    }))
}

struct SignalModule {
    spec: EncoderSpec,
    /// `signal.svideo`: how a composite input is split (and Transform PAL's threshold).
    separation: Option<(Separation, f64)>,
    /// Splits a composite input into S-Video before the encoder (link errors) sees it.
    splitter: Option<YcSplitter>,
    encoder: Option<Encoder>,
}

impl SignalModule {
    /// Sends one field through the encoder (or on as it is, with no errors to apply).
    fn emit(
        &self,
        field: Arc<Signal>,
        out: &mut Outputs,
        ctx: &Context,
    ) -> Result<(), ModuleError> {
        let encoder = self.encoder.as_ref().expect("configured");
        if encoder.passes_through() {
            out.push_shared(0, field);
            return Ok(());
        }
        let Signal::AnalogVideo(field) = &*field else {
            return Err(ModuleError::InvalidInput(
                "expected an [ANALOG-VIDEO] field".into(),
            ));
        };
        out.push(0, Signal::AnalogVideo(encoder.process(field, &ctx.seeder)?));
        Ok(())
    }
}

impl Module for SignalModule {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("in", SignalKind::AnalogVideo)],
            outputs: vec![PortSpec::new("out", SignalKind::AnalogVideo)],
        }
    }

    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let [SignalFormat::AnalogVideo(input)] = inputs else {
            return Err(ModuleError::InvalidInput(
                "one [ANALOG-VIDEO] input (YPbPr, RGB, composite or S-Video)".into(),
            ));
        };
        let mut input = *input;
        self.splitter = None;
        if let (Some((separation, threshold)), SignalForm::Composite) =
            (self.separation, input.form)
        {
            // Keep the encoder's refusals (a system change) ahead of the separator's.
            Encoder::new(
                input,
                &EncoderSpec {
                    form: SignalForm::Composite,
                    ..self.spec
                },
            )?;
            let splitter = YcSplitter::new(input, separation, threshold)?;
            input = splitter.format();
            self.splitter = Some(splitter);
        }
        let encoder = Encoder::new(input, &self.spec)?;
        let out = encoder.format();
        self.encoder = Some(encoder);
        Ok(vec![SignalFormat::AnalogVideo(out)])
    }

    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        ctx: &Context,
    ) -> Result<(), ModuleError> {
        let Some(splitter) = self.splitter.as_mut() else {
            return self.emit(input, out, ctx);
        };
        let Signal::AnalogVideo(field) = &*input else {
            return Err(ModuleError::InvalidInput(
                "expected an [ANALOG-VIDEO] field".into(),
            ));
        };
        for split in splitter.push(field.clone()) {
            self.emit(Arc::new(Signal::AnalogVideo(split)), out, ctx)?;
        }
        Ok(())
    }

    fn finish(&mut self, out: &mut Outputs, ctx: &Context) -> Result<(), ModuleError> {
        let Some(splitter) = self.splitter.as_mut() else {
            return Ok(());
        };
        for split in splitter.finish() {
            self.emit(Arc::new(Signal::AnalogVideo(split)), out, ctx)?;
        }
        Ok(())
    }
}

/// Typical errors of real encoders and links (no noise unless asked for).
fn hints(p: &mut [ParamSpec]) {
    hint(p, &["video_level", "sync_level"], |s| {
        s.typical(90.0, 110.0)
    });
    hint(p, &["chroma_level", "burst_level"], |s| {
        s.typical(80.0, 120.0)
    });
    hint(p, &["black_level"], |s| s.typical(-5.0, 5.0));
    hint(p, &["hue"], |s| s.typical(-10.0, 10.0));
    hint(p, &["chroma_delay"], |s| s.typical(-150.0, 150.0));
    hint(p, &["snr_db"], |s| {
        s.special(0.0, "no noise").typical(35.0, 60.0)
    });
    guide(p);
}

/// The errors' guide: what each looks like, its cause, and what some values look like.
fn guide(p: &mut [ParamSpec]) {
    let level = "An encoder or a link's amplifier set wrong or drifted, or a cable's loss.";
    hint(p, &["video_level"], |s| {
        s.looks_like("Contrast: too low, a dim, flat picture; too high, whites clip and glare.")
            .cause(level)
            .guide(&[
                (70.0, "dim and flat"),
                (90.0, "a little dull"),
                (100.0, "right"),
                (120.0, "glaring whites, clipping"),
            ])
    });
    hint(p, &["black_level"], |s| {
        s.looks_like(
            "Brightness: raised, blacks go grey and washed out; lowered, shadows crush to black.",
        )
        .cause("A wrong setup or pedestal, or a clamp that drifted.")
        .guide(&[
            (-10.0, "shadows crushed"),
            (-3.0, "slightly dark"),
            (3.0, "slightly milky blacks"),
            (10.0, "grey, washed-out blacks"),
        ])
    });
    hint(p, &["chroma_level"], |s| {
        s.looks_like("Saturation: pale colour, or strong colour that smears and bleeds.")
            .cause("The encoder's colour gain, or a link's response falling (or peaking) at the subcarrier.")
            .guide(&[
                (50.0, "washed out"),
                (80.0, "slightly pale"),
                (100.0, "right"),
                (130.0, "oversaturated, reds bleeding"),
            ])
    });
    hint(p, &["hue"], |s| {
        s.looks_like(
            "On NTSC, every colour turned: skin goes green or purple. On PAL the decoder \
             cancels it to a loss of saturation (or Hanover bars on a simple decoder).",
        )
        .cause(
            "Differential delays and phase shifts in the path: the reason NTSC sets had a \
             tint control.",
        )
        .guide(&[
            (-20.0, "NTSC: faces purple; PAL: 6% paler"),
            (-5.0, "NTSC: a slight tint; PAL: nothing"),
            (5.0, "NTSC: a slight tint the other way"),
            (20.0, "NTSC: faces green; PAL: 6% paler"),
        ])
    });
    hint(p, &["chroma_delay"], |s| {
        s.looks_like(
            "The colour shifted sideways against the outlines: a fringe on one side of edges.",
        )
        .cause("Unequal delays of the encoder's or the link's luma and chroma filters.")
        .guide(&[
            (-150.0, "colour leading the outlines"),
            (50.0, "hardly visible"),
            (150.0, "colour a couple of pixels right"),
            (500.0, "colour well off the outlines"),
        ])
    });
    hint(p, &["burst_level"], |s| {
        s.looks_like(
            "Nothing on a decoder with ACC, which scales the colour by the burst: a weak burst \
             gives strong colour and a strong one weak; too weak and the colour killer turns \
             the colour off.",
        )
        .cause("An encoder's burst level set wrong, or the colour band's level changed after it.")
        .guide(&[
            (15.0, "the colour killed"),
            (60.0, "oversaturated colour"),
            (100.0, "right"),
            (150.0, "pale colour"),
        ])
    });
    hint(p, &["sync_level"], |s| {
        s.looks_like(
            "Usually nothing: decoders lock on little sync. With noise or a VCR's timing \
             errors as well, a weak sync makes the picture tear or lose lock.",
        )
        .cause("A distribution amplifier or processing amp that clipped or boosted the sync.")
        .guide(&[
            (30.0, "a clean signal still locks; a noisy one tears"),
            (70.0, "low, no visible change"),
            (100.0, "right"),
            (130.0, "high, no visible change"),
        ])
    });
    hint(p, &["snr_db"], |s| {
        s.looks_like(
            "Fine moving grain over the whole picture, and coloured blotches in flat areas.",
        )
        .cause("Every amplifier, cable and stage on the way adds a little noise.")
        .guide(&[
            (30.0, "very grainy"),
            (40.0, "grain you notice: an old VCR's output"),
            (50.0, "faint grain in flat areas"),
            (60.0, "clean: a studio"),
        ])
    });
    hint(p, &["luma_bandwidth"], |s| {
        s.looks_like("Softer outlines and less fine detail as it falls.")
            .cause("A narrow link or a long cable, a cheap encoder's filter.")
            .guide(&[
                (2.0, "very soft"),
                (3.0, "soft: a VCR's"),
                (4.2, "an NTSC broadcast's"),
                (5.5, "a PAL broadcast's"),
            ])
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composite::Axes;
    use crate::decode::DEFAULT_TRANSFORM_THRESHOLD;
    use mrvs_core::module::Registry;

    #[test]
    fn parameters_map_to_the_spec() {
        let mut r = Registry::new();
        super::super::register(&mut r).unwrap();
        let d = r.get(COMPOSITE_TYPE_ID).unwrap();
        let p = r.params_for(COMPOSITE_TYPE_ID, None, &[]).unwrap();
        let s = encoder_spec(&p, Kind::Composite).unwrap();
        assert_eq!(s, EncoderSpec::new(SignalForm::Composite));
        assert_eq!(d.presets.len(), 4);
        let p = r
            .params_for(
                SVIDEO_TYPE_ID,
                Some("broadcast_ntsc"),
                &[
                    ("system", ParamValue::Enum("ntsc_443".into())),
                    ("hue", ParamValue::Float(5.0)),
                    ("chroma_delay", ParamValue::Float(-120.0)),
                    ("snr_db", ParamValue::Float(42.0)),
                    ("setup", ParamValue::Enum("off".into())),
                ],
            )
            .unwrap();
        let s = encoder_spec(&p, Kind::SVideo).unwrap();
        assert_eq!(s.form, SignalForm::SVideo);
        assert_eq!(s.system, Some(mrvs_core::standards::ColorSystem::Ntsc443));
        assert_eq!(
            (s.axes, s.luma_bandwidth_mhz, s.luma_notch),
            (Axes::Iq, Some(4.2), true)
        );
        assert_eq!(
            (s.errors.hue_deg, s.errors.snr_db, s.setup),
            (5.0, Some(42.0), Some(false))
        );
        assert_eq!(s.errors.chroma_delay_ns, -120.0);
        // Only S-Video has a separator; it defaults to the 2H comb.
        let has = |id| {
            r.get(id)
                .unwrap()
                .params
                .iter()
                .any(|p| p.id == "separation")
        };
        assert!(has(SVIDEO_TYPE_ID) && !has(COMPOSITE_TYPE_ID));
        assert_eq!(separation(&p), Separation::Comb3Line);
        let p = r
            .params_for(
                SVIDEO_TYPE_ID,
                None,
                &[("separation", ParamValue::Enum("adaptive_3d".into()))],
            )
            .unwrap();
        assert_eq!(separation(&p), Separation::Adaptive3D);
        let p = r
            .params_for(
                SVIDEO_TYPE_ID,
                None,
                &[("separation", ParamValue::Enum("transform_pal_3d".into()))],
            )
            .unwrap();
        assert_eq!(separation(&p), Separation::TransformPal3D);
        assert_eq!(p.f64("transform_threshold"), DEFAULT_TRANSFORM_THRESHOLD);
    }
}
