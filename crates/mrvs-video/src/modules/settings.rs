//! Parameter sets shared between modules: the composite/S-Video encoder's settings (used by
//! `signal.composite`, `signal.svideo` and `convert.a2a`), the decoder's (`convert.a2a`, and the
//! ADC to come), and the helpers that build parameter specs.

use mrvs_core::module::{EnumOption, ModuleError, ParamKind, ParamSpec, ParamValue, Params, Unit};
use mrvs_core::signal::SignalForm;

use super::{opt, system_of};
use crate::composite::{Axes, EncoderSpec, Errors};
use crate::decode::{DEFAULT_TRANSFORM_THRESHOLD, Separation};

pub(crate) fn spec(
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

pub(crate) fn float(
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

pub(crate) fn choice(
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

pub(crate) fn boolean(
    id: &'static str,
    name: &'static str,
    description: &'static str,
    group: &'static str,
    default: bool,
) -> ParamSpec {
    spec(
        id,
        name,
        description,
        group,
        ParamKind::Bool,
        ParamValue::Bool(default),
    )
}

pub(crate) fn advanced(p: ParamSpec) -> ParamSpec {
    ParamSpec {
        advanced: true,
        ..p
    }
}

// --- Encoder -----------------------------------------------------------------------------------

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

const SETUPS: &[EnumOption] = &[
    opt(
        "auto",
        "As the system (7.5 IRE on NTSC-M, PAL-M, NTSC-4.43, NTSC-50)",
    ),
    opt("on", "7.5 IRE"),
    opt("off", "None"),
];

/// The encoder's settings: the colour system (in `system_group`) and how it encodes (in
/// `group`). Read them with [`encoding`].
pub(crate) fn encoder_params(system_group: &'static str, group: &'static str) -> Vec<ParamSpec> {
    vec![
        choice(
            "system",
            "Colour system",
            "The colour encoding. It must match the input's lines (NTSC-M/J, PAL-M, PAL-60 and \
             NTSC-4.43 are 525-line; PAL, PAL-N and NTSC-50 625-line). An encoded input keeps \
             its system. SECAM comes with #15.",
            system_group,
            SYSTEMS,
            "auto",
        ),
        choice(
            "chroma_axes",
            "Chroma axes",
            "Encoding: filter the colour difference as equiband U/V (most encoders) or as \
             NTSC's wide I and narrow Q (early broadcast encoders).",
            group,
            AXES,
            "uv",
        ),
        float(
            "chroma_bandwidth",
            "Chroma bandwidth",
            "Encoding: −3 dB bandwidth of U and V (or I).",
            group,
            (0.1, 3.0, Unit::MHz),
            1.3,
        ),
        advanced(float(
            "q_bandwidth",
            "Q bandwidth",
            "Encoding with I/Q axes: −3 dB bandwidth of Q.",
            group,
            (0.1, 3.0, Unit::MHz),
            0.5,
        )),
        float(
            "luma_bandwidth",
            "Luma bandwidth",
            "−3 dB bandwidth of luma (0: as it comes). On a composite input it limits the whole \
             signal, as a long cable or a narrow link would.",
            group,
            (0.0, 10.0, Unit::MHz),
            0.0,
        ),
        boolean(
            "luma_notch",
            "Luma notch",
            "Encoding: notch luma at the subcarrier before chroma is added, against \
             cross-colour. Cheap encoders rarely did.",
            group,
            false,
        ),
        choice(
            "setup",
            "Setup",
            "Encoding: black 7.5 IRE above blanking, or not.",
            group,
            SETUPS,
            "auto",
        ),
    ]
}

/// What [`encoder_params`] describe, making `form`, with no errors.
pub(crate) fn encoding(params: &Params, form: SignalForm) -> Result<EncoderSpec, ModuleError> {
    let e = |id| params.enum_id(id);
    let system = match e("system") {
        "auto" => None,
        id => Some(
            system_of(id).ok_or_else(|| ModuleError::Other(format!("unknown system `{id}`")))?,
        ),
    };
    let luma = params.f64("luma_bandwidth");
    Ok(EncoderSpec {
        system,
        form,
        axes: if e("chroma_axes") == "iq" {
            Axes::Iq
        } else {
            Axes::Uv
        },
        chroma_bandwidth_mhz: params.f64("chroma_bandwidth"),
        q_bandwidth_mhz: params.f64("q_bandwidth"),
        luma_bandwidth_mhz: (luma > 0.0).then_some(luma),
        luma_notch: params.bool("luma_notch"),
        setup: setup(e("setup")),
        errors: Errors::default(),
    })
}

fn setup(id: &str) -> Option<bool> {
    match id {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}

// --- Decoder -----------------------------------------------------------------------------------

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

/// The Y/C separation choice and Transform PAL's threshold, in `group`.
pub(crate) fn separation_params(group: &'static str) -> [ParamSpec; 2] {
    [
        choice(
            "separation",
            "Y/C separation",
            "A composite input: how luma and chroma are split apart. The combs take their \
             lines from the colour system; PAL-60, NTSC-4.43 and NTSC-50 have none to cancel \
             against, so they get the notch, as on real multi-standard sets. Transform PAL \
             (ld-decode's) works on PAL, PAL-M and PAL-N; elsewhere it is the 2H or 3D comb.",
            group,
            SEPARATIONS,
            "comb_2h",
        ),
        advanced(float(
            "transform_threshold",
            "Transform PAL threshold",
            "How alike (0–1) a frequency bin and its mirror about the subcarrier must be to \
             count as chroma. Lower lets more luma through as cross-colour; higher drops fine \
             chroma.",
            group,
            (0.0, 1.0, Unit::None),
            DEFAULT_TRANSFORM_THRESHOLD,
        )),
    ]
}

/// The Y/C separation [`separation_params`] choose.
pub(crate) fn separation(params: &Params) -> Separation {
    match params.enum_id("separation") {
        "notch" => Separation::Notch,
        "comb_1h" => Separation::Comb2Line,
        "adaptive_3d" => Separation::Adaptive3D,
        "transform_pal_2d" => Separation::TransformPal2D,
        "transform_pal_3d" => Separation::TransformPal3D,
        _ => Separation::Comb3Line,
    }
}
