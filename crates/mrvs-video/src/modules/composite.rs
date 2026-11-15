//! `signal.composite` and `signal.svideo`: the Composite and S-Video signal modules (SPEC §2.2).
//!
//! A component input (YPbPr or RGB) is encoded by [`crate::composite::Encoder`]; a composite or
//! S-Video input gets the link errors only, and S-Video can be summed into composite.
//! `signal.svideo` splits a composite input with [`crate::decode::YcSplitter`] first. One unit
//! in gives one unit out, with the same field index (the adaptive comb holds a few back and
//! sends them at the end).

use std::sync::Arc;

use mrvs_core::module::{
    Category, Context, EnumOption, Module, ModuleDescriptor, ModuleError, Outputs, ParamKind,
    ParamSpec, ParamValue, Params, PortSpec, Ports, Preset, Unit,
};
use mrvs_core::signal::{Signal, SignalForm, SignalFormat, SignalKind};

use super::{opt, system_of};
use crate::composite::{Axes, Encoder, EncoderSpec, Errors};
use crate::decode::{DEFAULT_TRANSFORM_THRESHOLD, Separation, YcSplitter};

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

const SYSTEMS: &[EnumOption] = &[
    opt(
        "auto",
        "Auto (NTSC-M on 525 lines, PAL on 625; an encoded input keeps its own)",
    ),
    opt("ntsc_m", "NTSC-M (7.5 IRE setup)"),
    opt("ntsc_j", "NTSC-J (no setup)"),
    opt("pal", "PAL-B/G/D/K/I"),
    opt("pal_m", "PAL-M"),
    opt("pal_n", "PAL-N"),
    opt("pal_60", "PAL-60 (PAL at 4.43 MHz on 525 lines)"),
    opt("ntsc_443", "NTSC-4.43 (NTSC at 4.43 MHz on 525 lines)"),
    opt("ntsc_50", "NTSC-50 (NTSC at 3.58 MHz on 625 lines)"),
];

const AXES: &[EnumOption] = &[opt("uv", "U/V, equiband"), opt("iq", "I/Q (NTSC only)")];

const SEPARATIONS: &[EnumOption] = &[
    opt(
        "notch",
        "Notch / band-pass (cheap: dot crawl, cross-colour)",
    ),
    opt(
        "comb_1h",
        "1H comb (hanging dots on vertical colour changes)",
    ),
    opt("comb_2h", "2H comb (three lines)"),
    opt(
        "adaptive_3d",
        "3D motion-adaptive comb (frame comb on still areas)",
    ),
    opt(
        "transform_pal_2d",
        "Transform PAL 2D (PAL only; frequency-domain, within a field)",
    ),
    opt(
        "transform_pal_3d",
        "Transform PAL 3D (PAL only; across eight fields)",
    ),
];

const SETUPS: &[EnumOption] = &[
    opt(
        "auto",
        "As the system (7.5 IRE on NTSC-M, PAL-M, NTSC-4.43, NTSC-50)",
    ),
    opt("on", "7.5 IRE"),
    opt("off", "None"),
];

fn spec(
    id: &'static str,
    name: &'static str,
    description: &'static str,
    group: &'static str,
    kind: ParamKind,
    default: ParamValue,
) -> ParamSpec {
    ParamSpec {
        id,
        name,
        description,
        group,
        advanced: false,
        kind,
        default,
    }
}

fn float(
    id: &'static str,
    name: &'static str,
    description: &'static str,
    group: &'static str,
    (min, max, unit): (f64, f64, Unit),
    default: f64,
) -> ParamSpec {
    spec(
        id,
        name,
        description,
        group,
        ParamKind::Float { min, max, unit },
        ParamValue::Float(default),
    )
}

fn choice(
    id: &'static str,
    name: &'static str,
    description: &'static str,
    group: &'static str,
    options: &'static [EnumOption],
    default: &str,
) -> ParamSpec {
    spec(
        id,
        name,
        description,
        group,
        ParamKind::Enum { options },
        ParamValue::Enum(default.into()),
    )
}

fn params(kind: Kind) -> Vec<ParamSpec> {
    const ENC: &str = "Encoder";
    const ERR: &str = "Errors";
    let mut params = vec![
        choice(
            "system",
            "Colour system",
            "The colour encoding. It must match the input's lines (NTSC-M/J, PAL-M, PAL-60 and \
             NTSC-4.43 are 525-line; PAL, PAL-N and NTSC-50 625-line). An encoded input keeps \
             its system. SECAM comes with #15.",
            "System",
            SYSTEMS,
            "auto",
        ),
        choice(
            "chroma_axes",
            "Chroma axes",
            "Encoding: filter the colour difference as equiband U/V (most encoders) or as \
             NTSC's wide I and narrow Q (early broadcast encoders).",
            ENC,
            AXES,
            "uv",
        ),
        float(
            "chroma_bandwidth",
            "Chroma bandwidth",
            "Encoding: −3 dB bandwidth of U and V (or I).",
            ENC,
            (0.1, 3.0, Unit::MHz),
            1.3,
        ),
        ParamSpec {
            advanced: true,
            ..float(
                "q_bandwidth",
                "Q bandwidth",
                "Encoding with I/Q axes: −3 dB bandwidth of Q.",
                ENC,
                (0.1, 3.0, Unit::MHz),
                0.5,
            )
        },
        float(
            "luma_bandwidth",
            "Luma bandwidth",
            "−3 dB bandwidth of luma (0: as it comes). On a composite input it limits the whole \
             signal, as a long cable or a narrow link would.",
            ENC,
            (0.0, 10.0, Unit::MHz),
            0.0,
        ),
        spec(
            "luma_notch",
            "Luma notch",
            "Encoding: notch luma at the subcarrier before chroma is added, against \
             cross-colour. Cheap encoders rarely did.",
            ENC,
            ParamKind::Bool,
            ParamValue::Bool(false),
        ),
        choice(
            "setup",
            "Setup",
            "Encoding: black 7.5 IRE above blanking, or not.",
            ENC,
            SETUPS,
            "auto",
        ),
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
    ];
    if kind == Kind::SVideo {
        params.insert(
            1,
            choice(
                "separation",
                "Y/C separation",
                "A composite input: how luma and chroma are split apart. The combs take their \
                 lines from the colour system; PAL-60, NTSC-4.43 and NTSC-50 have none to cancel \
                 against, so they get the notch, as on real multi-standard sets. Transform PAL \
                 (ld-decode's) works on PAL, PAL-M and PAL-N; elsewhere it is the 2H or 3D comb.",
                ENC,
                SEPARATIONS,
                "comb_2h",
            ),
        );
        params.insert(
            2,
            ParamSpec {
                advanced: true,
                ..float(
                    "transform_threshold",
                    "Transform PAL threshold",
                    "How alike (0–1) a frequency bin and its mirror about the subcarrier must be \
                     to count as chroma. Lower lets more luma through as cross-colour; higher \
                     drops fine chroma.",
                    ENC,
                    (0.0, 1.0, Unit::None),
                    DEFAULT_TRANSFORM_THRESHOLD,
                )
            },
        );
    }
    params
}

/// The Y/C separation `params` choose (`signal.svideo` only).
pub fn separation(params: &Params) -> Separation {
    match params.enum_id("separation") {
        "notch" => Separation::Notch,
        "comb_1h" => Separation::Comb2Line,
        "adaptive_3d" => Separation::Adaptive3D,
        "transform_pal_2d" => Separation::TransformPal2D,
        "transform_pal_3d" => Separation::TransformPal3D,
        _ => Separation::Comb3Line,
    }
}

fn presets() -> Vec<Preset> {
    let f = ParamValue::Float;
    let e = |id: &str| ParamValue::Enum(id.into());
    vec![
        Preset {
            id: "consumer",
            name: "Consumer encoder (equiband 1.3 MHz)",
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
        params: params(kind),
        presets: presets(),
        factory: match kind {
            Kind::Composite => |p| factory(p, Kind::Composite),
            Kind::SVideo => |p| factory(p, Kind::SVideo),
        },
    }
}

/// The encoder settings `params` describe.
pub fn encoder_spec(params: &Params, kind: Kind) -> Result<EncoderSpec, ModuleError> {
    let e = |id| params.enum_id(id);
    let pct = |id| params.f64(id) / 100.0;
    let system = match e("system") {
        "auto" => None,
        id => Some(
            system_of(id).ok_or_else(|| ModuleError::Other(format!("unknown system `{id}`")))?,
        ),
    };
    let luma = params.f64("luma_bandwidth");
    let snr = params.f64("snr_db");
    Ok(EncoderSpec {
        system,
        form: kind.form(),
        axes: if e("chroma_axes") == "iq" {
            Axes::Iq
        } else {
            Axes::Uv
        },
        chroma_bandwidth_mhz: params.f64("chroma_bandwidth"),
        q_bandwidth_mhz: params.f64("q_bandwidth"),
        luma_bandwidth_mhz: (luma > 0.0).then_some(luma),
        luma_notch: params.bool("luma_notch"),
        setup: match e("setup") {
            "on" => Some(true),
            "off" => Some(false),
            _ => None,
        },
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
        let Signal::Analog(field) = &*field else {
            return Err(ModuleError::InvalidInput(
                "expected an [ANALOG] field".into(),
            ));
        };
        out.push(0, Signal::Analog(encoder.process(field, &ctx.seeder)?));
        Ok(())
    }
}

impl Module for SignalModule {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("in", SignalKind::Analog)],
            outputs: vec![PortSpec::new("out", SignalKind::Analog)],
        }
    }

    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let [SignalFormat::Analog(input)] = inputs else {
            return Err(ModuleError::InvalidInput(
                "one [ANALOG] input (YPbPr, RGB, composite or S-Video)".into(),
            ));
        };
        let mut input = *input;
        self.splitter = None;
        if let (Some((separation, threshold)), SignalForm::Composite) =
            (self.separation, input.form)
        {
            // Keep the encoder's refusals (a system change, SECAM) ahead of the separator's.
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
        Ok(vec![SignalFormat::Analog(out)])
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
        let Signal::Analog(field) = &*input else {
            return Err(ModuleError::InvalidInput(
                "expected an [ANALOG] field".into(),
            ));
        };
        for split in splitter.push(field.clone()) {
            self.emit(Arc::new(Signal::Analog(split)), out, ctx)?;
        }
        Ok(())
    }

    fn finish(&mut self, out: &mut Outputs, ctx: &Context) -> Result<(), ModuleError> {
        let Some(splitter) = self.splitter.as_mut() else {
            return Ok(());
        };
        for split in splitter.finish() {
            self.emit(Arc::new(Signal::Analog(split)), out, ctx)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
