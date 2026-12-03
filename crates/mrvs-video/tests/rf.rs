//! The RF modulator and receiver (#16): modulation depths, the vestigial sideband and sound
//! carrier, round trips on every system, SNR against signal strength and the Nyquist slope
//! against fine tuning (#16's acceptance), the sound beat, the detectors, AGC and its range (#116's
//! acceptance), the colour killer on weak signals (#64's acceptance), refusals and a checksum.

use std::f64::consts::TAU;

use mrvs_core::graph::NodeId;
use mrvs_core::module::Seeder;
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm};
use mrvs_core::standards::{ColorSystem, LineStandard};
use mrvs_measure::Line;
use mrvs_measure::measure::{component_vectors, fit_tone, least_squares, snr};
use mrvs_video::composite::{Encoder, EncoderSpec};
use mrvs_video::decode::{Decoder, DecoderSpec};
use mrvs_video::generate::{analog_geometry, render_field};
use mrvs_video::pattern::Pattern;
use mrvs_video::raster::Raster;
use mrvs_video::rf::{
    Detector, Modulator, ModulatorSpec, Receiver, ReceiverSpec, RfSystem, dbuv_to_volts,
};

fn seeder() -> Seeder {
    Seeder::new(7, NodeId(1))
}

/// The colour system each RF system is tested with.
fn colour_of(system: RfSystem) -> ColorSystem {
    match system {
        RfSystem::M => ColorSystem::NtscM,
        RfSystem::N => ColorSystem::PalN,
        RfSystem::DK | RfSystem::L => ColorSystem::Secam,
        _ => ColorSystem::Pal,
    }
}

/// `pattern` encoded as composite fields `0..count` at 54 MHz.
fn composite(system: ColorSystem, pattern: &Pattern, count: u64) -> Vec<AnalogField> {
    let component = AnalogFormat::component(system.line_standard(), SignalForm::YPbPr, 4);
    let spec = EncoderSpec {
        system: Some(system),
        ..EncoderSpec::new(SignalForm::Composite)
    };
    let encoder = Encoder::new(component, &spec).unwrap();
    (0..count)
        .map(|i| {
            let picture = render_field(pattern, &component, i).unwrap();
            encoder.process(&picture, &seeder()).unwrap()
        })
        .collect()
}

fn modulate(fields: &[AnalogField], spec: &ModulatorSpec) -> Vec<AnalogField> {
    let m = Modulator::new(*fields[0].format(), spec).unwrap();
    fields
        .iter()
        .map(|f| m.process(f, &seeder()).unwrap())
        .collect()
}

fn receive(fields: &[AnalogField], spec: &ReceiverSpec) -> (Vec<AnalogField>, Receiver) {
    let mut r = Receiver::new(*fields[0].format(), spec).unwrap();
    let out = fields
        .iter()
        .map(|f| r.process(f, &seeder()).unwrap())
        .collect();
    (out, r)
}

fn on(system: RfSystem, strength_dbuv: f64, sound: bool) -> ModulatorSpec {
    ModulatorSpec {
        system: Some(system),
        strength_dbuv,
        sound_carrier: sound,
        ..ModulatorSpec::default()
    }
}

/// A receiver for `system`. These tests use strong signals (up to 100 dBµV) to keep the snow
/// out, so the front end's overload is moved out of the way (`rf_channel.rs` tests it).
fn tuned(system: RfSystem, fine_tuning_khz: f64, detector: Detector) -> ReceiverSpec {
    ReceiverSpec {
        system: Some(system),
        fine_tuning_hz: fine_tuning_khz * 1.0e3,
        detector,
        overload_dbuv: 160.0,
        ..ReceiverSpec::default()
    }
}

fn decode(fields: &[AnalogField]) -> Vec<AnalogField> {
    let mut d = Decoder::new(*fields[0].format(), &DecoderSpec::default()).unwrap();
    let mut out: Vec<AnalogField> = fields.iter().flat_map(|f| d.push(f.clone())).collect();
    out.extend(d.finish());
    out
}

fn flat(y: f64, pb: f64) -> Pattern {
    Pattern::Flat { y, pb, pr: 0.0 }
}

/// Line `n` of channel `ch`, raw, on a time axis from 0H.
fn raw(field: &AnalogField, ch: usize, n: u32) -> Line {
    let fs = field.format().sample_rate.hz().to_f64() / 1.0e6;
    Line::new(field.line(ch, n).to_vec(), fs, 0.0)
}

fn mean_iq(field: &AnalogField, n: u32, from_us: f64, to_us: f64) -> (f64, f64) {
    (
        raw(field, 0, n).mean(from_us, to_us),
        raw(field, 1, n).mean(from_us, to_us),
    )
}

/// The tones `c₊ e^{jωt}` and `c₋ e^{−jωt}` (with a constant) best fitting line `n` of an RF
/// field over `[from_us, to_us)` from 0H: (|c₊|, |c₋|).
fn sidebands(field: &AnalogField, n: u32, (from_us, to_us): (f64, f64), f_mhz: f64) -> (f64, f64) {
    let (i, q) = (raw(field, 0, n), raw(field, 1, n));
    let rows = i.range(from_us, to_us).flat_map(|k| {
        let (s, c) = libm::sincos(TAU * f_mhz * i.time_us(k));
        let (x, y) = (f64::from(i.samples[k]), f64::from(q.samples[k]));
        // z = d + p·e^{jωt} + m·e^{−jωt}, unknowns [dr, di, pr, pi, mr, mi].
        [([1.0, 0.0, c, -s, c, s], x), ([0.0, 1.0, s, c, -s, c], y)]
    });
    let [_, _, pr, pi, mr, mi] = least_squares::<6>(rows);
    (libm::hypot(pr, pi), libm::hypot(mr, mi))
}

fn db(x: f64) -> f64 {
    20.0 * libm::log10(x)
}

/// The carrier at the sync tip, black and peak white, as fractions of the peak envelope (the
/// in-phase mean: chroma and the sidebands' quadrature average out).
#[test]
fn modulation_depths() {
    for system in RfSystem::ALL {
        let colour = colour_of(system);
        let rf = system.params();
        let spec = on(system, 60.0, false);
        let peak = dbuv_to_volts(60.0);
        let levels = composite(colour, &flat(0.0, 0.0), 1)[0].format().levels;
        let law = |v: f64| rf.blanking + (rf.peak_white - rf.blanking) * v / levels.white_v;
        for (y, want) in [(0.0, law(levels.black_v)), (1.0, rf.peak_white)] {
            let field = &modulate(&composite(colour, &flat(y, 0.0), 1), &spec)[0];
            let (i, q) = mean_iq(field, 100, 20.0, 45.0);
            assert!(
                (i / peak - want).abs() < 0.01,
                "{system:?} y {y}: {}",
                i / peak
            );
            assert!(q.abs() / peak < 0.005, "{system:?} y {y}: Q {}", q / peak);
            let (tip, _) = mean_iq(field, 100, 0.8, 3.5);
            assert!(
                (tip / peak - rf.sync).abs() < 0.01,
                "{system:?}: tip {}",
                tip / peak
            );
        }
        assert_eq!(
            rf.positive,
            rf.peak_white > rf.sync,
            "{system:?} modulation sense"
        );
    }
    // M is one straight line through BT.1701's levels: blanking at 75%, 100 IRE at 12.5%.
    let rf = RfSystem::M.params();
    assert_eq!((rf.blanking, rf.peak_white), (0.75, 0.125));
}

/// A luma tone's two sidebands: both through the vestige, only the upper one beyond it, flat
/// to the main sideband's width. The sound carrier sits at its offset and level.
#[test]
fn vsb_spectrum() {
    for system in [RfSystem::M, RfSystem::G, RfSystem::I] {
        let colour = colour_of(system);
        let rf = system.params();
        let mut fields = composite(colour, &flat(0.5, 0.0), 1);
        let levels = fields[0].format().levels;
        let fs = fields[0].format().sample_rate.hz().to_f64() / 1.0e6;
        let tone_v = 0.05;
        // Each sideband of the envelope's tone, as a fraction of the peak envelope.
        let half = tone_v * (rf.blanking - rf.peak_white).abs() / levels.white_v / 2.0;
        let mut tones = vec![0.3, 0.5, 1.5, 2.0, 3.0, rf.video_hz / 1.0e6 - 0.2];
        tones.retain(|f| *f > 0.0);
        for (k, f) in tones.iter().enumerate() {
            let line = fields[0].line_mut(0, 100 + k as u32);
            for (i, v) in line.iter_mut().enumerate().skip((15.0 * fs) as usize) {
                if (i as f64) < 50.0 * fs {
                    *v += (tone_v * libm::sin(TAU * f * i as f64 / fs)) as f32;
                }
            }
        }
        let peak = dbuv_to_volts(60.0);
        let field = &modulate(&fields, &on(system, 60.0, false))[0];
        for (k, f) in tones.iter().enumerate() {
            let (up, low) = sidebands(field, 100 + k as u32, (20.0, 45.0), *f);
            let (up, low) = (up / peak / half, low / peak / half);
            assert!(
                db(up).abs() < 0.1,
                "{system:?} {f} MHz: upper {} dB",
                db(up)
            );
            if *f < rf.vestige_hz / 1.0e6 - 0.2 {
                assert!(
                    db(low).abs() < 0.1,
                    "{system:?} {f} MHz: lower {} dB",
                    db(low)
                );
            } else if *f > rf.vestige_hz / 1.0e6 + 0.6 {
                assert!(db(low) < -30.0, "{system:?} {f} MHz: lower {} dB", db(low));
            }
        }
        // The sound carrier, on a line with no tone.
        let with_sound = &modulate(&fields, &on(system, 60.0, true))[0];
        let (sound, _) = sidebands(with_sound, 60, (20.0, 45.0), rf.sound_hz / 1.0e6);
        let want = -rf.sound_ratio_db;
        assert!(
            (db(sound / peak) - want).abs() < 0.1,
            "{system:?}: sound {} dB",
            db(sound / peak)
        );
        let (none, _) = sidebands(field, 60, (20.0, 45.0), rf.sound_hz / 1.0e6);
        assert!(db(none / peak) < -60.0, "{system:?}: {}", db(none / peak));
    }
}

/// Bars through a strong channel decode as they do straight from composite, on every system.
#[test]
fn round_trip() {
    for system in [
        RfSystem::M,
        RfSystem::G,
        RfSystem::I,
        RfSystem::DK,
        RfSystem::L,
    ] {
        let colour = colour_of(system);
        let (pattern, bars) = match colour.line_standard() {
            LineStandard::Sd525 => (Pattern::SmpteBars, 7),
            _ => (Pattern::EbuBars, 8),
        };
        let direct = composite(colour, &pattern, 3);
        let rf = modulate(&direct, &on(system, 100.0, true));
        let (received, _) = receive(&rf, &tuned(system, 0.0, Detector::Synchronous));
        let (want, got) = (decode(&direct), decode(&received));
        let g = analog_geometry(&Raster::new(*want[2].format()).unwrap());
        let vectors = |f: &AnalogField| component_vectors(&g, f, 100, bars);
        for (k, (a, b)) in vectors(&got[2]).iter().zip(&vectors(&want[2])).enumerate() {
            let what = format!("{system:?} bar {k}: {a:?} vs {b:?}");
            assert!((a.luma - b.luma).abs() < 0.005, "{what}");
            if b.amplitude() > 0.05 {
                let d = (a.angle_deg() - b.angle_deg() + 540.0).rem_euclid(360.0) - 180.0;
                assert!(d.abs() < 1.0, "{what}");
                // The IF's edge cuts the burst's upper sideband a little (PAL's more than the
                // bars'), and ACC makes it up on the chroma.
                assert!((a.amplitude() / b.amplitude() - 1.0).abs() < 0.05, "{what}");
            } else {
                assert!(a.amplitude() < 0.01, "{what}");
            }
        }
    }
}

/// #16's acceptance: the measured video SNR follows the signal strength within ±2 dB of what
/// the noise figure predicts, from a noisy 30 dBµV to a clean 70 dBµV.
#[test]
fn snr_follows_signal_strength() {
    for system in [RfSystem::M, RfSystem::G] {
        let input = composite(colour_of(system), &flat(0.5, 0.0), 2);
        let bandwidth = system.params().video_hz / 1.0e6;
        for strength in [30.0, 40.0, 50.0, 60.0, 70.0] {
            let rf = modulate(&input, &on(system, strength, true));
            let (out, receiver) = receive(&rf, &tuned(system, 0.0, Detector::Synchronous));
            let lines: Vec<Line> = (40..200).map(|n| Line::from_field(&out[1], 0, n)).collect();
            let measured = snr(&lines, 10.0, 45.0, bandwidth).unweighted_db;
            let expected = receiver.expected_snr_db(strength);
            println!("{system:?} {strength} dBµV: {measured:.2} dB (expected {expected:.2})");
            assert!(
                (measured - expected).abs() < 2.0,
                "{system:?} {strength} dBµV: {measured} vs {expected}"
            );
        }
    }
    // The prediction: 10 dB of signal is 10 dB of SNR, and a quieter tuner gains what its
    // noise figure saves.
    let input = composite(ColorSystem::NtscM, &flat(0.5, 0.0), 1);
    let rf = modulate(&input, &on(RfSystem::M, 60.0, true));
    let r = |nf: f64| {
        let spec = ReceiverSpec {
            noise_figure_db: nf,
            ..ReceiverSpec::default()
        };
        Receiver::new(*rf[0].format(), &spec).unwrap()
    };
    let (a, b) = (r(6.0), r(3.0));
    assert!((a.expected_snr_db(50.0) - a.expected_snr_db(40.0) - 10.0).abs() < 1e-9);
    assert!((b.expected_snr_db(50.0) - a.expected_snr_db(50.0) - 3.0).abs() < 1e-9);
}

/// The chroma level of a flat colour field, and its luma level, in luma units.
fn chroma_and_luma(field: &AnalogField, fsc_mhz: f64) -> (f64, f64) {
    let lines = 40..200;
    let count = lines.len() as f64;
    let (c, y) = lines.fold((0.0, 0.0), |(c, y), n| {
        let fit = fit_tone(&Line::from_field(field, 0, n), 10.0, 45.0, fsc_mhz);
        (c + fit.amplitude, y + fit.dc)
    });
    (c / count, y / count)
}

/// #16's acceptance: tuning off moves the vision carrier along the IF's Nyquist slope, and the
/// chroma follows the IF's response at the subcarrier over its response at the carrier (which
/// the AGC holds): lost colour tuned low, strong colour tuned high. Luma holds.
#[test]
fn tuning_follows_the_nyquist_slope() {
    let input = composite(ColorSystem::NtscM, &flat(0.5, 0.2), 2);
    let rf = modulate(&input, &on(RfSystem::M, 90.0, false));
    let fsc = ColorSystem::NtscM.fsc().unwrap().to_f64() / 1.0e6;
    let at = |khz: f64| {
        let (out, r) = receive(&rf, &tuned(RfSystem::M, khz, Detector::Synchronous));
        let (chroma, luma) = chroma_and_luma(&out[1], fsc);
        let expected = r.if_response(fsc * 1.0e6) / (2.0 * r.if_response(0.0));
        (chroma, luma, expected)
    };
    let (c0, y0, e0) = at(0.0);
    assert!(db(e0).abs() < 0.01, "{e0}");
    for khz in [-600.0, -400.0, -200.0, 100.0, 200.0, 300.0] {
        let (c, y, e) = at(khz);
        let (measured, expected) = (db(c / c0), db(e / e0));
        println!("{khz} kHz: chroma {measured:+.2} dB (expected {expected:+.2})");
        assert!(
            (measured - expected).abs() < 1.0,
            "{khz} kHz: {measured} vs {expected}"
        );
        assert!((y - y0).abs() < 0.01, "{khz} kHz: luma {y} vs {y0}");
    }
    let (low, _, _) = at(-600.0);
    assert!(db(low / c0) < -8.0, "{}", db(low / c0));
}

/// Tuned high, the sound carrier leaves the trap: the picture carries it at 4.5 MHz, and an
/// envelope detector mixes it with the chroma into the 920 kHz beat.
#[test]
fn tuning_high_beats() {
    let input = composite(ColorSystem::NtscM, &flat(0.5, 0.2), 2);
    let rf = modulate(&input, &on(RfSystem::M, 90.0, true));
    let fsc = ColorSystem::NtscM.fsc().unwrap().to_f64() / 1.0e6;
    let beat = 4.5 - fsc;
    let tones = |khz: f64, detector: Detector| {
        let (out, _) = receive(&rf, &tuned(RfSystem::M, khz, detector));
        let line = Line::from_field(&out[1], 0, 100);
        // All three tones at once, so the strong ones don't leak into the beat.
        let rows = line.range(10.0, 45.0).map(|k| {
            let t = line.time_us(k);
            let mut basis = [1.0; 7];
            for (j, f) in [4.5, beat, fsc].iter().enumerate() {
                let (s, c) = libm::sincos(TAU * f * t);
                basis[1 + 2 * j] = s;
                basis[2 + 2 * j] = c;
            }
            (basis, f64::from(line.samples[k]))
        });
        let c = least_squares::<7>(rows);
        (libm::hypot(c[1], c[2]), libm::hypot(c[3], c[4]))
    };
    for detector in [Detector::Synchronous, Detector::Envelope] {
        let (sound, b) = tones(0.0, detector);
        assert!(sound < 0.005 && b < 0.001, "{detector:?}: {sound} {b}");
    }
    let (sound, b) = tones(300.0, Detector::Synchronous);
    println!("synchronous: sound {sound:.4}, beat {b:.4}");
    assert!(sound > 0.05, "{sound}");
    assert!(b < 0.001, "a synchronous detector is linear: {b}");
    let (sound, b) = tones(300.0, Detector::Envelope);
    println!("envelope: sound {sound:.4}, beat {b:.4}");
    assert!(sound > 0.05 && b > 0.01, "{sound} {b}");
}

/// The envelope detector adds quadrature distortion on edges, which the synchronous detector
/// doesn't, more so tuned off; on a flat field they agree.
#[test]
fn detectors() {
    let input = composite(ColorSystem::NtscM, &Pattern::PulseBar, 2);
    let rf = modulate(&input, &on(RfSystem::M, 90.0, false));
    let error = |khz: f64, detector: Detector| {
        let (out, _) = receive(&rf, &tuned(RfSystem::M, khz, detector));
        let (a, b) = (
            Line::from_field(&input[1], 0, 100),
            Line::from_field(&out[1], 0, 100),
        );
        let r = a.range(2.0, 50.0);
        let sum: f64 = r
            .clone()
            .map(|k| f64::from(a.samples[k] - b.samples[k]).powi(2))
            .sum();
        libm::sqrt(sum / r.len() as f64)
    };
    let sync = error(0.0, Detector::Synchronous);
    let envelope = error(0.0, Detector::Envelope);
    let off = error(300.0, Detector::Envelope);
    println!("pulse and bar error: synchronous {sync:.4}, envelope {envelope:.4}, off {off:.4}");
    assert!(envelope > 2.0 * sync, "{envelope} vs {sync}");
    assert!(off > envelope, "{off} vs {envelope}");
    let input = composite(ColorSystem::NtscM, &flat(0.5, 0.0), 2);
    let rf = modulate(&input, &on(RfSystem::M, 90.0, true));
    let level = |detector| {
        let (out, _) = receive(&rf, &tuned(RfSystem::M, 0.0, detector));
        Line::from_field(&out[1], 0, 100).mean(10.0, 45.0)
    };
    let (s, e) = (level(Detector::Synchronous), level(Detector::Envelope));
    assert!(
        (s - 0.5).abs() < 0.005 && (e - 0.5).abs() < 0.005,
        "{s} {e}"
    );
}

/// The carrier at the sync tip, as a fraction of the peak envelope, on M (from the composite
/// volts the receiver gives back).
fn tip_envelope(field: &AnalogField, n: u32) -> f64 {
    let rf = RfSystem::M.params();
    let levels = field.format().levels;
    let v = raw(field, 0, n).mean(0.8, 3.5);
    if v < 0.0 {
        rf.blanking + (rf.sync - rf.blanking) * v / levels.sync_tip_v
    } else {
        rf.blanking + (rf.peak_white - rf.blanking) * v / levels.white_v
    }
}

/// The AGC follows a 10 dB drop in strength with its time constant, and holds the picture
/// level of a weak, noisy signal.
#[test]
fn agc() {
    let input = composite(ColorSystem::NtscM, &flat(0.5, 0.0), 8);
    let strong = modulate(&input[..2], &on(RfSystem::M, 60.0, true));
    let weak = modulate(&input[2..], &on(RfSystem::M, 50.0, true));
    let spec = tuned(RfSystem::M, 0.0, Detector::Synchronous);
    let mut r = Receiver::new(*strong[0].format(), &spec).unwrap();
    let out: Vec<AnalogField> = strong
        .iter()
        .chain(&weak)
        .map(|f| r.process(f, &seeder()).unwrap())
        .collect();
    assert!((tip_envelope(&out[1], 100) - 1.0).abs() < 0.01);
    // After the drop the tip comes back as 1 / (1 + (√10 − 1)·e^{−t/τ}).
    let line_us = 1.0e6 / LineStandard::Sd525.line_frequency().to_f64();
    let lines: Vec<(&AnalogField, u32)> = out[2..]
        .iter()
        .flat_map(|f| (0..f.line_count()).map(move |n| (f, n)))
        .collect();
    for tau_count in [0.5, 1.0, 2.0, 4.0] {
        let k = (tau_count * spec.agc_ms * 1.0e3 / line_us) as usize;
        let (f, n) = lines[k];
        let t = (k as f64 + 1.0) * line_us / (spec.agc_ms * 1.0e3);
        let want = 1.0 / (1.0 + (libm::sqrt(10.0) - 1.0) * libm::exp(-t));
        let got = tip_envelope(f, n);
        assert!((got - want).abs() < 0.02, "{tau_count} τ: {got} vs {want}");
    }
    // A weak signal: snow, but the same levels.
    for system in [RfSystem::M, RfSystem::L] {
        let colour = colour_of(system);
        let input = composite(colour, &flat(0.5, 0.0), 2);
        let level = |strength: f64| {
            let rf = modulate(&input, &on(system, strength, true));
            let (out, _) = receive(&rf, &tuned(system, 0.0, Detector::Synchronous));
            let lines = 40..200u32;
            let count = lines.len() as f64;
            lines
                .map(|n| Line::from_field(&out[1], 0, n).mean(10.0, 45.0))
                .sum::<f64>()
                / count
        };
        let (strong, weak) = (level(90.0), level(35.0));
        assert!((strong - 0.5).abs() < 0.01, "{system:?}: {strong}");
        assert!(
            (weak - strong).abs() < 0.02,
            "{system:?}: {weak} vs {strong}"
        );
    }
}

/// A receiver for `system` whose AGC runs out of gain below `sensitivity_dbuv`.
fn sensitive(system: RfSystem, sensitivity_dbuv: f64) -> ReceiverSpec {
    ReceiverSpec {
        sensitivity_dbuv,
        ..tuned(system, 0.0, Detector::Synchronous)
    }
}

/// Line `n`'s sync depth (the tip below the back porch, between the burst and the picture)
/// as a fraction of nominal: what the AGC sets, wherever the DC has gone.
fn sync_depth(field: &AnalogField, n: u32) -> f64 {
    let line = raw(field, 0, n);
    (line.mean(0.8, 3.5) - line.mean(7.9, 8.4)) / field.format().levels.sync_tip_v
}

/// A settled field's sync tip (as a fraction of nominal), picture level and burst amplitude
/// (in volts; no burst on SECAM), averaged over picture lines. Blanking is at 0 V.
fn video_levels(field: &AnalogField, system: RfSystem) -> (f64, f64, Option<f64>) {
    let lines = 40..200u32;
    let count = lines.len() as f64;
    let fsc = colour_of(system).fsc().unwrap().to_f64() / 1.0e6;
    let (mut depth, mut picture, mut burst) = (0.0, 0.0, 0.0);
    for n in lines {
        let line = raw(field, 0, n);
        depth += line.mean(0.8, 3.5) / field.format().levels.sync_tip_v;
        picture += line.mean(20.0, 45.0);
        burst += fit_tone(&line, 5.7, 7.3, fsc).amplitude;
    }
    let secam = colour_of(system) == ColorSystem::Secam;
    (
        depth / count,
        picture / count,
        (!secam).then_some(burst / count),
    )
}

/// #116's acceptance: with a sensitivity of 45 dBµV, a 35 dBµV signal comes out 10 dB down in
/// sync, picture and burst, with the SNR the noise figure predicts for 35 dBµV; one above the
/// sensitivity keeps its level. On negative and positive modulation.
#[test]
fn agc_runs_out_of_gain() {
    for system in [RfSystem::M, RfSystem::G, RfSystem::L] {
        let input = composite(colour_of(system), &flat(0.5, 0.0), 2);
        let spec = sensitive(system, 45.0);
        let received = |strength: f64| {
            let rf = modulate(&input, &on(system, strength, true));
            receive(&rf, &spec)
        };
        let (strong, _) = received(70.0);
        let (weak, receiver) = received(35.0);
        let (s, w) = (
            video_levels(&strong[1], system),
            video_levels(&weak[1], system),
        );
        assert!((s.0 - 1.0).abs() < 0.01, "{system:?}: strong sync {}", s.0);
        let down = |name: &str, weak: f64, strong: f64| {
            let got = db(weak / strong);
            println!("{system:?} {name}: {got:.2} dB");
            assert!((got + 10.0).abs() < 0.5, "{system:?} {name}: {got} dB");
        };
        down("sync", w.0, s.0);
        down("picture", w.1, s.1);
        if let (Some(weak), Some(strong)) = (w.2, s.2) {
            down("burst", weak, strong);
        }
        // The noise came down with the video: against the nominal picture it reads 10 dB
        // better; against the picture as it came out it is what the default receiver (with
        // gain to spare) gives at 35 dBµV, which is what the noise figure predicts. SECAM's
        // subcarrier, on even a grey picture, reads as noise here, so only the first holds.
        let bandwidth = system.params().video_hz / 1.0e6;
        let snr_of = |field: &AnalogField| {
            let lines: Vec<Line> = (40..200).map(|n| Line::from_field(field, 0, n)).collect();
            snr(&lines, 10.0, 45.0, bandwidth).unweighted_db
        };
        let measured = snr_of(&weak[1]) + db(w.0);
        let rf = modulate(&input, &on(system, 35.0, true));
        let (full, _) = receive(&rf, &tuned(system, 0.0, Detector::Synchronous));
        let reference = snr_of(&full[1]);
        println!("{system:?} SNR: {measured:.2} dB (default receiver {reference:.2})");
        assert!(
            (measured - reference).abs() < 0.5,
            "{system:?}: SNR {measured} vs {reference}"
        );
        if colour_of(system) != ColorSystem::Secam {
            let expected = receiver.expected_snr_db(35.0);
            assert!(
                (measured - expected).abs() < 2.0,
                "{system:?}: SNR {measured} vs {expected}"
            );
        }
        // The default has gain to spare at 35 dBµV.
        let depth = video_levels(&full[1], system).0;
        assert!((depth - 1.0).abs() < 0.02, "{system:?}: default {depth}");
    }
}

/// A 20 dB drop across the sensitivity (60 to 40 dBµV, sensitivity 50) follows the AGC's time
/// constant down to where the gain runs out, then stays 10 dB down.
#[test]
fn a_fade_across_the_sensitivity_follows_the_agc() {
    let input = composite(ColorSystem::NtscM, &flat(0.5, 0.0), 10);
    let strong = modulate(&input[..2], &on(RfSystem::M, 60.0, true));
    let weak = modulate(&input[2..], &on(RfSystem::M, 40.0, true));
    let spec = sensitive(RfSystem::M, 50.0);
    let mut r = Receiver::new(*strong[0].format(), &spec).unwrap();
    let out: Vec<AnalogField> = strong
        .iter()
        .chain(&weak)
        .map(|f| r.process(f, &seeder()).unwrap())
        .collect();
    assert!((sync_depth(&out[1], 100) - 1.0).abs() < 0.02);
    // In units of the sensitivity's sync tip, the AGC's level falls from √10 towards 1/√10;
    // the depth is the signal over the level, or over 1 once the level is below it.
    let line_us = 1.0e6 / LineStandard::Sd525.line_frequency().to_f64();
    let lines: Vec<(&AnalogField, u32)> = out[2..]
        .iter()
        .flat_map(|f| (0..f.line_count()).map(move |n| (f, n)))
        .collect();
    let floor = 1.0 / libm::sqrt(10.0);
    for tau_count in [0.5, 1.0, 2.0, 3.0, 5.0] {
        let k = (tau_count * spec.agc_ms * 1.0e3 / line_us) as usize;
        let (f, n) = lines[k];
        let t = (k as f64 + 1.0) * line_us / (spec.agc_ms * 1.0e3);
        let level = floor + (1.0 / floor - floor) * libm::exp(-t);
        let want = floor / level.max(1.0);
        let got = sync_depth(f, n);
        assert!((got - want).abs() < 0.02, "{tau_count} τ: {got} vs {want}");
    }
}

/// With the noise killer off, a signal below the sensitivity still loses its colour once the
/// burst falls under the killer's level (20%); a receiver with gain to spare keeps it, and
/// with no killer at all the weak burst still decodes.
#[test]
fn a_weak_burst_trips_the_level_killer() {
    for system in [RfSystem::M, RfSystem::G] {
        let input = composite(colour_of(system), &flat(0.5, 0.2), 4);
        let rf = modulate(&input, &on(system, 40.0, true));
        let decoded = |sensitivity: f64, spec: &DecoderSpec| {
            let (out, _) = receive(&rf, &sensitive(system, sensitivity));
            let mut d = Decoder::new(*out[0].format(), spec).unwrap();
            let mut fields: Vec<AnalogField> = out.into_iter().flat_map(|f| d.push(f)).collect();
            fields.extend(d.finish());
            fields
        };
        let picture = |f: &AnalogField| {
            let raster = Raster::new(*f.format()).unwrap();
            let fim = f.field_in_frame();
            (0..f.line_count())
                .filter(move |&n| raster.active(raster.frame_line(fim, n)).is_some())
                .collect::<Vec<u32>>()
        };
        let level_only = DecoderSpec {
            killer_noise_db: 0.0,
            ..DecoderSpec::default()
        };
        // 40 dBµV against 60: the burst at 10%.
        for f in &decoded(60.0, &level_only)[1..] {
            for n in picture(f) {
                assert!(!coloured(f, n), "{system:?}: colour on line {n}");
            }
        }
        let kept = decoded(-20.0, &level_only);
        assert!(
            picture(&kept[1]).iter().all(|&n| coloured(&kept[1], n)),
            "{system:?}: no colour with gain to spare"
        );
        let no_killer = DecoderSpec {
            killer_percent: 0.0,
            ..level_only
        };
        let weak = decoded(60.0, &no_killer);
        assert!(
            picture(&weak[1]).iter().all(|&n| coloured(&weak[1], n)),
            "{system:?}: no colour without a killer"
        );
    }
}

#[test]
fn refusals() {
    let err = |r: Result<(), mrvs_core::CoreError>| r.unwrap_err().to_string();
    let ypbpr = AnalogFormat::component(LineStandard::Sd625, SignalForm::YPbPr, 4);
    let e = err(Modulator::new(ypbpr, &ModulatorSpec::default()).map(drop));
    assert!(e.contains("encode it first"), "{e}");
    let ntsc = AnalogFormat::composite(ColorSystem::NtscM, 4);
    let e = err(Modulator::new(ntsc, &on(RfSystem::G, 60.0, true)).map(drop));
    assert!(e.contains("625-line"), "{e}");
    let pal = AnalogFormat::composite(ColorSystem::Pal, 4);
    let e = err(Modulator::new(pal, &on(RfSystem::M, 60.0, true)).map(drop));
    assert!(e.contains("525-line"), "{e}");
    let e = err(Receiver::new(pal, &ReceiverSpec::default()).map(drop));
    assert!(e.contains("takes RF"), "{e}");
    // Fields of another format.
    let m = Modulator::new(pal, &ModulatorSpec::default()).unwrap();
    let ntsc_field = AnalogField::new(ntsc, 0).unwrap();
    assert!(m.process(&ntsc_field, &seeder()).is_err());
    let mut r = Receiver::new(m.format(), &ReceiverSpec::default()).unwrap();
    assert!(r.process(&ntsc_field, &seeder()).is_err());
    // The usual systems.
    assert_eq!(m.system(), RfSystem::G);
    let secam = AnalogFormat::composite(ColorSystem::Secam, 4);
    let m = Modulator::new(secam, &ModulatorSpec::default()).unwrap();
    assert_eq!(m.system(), RfSystem::DK);
    assert_eq!(m.format().form, SignalForm::Rf);
}

#[test]
fn deterministic_checksum() {
    let input = composite(ColorSystem::NtscM, &Pattern::SmpteBars, 2);
    let rf = modulate(&input, &ModulatorSpec::default());
    let spec = ReceiverSpec {
        fine_tuning_hz: -150.0e3,
        ..ReceiverSpec::default()
    };
    let noisy = modulate(
        &input,
        &ModulatorSpec {
            strength_dbuv: 45.0,
            ..ModulatorSpec::default()
        },
    );
    let mut all = Vec::new();
    for f in rf.iter().chain(&noisy) {
        all.extend_from_slice(f.channel(0));
        all.extend_from_slice(f.channel(1));
    }
    for fields in [&rf, &noisy] {
        for f in receive(fields, &spec).0 {
            all.extend_from_slice(f.channel(0));
        }
    }
    let sum = mrvs_dsp::math::checksum(&all);
    println!("RF checksum: {sum:#018x}");
    assert_eq!(sum, 0xbc7c_9dd7_8fd4_61be);
}

/// Whether a decoded line has any colour.
fn coloured(field: &AnalogField, n: u32) -> bool {
    field
        .line(1, n)
        .iter()
        .chain(field.line(2, n))
        .any(|v| *v != 0.0)
}

/// #64's acceptance: a colour signal too weak for its burst to be read over the noise goes
/// cleanly B/W (the noise killer), where without the killer it shows chroma noise; a strong
/// one keeps its colour.
#[test]
fn weak_rf_goes_black_and_white() {
    for system in [RfSystem::M, RfSystem::G] {
        let input = composite(colour_of(system), &flat(0.5, 0.2), 4);
        let receiver = ReceiverSpec {
            system: Some(system),
            ..ReceiverSpec::default()
        };
        let decode_with = |strength: f64, spec: &DecoderSpec| {
            let rf = modulate(&input, &on(system, strength, true));
            let (out, _) = receive(&rf, &receiver);
            let mut d = Decoder::new(*out[0].format(), spec).unwrap();
            let mut fields: Vec<AnalogField> = out.into_iter().flat_map(|f| d.push(f)).collect();
            fields.extend(d.finish());
            fields
        };
        let picture = |f: &AnalogField| {
            let raster = Raster::new(*f.format()).unwrap();
            let fim = f.field_in_frame();
            (0..f.line_count())
                .filter(move |&n| raster.active(raster.frame_line(fim, n)).is_some())
                .collect::<Vec<u32>>()
        };
        let strong = decode_with(70.0, &DecoderSpec::default());
        assert!(
            picture(&strong[1]).iter().all(|&n| coloured(&strong[1], n)),
            "{system:?} 70"
        );
        // 22 dBµV: deep snow. After the first field, no colour at all.
        let weak = decode_with(22.0, &DecoderSpec::default());
        for f in &weak[1..] {
            for n in picture(f) {
                assert!(!coloured(f, n), "{system:?} 22 dBµV: colour on line {n}");
            }
        }
        // Without the killers, the same signal shows chroma noise.
        let off = DecoderSpec {
            killer_percent: 0.0,
            killer_noise_db: 0.0,
            ..DecoderSpec::default()
        };
        let noisy = decode_with(22.0, &off);
        let lines: Vec<u32> = picture(&noisy[1]);
        let w = 52.0;
        let rms = lines
            .iter()
            .map(|&n| {
                let pr = Line::from_field(&noisy[1], 2, n);
                let r = pr.range(0.2 * w, 0.8 * w);
                let len = r.len() as f64;
                libm::sqrt(r.map(|i| f64::from(pr.samples[i]).powi(2)).sum::<f64>() / len)
            })
            .sum::<f64>()
            / lines.len() as f64;
        assert!(
            rms > 0.05,
            "{system:?}: chroma noise without the killer {rms}"
        );
    }
}

/// As the signal fades through the noise killer's threshold, colour switches off once and
/// stays off: the hysteresis keeps it from flickering (without it, it does).
#[test]
fn fading_signal_kills_colour_once() {
    let system = RfSystem::M;
    let count = 16;
    let input = composite(colour_of(system), &flat(0.5, 0.2), count);
    // 45 dBµV down to 15 dBµV, 2 dB a field.
    let rf: Vec<AnalogField> = input
        .iter()
        .enumerate()
        .map(|(k, f)| {
            modulate(
                std::slice::from_ref(f),
                &on(system, 45.0 - 2.0 * k as f64, true),
            )
            .remove(0)
        })
        .collect();
    let receiver = ReceiverSpec {
        system: Some(system),
        ..ReceiverSpec::default()
    };
    let (out, _) = receive(&rf, &receiver);
    let switches = |hysteresis: f64| {
        let spec = DecoderSpec {
            killer_hysteresis_percent: hysteresis,
            ..DecoderSpec::default()
        };
        let mut d = Decoder::new(*out[0].format(), &spec).unwrap();
        let mut decoded: Vec<AnalogField> = out.iter().flat_map(|f| d.push(f.clone())).collect();
        decoded.extend(d.finish());
        let raster = Raster::new(*decoded[0].format()).unwrap();
        // Every field's picture lines, less two at each end: the half lines, and those the
        // vertical sync leaves empty when it moves by a line in deep noise.
        let mut states = Vec::new();
        for f in &decoded {
            let fim = f.field_in_frame();
            let lines: Vec<u32> = (0..f.line_count())
                .filter(|&n| raster.active(raster.frame_line(fim, n)).is_some())
                .collect();
            states.extend(lines[2..lines.len() - 2].iter().map(|&n| coloured(f, n)));
        }
        assert!(
            states[0] && !states[states.len() - 1],
            "colour at the start, none at the end"
        );
        states.windows(2).filter(|w| w[0] != w[1]).count()
    };
    let with = switches(25.0);
    assert_eq!(with, 1, "the colour switched {with} times");
    // Without it, the noisy detector crosses the threshold back and forth.
    let without = switches(0.0);
    assert!(without > 3, "no hysteresis: {without} switches");
}
