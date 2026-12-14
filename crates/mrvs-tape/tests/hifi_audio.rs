//! The Hi-Fi / AFM audio engine (#100): response, dynamic range, the head-switching buzz,
//! mistracking, threshold and muting, 8 mm co-channel interference and determinism.

use mrvs_core::graph::NodeId;
use mrvs_core::module::Seeder;
use mrvs_core::signal::audio::DBU_VOLTS;
use mrvs_measure::audio::{Detector, Weighting, frequency_response, level_dbfs, tone_amplitude};
use mrvs_tape::hifi_audio::{HiFiAudio, HiFiCondition, HiFiTrack};

const FS: f64 = 48_000.0;
/// Blocks of 1600 samples (30 a second).
const BLOCK: usize = 1600;

fn seeder() -> Seeder {
    Seeder::new(7, NodeId(1))
}

/// The maximum level: the peak of a sine at +10 dBu, volts.
fn mol() -> f32 {
    (std::f64::consts::SQRT_2 * DBU_VOLTS * libm::pow(10.0, 10.0 / 20.0)) as f32
}

fn sine(f: f64, amp: f32, len: usize) -> Vec<f32> {
    (0..len)
        .map(|n| amp * libm::sin(std::f64::consts::TAU * f * n as f64 / FS) as f32)
        .collect()
}

/// Runs `input` (one buffer per channel) through the track in blocks of `block`, returning what
/// plays back with the latency taken off, and the mute flags.
fn run_blocks(
    track: &HiFiTrack,
    condition: &HiFiCondition,
    input: &[Vec<f32>],
    block: usize,
) -> (Vec<Vec<f32>>, Vec<bool>) {
    let mut deck = HiFiAudio::new(track, condition, FS, &seeder(), 1);
    let latency = deck.latency();
    let len = input[0].len();
    let mut out = vec![Vec::with_capacity(len + latency); input.len()];
    let mut mute = Vec::new();
    let mut first = 0;
    let mut index = 0;
    while first < len + latency {
        let n = block.min(len + latency - first);
        let mut bufs: Vec<Vec<f32>> = input
            .iter()
            .map(|x| {
                (first..first + n)
                    .map(|i| x.get(i).copied().unwrap_or(0.0))
                    .collect()
            })
            .collect();
        deck.process(index, first as u64, &mut bufs);
        for (o, b) in out.iter_mut().zip(bufs) {
            o.extend(b);
        }
        mute.extend_from_slice(deck.mute());
        first += n;
        index += 1;
    }
    for o in &mut out {
        o.drain(..latency);
    }
    mute.drain(..latency);
    (out, mute)
}

fn run(track: &HiFiTrack, condition: &HiFiCondition, input: &[Vec<f32>]) -> Vec<Vec<f32>> {
    run_blocks(track, condition, input, BLOCK).0
}

fn tracks() -> [(&'static str, HiFiTrack); 4] {
    [
        ("VHS 525", HiFiTrack::vhs(525)),
        ("VHS 625", HiFiTrack::vhs(625)),
        ("Beta", HiFiTrack::beta(525)),
        ("8 mm", HiFiTrack::eight_mm(625, true)),
    ]
}

fn stereo(x: Vec<f32>, track: &HiFiTrack) -> Vec<Vec<f32>> {
    vec![x; track.channels()]
}

/// The dynamic range: a 1 kHz sine at the maximum level over the noise with no signal, dB
/// (unweighted, 22 Hz–22 kHz).
fn dynamic_range(track: &HiFiTrack, condition: &HiFiCondition) -> f64 {
    let len = 48_000;
    let y = run(track, condition, &stereo(sine(1000.0, mol(), len), track));
    let signal = level_dbfs(&y[0][24_000..], FS, Weighting::Unweighted, Detector::Rms);
    let y = run(track, condition, &stereo(vec![0.0; len], track));
    let noise = level_dbfs(&y[0][24_000..], FS, Weighting::Unweighted, Detector::Rms);
    signal - noise
}

#[test]
fn response_is_flat_across_the_band() {
    for (name, track) in tracks() {
        let top = track.band_hz;
        let freqs: Vec<f64> = [
            20.0, 50.0, 100.0, 1000.0, 5000.0, 10_000.0, 15_000.0, 20_000.0,
        ]
        .into_iter()
        .filter(|f| *f <= top)
        .collect();
        for f in freqs {
            let x = sine(f, 0.1 * mol(), 48_000);
            let y = run(
                &track,
                &HiFiCondition::default(),
                &stereo(x.clone(), &track),
            );
            let db = frequency_response(&x[24_000..], &y[0][24_000..], FS, &[f])[0].1;
            assert!(db.abs() < 1.0, "{name} at {f} Hz: {db:.2} dB");
        }
    }
}

#[test]
fn dynamic_range_is_over_80_db() {
    for (name, track) in tracks() {
        let dr = dynamic_range(&track, &HiFiCondition::default());
        assert!(dr > 80.0, "{name}: {dr:.1} dB");
    }
}

/// The mean amplitude at the harmonics of `hz` (up to 1 kHz) over that halfway between them, dB.
fn buzz_ratio_db(y: &[f32], hz: f64) -> f64 {
    let at = |f| tone_amplitude(y, FS, f);
    let (mut on, mut off) = (0.0, 0.0);
    let mut f = hz;
    while f < 1000.0 {
        on += at(f);
        off += 0.5 * (at(f - hz / 2.0) + at(f + hz / 2.0));
        f += hz;
    }
    20.0 * libm::log10(on / off)
}

/// The heads take turns each field: the switch's gap and head 1's timing step click at every
/// switch, alternately up and down, so the buzz repeats each turn of the drum (half the field
/// rate) with its harmonics.
#[test]
fn head_switch_buzzes_at_the_drum_rate() {
    let track = HiFiTrack::vhs(625);
    let x = sine(1000.0, 0.3 * mol(), 96_000);
    let clean = run(
        &track,
        &HiFiCondition::default(),
        &stereo(x.clone(), &track),
    );
    let switching = HiFiCondition {
        switch_transient_us: 4.0,
        switch_skew_us: 0.5,
        ..HiFiCondition::default()
    };
    let buzzy = run(&track, &switching, &stereo(x, &track));
    // Two whole seconds: every harmonic and the 1 kHz tone fit whole cycles.
    let clean = buzz_ratio_db(&clean[0][..96_000], 25.0);
    let buzzy = buzz_ratio_db(&buzzy[0][..96_000], 25.0);
    assert!(buzzy > 10.0, "buzz {buzzy:.1} dB");
    assert!(
        buzzy > clean + 10.0,
        "buzz {buzzy:.1} dB, clean {clean:.1} dB"
    );
}

fn tracking(t: f64) -> HiFiCondition {
    HiFiCondition {
        tracking: t,
        ..HiFiCondition::default()
    }
}

/// What plays back over a 1010 Hz tone that isn't the tone (noise, clicks and distortion), dB
/// re the tone, from 0.5 s on (a whole number of cycles), and the share of the time muted.
fn residual_db(track: &HiFiTrack, condition: &HiFiCondition) -> (f64, f64) {
    let f = 1010.0;
    let x = sine(f, 0.3 * mol(), 72_000);
    let (y, mute) = run_blocks(track, condition, &stereo(x, track), BLOCK);
    let y = &y[0][24_000..72_000];
    let (mut a, mut b) = (0.0, 0.0);
    for (n, v) in y.iter().enumerate() {
        let w = std::f64::consts::TAU * f * (24_000 + n) as f64 / FS;
        a += f64::from(*v) * libm::sin(w);
        b += f64::from(*v) * libm::cos(w);
    }
    let (a, b) = (2.0 * a / y.len() as f64, 2.0 * b / y.len() as f64);
    let residual: Vec<f32> = y
        .iter()
        .enumerate()
        .map(|(n, v)| {
            let w = std::f64::consts::TAU * f * (24_000 + n) as f64 / FS;
            v - (a * libm::sin(w) + b * libm::cos(w)) as f32
        })
        .collect();
    let level = level_dbfs(&residual, FS, Weighting::Unweighted, Detector::Rms);
    let tone = 20.0 * libm::log10(a.hypot(b));
    let muted = mute.iter().filter(|m| **m).count() as f64 / mute.len() as f64;
    (level - tone, muted)
}

/// Off track the carrier drops by 1 − d: the noise rises slowly, then past the FM threshold
/// it breaks into clicks, and the carrier detector mutes.
#[test]
fn mistracking_brings_noise_then_clicks_then_muting() {
    let track = HiFiTrack::vhs(525);
    let figures: Vec<(f64, (f64, f64))> = [0.0, 0.3, 0.6, 0.8, 0.95]
        .into_iter()
        .map(|t| (t, residual_db(&track, &tracking(t))))
        .collect();
    for pair in figures.windows(2) {
        let ((t0, (r0, _)), (t1, (r1, _))) = (pair[0], pair[1]);
        assert!(r1 > r0, "{t0} → {t1}: {r0:.1} → {r1:.1} dB");
    }
    let at = |t: f64| figures.iter().find(|f| f.0 == t).expect("figure").1;
    // Near the track's edge, past the threshold: clicks, far above the noise.
    assert!(at(0.8).0 > at(0.6).0 + 10.0, "{figures:?}");
    for t in [0.0, 0.3, 0.6, 0.8] {
        assert_eq!(at(t).1, 0.0, "muted at {t}: {figures:?}");
    }
    assert!(at(0.95).1 > 0.9, "{figures:?}");
}

/// Both 8 mm tracks carry the same carrier: off track, the neighbour's (the audio a field
/// earlier) beats with it.
#[test]
fn eight_mm_mistracking_brings_co_channel_interference() {
    let track = HiFiTrack::eight_mm(625, false);
    let isolated = HiFiTrack {
        azimuth_db: -150.0,
        ..track.clone()
    };
    let (with, _) = residual_db(&track, &tracking(0.4));
    let (without, _) = residual_db(&isolated, &tracking(0.4));
    let (on_track, _) = residual_db(&track, &tracking(0.0));
    assert!(with > without + 6.0, "{with:.1} vs {without:.1} dB");
    assert!(
        with > on_track + 6.0,
        "{with:.1} vs {on_track:.1} dB on track"
    );
}

#[test]
fn renders_repeat() {
    let track = HiFiTrack::beta(625);
    let condition = HiFiCondition {
        tracking: 0.5,
        switch_transient_us: 3.0,
        switch_skew_us: 0.3,
        clog: 0.2,
        dropouts_per_s: 20.0,
        wow_us: 0.5,
        ..HiFiCondition::default()
    };
    let x = stereo(sine(440.0, 0.3 * mol(), 24_000), &track);
    assert_eq!(run(&track, &condition, &x), run(&track, &condition, &x));
}

/// Without noise, the blocks' boundaries don't show: any split gives the same output.
#[test]
fn blocks_join_seamlessly() {
    let track = HiFiTrack {
        cn_db: 300.0,
        ..HiFiTrack::vhs(625)
    };
    let condition = HiFiCondition {
        tracking: 0.3,
        tracking_slant: 0.1,
        switch_transient_us: 3.0,
        switch_skew_us: 0.3,
        wow_us: 0.5,
        tension_us: 0.3,
        ..HiFiCondition::default()
    };
    let x = vec![
        sine(440.0, 0.3 * mol(), 24_000),
        sine(3000.0, 0.1 * mol(), 24_000),
    ];
    let (a, _) = run_blocks(&track, &condition, &x, 1600);
    let (b, _) = run_blocks(&track, &condition, &x, 997);
    for (a, b) in a.iter().zip(&b) {
        let worst = a
            .iter()
            .zip(b)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(worst < 1e-4 * mol(), "{worst}");
    }
}

#[test]
fn the_record_drive_is_the_deviation() {
    let track = HiFiTrack::vhs(525);
    let mut deck = HiFiAudio::new(&track, &HiFiCondition::default(), FS, &seeder(), 0);
    let mut bufs = vec![vec![0.0; BLOCK], sine(1000.0, 4.0 * mol(), BLOCK)];
    deck.process(0, 0, &mut bufs);
    let m = deck.modulation();
    assert_eq!(m.first_sample, 0);
    assert_eq!(m.hz.len(), 2);
    assert!(
        m.hz[0].iter().all(|v| v.abs() < 1.0),
        "silence: no deviation"
    );
    let peak = m.hz[1].iter().fold(0.0f32, |p, v| p.max(v.abs()));
    // Driven hard, the limiter holds the deviation to its peak.
    assert!(peak <= 150e3 && peak > 120e3, "{peak}");
}

/// 8 mm stereo's matrix: a mono sound (L = R) leaves the L−R carrier (1.7 MHz) unmodulated, and
/// a difference-only one (R = −L) drives only it.
#[test]
fn eight_mm_stereo_drives_l_minus_r_on_its_own_carrier() {
    let track = HiFiTrack::eight_mm(625, true);
    let peaks = |right: f32| {
        let mut deck = HiFiAudio::new(&track, &HiFiCondition::default(), FS, &seeder(), 0);
        let left = sine(1000.0, 0.5 * mol(), BLOCK);
        let mut bufs = vec![left.clone(), left.iter().map(|v| right * v).collect()];
        deck.process(0, 0, &mut bufs);
        let m = deck.modulation();
        assert_eq!(m.hz.len(), 2);
        let peak = |c: usize| m.hz[c].iter().fold(0.0f32, |p, v| p.max(v.abs()));
        (peak(0), peak(1))
    };
    let (sum, difference) = peaks(1.0);
    assert!(sum > 10e3 && difference < 1.0, "mono: {sum} {difference}");
    let (sum, difference) = peaks(-1.0);
    assert!(
        sum < 1.0 && difference > 10e3,
        "difference only: {sum} {difference}"
    );
}
