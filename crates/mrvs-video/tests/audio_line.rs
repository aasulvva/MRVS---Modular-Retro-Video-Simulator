//! `signal.audio_line` (#98): the measured response, noise and hum match the settings within
//! 0.5 dB, and neutral settings copy the blocks.

use core::f64::consts::{SQRT_2, TAU};

use mrvs_core::Rational;
use mrvs_core::graph::NodeId;
use mrvs_core::module::{CancelToken, Context, Module, Seeder};
use mrvs_core::signal::audio::dbu_to_volts;
use mrvs_core::signal::{AnalogAudioFormat, AudioBlock, AudioClock, ChannelLayout, SignalFormat};
use mrvs_measure::audio::{
    Detector, Weighting, crosstalk_db, dbfs_to_dbu, level_dbfs, thd_n, tone_amplitude,
};
use mrvs_video::modules::audio_line::{AudioLine, CONSUMER_DBU, Channels, PRO_DBU, Settings};

fn ctx() -> Context {
    Context {
        id: NodeId(7),
        node: 0,
        label: "Line".into(),
        cancel: CancelToken::new(),
        seeder: Seeder::new(11, NodeId(7)),
    }
}

fn clock(fs: u32, layout: ChannelLayout, rate: Rational) -> AudioClock {
    AudioClock::new(fs, layout, rate)
}

fn stereo48() -> AudioClock {
    clock(48_000, ChannelLayout::Stereo, Rational::integer(25))
}

/// A sum of sines `(Hz, dBu)`, `seconds` long.
fn tones(fs: u32, seconds: f64, list: &[(f64, f64)]) -> Vec<f32> {
    let n = (seconds * f64::from(fs)) as usize;
    (0..n)
        .map(|i| {
            let t = i as f64 / f64::from(fs);
            list.iter()
                .map(|&(f, dbu)| SQRT_2 * dbu_to_volts(dbu) * libm::sin(TAU * f * t))
                .sum::<f64>() as f32
        })
        .collect()
}

/// `input` (a buffer per channel) through a line with `settings`, cut into blocks from block
/// `from` on (a ranged run); returns the output's layout and the output from block `from`'s
/// first sample.
fn run_from(
    settings: Settings,
    clock: AudioClock,
    input: &[Vec<f32>],
    from: u64,
) -> (ChannelLayout, Vec<Vec<f32>>) {
    let mut line = AudioLine::new(settings);
    let format = AnalogAudioFormat::new(clock);
    let [SignalFormat::AnalogAudio(out)] = line
        .configure(&[SignalFormat::AnalogAudio(format)])
        .unwrap()[..]
    else {
        panic!("one analog audio output")
    };
    let mut output = vec![Vec::new(); out.clock.channels()];
    let ctx = ctx();
    let mut k = from;
    while clock.first_sample(k + 1) as usize <= input[0].len() {
        let (first, len) = (clock.first_sample(k) as usize, clock.block_len(k));
        let channels = input
            .iter()
            .map(|c| c[first..first + len].to_vec())
            .collect();
        let block = AudioBlock::from_channels(format, k, channels).unwrap();
        let o = line.run(&block, &ctx).unwrap();
        assert_eq!(o.first_sample(), block.first_sample());
        for (acc, c) in output.iter_mut().zip(o.channels()) {
            acc.extend_from_slice(c);
        }
        k += 1;
    }
    (out.clock.layout, output)
}

fn run(settings: Settings, clock: AudioClock, input: &[Vec<f32>]) -> Vec<Vec<f32>> {
    run_from(settings, clock, input, 0).1
}

/// The last second of `x`, at 48 kHz (the filters settled).
fn last_second(x: &[f32], fs: usize) -> &[f32] {
    &x[x.len() - fs..]
}

fn db(ratio: f64) -> f64 {
    20.0 * libm::log10(ratio)
}

/// A level read by the meters, in dBu r.m.s.
fn dbu(x: &[f32], fs: f64) -> f64 {
    dbfs_to_dbu(level_dbfs(x, fs, Weighting::Unweighted, Detector::Rms))
}

#[test]
fn neutral_settings_copy_the_blocks() {
    let x = tones(
        48_000,
        0.48,
        &[(997.0, 4.0), (60.0, -6.0), (15_000.0, -20.0)],
    );
    let y = tones(48_000, 0.48, &[(440.0, 0.0)]);
    let stereo = vec![x.clone(), y];
    let (layout, out) = run_from(Settings::default(), stereo48(), &stereo, 0);
    assert_eq!(layout, ChannelLayout::Stereo);
    assert_eq!(out, stereo);
    let mono = clock(44_100, ChannelLayout::Mono, Rational::new(30_000, 1001));
    let input = vec![x[..22_050].to_vec()];
    let (layout, out) = run_from(Settings::default(), mono, &input, 0);
    assert_eq!(layout, ChannelLayout::Mono);
    assert_eq!(out[0], input[0][..out[0].len()]);
}

/// The analog curves of the first-order cuts, and the levels' gain.
#[test]
fn response_follows_the_settings() {
    const FREQS: [f64; 10] = [
        20.0, 50.0, 100.0, 300.0, 1000.0, 3000.0, 5000.0, 8000.0, 12_000.0, 16_000.0,
    ];
    let multitone: Vec<(f64, f64)> = FREQS.iter().map(|&f| (f, -20.0)).collect();
    let x = tones(48_000, 2.0, &multitone);
    let input = vec![x.clone(), x.clone()];
    let reference = last_second(&x, 48_000);
    let check = |s: Settings, curve: &dyn Fn(f64) -> f64| {
        let out = run(s, stereo48(), &input);
        for c in &out {
            let y = last_second(c, 48_000);
            for f in FREQS {
                let got =
                    db(tone_amplitude(y, 48_000.0, f) / tone_amplitude(reference, 48_000.0, f));
                let want = curve(f);
                assert!(
                    (got - want).abs() < 0.5,
                    "{f} Hz: {got:.2} dB, want {want:.2}"
                );
            }
        }
    };
    let low = 50.0;
    check(
        Settings {
            low_cut_hz: low,
            ..Settings::default()
        },
        &|f| -10.0 * libm::log10(1.0 + (low / f).powi(2)),
    );
    for high in [1000.0, 5000.0, 15_000.0] {
        check(
            Settings {
                high_cut_hz: high,
                ..Settings::default()
            },
            &|f| -10.0 * libm::log10(1.0 + (f / high).powi(2)),
        );
    }
    check(
        Settings {
            send_dbu: PRO_DBU,
            receive_dbu: CONSUMER_DBU,
            gain_db: -3.0,
            ..Settings::default()
        },
        &|_| 11.78 - 3.0,
    );
    check(
        Settings {
            send_dbu: CONSUMER_DBU,
            receive_dbu: PRO_DBU,
            ..Settings::default()
        },
        &|_| -11.78,
    );
}

#[test]
fn noise_reads_back() {
    for fs in [48_000, 44_100] {
        for snr in [60.0, 80.0] {
            let silence = vec![vec![0.0; 2 * fs as usize]; 2];
            let c = clock(fs, ChannelLayout::Stereo, Rational::integer(25));
            let out = run(
                Settings {
                    snr_db: snr,
                    ..Settings::default()
                },
                c,
                &silence,
            );
            for ch in &out {
                let got = dbu(ch, f64::from(fs));
                assert!((got + snr).abs() < 0.5, "{fs} Hz, {snr} dB: {got:.2} dBu");
            }
            assert_ne!(out[0], out[1], "the channels' noise is independent");
        }
    }
}

#[test]
fn hum_reads_back_at_the_mains() {
    let pal = Rational::integer(25);
    let ntsc = Rational::new(30_000, 1001);
    for (buzz, mains, rate, hz) in [
        (false, None, pal, 50.0),
        (false, None, ntsc, 60.0),
        (true, Some(50.0), ntsc, 50.0),
        (true, Some(60.0), pal, 60.0),
        (true, None, pal, 50.0),
    ] {
        let silence = vec![vec![0.0; 96_000]; 2];
        let out = run(
            Settings {
                hum_db: 50.0,
                buzz,
                mains_hz: mains,
                ..Settings::default()
            },
            clock(48_000, ChannelLayout::Stereo, rate),
            &silence,
        );
        let x = &out[0][..48_000];
        let got = dbu(x, 48_000.0);
        assert!((got + 50.0).abs() < 0.5, "{buzz} {hz}: {got:.2} dBu");
        let fundamental = tone_amplitude(x, 48_000.0, hz);
        assert!(tone_amplitude(x, 48_000.0, 1.5 * hz) < 1e-3 * fundamental);
        let fifth = tone_amplitude(x, 48_000.0, 5.0 * hz) / fundamental;
        if buzz {
            assert!((fifth - 0.2).abs() < 0.01, "{fifth}");
        } else {
            assert!(fifth < 1e-3, "{fifth}");
        }
        assert_eq!(out[0], out[1], "the same hum on both sides");
    }
}

/// Capacitive: set at 1 kHz, 6 dB more an octave up.
#[test]
fn crosstalk_is_capacitive() {
    for (f, want) in [(1000.0, -60.0), (2000.0, -54.0), (500.0, -66.0)] {
        let left = tones(48_000, 1.0, &[(f, 0.0)]);
        let input = vec![left, vec![0.0; 48_000]];
        let out = run(
            Settings {
                crosstalk_db: 60.0,
                ..Settings::default()
            },
            stereo48(),
            &input,
        );
        let got = crosstalk_db(&out[0][4800..], &out[1][4800..], 48_000.0, f);
        assert!((got - want).abs() < 0.5, "{f} Hz: {got:.2} dB");
    }
}

#[test]
fn polarity_and_mono_summing() {
    let x = tones(48_000, 0.48, &[(1000.0, 0.0)]);
    let centred = vec![x.clone(), x.clone()];
    let (layout, out) = run_from(
        Settings {
            channels: Channels::MonoSum,
            ..Settings::default()
        },
        stereo48(),
        &centred,
        0,
    );
    assert_eq!(layout, ChannelLayout::Mono);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0], x, "a centred sound keeps its level");
    let cancelled = run(
        Settings {
            channels: Channels::MonoSum,
            invert: [false, true],
            ..Settings::default()
        },
        stereo48(),
        &centred,
    );
    assert!(cancelled[0].iter().all(|v| *v == 0.0));
    let y = tones(48_000, 0.48, &[(440.0, -6.0)]);
    let right = run(
        Settings {
            channels: Channels::Right,
            invert: [false, true],
            ..Settings::default()
        },
        stereo48(),
        &[x.clone(), y.clone()],
    );
    let inverted: Vec<f32> = y.iter().map(|v| -v).collect();
    assert_eq!(right, [inverted]);
    let left = run(
        Settings {
            channels: Channels::Left,
            ..Settings::default()
        },
        stereo48(),
        &[x.clone(), y],
    );
    assert_eq!(left, [x]);
}

#[test]
fn the_input_clips_at_its_headroom() {
    let x = tones(48_000, 1.0, &[(1000.0, 10.0)]);
    let input = vec![x.clone(), x];
    let distortion = |headroom: f64| {
        let out = run(
            Settings {
                headroom_db: headroom,
                ..Settings::default()
            },
            stereo48(),
            &input,
        );
        let limit = (SQRT_2 * dbu_to_volts(headroom)) as f32;
        if headroom > 0.0 {
            assert!(out[0].iter().all(|v| v.abs() <= limit), "{headroom} dB");
        }
        thd_n(&out[0], 48_000.0, 1000.0).percent()
    };
    let clipped = distortion(6.0);
    let clean = distortion(24.0);
    assert!(clipped > 5.0, "{clipped} %");
    assert!(clean < 0.01, "{clean} %");
}

/// The filters and the hum run on the stream's samples, so cutting it into other blocks
/// changes nothing; a ranged run's noise is the whole run's, and its filters settle within a
/// block.
#[test]
fn blocks_and_ranges() {
    let x = tones(48_000, 1.0, &[(997.0, 0.0), (7000.0, -10.0)]);
    let y = tones(48_000, 1.0, &[(300.0, -3.0)]);
    let input = vec![x, y];
    let damaged = Settings {
        gain_db: 2.0,
        crosstalk_db: 40.0,
        low_cut_hz: 30.0,
        high_cut_hz: 9000.0,
        hum_db: 40.0,
        buzz: true,
        mains_hz: Some(50.0),
        headroom_db: 4.0,
        ..Settings::default()
    };
    let pal = run(damaged.clone(), stereo48(), &input);
    let ntsc = run(
        damaged,
        clock(48_000, ChannelLayout::Stereo, Rational::new(30_000, 1001)),
        &input,
    );
    let n = pal[0].len().min(ntsc[0].len());
    for c in 0..2 {
        assert_eq!(pal[c][..n], ntsc[c][..n]);
    }

    let noisy = Settings {
        snr_db: 50.0,
        hum_db: 60.0,
        high_cut_hz: 6000.0,
        ..Settings::default()
    };
    let whole = run(noisy.clone(), stereo48(), &input);
    let from = 10;
    let (_, ranged) = run_from(noisy, stereo48(), &input, from);
    let start = stereo48().first_sample(from) as usize;
    let next = stereo48().block_len(from);
    for c in 0..2 {
        let (a, b) = (&whole[c][start + next..], &ranged[c][next..]);
        assert_eq!(a.len(), b.len());
        let worst = a
            .iter()
            .zip(b)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(worst < 1e-6, "{worst} V");
    }
}
