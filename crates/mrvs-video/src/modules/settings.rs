//! Parameter sets shared between modules: the composite/S-Video encoder's settings (used by
//! `signal.composite`, `signal.svideo` and `convert.a2a`), the decoder's and the RF receiver's
//! (`convert.a2a` and `convert.adc`), the RF systems (with `signal.rf`), and the helpers that
//! build parameter specs (public, so the other crates' modules build theirs the same way).

use mrvs_core::module::{
    EnumOption, Macro, ModuleError, ParamHints, ParamKind, ParamSpec, ParamValue, Params, Preset,
    Unit, When, hint, levels, row,
};
use mrvs_core::signal::SignalForm;

use super::{opt, system_of};
use crate::composite::{Axes, EncoderSpec, Errors, Secam};
use crate::decode::{
    DEFAULT_TRANSFORM_THRESHOLD, DecoderSpec, PalMode, SecamDecode, SecamIdent, Separation,
};
use crate::rf::{
    Detector, DualOutput, Multiplex, ReceiverSpec, RfSystem, SoundDetector, SoundSpec,
    StereoDecoder,
};

pub fn spec(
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
        hints: ParamHints::default(),
    }
}

pub fn float(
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

pub fn choice(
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

pub fn boolean(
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

pub fn integer(
    id: &'static str,
    name: &'static str,
    description: &'static str,
    group: &'static str,
    (min, max, unit): (i64, i64, Unit),
    default: i64,
) -> ParamSpec {
    spec(
        id,
        name,
        description,
        group,
        ParamKind::Int { min, max, unit },
        ParamValue::Int(default),
    )
}

pub fn advanced(p: ParamSpec) -> ParamSpec {
    ParamSpec {
        advanced: true,
        ..p
    }
}

// --- Encoder -----------------------------------------------------------------------------------

pub(crate) const SYSTEMS: &[EnumOption] = &[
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
    opt("secam", "SECAM-B/G/D/K/L (625 lines)"),
    opt(
        "mono_525",
        "B/W, 525 lines (RS-170, 7.5 IRE setup): no subcarrier, no burst",
    ),
    opt("mono_625", "B/W, 625 lines: no subcarrier, no burst"),
];

const AXES: &[EnumOption] = &[opt("uv", "U/V, equiband"), opt("iq", "I/Q (NTSC only)")];

const SETUPS: &[EnumOption] = &[
    opt(
        "auto",
        "As the system (7.5 IRE on NTSC-M, PAL-M, NTSC-4.43, NTSC-50, B/W 525)",
    ),
    opt("on", "7.5 IRE"),
    opt("off", "None"),
];

/// The encoder's settings: the colour system (in `system_group`) and how it encodes (in
/// `group`). Read them with [`encoding`].
pub(crate) fn encoder_params(system_group: &'static str, group: &'static str) -> Vec<ParamSpec> {
    let mut p = vec![
        choice(
            "system",
            "Colour system",
            "The colour encoding. It must match the input's lines (NTSC-M/J, PAL-M, PAL-60, \
             NTSC-4.43 and B/W 525 are 525-line; PAL, PAL-N, NTSC-50, SECAM and B/W 625 \
             625-line). B/W keeps luma only: no chroma, no burst, and S-Video's C is silent. An \
             encoded input keeps its system.",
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
        advanced(float(
            "secam_deviation",
            "SECAM deviation",
            "SECAM encoding: the FM deviation against the standard's 280 kHz (D'R) and 230 kHz \
             (D'B) per unit. More gives a cleaner, more saturated picture until the 3.9–4.756 \
             MHz limits clip it.",
            "SECAM",
            (50.0, 150.0, Unit::Percent),
            100.0,
        )),
        advanced(float(
            "secam_bell_q",
            "SECAM bell Q",
            "SECAM encoding: the quality factor of the bell (anti-cloche) pre-emphasis around \
             4.286 MHz, 16 in the standard. Higher boosts the subcarrier more where it is far \
             from 4.286 MHz (saturated colours).",
            "SECAM",
            (4.0, 32.0, Unit::None),
            16.0,
        )),
        advanced(boolean(
            "secam_bottles",
            "SECAM identification lines",
            "SECAM encoding: send the vertical identification (\"bottle\") signals on lines \
             7–15 and 320–328, which older decoders need. Broadcasters dropped them in the \
             1980s.",
            "SECAM",
            true,
        )),
    ];
    hint(&mut p, &["q_bandwidth"], |s| {
        s.only_when(IQ).typical(0.4, 0.6)
    });
    hint(&mut p, &["chroma_bandwidth"], |s| s.typical(0.5, 1.5));
    hint(&mut p, &["luma_bandwidth"], |s| {
        s.special(0.0, "as it comes").typical(3.0, 5.5)
    });
    hint(&mut p, &["secam_deviation"], |s| s.typical(90.0, 110.0));
    hint(
        &mut p,
        &["secam_deviation", "secam_bell_q", "secam_bottles"],
        |s| s.only_when(SECAM),
    );
    p
}

/// The encoder's own conditions: Q's bandwidth on the I/Q axes, the SECAM settings when the
/// system is (or may be, on auto) SECAM.
const IQ: When = When::Is("chroma_axes", &["iq"]);
const SECAM: When = When::Is("system", &["auto", "secam"]);
/// A `form` parameter that is composite or S-Video.
pub(crate) const ENCODED: When = When::Is("form", &["composite", "svideo"]);
/// A `form` parameter that is component, and one that is YPbPr.
pub(crate) const COMPONENT: When = When::Is("form", &["ypbpr", "rgb"]);
pub(crate) const YPBPR: When = When::Is("form", &["ypbpr"]);

/// A2A's and the analog standards converter's component output settings: the levels for YPbPr,
/// the sync for YPbPr and RGB (on green for RGB only).
pub(crate) fn component_output_hints(p: &mut [ParamSpec]) {
    hint(p, &["levels"], |s| s.only_when(YPBPR));
    hint(p, &["sync"], |s| {
        s.only_when(COMPONENT)
            .option_only_when("sync_on_green", When::Is("form", &["rgb"]))
    });
}

/// For a module whose `form` parameter may be component: the [`encoder_params`] (but the
/// system, which some modules use either way) apply only to a composite or S-Video output.
pub(crate) fn encoded_only(p: &mut [ParamSpec]) {
    const ENCODED_IQ: When = When::All(&[ENCODED, IQ]);
    const ENCODED_SECAM: When = When::All(&[ENCODED, SECAM]);
    hint(
        p,
        &["chroma_axes", "chroma_bandwidth", "luma_notch", "setup"],
        |s| s.only_when(ENCODED),
    );
    hint(p, &["q_bandwidth"], |s| s.only_when(ENCODED_IQ));
    hint(
        p,
        &["secam_deviation", "secam_bell_q", "secam_bottles"],
        |s| s.only_when(ENCODED_SECAM),
    );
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
        secam: Secam {
            deviation: params.f64("secam_deviation") / 100.0,
            bell_q: params.f64("secam_bell_q"),
            bottles: params.bool("secam_bottles"),
        },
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

const SECAM_IDENTS: &[EnumOption] = &[
    opt("horizontal", "Horizontal (back porch)"),
    opt("vertical", "Vertical (identification lines)"),
    opt("swapped", "Locked the wrong way (swapped colours)"),
];

const PAL_DECODERS: &[EnumOption] = &[
    opt(
        "delay_line",
        "Delay line (phase errors become a small saturation loss)",
    ),
    opt("simple", "Simple (phase errors show as Hanover bars)"),
];

/// The Y/C separation choice and Transform PAL's threshold, in `group`.
pub(crate) fn separation_params(group: &'static str) -> [ParamSpec; 2] {
    let [separation, threshold] = [
        choice(
            "separation",
            "Y/C separation",
            "A composite input: how luma and chroma are split apart. The combs take their \
             lines from the colour system; PAL-60, NTSC-4.43 and NTSC-50 have none to cancel \
             against, so they get the notch, as on real multi-standard sets. Transform PAL \
             (ld-decode's) works on PAL, PAL-M and PAL-N; elsewhere it is the 2H or 3D comb. \
             SECAM always gets a trap around its subcarrier.",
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
    ];
    let threshold = threshold.only_when(When::Is(
        "separation",
        &["transform_pal_2d", "transform_pal_3d"],
    ));
    [separation, threshold]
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

/// The decoder's systems: `auto` follows the signal, another misreads it.
const DECODER_SYSTEMS: &[EnumOption] = &[
    opt("auto", "Auto (the signal's own)"),
    SYSTEMS[1],
    SYSTEMS[2],
    SYSTEMS[3],
    SYSTEMS[4],
    SYSTEMS[5],
    SYSTEMS[6],
    SYSTEMS[7],
    SYSTEMS[8],
    SYSTEMS[9],
    SYSTEMS[10],
    SYSTEMS[11],
];

/// The composite/S-Video decoder's settings, in `group`. Read them with [`decoder_spec`].
pub(crate) fn decoder_params(group: &'static str) -> Vec<ParamSpec> {
    let d = DecoderSpec::default();
    let mut params = vec![choice(
        "decoder_system",
        "System",
        "The colour system the decoder is set to. Auto follows the signal; another system on \
         the same line count misreads it, as a TV, VCR or capture card switched to the wrong \
         standard did (NTSC on a PAL-M set: no colour; PAL-60 on an NTSC-4.43 set: \
         line-alternating hue). Another line count is refused.",
        group,
        DECODER_SYSTEMS,
        "auto",
    )];
    params.extend(separation_params(group));
    params.extend([
        choice(
            "pal_decoder",
            "PAL decoder",
            "Whether a PAL decoder averages each line's colour with the line before (the glass \
             delay line most sets had) or not.",
            group,
            PAL_DECODERS,
            "delay_line",
        ),
        choice(
            "demod_axes",
            "Demodulation axes",
            "Demodulate on equiband U/V, or on NTSC's wide I and narrow Q axes (NTSC only).",
            group,
            AXES,
            "uv",
        ),
        float(
            "demod_bandwidth",
            "Chroma bandwidth",
            "−3 dB bandwidth of the demodulated U and V (or I).",
            group,
            (0.1, 3.0, Unit::MHz),
            d.chroma_bandwidth_mhz,
        ),
        advanced(float(
            "demod_q_bandwidth",
            "Q bandwidth",
            "With I/Q axes: −3 dB bandwidth of Q.",
            group,
            (0.1, 3.0, Unit::MHz),
            d.q_bandwidth_mhz,
        )),
        choice(
            "decoder_setup",
            "Setup",
            "Whether black is taken as 7.5 IRE above blanking.",
            group,
            SETUPS,
            "auto",
        ),
        float(
            "burst_pll",
            "Burst PLL bandwidth",
            "Noise bandwidth of the burst-locked oscillator. Narrow is steady on a good signal; \
             wide follows an unstable source (tape) but lets hue jitter through. SECAM has no \
             burst.",
            group,
            (10.0, 10_000.0, Unit::Hz),
            d.burst_pll_hz,
        ),
        advanced(float(
            "burst_pull",
            "Burst PLL pull range",
            "How far (±) the burst-locked oscillator can be pulled from its crystal. A subcarrier \
             further off (NTSC against PAL-M, 3.9 kHz) slips instead of locking.",
            group,
            (10.0, 10_000.0, Unit::Hz),
            d.burst_pull_hz,
        )),
        boolean(
            "acc",
            "ACC",
            "Automatic chroma control: scale chroma by the burst's level. SECAM's FM needs \
             none.",
            group,
            d.acc,
        ),
        float(
            "killer",
            "Colour killer",
            "Turn colour off when the burst (on SECAM, the subcarrier on the back porch) falls \
             below this level (0: never).",
            group,
            (0.0, 100.0, Unit::Percent),
            d.killer_percent,
        ),
        float(
            "killer_noise",
            "Colour killer noise",
            "Turn colour off when the burst's SNR falls below this, in dB, as real decoders did \
             for weak, snowy signals: the receiver's AGC keeps the burst's level, but noise \
             buries it (0: never). 10 dB drops colour below about 30 dBµV of RF. NTSC and PAL \
             only.",
            group,
            (0.0, 40.0, Unit::Db),
            d.killer_noise_db,
        ),
        advanced(float(
            "killer_hysteresis",
            "Colour killer hysteresis",
            "How far above the killer's threshold colour comes back, as a share of the \
             threshold, so a burst hovering near it doesn't make the colour flicker.",
            group,
            (0.0, 200.0, Unit::Percent),
            d.killer_hysteresis_percent,
        )),
        choice(
            "secam_ident",
            "SECAM identification",
            "How a SECAM decoder tells D'R lines from D'B lines: from the rest frequency on \
             each back porch (later sets), or from the identification lines in the vertical \
             interval (early sets: without them, no colour). Locked the wrong way, D'R and D'B \
             trade places and every colour is wrong.",
            group,
            SECAM_IDENTS,
            "horizontal",
        ),
        advanced(float(
            "secam_cloche_q",
            "SECAM cloche Q",
            "The quality factor of the cloche that undoes the SECAM bell pre-emphasis (16 in \
             the standard).",
            group,
            (4.0, 32.0, Unit::None),
            d.secam.cloche_q,
        )),
        advanced(float(
            "h_pll",
            "H-PLL time constant",
            "How slowly line sync follows the input. Long is steady but bends after a head \
             switch (flagging); short follows timing errors.",
            group,
            (1.0, 500.0, Unit::Lines),
            d.h_pll_lines,
        )),
        advanced(float(
            "v_integrator",
            "V integrator",
            "Time constant of the vertical sync integrator.",
            group,
            (1.0, 100.0, Unit::Microseconds),
            d.v_integrator_us,
        )),
        advanced(float(
            "motion_threshold",
            "Motion threshold",
            "Adaptive comb: the frame difference where the frame comb starts giving way to the \
             line comb (gone at twice this).",
            group,
            (0.1, 50.0, Unit::Percent),
            d.motion_threshold_percent,
        )),
    ]);
    let p = &mut params;
    hint(p, &["motion_threshold"], |s| {
        s.only_when(When::Is("separation", &["adaptive_3d"]))
    });
    hint(p, &["demod_q_bandwidth"], |s| {
        s.only_when(When::Is("demod_axes", &["iq"]))
            .typical(0.4, 0.6)
    });
    hint(p, &["demod_bandwidth"], |s| s.typical(0.5, 1.5));
    hint(p, &["burst_pull"], |s| s.typical(200.0, 1000.0));
    hint(p, &["decoder_system"], |s| {
        s.looks_like(
            "No colour, colour rolling through the picture, or hue that alternates from line to \
             line, on a signal that is fine on another set.",
        )
        .cause(
            "A set, VCR or capture card switched to the wrong colour standard: it looks for its \
             own subcarrier, burst and V switch in a signal that has another's.",
        )
    });
    hint(p, &["killer", "killer_noise"], |s| s.special(0.0, "never"));
    hint(p, &["killer"], |s| s.typical(5.0, 30.0));
    hint(p, &["killer_noise"], |s| s.typical(5.0, 20.0));
    hint(p, &["killer"], |s| {
        s.looks_like(
            "The picture goes black and white when the colour burst is too weak, instead of \
             showing wrong or noisy colour.",
        )
        .cause(
            "A decoder's colour killer, which every colour set had: a weak burst means a B/W \
             programme or a signal too poor to decode.",
        )
        .guide(&[
            (0.0, "never: weak colour boosted, noisy"),
            (10.0, "a tolerant set"),
            (20.0, "an ordinary set"),
            (40.0, "a strict set: colour drops on a weak burst"),
        ])
    });
    hint(p, &["killer_noise"], |s| {
        s.looks_like(
            "On a weak, snowy signal the picture goes black and white instead of showing \
             blotchy colour noise.",
        )
        .cause(
            "A decoder's killer judging the burst's noise: the receiver's AGC keeps the \
             burst's level up while snow buries it.",
        )
        .guide(&[
            (0.0, "never: colour noise down to the weakest signal"),
            (6.0, "colour hangs on deep into the snow"),
            (10.0, "an ordinary set: colour off below about 30 dBµV"),
            (20.0, "colour off as soon as snow shows"),
        ])
    });
    hint(p, &["killer_hysteresis"], |s| {
        s.only_when(When::Any(&[
            When::Above("killer", 0.0),
            When::Above("killer_noise", 0.0),
        ]))
    });
    params
}

/// What [`decoder_params`] describe.
pub(crate) fn decoder_spec(params: &Params) -> DecoderSpec {
    let e = |id| params.enum_id(id);
    DecoderSpec {
        system: system_of(e("decoder_system")),
        separation: separation(params),
        pal: if e("pal_decoder") == "simple" {
            PalMode::Simple
        } else {
            PalMode::DelayLine
        },
        axes: if e("demod_axes") == "iq" {
            Axes::Iq
        } else {
            Axes::Uv
        },
        chroma_bandwidth_mhz: params.f64("demod_bandwidth"),
        q_bandwidth_mhz: params.f64("demod_q_bandwidth"),
        setup: setup(e("decoder_setup")),
        burst_pll_hz: params.f64("burst_pll"),
        burst_pull_hz: params.f64("burst_pull"),
        acc: params.bool("acc"),
        killer_percent: params.f64("killer"),
        killer_noise_db: params.f64("killer_noise"),
        killer_hysteresis_percent: params.f64("killer_hysteresis"),
        h_pll_lines: params.f64("h_pll"),
        v_integrator_us: params.f64("v_integrator"),
        motion_threshold_percent: params.f64("motion_threshold"),
        transform_threshold: params.f64("transform_threshold"),
        secam: SecamDecode {
            ident: match e("secam_ident") {
                "vertical" => SecamIdent::Vertical,
                "swapped" => SecamIdent::Swapped,
                _ => SecamIdent::Horizontal,
            },
            cloche_q: params.f64("secam_cloche_q"),
        },
    }
}

// --- RF ----------------------------------------------------------------------------------------

pub(crate) const RF_SYSTEMS: &[EnumOption] = &[
    opt(
        "auto",
        "Auto (M on 525 lines, N for PAL-N, D/K for SECAM, G for PAL)",
    ),
    opt("m", "M (6 MHz, sound +4.5 MHz)"),
    opt("n", "N (6 MHz, sound +4.5 MHz)"),
    opt("b", "B (7 MHz, sound +5.5 MHz)"),
    opt("g", "G (8 MHz, sound +5.5 MHz)"),
    opt("i", "I (8 MHz, sound +6.0 MHz)"),
    opt("dk", "D/K (8 MHz, sound +6.5 MHz)"),
    opt("l", "L (8 MHz, positive modulation, sound +6.5 MHz)"),
];

/// The RF system an `rf_system` option chooses (`None`: auto).
pub(crate) fn rf_system(params: &Params) -> Option<RfSystem> {
    RfSystem::from_id(params.enum_id("rf_system"))
}

pub(crate) fn rf_system_param(description: &'static str, group: &'static str) -> ParamSpec {
    choice(
        "rf_system",
        "RF system",
        description,
        group,
        RF_SYSTEMS,
        "auto",
    )
}

const DETECTORS: &[EnumOption] = &[
    opt("synchronous", "Synchronous (carrier PLL)"),
    opt("envelope", "Envelope (diode)"),
];

const SOUND_DETECTORS: &[EnumOption] = &[
    opt("intercarrier", "Intercarrier (most sets)"),
    opt("quasi_split", "Quasi-split sound (later sets)"),
];

const STEREO_DECODERS: &[EnumOption] = &[
    opt("mono", "None (a mono set)"),
    opt("auto", "Auto (the system's)"),
    opt("btsc", "BTSC / MTS (M: the Americas)"),
    opt("eiaj", "EIAJ FM-FM (M: Japan)"),
    opt("a2", "A2 / Zweikanalton (B, G, D/K)"),
    opt("nicam", "NICAM 728 (I, L; B, G, D/K)"),
];

const DUAL_OUTPUTS: &[EnumOption] = &[
    opt("a", "Sound I (the first language)"),
    opt("b", "Sound II (the second language)"),
    opt("both", "I left, II right"),
];

const SOUND_RATES: &[EnumOption] = &[
    opt("48000", "48 kHz"),
    opt("44100", "44.1 kHz"),
    opt("32000", "32 kHz"),
];

/// The receiver's sound settings, on the modules with a received-sound output.
pub(crate) fn sound_params(group: &'static str) -> Vec<ParamSpec> {
    let mut params = vec![
        choice(
            "sound_detector",
            "Sound detector",
            "RF input: how the FM sound is taken off. Intercarrier, from the beat of the vision \
             and sound carriers, buzzes with bright pictures and captions, worse off tune; \
             quasi-split, against the vision carrier filtered and limited, hardly at all. \
             System L's AM sound always has its own channel.",
            group,
            SOUND_DETECTORS,
            "intercarrier",
        ),
        choice(
            "sound_stereo",
            "Stereo decoder",
            "RF input: the set's stereo decoder (the audio output is stereo with one). Auto \
             decodes the system's usual multiplex (BTSC on M, A2 on B, G and D/K, NICAM on I \
             and L); a set built for Japan decodes EIAJ. It switches to stereo (or dual sound) \
             on the broadcast's pilot, and back to mono when the pilot is lost in noise. NICAM \
             clicks on a weak signal, then falls back to the FM (or AM) carrier's mono.",
            group,
            STEREO_DECODERS,
            "mono",
        ),
        choice(
            "sound_dual_output",
            "Dual sound",
            "RF input, with a stereo decoder: what a dual-sound (two-language) broadcast plays.",
            group,
            DUAL_OUTPUTS,
            "a",
        ),
        advanced(choice(
            "sound_rate",
            "Sound rate",
            "RF input: the received sound's sample rate.",
            group,
            SOUND_RATES,
            "48000",
        )),
    ];
    hint(&mut params, &["sound_dual_output"], |s| {
        s.only_when(When::Not(&When::Is("sound_stereo", &["mono"])))
    });
    hint(&mut params, &["sound_detector"], |s| {
        s.looks_like(
            "On the received sound (the audio output): intercarrier buzzes at the field rate \
             with bright pictures and captions, more off tune, and harshly when white \
             over-modulates; quasi-split stays quiet. On a weak signal intercarrier sound breaks \
             up into hiss and clicks first.",
        )
        .cause(
            "How the set took the sound off: most sets used the vision carrier's beat with the \
             sound carrier (intercarrier), which carries the picture's modulation into the \
             sound; later and better sets used a separate quasi-split sound IF.",
        )
    });
    params
}

/// What [`sound_params`] describe.
pub(crate) fn sound_spec(params: &Params) -> SoundSpec {
    SoundSpec {
        detector: if params.enum_id("sound_detector") == "quasi_split" {
            SoundDetector::QuasiSplit
        } else {
            SoundDetector::Intercarrier
        },
        audio_rate: params.enum_id("sound_rate").parse().unwrap_or(48_000),
        stereo: match params.enum_id("sound_stereo") {
            "auto" => StereoDecoder::Auto,
            id => Multiplex::from_id(id)
                .filter(|m| *m != Multiplex::Mono)
                .map_or(StereoDecoder::None, StereoDecoder::Only),
        },
        dual: match params.enum_id("sound_dual_output") {
            "b" => DualOutput::B,
            "both" => DualOutput::Both,
            _ => DualOutput::A,
        },
    }
}

/// The receiver's settings, for an RF input.
pub(crate) fn receiver_params(group: &'static str) -> Vec<ParamSpec> {
    let d = ReceiverSpec::default();
    let mut params = vec![
        rf_system_param(
            "RF input: the system the receiver's IF is built for. Set it to the transmitter's: \
             another one puts its sound carrier outside the trap.",
            group,
        ),
        float(
            "fine_tuning_khz",
            "Fine tuning",
            "RF input: how far above the vision carrier the receiver is tuned. Low loses \
             colour and detail down the Nyquist slope; high lets the sound carrier in as a fine \
             pattern (and, with an envelope detector, the beat with the chroma).",
            group,
            (-2000.0, 2000.0, Unit::KHz),
            d.fine_tuning_hz / 1.0e3,
        ),
        choice(
            "detector",
            "Detector",
            "RF input: synchronous, against the recovered carrier, or envelope, which adds \
             quadrature distortion on edges (worse off tune).",
            group,
            DETECTORS,
            "synchronous",
        ),
        float(
            "agc_ms",
            "AGC",
            "RF input: the AGC's time constant. It holds the sync tip at its level.",
            group,
            (1.0, 1000.0, Unit::Milliseconds),
            d.agc_ms,
        ),
        advanced(float(
            "noise_figure_db",
            "Noise figure",
            "RF input: the tuner's noise figure, which with the signal strength sets the snow.",
            group,
            (0.0, 20.0, Unit::Db),
            d.noise_figure_db,
        )),
        advanced(float(
            "sensitivity_dbuv",
            "Sensitivity",
            "RF input: the weakest signal the AGC can still bring up to full level. Below it the \
             AGC runs out of gain: the picture goes dim and flat and the burst shrinks until the \
             colour goes, as well as the snow growing.",
            group,
            (-20.0, 80.0, Unit::DbMicrovolts),
            d.sensitivity_dbuv,
        )),
        advanced(float(
            "overload_dbuv",
            "Overload",
            "RF input: where the tuner's front end saturates. Near it, the sync tips compress, \
             the AGC turns the gain up and the picture loses contrast; a strong neighbour \
             cross-modulates.",
            group,
            (60.0, 120.0, Unit::DbMicrovolts),
            d.overload_dbuv,
        )),
        advanced(float(
            "selectivity_db",
            "Selectivity",
            "RF input: how far the IF holds down what lies outside its passband: the \
             neighbouring channels' carriers and what the sound trap misses.",
            group,
            (20.0, 80.0, Unit::Db),
            d.selectivity_db,
        )),
    ];
    hint(&mut params, &["noise_figure_db"], |s| {
        s.typical(3.0, 12.0)
            .looks_like(
                "More snow on a weak signal, as if it were weaker by the same dB; on a strong \
                 one, no change.",
            )
            .cause(
                "The tuner's own noise: a good one adds little, an old valve set or a cheap \
                 tuner more, a masthead amplifier makes the system's figure low.",
            )
            .guide(&[
                (3.0, "a good tuner, or a masthead amplifier"),
                (6.0, "an ordinary set"),
                (12.0, "an old or cheap tuner: visibly more snow"),
            ])
    });
    hint(&mut params, &["sensitivity_dbuv"], |s| {
        s.special(-20.0, "no limit")
            .typical(30.0, 55.0)
            .looks_like(
                "On a signal weaker than this, a dim, flat picture whose colour fades out, \
                 besides the snow; a stronger one is unchanged.",
            )
            .cause(
                "How much gain the tuner and IF have for the AGC to add: a good set brings up a \
                 weak station to full contrast, an old portable leaves it dim.",
            )
            .guide(&[
                (30.0, "a good 1990s set"),
                (45.0, "an ordinary 1970s or 1980s set"),
                (55.0, "a 1970s portable: fringe stations come up dim"),
            ])
    });
    params
}

/// Period receivers (#116), on the modules with an RF input. Approximate: each sets the
/// receiver's sensitivity, noise figure, detector, overload and selectivity, never its tuning.
pub(crate) fn receiver_presets() -> Vec<Preset> {
    let f = ParamValue::Float;
    let e = |id: &str| ParamValue::Enum(id.into());
    let set = |sensitivity, nf, detector, overload, selectivity, (sound, stereo)| {
        vec![
            ("sensitivity_dbuv", f(sensitivity)),
            ("noise_figure_db", f(nf)),
            ("detector", e(detector)),
            ("overload_dbuv", f(overload)),
            ("selectivity_db", f(selectivity)),
            ("sound_detector", e(sound)),
            ("sound_stereo", e(stereo)),
        ]
    };
    vec![
        Preset {
            id: "portable_1970s",
            name: "1970s portable",
            description: "A small 1970s portable: a noisy tuner with little gain to spare and a \
                          diode detector. A weak station comes up dim and flat and loses its \
                          colour; a strong neighbour gets through.",
            values: set(55.0, 10.0, "envelope", 85.0, 35.0, ("intercarrier", "mono")),
        },
        Preset {
            id: "set_1980s",
            name: "Ordinary 1980s set",
            description: "An ordinary 1980s living-room set: a fringe station is snowy and a \
                          little dim, the colour going before the picture.",
            values: set(45.0, 7.0, "envelope", 90.0, 45.0, ("intercarrier", "mono")),
        },
        Preset {
            id: "good_1990s",
            name: "Good 1990s set",
            description: "A good 1990s set with a synchronous detector and stereo sound: a weak \
                          station keeps its contrast down to about 30 dBµV and only gets \
                          snowier.",
            values: set(
                30.0,
                5.0,
                "synchronous",
                100.0,
                60.0,
                ("quasi_split", "auto"),
            ),
        },
    ]
}

/// What [`receiver_params`] describe.
/// Simple mode's scale for the receiver (#142): the tuner's noise and how far it is off tune,
/// from a good tuner spot on to a cheap one drifted up into the sound carrier. Level 1 is the
/// default.
pub(crate) fn tuner_macro() -> Macro {
    Macro {
        id: "tuner",
        name: "Tuner",
        description: "The receiver's tuner, for an RF input: its own noise (more snow on a weak \
                      signal) and how far it has drifted off tune, letting the sound carrier \
                      in as a fine pattern.",
        levels: levels([
            (
                "Good",
                "A good tuner, spot on: the least snow on a weak signal.",
            ),
            ("Ordinary", "An ordinary set, tuned right."),
            ("Slightly off", "A little off tune: no visible change."),
            (
                "Off tune",
                "Off tune: a faint fine pattern over the picture; a weak signal a little snowier.",
            ),
            ("Drifting", "A faint fine pattern you notice on flat areas."),
            ("Drifted", "A fine pattern over the whole picture."),
            (
                "Badly drifted",
                "A strong pattern from the sound carrier; a weak signal visibly snowier.",
            ),
            (
                "Ruined",
                "A heavy pattern across everything, the colour beating; weak signals very snowy.",
            ),
        ]),
        params: TUNER_MACRO,
        values: |p, level| {
            const ROWS: [[f64; 2]; 8] = [
                [3.0, 0.0],
                [6.0, 0.0],
                [7.0, 250.0],
                [8.0, 350.0],
                [9.0, 400.0],
                [10.0, 450.0],
                [12.0, 500.0],
                [15.0, 550.0],
            ];
            row(p, TUNER_MACRO, &ROWS[level])
        },
    }
}

const TUNER_MACRO: &[&str] = &["noise_figure_db", "fine_tuning_khz"];

pub(crate) fn receiver_spec(params: &Params) -> ReceiverSpec {
    ReceiverSpec {
        system: rf_system(params),
        fine_tuning_hz: params.f64("fine_tuning_khz") * 1.0e3,
        detector: if params.enum_id("detector") == "envelope" {
            Detector::Envelope
        } else {
            Detector::Synchronous
        },
        agc_ms: params.f64("agc_ms"),
        sensitivity_dbuv: params.f64("sensitivity_dbuv"),
        noise_figure_db: params.f64("noise_figure_db"),
        overload_dbuv: params.f64("overload_dbuv"),
        selectivity_db: params.f64("selectivity_db"),
        sound: None,
    }
}
