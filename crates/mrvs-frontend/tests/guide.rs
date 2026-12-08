//! #142: every damage parameter says what it looks like and what causes it, and a numeric one
//! what a few of its values look like; every preset says what it recreates.

use mrvs_core::module::ParamKind;
use mrvs_frontend::registry;

/// The damage and impairment parameters, by module type.
const DAMAGE: &[(&str, &[&str])] = &[
    (
        "format.vhs",
        &[
            "dropouts",
            "dropout_length",
            "edge_damage",
            "noise",
            "crosstalk",
            "tracking",
            "tracking_slant",
            "jitter",
            "wow",
            "switch_skew",
            "switch_transient",
            "tension",
            "head_wear",
            "clog",
        ],
    ),
    (
        "format.svhs",
        &[
            "dropouts",
            "dropout_length",
            "edge_damage",
            "noise",
            "crosstalk",
            "tracking",
            "tracking_slant",
            "jitter",
            "wow",
            "switch_skew",
            "switch_transient",
            "tension",
            "head_wear",
            "clog",
        ],
    ),
    (
        "format.video8",
        &[
            "dropouts",
            "dropout_length",
            "edge_damage",
            "noise",
            "crosstalk",
            "tracking",
            "tracking_slant",
            "jitter",
            "wow",
            "switch_skew",
            "switch_transient",
            "tension",
            "head_wear",
            "clog",
        ],
    ),
    (
        "format.hi8",
        &[
            "dropouts",
            "dropout_length",
            "edge_damage",
            "noise",
            "crosstalk",
            "tracking",
            "tracking_slant",
            "jitter",
            "wow",
            "switch_skew",
            "switch_transient",
            "tension",
            "head_wear",
            "clog",
        ],
    ),
    (
        "format.betamax",
        &[
            "dropouts",
            "dropout_length",
            "edge_damage",
            "noise",
            "crosstalk",
            "tracking",
            "tracking_slant",
            "jitter",
            "wow",
            "switch_skew",
            "switch_transient",
            "tension",
            "head_wear",
            "clog",
        ],
    ),
    (
        "format.minidv",
        &[
            "errors",
            "burst_length",
            "clog",
            "clog_both",
            "concealment",
            "total_loss",
            "ecc",
        ],
    ),
    (
        "format.digital8",
        &[
            "errors",
            "burst_length",
            "clog",
            "clog_both",
            "concealment",
            "total_loss",
            "ecc",
        ],
    ),
    (
        "format.dvcam",
        &[
            "errors",
            "burst_length",
            "clog",
            "clog_both",
            "concealment",
            "total_loss",
            "ecc",
        ],
    ),
    (
        "format.dvcpro",
        &[
            "errors",
            "burst_length",
            "clog",
            "clog_both",
            "concealment",
            "total_loss",
            "ecc",
        ],
    ),
    (
        "format.dvcpro50",
        &[
            "errors",
            "burst_length",
            "clog",
            "clog_both",
            "concealment",
            "total_loss",
            "ecc",
        ],
    ),
    (
        "format.dvcpro_hd",
        &[
            "errors",
            "burst_length",
            "clog",
            "clog_both",
            "concealment",
            "total_loss",
            "ecc",
        ],
    ),
    (
        "format.dvd",
        &[
            "scratches",
            "direction",
            "scratch_width",
            "rot",
            "ecc",
            "position",
            "on_error",
        ],
    ),
    (
        "format.vcd",
        &[
            "scratches",
            "direction",
            "scratch_width",
            "rot",
            "ecc",
            "position",
            "on_error",
        ],
    ),
    (
        "format.svcd",
        &[
            "scratches",
            "direction",
            "scratch_width",
            "rot",
            "ecc",
            "position",
            "on_error",
        ],
    ),
    (
        "signal.rf",
        &[
            "strength_dbuv",
            "video_gain_db",
            "chroma_delay_ns",
            "chroma_level_db",
            "sound_noise",
            "sound_buzz",
            "ghosts",
            "ghost1_delay_us",
            "ghost1_db",
            "ghost1_phase_deg",
            "ghost2_delay_us",
            "ghost2_db",
            "ghost2_phase_deg",
            "ghost3_delay_us",
            "ghost3_db",
            "ghost3_phase_deg",
            "ghost4_delay_us",
            "ghost4_db",
            "ghost4_phase_deg",
            "interference",
            "interferer_offset_khz",
            "interferer_timing_lines",
            "impulse_rate_hz",
            "impulse_dbuv",
            "impulse_us",
            "impulse_source",
            "level_change_db",
        ],
    ),
    (
        "signal.composite",
        &[
            "video_level",
            "black_level",
            "chroma_level",
            "hue",
            "chroma_delay",
            "burst_level",
            "sync_level",
            "snr_db",
            "luma_bandwidth",
        ],
    ),
    (
        "signal.svideo",
        &[
            "video_level",
            "black_level",
            "chroma_level",
            "hue",
            "chroma_delay",
            "burst_level",
            "sync_level",
            "snr_db",
            "luma_bandwidth",
        ],
    ),
    (
        "signal.ypbpr",
        &[
            "y_bandwidth",
            "y_delay",
            "y_gain",
            "pb_bandwidth",
            "pb_delay",
            "pb_gain",
            "pr_bandwidth",
            "pr_delay",
            "pr_gain",
            "cable",
            "cable_length",
            "snr_db",
            "link_bandwidth",
        ],
    ),
    (
        "signal.rgb",
        &[
            "r_bandwidth",
            "r_delay",
            "r_gain",
            "g_bandwidth",
            "g_delay",
            "g_gain",
            "b_bandwidth",
            "b_delay",
            "b_gain",
            "cable",
            "cable_length",
            "snr_db",
            "link_bandwidth",
        ],
    ),
    (
        "convert.adc",
        &["killer", "killer_noise", "noise_figure_db"],
    ),
    (
        "convert.a2a",
        &["killer", "killer_noise", "noise_figure_db"],
    ),
];

#[test]
fn every_damage_parameter_has_a_guide() {
    let registry = registry();
    let mut missing = Vec::new();
    for (type_id, ids) in DAMAGE {
        let descriptor = registry
            .get(type_id)
            .unwrap_or_else(|_| panic!("no module type `{type_id}`"));
        for id in *ids {
            let spec = descriptor
                .params
                .iter()
                .find(|s| s.id == *id)
                .unwrap_or_else(|| panic!("{type_id} has no parameter `{id}`"));
            let h = &spec.hints;
            let numeric = matches!(spec.kind, ParamKind::Float { .. } | ParamKind::Int { .. });
            if h.looks_like.is_none() {
                missing.push(format!("{type_id}.{id}: looks like"));
            }
            if h.cause.is_none() {
                missing.push(format!("{type_id}.{id}: cause"));
            }
            if numeric && h.guide.len() < 2 {
                missing.push(format!("{type_id}.{id}: a value guide"));
            }
        }
    }
    assert!(missing.is_empty(), "missing:\n{}", missing.join("\n"));
}

#[test]
fn every_preset_has_a_description() {
    for d in registry().iter() {
        for p in &d.presets {
            assert!(
                p.description.len() > 10 && p.description.ends_with('.'),
                "{}: preset `{}`: {:?}",
                d.type_id,
                p.id,
                p.description
            );
        }
    }
}
