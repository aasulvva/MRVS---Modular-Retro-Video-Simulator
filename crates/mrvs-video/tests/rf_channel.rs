//! The RF channel and modulator quality (#16 part 2): ghosts, co-channel and adjacent-channel
//! interference, impulse noise, the modulator's video stage and sound modulation, the tuner's
//! overload, refusals and a checksum.

use std::f64::consts::TAU;

use mrvs_core::graph::NodeId;
use mrvs_core::module::Seeder;
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm};
use mrvs_core::standards::{ColorSystem, LineStandard};
use mrvs_dsp::cfir::{ComplexFir, ComplexFirScratch};
use mrvs_dsp::pulse::cosine_edge;
use mrvs_dsp::response::Complex;
use mrvs_measure::Line;
use mrvs_measure::measure::{chroma_luma_composite, fit_tone, least_squares};
use mrvs_video::composite::{Encoder, EncoderSpec};
use mrvs_video::generate::{analog_geometry, render_field};
use mrvs_video::pattern::Pattern;
use mrvs_video::raster::Raster;
use mrvs_video::rf::{
    Channel, ChannelSpec, Detector, Echo, ImpulseSource, Impulses, Interference, InterfererKind,
    Modulator, ModulatorSpec, Receiver, ReceiverSpec, RfSystem, dbuv_to_volts,
};

fn seeder() -> Seeder {
    Seeder::new(7, NodeId(1))
}

/// `pattern` encoded as composite fields `0..count`.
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

fn receive(fields: &[AnalogField], spec: &ReceiverSpec) -> Vec<AnalogField> {
    let mut r = Receiver::new(*fields[0].format(), spec).unwrap();
    fields
        .iter()
        .map(|f| r.process(f, &seeder()).unwrap())
        .collect()
}

fn on(system: RfSystem, strength_dbuv: f64, sound: bool) -> ModulatorSpec {
    ModulatorSpec {
        system: Some(system),
        strength_dbuv,
        sound_carrier: sound,
        ..ModulatorSpec::default()
    }
}

/// A receiver for `system`, its overload out of the way unless a test wants it.
fn tuned(system: RfSystem) -> ReceiverSpec {
    ReceiverSpec {
        system: Some(system),
        overload_dbuv: 160.0,
        ..ReceiverSpec::default()
    }
}

fn through(
    fields: &[AnalogField],
    spec: &ChannelSpec,
    interferer: Option<&[AnalogField]>,
) -> Vec<AnalogField> {
    let c = Channel::new(*fields[0].format(), spec).unwrap();
    fields
        .iter()
        .enumerate()
        .map(|(k, f)| c.process(f, interferer.map(|i| &i[k]), &seeder()).unwrap())
        .collect()
}

fn flat(y: f64) -> Pattern {
    Pattern::Flat {
        y,
        pb: 0.0,
        pr: 0.0,
    }
}

fn db(x: f64) -> f64 {
    20.0 * libm::log10(x)
}

/// Line `n` of channel `ch` in volts, on a time axis from 0H.
fn raw(field: &AnalogField, ch: usize, n: u32) -> Line {
    let fs = field.format().sample_rate.hz().to_f64() / 1.0e6;
    Line::new(field.line(ch, n).to_vec(), fs, 0.0)
}

/// The carrier amplitude (fraction of the peak envelope) for composite `volts`, on `system`.
fn envelope(system: RfSystem, field: &AnalogField, volts: f64) -> f64 {
    let rf = system.params();
    let levels = field.format().levels;
    if volts < 0.0 {
        rf.blanking + (rf.sync - rf.blanking) * volts / levels.sync_tip_v
    } else {
        rf.blanking + (rf.peak_white - rf.blanking) * volts / levels.white_v
    }
}

/// The composite volts for a carrier amplitude above blanking's, on `system`.
fn volts(system: RfSystem, field: &AnalogField, a: f64) -> f64 {
    let rf = system.params();
    (a - rf.blanking) / (rf.peak_white - rf.blanking) * field.format().levels.white_v
}

/// The channel adds each echo exactly: z + a·e^{jφ}·z(t − d), wrapped within the field.
#[test]
fn echoes_are_exact() {
    let input = modulate(
        &composite(ColorSystem::NtscM, &Pattern::SmpteBars, 1),
        &on(RfSystem::M, 70.0, true),
    );
    let echoes = vec![
        Echo {
            delay_us: 5.0,
            level_db: -10.0,
            phase_deg: 0.0,
        },
        Echo {
            delay_us: -2.0,
            level_db: -16.0,
            phase_deg: 90.0,
        },
    ];
    let spec = ChannelSpec {
        echoes: echoes.clone(),
        ..ChannelSpec::default()
    };
    assert!(
        Channel::new(*input[0].format(), &ChannelSpec::default())
            .unwrap()
            .is_neutral()
    );
    let out = &through(&input, &spec, None)[0];
    let fs = input[0].format().sample_rate.hz().to_f64();
    let (zi, zq) = (input[0].channel(0), input[0].channel(1));
    let n = zi.len() as isize;
    let peak = dbuv_to_volts(70.0) as f32;
    for k in (0..zi.len()).step_by(997) {
        let (mut x, mut y) = (zi[k], zq[k]);
        for e in &echoes {
            let shift = libm::round(e.delay_us * 1.0e-6 * fs) as isize;
            let from = (k as isize - shift).rem_euclid(n) as usize;
            let a = libm::pow(10.0, e.level_db / 20.0);
            let (s, c) = libm::sincos(e.phase_deg.to_radians());
            let (cr, ci) = ((a * c) as f32, (a * s) as f32);
            x += cr * zi[from] - ci * zq[from];
            y += cr * zq[from] + ci * zi[from];
        }
        assert!((out.channel(0)[k] - x).abs() < 1e-6 * peak, "{k}");
        assert!((out.channel(1)[k] - y).abs() < 1e-6 * peak, "{k}");
    }
}

/// A ghost of the bar's leading edge appears `delay` after it, at its level relative to the
/// edge (inverted at 180°), and a pre-ghost before it.
#[test]
fn ghosts() {
    let input = composite(ColorSystem::NtscM, &Pattern::PulseBar, 2);
    let rf = modulate(&input, &on(RfSystem::M, 90.0, false));
    let g = analog_geometry(&Raster::new(*input[0].format()).unwrap());
    let bar_start = Pattern::pulse_bar_layout(&g).bar.0;
    let level =
        |out: &AnalogField, from: f64, to: f64| Line::from_field(out, 0, 100).mean(from, to);
    let step =
        |out: &AnalogField, t: f64| level(out, t + 0.4, t + 1.4) - level(out, t - 1.4, t - 0.4);
    for (delay, level_db, phase, sign) in [
        (5.0, -10.0, 0.0, 1.0),
        (5.0, -10.0, 180.0, -1.0),
        (12.0, -16.0, 0.0, 1.0),
        (-2.0, -14.0, 0.0, 1.0),
    ] {
        let spec = ChannelSpec {
            echoes: vec![Echo {
                delay_us: delay,
                level_db,
                phase_deg: phase,
            }],
            ..ChannelSpec::default()
        };
        let out = &receive(&through(&rf, &spec, None), &tuned(RfSystem::M))[1];
        // The ghost's step against the bar's own in the same line (the AGC scales both).
        let ratio = step(out, bar_start + delay) / step(out, bar_start);
        let want = sign * libm::pow(10.0, level_db / 20.0);
        println!("ghost at {delay} µs, {level_db} dB, {phase}°: {ratio:.4} (want {want:.4})");
        assert!(
            (ratio - want).abs() < 0.05 * want.abs(),
            "{delay} {phase}: {ratio}"
        );
    }
}

/// The per-line means of a flat field over the active lines, from line `first`.
fn line_means(field: &AnalogField, lines: std::ops::Range<u32>) -> Vec<(u32, f64)> {
    lines
        .map(|n| (n, raw(field, 0, n).mean(15.0, 55.0)))
        .collect()
}

/// The amplitude of a tone at `cycles_per_line` in per-line values (absolute lines).
fn line_tone(field: &AnalogField, values: &[(u32, f64)], cycles_per_line: f64) -> f64 {
    let rows = values.iter().map(|(n, v)| {
        let (s, c) = libm::sincos(TAU * cycles_per_line * field.absolute_line(*n) as f64);
        ([1.0, c, s], *v)
    });
    let [_, c, s] = least_squares::<3>(rows);
    libm::hypot(c, s)
}

/// A co-channel station `offset` away makes venetian blinds: the line means swing at the
/// offset, by the interferer's carrier against the wanted one's.
#[test]
fn co_channel_venetian_blinds() {
    let wanted_in = composite(ColorSystem::NtscM, &flat(0.5), 2);
    let other_in = composite(ColorSystem::NtscM, &flat(0.3), 2);
    let wanted = modulate(&wanted_in, &on(RfSystem::M, 80.0, true));
    let fh = LineStandard::Sd525.line_frequency().to_f64();
    let other_volts = raw(&other_in[1], 0, 100).mean(15.0, 55.0);
    let e_other = envelope(RfSystem::M, &other_in[1], other_volts);
    let mut amplitudes = Vec::new();
    for (other_dbuv, offset_hz) in [(50.0, 1000.0), (30.0, 1000.0), (50.0, 2500.0)] {
        let other = modulate(&other_in, &on(RfSystem::M, other_dbuv, true));
        let spec = ChannelSpec {
            interference: Some(Interference {
                kind: InterfererKind::CoChannel,
                offset_hz,
                timing_lines: 0.0,
            }),
            ..ChannelSpec::default()
        };
        let out = &receive(&through(&wanted, &spec, Some(&other)), &tuned(RfSystem::M))[1];
        let means = line_means(out, 30..250);
        let got = line_tone(out, &means, offset_hz / fh);
        // r·e: the interferer's carrier, in the wanted one's units, through the level map.
        let r = libm::pow(10.0, (other_dbuv - 80.0) / 20.0);
        let rf = RfSystem::M.params();
        let want = r * e_other * out.format().levels.white_v / (rf.blanking - rf.peak_white);
        println!("co-channel {other_dbuv} dBµV at {offset_hz} Hz: {got:.5} V (want {want:.5})");
        assert!((db(got) - db(want)).abs() < 1.0, "{got} vs {want}");
        // Nothing at another rate.
        let elsewhere = line_tone(out, &means, offset_hz * 1.7 / fh);
        assert!(elsewhere < 0.1 * got, "{elsewhere} vs {got}");
        amplitudes.push(got);
    }
    let drop = db(amplitudes[0] / amplitudes[1]);
    assert!((drop - 20.0).abs() < 0.5, "{drop} dB");
}

/// The neighbours: the lower one's sound carrier beats at channel − sound (1.5 MHz on M), the
/// upper one's vision carrier at a channel; the IF's selectivity sets how much.
#[test]
fn adjacent_channels() {
    let fs = |f: &AnalogField| f.format().sample_rate.hz().to_f64();
    let wanted_in = composite(ColorSystem::NtscM, &flat(0.5), 2);
    let wanted = modulate(&wanted_in, &on(RfSystem::M, 70.0, true));
    let other_in = composite(ColorSystem::NtscM, &flat(0.5), 2);
    let other = modulate(&other_in, &on(RfSystem::M, 80.0, true));
    let rf = RfSystem::M.params();
    let slope = wanted_in[1].format().levels.white_v / (rf.blanking - rf.peak_white);
    let tone = |out: &AnalogField, mhz: f64| {
        let fs_mhz = fs(out) / 1.0e6;
        let line = Line::new(out.line(0, 100).to_vec(), fs_mhz, 0.0);
        fit_tone(&line, 15.0, 55.0, mhz).amplitude
    };
    let mut lower = Vec::new();
    for selectivity_db in [50.0, 60.0] {
        let spec = ReceiverSpec {
            selectivity_db,
            ..tuned(RfSystem::M)
        };
        let r = Receiver::new(*wanted[0].format(), &spec).unwrap();
        // The lower neighbour's sound carrier, at −1.5 MHz: its level through the IF, against
        // the wanted carrier's at the sync tip (where the AGC holds it).
        let channel = ChannelSpec {
            interference: Some(Interference {
                kind: InterfererKind::LowerAdjacent,
                offset_hz: 0.0,
                timing_lines: 0.0,
            }),
            ..ChannelSpec::default()
        };
        let out = &receive(&through(&wanted, &channel, Some(&other)), &spec)[1];
        let at = rf.sound_hz - rf.channel_hz;
        let sound = libm::pow(10.0, (10.0 - rf.sound_ratio_db) / 20.0);
        let want = sound * r.if_response(at) / r.if_response(0.0) * slope;
        let got = tone(out, -at / 1.0e6);
        println!("lower adjacent sound at {selectivity_db} dB: {got:.5} V (want {want:.5})");
        assert!((db(got) - db(want)).abs() < 1.0, "{got} vs {want}");
        lower.push(got);
        // The upper neighbour's vision carrier, a channel up.
        let channel = ChannelSpec {
            interference: Some(Interference {
                kind: InterfererKind::UpperAdjacent,
                offset_hz: 0.0,
                timing_lines: 0.0,
            }),
            ..ChannelSpec::default()
        };
        let out = &receive(&through(&wanted, &channel, Some(&other)), &spec)[1];
        let e = envelope(
            RfSystem::M,
            &other_in[1],
            raw(&other_in[1], 0, 100).mean(15.0, 55.0),
        );
        let want = libm::pow(10.0, 10.0 / 20.0) * e * r.if_response(rf.channel_hz)
            / r.if_response(0.0)
            * slope;
        let got = tone(out, rf.channel_hz / 1.0e6);
        println!("upper adjacent vision at {selectivity_db} dB: {got:.5} V (want {want:.5})");
        assert!((db(got) - db(want)).abs() < 1.0, "{got} vs {want}");
    }
    let drop = db(lower[0] / lower[1]);
    assert!((drop - 10.0).abs() < 0.5, "{drop} dB");
}

/// Impulses: as many as the rate says (within Poisson's spread), at their level, and an
/// appliance's only near the mains peaks.
#[test]
fn impulse_noise() {
    let format = AnalogFormat {
        form: SignalForm::Rf,
        ..AnalogFormat::composite(ColorSystem::NtscM, 4)
    };
    let silent: Vec<AnalogField> = (0..20)
        .map(|i| AnalogField::new(format, i).unwrap())
        .collect();
    let fs = format.sample_rate.hz().to_f64();
    let rate = 2000.0;
    for source in [ImpulseSource::Ignition, ImpulseSource::Appliance] {
        let spec = ChannelSpec {
            impulses: Some(Impulses {
                rate_hz: rate,
                peak_dbuv: 60.0,
                width_us: 0.3,
                source,
            }),
            ..ChannelSpec::default()
        };
        let out = through(&silent, &spec, None);
        // Each impulse is a run of non-zero samples; its peak is the run's largest |z|.
        let (mut count, mut seconds, mut power) = (0usize, 0.0, 0.0);
        for f in &out {
            let spl = f.samples_per_line() as usize;
            seconds += f.channel(0).len() as f64 / fs;
            let mut run: Option<(usize, f64)> = None;
            let (i, q) = (f.channel(0), f.channel(1));
            for k in 0..=i.len() {
                let v = if k < i.len() {
                    f64::from(i[k].hypot(q[k]))
                } else {
                    0.0
                };
                match (&mut run, v > 0.0) {
                    (Some((_, peak)), true) => *peak = peak.max(v),
                    (None, true) => run = Some((k, v)),
                    (Some((start, peak)), false) => {
                        count += 1;
                        power += *peak * *peak;
                        if source == ImpulseSource::Appliance {
                            let abs = f.absolute_line((*start / spl) as u32) as f64 * spl as f64
                                + (*start % spl) as f64;
                            let phase = (abs / fs * 120.0).rem_euclid(1.0);
                            let off = phase.min(1.0 - phase) / 120.0;
                            assert!(off < 1.05e-3, "an impulse {off} s from a mains peak");
                        }
                        run = None;
                    }
                    (None, false) => {}
                }
            }
        }
        let want = rate * seconds;
        let rms = libm::sqrt(power / count as f64);
        println!("{source:?}: {count} impulses (want {want:.0}), r.m.s. peak {rms:.3e} V");
        assert!(
            (count as f64 - want).abs() < 3.0 * libm::sqrt(want),
            "{count} vs {want}"
        );
        assert!((rms / dbuv_to_volts(60.0) - 1.0).abs() < 0.1, "{rms}");
    }
    let off = ChannelSpec {
        impulses: Some(Impulses {
            rate_hz: 0.0,
            peak_dbuv: 60.0,
            width_us: 0.3,
            source: ImpulseSource::Ignition,
        }),
        ..ChannelSpec::default()
    };
    assert!(Channel::new(format, &off).unwrap().is_neutral());
}

/// The modulator's video stage: chroma delay and level as set (measured on the received
/// modulated pulse against a neutral modulator), and over-modulated whites at zero carrier.
#[test]
fn modulator_quality() {
    let input = composite(ColorSystem::NtscM, &Pattern::PulseBar, 2);
    let g = analog_geometry(&Raster::new(*input[0].format()).unwrap());
    let measure = |spec: &ModulatorSpec| {
        let out = &receive(&modulate(&input, spec), &tuned(RfSystem::M))[1];
        chroma_luma_composite(&g, out, 100)
    };
    let neutral = measure(&on(RfSystem::M, 90.0, false));
    let poor = measure(&ModulatorSpec {
        chroma_delay_ns: 150.0,
        chroma_level_db: -3.0,
        ..on(RfSystem::M, 90.0, false)
    });
    let delay = poor.delay_ns - neutral.delay_ns;
    let level = db(poor.gain / neutral.gain);
    println!("chroma delay {delay:.1} ns, level {level:.2} dB");
    assert!((delay - 150.0).abs() < 15.0, "{delay}");
    assert!((level + 3.0).abs() < 0.2, "{level}");

    // White at +3 dB runs out of carrier: it comes back at zero carrier's level whatever the
    // AGC does.
    let white = composite(ColorSystem::NtscM, &flat(1.0), 2);
    let level = |gain_db: f64| {
        let spec = ModulatorSpec {
            video_gain_db: gain_db,
            ..on(RfSystem::M, 90.0, false)
        };
        let out = &receive(&modulate(&white, &spec), &tuned(RfSystem::M))[1];
        raw(out, 0, 100).mean(15.0, 55.0)
    };
    let (normal, over) = (level(0.0), level(3.0));
    let white_v = white[0].format().levels.white_v;
    let zero = volts(RfSystem::M, &white[1], 0.0);
    println!("white: {normal:.4} V normally, {over:.4} V over-modulated (zero carrier {zero:.4})");
    assert!((normal - white_v).abs() < 0.01 * white_v, "{normal}");
    assert!((over / zero - 1.0).abs() < 0.02, "{over} vs {zero}");
}

/// The sound carrier alone: the part of `field` within ±0.15 MHz of `centre_hz`, moved to 0 Hz.
fn sound_carrier(field: &AnalogField, centre_hz: f64) -> (Vec<f64>, Vec<f64>) {
    let fs = field.format().sample_rate.hz().to_f64();
    let band = ComplexFir::from_response(fs, 1001, 60.0, |f| {
        let x = (f - centre_hz).abs();
        Complex::new(cosine_edge((0.2e6 - x) / 0.1e6), 0.0)
    });
    let (i, q) = (field.channel(0), field.channel(1));
    let (mut bi, mut bq) = (vec![0.0f32; i.len()], vec![0.0f32; i.len()]);
    band.apply(
        (i, q),
        (&mut bi, &mut bq),
        &mut ComplexFirScratch::default(),
    );
    let spl = field.samples_per_line() as usize;
    // Down to 0 Hz (the carrier's phase restarts every line on a whole number of cycles).
    let mut re = Vec::with_capacity(i.len());
    let mut im = Vec::with_capacity(i.len());
    for (k, (x, y)) in bi.iter().zip(&bq).enumerate() {
        let (s, c) = libm::sincos(-TAU * centre_hz / fs * (k % spl) as f64);
        let (x, y) = (f64::from(*x), f64::from(*y));
        re.push(x * c - y * s);
        im.push(x * s + y * c);
    }
    (re, im)
}

/// The instantaneous frequency of a baseband carrier, in Hz.
fn frequency(re: &[f64], im: &[f64], fs: f64) -> Vec<f64> {
    (1..re.len())
        .map(|k| {
            let (a, b) = (
                re[k] * re[k - 1] + im[k] * im[k - 1],
                im[k] * re[k - 1] - re[k] * im[k - 1],
            );
            libm::atan2(b, a) * fs / TAU
        })
        .collect()
}

/// The sound carrier's modulation: noise at its r.m.s. deviation (FM) or depth (AM on L), and
/// buzz following each line's mean.
#[test]
fn sound_modulation() {
    let input = composite(ColorSystem::NtscM, &flat(0.5), 4);
    let fs = input[0].format().sample_rate.hz().to_f64();
    let spl = input[0].samples_per_line() as usize;
    let rf = RfSystem::M.params();
    let margin = 200;
    // Noise: the r.m.s. deviation over four fields (per-line restart joins skipped).
    let noisy = modulate(
        &input,
        &ModulatorSpec {
            sound_noise: 0.3,
            ..on(RfSystem::M, 70.0, true)
        },
    );
    let (mut sum, mut count) = (0.0, 0usize);
    for f in &noisy {
        let (re, im) = sound_carrier(f, rf.sound_hz);
        let freq = frequency(&re, &im, fs);
        for line in 20..f.line_count() as usize - 2 {
            for v in &freq[line * spl + margin..(line + 1) * spl - margin] {
                sum += v * v;
                count += 1;
            }
        }
    }
    let rms = libm::sqrt(sum / count as f64);
    let want = 0.3 * rf.sound_deviation_hz / 3.0;
    println!("sound noise: {rms:.0} Hz r.m.s. (want {want:.0})");
    assert!((rms / want - 1.0).abs() < 0.1, "{rms} vs {want}");

    // Buzz: a line's mean level deviates the carrier.
    let buzzy = modulate(
        &input,
        &ModulatorSpec {
            sound_buzz: 0.5,
            ..on(RfSystem::M, 70.0, true)
        },
    );
    let f = &buzzy[1];
    let (re, im) = sound_carrier(f, rf.sound_hz);
    let freq = frequency(&re, &im, fs);
    let line = 100;
    let got = freq[line * spl + margin..(line + 1) * spl - margin]
        .iter()
        .sum::<f64>()
        / (spl - 2 * margin) as f64;
    let mean = input[1]
        .line(0, line as u32)
        .iter()
        .map(|v| f64::from(*v))
        .sum::<f64>()
        / spl as f64;
    let want = 0.5 * rf.sound_deviation_hz * mean / input[1].format().levels.white_v;
    println!("buzz on line {line}: {got:.0} Hz (want {want:.0})");
    assert!((got / want - 1.0).abs() < 0.05, "{got} vs {want}");

    // AM on L: the envelope's r.m.s. depth.
    let secam = composite(ColorSystem::Secam, &flat(0.5), 2);
    let l = RfSystem::L.params();
    let am = modulate(
        &secam,
        &ModulatorSpec {
            sound_noise: 0.3,
            ..on(RfSystem::L, 70.0, true)
        },
    );
    let f = &am[1];
    let spl = f.samples_per_line() as usize;
    let (re, im) = sound_carrier(f, l.sound_hz);
    let magnitude: Vec<f64> = re
        .iter()
        .zip(&im)
        .map(|(a, b)| libm::hypot(*a, *b))
        .collect();
    let samples: Vec<f64> = (20..f.line_count() as usize - 2)
        .flat_map(|n| magnitude[n * spl + margin..(n + 1) * spl - margin].to_vec())
        .collect();
    let mean = samples.iter().sum::<f64>() / samples.len() as f64;
    let var = samples.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / samples.len() as f64;
    let depth = libm::sqrt(var) / mean;
    println!("AM depth {depth:.4} r.m.s. (want 0.1)");
    assert!((depth / 0.1 - 1.0).abs() < 0.15, "{depth}");
}

/// Near the overload point the sync tips compress, the AGC turns the gain up, and the grey
/// levels follow the Rapp limiter; 20 dB below, nothing changes.
#[test]
fn overload() {
    let spec = ReceiverSpec {
        system: Some(RfSystem::M),
        ..ReceiverSpec::default()
    };
    for y in [0.2, 0.7] {
        let input = composite(ColorSystem::NtscM, &flat(y), 2);
        let v_in = raw(&input[1], 0, 100).mean(15.0, 55.0);
        let e = envelope(RfSystem::M, &input[1], v_in);
        for strength in [spec.overload_dbuv, spec.overload_dbuv - 20.0] {
            let rf = modulate(&input, &on(RfSystem::M, strength, false));
            let r = Receiver::new(*rf[0].format(), &spec).unwrap();
            let p = dbuv_to_volts(strength);
            let want = volts(RfSystem::M, &input[1], r.front_end(p * e) / r.front_end(p));
            let out = &receive(&rf, &spec)[1];
            let got = raw(out, 0, 100).mean(15.0, 55.0);
            println!("{y} at {strength} dBµV: {got:.4} V (want {want:.4}, uncompressed {v_in:.4})");
            assert!(
                (got - want).abs() < 0.01 * input[1].format().levels.white_v,
                "{got} vs {want}"
            );
            if strength < spec.overload_dbuv {
                assert!(
                    (got - v_in).abs() < 0.005 * input[1].format().levels.white_v,
                    "{got}"
                );
            } else {
                assert!(
                    (got - v_in).abs() > 0.02 * input[1].format().levels.white_v,
                    "{got}"
                );
            }
        }
    }
}

#[test]
fn refusals() {
    let err = |r: Result<(), mrvs_core::CoreError>| r.unwrap_err().to_string();
    let rf = |c: ColorSystem| AnalogFormat {
        form: SignalForm::Rf,
        ..AnalogFormat::composite(c, 4)
    };
    let ntsc = rf(ColorSystem::NtscM);
    let e = err(Channel::new(
        AnalogFormat::composite(ColorSystem::NtscM, 4),
        &ChannelSpec::default(),
    )
    .map(drop));
    assert!(e.contains("takes RF"), "{e}");
    let five = ChannelSpec {
        echoes: vec![
            Echo {
                delay_us: 1.0,
                level_db: -20.0,
                phase_deg: 0.0,
            };
            5
        ],
        ..ChannelSpec::default()
    };
    let e = err(Channel::new(ntsc, &five).map(drop));
    assert!(e.contains("at most 4"), "{e}");
    let spec = ChannelSpec {
        interference: Some(Interference {
            kind: InterfererKind::CoChannel,
            offset_hz: 1000.0,
            timing_lines: 0.0,
        }),
        ..ChannelSpec::default()
    };
    let c = Channel::new(ntsc, &spec).unwrap();
    assert!(c.has_interferer());
    let wanted = AnalogField::new(ntsc, 0).unwrap();
    for other in [
        rf(ColorSystem::Pal),
        AnalogFormat::composite(ColorSystem::NtscM, 4),
    ] {
        let field = AnalogField::new(other, 0).unwrap();
        let e = c
            .process(&wanted, Some(&field), &seeder())
            .unwrap_err()
            .to_string();
        assert!(e.contains("interferer must be RF"), "{e}");
    }
    // Without the interferer's field there is none.
    assert_eq!(c.process(&wanted, None, &seeder()).unwrap(), wanted);
}

#[test]
fn deterministic_checksum() {
    let input = composite(ColorSystem::NtscM, &Pattern::SmpteBars, 2);
    let other_in = composite(ColorSystem::NtscM, &Pattern::PulseBar, 2);
    let tx = ModulatorSpec {
        strength_dbuv: 85.0,
        video_gain_db: 1.0,
        chroma_delay_ns: 100.0,
        chroma_level_db: -1.0,
        sound_noise: 0.3,
        sound_buzz: 0.2,
        ..ModulatorSpec::default()
    };
    let rf = modulate(&input, &tx);
    let other = modulate(&other_in, &on(RfSystem::M, 60.0, true));
    let spec = ChannelSpec {
        echoes: vec![
            Echo {
                delay_us: 3.0,
                level_db: -12.0,
                phase_deg: 45.0,
            },
            Echo {
                delay_us: -1.0,
                level_db: -20.0,
                phase_deg: 180.0,
            },
        ],
        interference: Some(Interference {
            kind: InterfererKind::CoChannel,
            offset_hz: 1300.0,
            timing_lines: 100.4,
        }),
        impulses: Some(Impulses {
            rate_hz: 500.0,
            peak_dbuv: 75.0,
            width_us: 0.3,
            source: ImpulseSource::Appliance,
        }),
        level_change_db: -3.0,
        ..ChannelSpec::default()
    };
    let channel = through(&rf, &spec, Some(&other));
    let received = receive(
        &channel,
        &ReceiverSpec {
            detector: Detector::Envelope,
            ..ReceiverSpec::default()
        },
    );
    let mut all = Vec::new();
    for f in &channel {
        all.extend_from_slice(f.channel(0));
        all.extend_from_slice(f.channel(1));
    }
    for f in &received {
        all.extend_from_slice(f.channel(0));
    }
    let sum = mrvs_dsp::math::checksum(&all);
    println!("RF channel checksum: {sum:#018x}");
    assert_eq!(sum, 0x0a71_7552_bc27_af44);
}
