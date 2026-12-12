//! Acceptance tests for #5 (passband accuracy, the FM round trip, bit-identical output) and the
//! audio building blocks of #96 (emphasis pairs invert; noise reductions encode → decode flat;
//! bit-identical output).

use std::f64::consts::PI;

use mrvs_dsp::compander::{Compander, Mistracking};
use mrvs_dsp::detector::{DetectorKind, DetectorState, LevelDetector};
use mrvs_dsp::emphasis::LinearEmphasis;
use mrvs_dsp::eq::{FM_50_US, FM_75_US, TapeEq, TimeConstants, fm_de, fm_pre};
use mrvs_dsp::fm::DemodScratch;
use mrvs_dsp::math::{checksum, db};
use mrvs_dsp::nicam::{self, Nicam};
use mrvs_dsp::noise::{Dropouts, Hiss, Hum};
use mrvs_dsp::noise::{uniform, white_gaussian};
use mrvs_dsp::response::{measure, snr_db};
use mrvs_dsp::tape::{HfSelfErasure, HfSelfErasureState, Saturation};
use mrvs_dsp::transport::{Transport, WowFlutter};
use mrvs_dsp::{
    Fir, FirScratch, FmMap, FmModulator, FrequencyResponse, Interpolator, QuadratureDemod,
    ZeroCrossingDemod,
};
use rand_pcg::Pcg64Mcg;
use rand_pcg::rand_core::SeedableRng;

const FS: f64 = 54.0e6;

/// Checks a FIR's passband (designed and measured) within ±0.1 dB, and its stopband.
fn check(name: &str, fir: &Fir, pass: &[f64], stop: &[f64], atten_db: f64) {
    for &f in pass {
        let designed = fir.magnitude_db(f, FS);
        let measured = db(measure(FS, f, 30_000, |i, o| {
            fir.apply(i, o, &mut FirScratch::default())
        })
        .norm());
        assert!(designed.abs() < 0.1, "{name}: {designed} dB at {f}");
        assert!(
            measured.abs() < 0.1,
            "{name}: measured {measured} dB at {f}"
        );
    }
    for &f in stop {
        let designed = fir.magnitude_db(f, FS);
        assert!(designed < -atten_db + 1.0, "{name}: {designed} dB at {f}");
    }
}

/// Acceptance: measured responses match the design within 0.1 dB in the passband.
#[test]
fn fir_passbands_within_0_1_db() {
    check(
        "lowpass",
        &Fir::lowpass(FS, 4.2e6, 1.0e6, 60.0),
        &[0.1e6, 1.0e6, 2.0e6, 3.0e6, 3.7e6],
        &[4.7e6, 6.0e6, 12.0e6, 25.0e6],
        60.0,
    );
    check(
        "highpass",
        &Fir::highpass(FS, 1.0e6, 0.5e6, 60.0),
        &[1.25e6, 2.0e6, 5.0e6, 15.0e6, 25.0e6],
        &[0.1e6, 0.5e6, 0.75e6],
        60.0,
    );
    check(
        "bandpass (NTSC chroma)",
        &Fir::bandpass(FS, 2.58e6, 4.58e6, 0.5e6, 70.0),
        &[2.9e6, 3.3e6, 3.58e6, 4.0e6, 4.3e6],
        &[1.0e6, 2.3e6, 4.85e6, 8.0e6],
        70.0,
    );
    check(
        "bandstop",
        &Fir::bandstop(FS, 3.0e6, 4.2e6, 0.4e6, 50.0),
        &[0.5e6, 2.0e6, 2.75e6, 4.45e6, 6.0e6, 20.0e6],
        &[3.25e6, 3.6e6, 3.95e6],
        50.0,
    );
    check(
        "notch (PAL subcarrier)",
        &Fir::notch(FS, 4.43e6, 1.0e6, 0.6e6, 40.0),
        &[1.0e6, 3.5e6, 5.35e6, 10.0e6],
        &[4.25e6, 4.43e6, 4.6e6],
        40.0,
    );
}

/// A band-limited multitone test signal in [0, 1] (white = 1, sync tip = 0).
fn video(len: usize) -> Vec<f32> {
    (0..len)
        .map(|n| {
            let t = n as f64 / FS;
            let v = 0.5
                + 0.2 * libm::sin(2.0 * PI * 0.31e6 * t)
                + 0.15 * libm::sin(2.0 * PI * 1.13e6 * t + 1.0)
                + 0.1 * libm::sin(2.0 * PI * 2.05e6 * t + 2.0);
            v as f32
        })
        .collect()
}

fn vhs_map() -> FmMap {
    FmMap::new((0.0, 3.4e6), (1.0, 4.4e6))
}

/// Acceptance: FM modulate → demodulate gives SNR > 60 dB without channel impairment.
#[test]
fn fm_round_trip_snr() {
    let len = 60_000;
    let input = video(len);
    let mut rf = vec![0.0; len];
    FmModulator::new(FS, vhs_map()).modulate(&input, &mut rf);

    let video_lpf = Fir::lowpass(FS, 3.0e6, 1.0e6, 80.0);
    let reference = video_lpf.apply_vec(&input);
    let range = 2000..len - 2000;

    let demod = QuadratureDemod::new(FS, vhs_map(), 3.9e6, 3.0e6);
    let mut out = vec![0.0; len];
    demod.demod(&rf, &mut out, &mut DemodScratch::default());
    let snr = snr_db(&reference, &video_lpf.apply_vec(&out), range.clone());
    println!("quadrature: {snr:.1} dB");
    assert!(snr > 60.0, "quadrature: {snr} dB");

    // The zero-crossing detector measures continuous time, where the modulator's held frequency
    // is centred half a sample after each sample, so it returns the input half a sample late.
    let mut late = vec![0.0; len];
    Interpolator::new().fractional_delay(&reference, 0.5, &mut late);
    ZeroCrossingDemod::new(FS, vhs_map()).demod(&rf, &mut out);
    let zc = video_lpf.apply_vec(&out);
    println!(
        "zero crossing (no delay): {:.1} dB",
        snr_db(&reference, &zc, range.clone())
    );
    let snr = snr_db(&late, &zc, range);
    println!("zero crossing: {snr:.1} dB");
    assert!(snr > 55.0, "zero crossing: {snr} dB");
}

/// The same chain gives the same bits on every machine (checked on Linux and Windows in CI).
#[test]
fn golden_checksum() {
    let len = 20_000;
    let mut input = video(len);
    let mut noise = vec![0.0; len];
    white_gaussian(&mut Pcg64Mcg::from_seed([7; 16]), 0.01, &mut noise);
    input.iter_mut().zip(&noise).for_each(|(v, n)| *v += n);

    let filtered = Fir::lowpass(FS, 3.0e6, 1.0e6, 70.0).apply_vec(&input);
    let mut rf = vec![0.0; len];
    FmModulator::new(FS, vhs_map()).modulate(&filtered, &mut rf);
    let mut demod = vec![0.0; len];
    QuadratureDemod::new(FS, vhs_map(), 3.9e6, 3.0e6).demod(
        &rf,
        &mut demod,
        &mut DemodScratch::default(),
    );
    let mut out = vec![0.0; len - 100];
    Interpolator::new().resample(&demod, 0.999, 10.25, &mut out);
    let mut zc = vec![0.0; len];
    ZeroCrossingDemod::new(FS, vhs_map()).demod(&rf, &mut zc);
    let sums = [checksum(&out), checksum(&zc)];
    assert_eq!(sums, GOLDEN, "{sums:#x?}");
}

const GOLDEN: [u64; 2] = [0x3b7e_7c2f_a47c_d7b0, 0x818d_151a_bbeb_01e5];

const AUDIO_FS: f64 = 48_000.0;

/// Every emphasis and equalisation pair, run on samples, inverts within 0.05 dB from 20 Hz to
/// 20 kHz.
#[test]
fn audio_emphasis_pairs_invert_within_0_05_db() {
    let pairs: Vec<(String, LinearEmphasisOrEq, LinearEmphasisOrEq)> = [
        TimeConstants::IEC_TYPE_I,
        TimeConstants::IEC_TYPE_II,
        TimeConstants::NAB,
        TimeConstants::IEC_REEL_7_5,
        TimeConstants::IEC_REEL_15,
    ]
    .into_iter()
    .map(|tc| {
        (
            format!("{tc:?}"),
            LinearEmphasisOrEq::Eq(TapeEq::record(AUDIO_FS, tc)),
            LinearEmphasisOrEq::Eq(TapeEq::playback(AUDIO_FS, tc)),
        )
    })
    .chain([FM_50_US, FM_75_US].into_iter().map(|tau| {
        (
            format!("FM {tau}"),
            LinearEmphasisOrEq::Emphasis(fm_pre(AUDIO_FS, tau)),
            LinearEmphasisOrEq::Emphasis(fm_de(AUDIO_FS, tau)),
        )
    }))
    .collect();
    let len = 4 * AUDIO_FS as usize;
    for (name, pre, de) in &pairs {
        for f in [
            20.0, 50.0, 100.0, 1000.0, 5000.0, 10_000.0, 15_000.0, 20_000.0,
        ] {
            let g = measure(AUDIO_FS, f, len, |x, y| {
                let mut mid = vec![0.0; x.len()];
                pre.apply(x, &mut mid);
                de.apply(&mid, y);
            });
            let err = db(g.norm());
            assert!(err.abs() < 0.05, "{name} at {f} Hz: {err:.4} dB");
        }
    }
}

enum LinearEmphasisOrEq {
    Emphasis(LinearEmphasis),
    Eq(TapeEq),
}

impl LinearEmphasisOrEq {
    fn apply(&self, x: &[f32], y: &mut [f32]) {
        match self {
            Self::Emphasis(e) => e.apply(x, y),
            Self::Eq(e) => e.apply(x, y),
        }
    }
}

/// The audio blocks give the same bits on every machine.
#[test]
fn audio_golden_checksum() {
    let len = 48_000;
    let mut rng = Pcg64Mcg::from_seed([9; 16]);
    let mut x: Vec<f32> = (0..len)
        .map(|n| (0.5 * libm::sin(2.0 * PI * 1000.0 * n as f64 / AUDIO_FS)) as f32)
        .collect();
    Hiss::new(AUDIO_FS, 0.01, &[(100.0, -6.0), (10_000.0, 3.0)]).add(&mut rng, &mut x);
    Hum {
        mains_hz: 50.0,
        harmonics: vec![(1, 0.01), (3, 0.003)],
    }
    .add(AUDIO_FS, 0, &mut x);
    let mut y = vec![0.0; len];
    TapeEq::record(AUDIO_FS, TimeConstants::IEC_TYPE_I).apply(&x, &mut y);
    Saturation::new(0.8).apply(&mut y);
    let mut z = vec![0.0; len];
    HfSelfErasure::new(AUDIO_FS, 4000.0, 0.3, 6.0).process(
        &mut HfSelfErasureState::default(),
        &y,
        &mut z,
    );
    let d = Dropouts {
        rate_hz: 5.0,
        mean_len_s: 0.003,
        depth_db: (6.0, 20.0),
        ramp_s: 0.001,
    };
    let mut env = vec![0.0; len];
    let mut st = d.start(&mut rng, AUDIO_FS);
    d.envelope(&mut rng, AUDIO_FS, &mut st, &mut env);
    z.iter_mut().zip(&env).for_each(|(v, g)| *v *= g);
    let t = Transport::new(&[(0.7, 0.6), (3.1, 0.3), (11.3, 0.1)], &[0.2, 0.5, 0.8])
        .with_weighted_flutter(0.002);
    let mut w = vec![0.0; len];
    WowFlutter::new(AUDIO_FS, t).process(&z, &mut w);
    let mut level = vec![0.0; len];
    LevelDetector::new(AUDIO_FS, DetectorKind::Syllabic, 0.005, 0.05).process(
        &mut DetectorState::default(),
        &w,
        &mut level,
    );
    let sums = [checksum(&w), checksum(&level)];
    assert_eq!(sums, AUDIO_GOLDEN, "{sums:#x?}");
}

const AUDIO_GOLDEN: [u64; 2] = [0x46c2_5f7c_fa03_d0cc, 0x2f01_3f13_a73e_afb7];

/// Test tones for the noise reductions, Hz, and their levels, dB re 0.5 (a level that leaves
/// NICAM headroom for J.17 and the emphases).
const NR_FREQS: [f64; 5] = [100.0, 315.0, 1000.0, 3150.0, 10_000.0];
const NR_LEVELS: [f64; 4] = [-60.0, -40.0, -20.0, 0.0];
const NR_REF: f64 = 0.5;

/// The gain in dB of `process` on a tone at `f` and `level_db`.
fn nr_gain_db(fs: f64, f: f64, level_db: f64, mut process: impl FnMut(&[f32], &mut [f32])) -> f64 {
    let a = NR_REF * mrvs_dsp::math::from_db(level_db);
    let g = measure(fs, f, (fs / 2.0) as usize, |x, y| {
        let x: Vec<f32> = x.iter().map(|v| (f64::from(*v) * a) as f32).collect();
        process(&x, y);
    });
    db(g.norm() / a)
}

/// Each compander's encode → decode is flat within ±0.5 dB, 100 Hz–10 kHz, −60…0 dB.
#[test]
fn companders_encode_decode_flat_within_0_5_db() {
    let systems = [
        ("dbx I", Compander::dbx_type_i(AUDIO_FS)),
        ("dbx II", Compander::dbx_type_ii(AUDIO_FS)),
        ("CX", Compander::cx(AUDIO_FS)),
        ("Hi-Fi", Compander::hifi(AUDIO_FS)),
        ("8 mm AFM", Compander::afm_8mm(AUDIO_FS)),
        ("BTSC", Compander::btsc(AUDIO_FS)),
        ("Dolby B", Compander::dolby_b(AUDIO_FS)),
        ("Dolby C", Compander::dolby_c(AUDIO_FS)),
    ];
    for (name, c) in &systems {
        for f in NR_FREQS {
            for level in NR_LEVELS {
                let g = nr_gain_db(AUDIO_FS, f, level, |x, y| {
                    let mut e = vec![0.0; x.len()];
                    c.encode(&mut c.state(), x, &mut e);
                    c.decode(&mut c.state(), &e, y);
                });
                assert!(g.abs() < 0.5, "{name} {f} Hz {level} dB: {g:+.3} dB");
            }
        }
    }
}

/// NICAM (J.17, 14 bits, companding) is flat within ±0.5 dB with its quantisation, the source
/// dithered at 14 bits as a real one is.
#[test]
fn nicam_encode_decode_flat_within_0_5_db() {
    let fs = 32_000.0;
    let n = Nicam::new(fs);
    let lsb = 1.0 / f64::from(1u32 << (nicam::SAMPLE_BITS - 1));
    let mut rng = Pcg64Mcg::from_seed([3; 16]);
    for f in NR_FREQS {
        for level in NR_LEVELS {
            let g = nr_gain_db(fs, f, level, |x, y| {
                let x: Vec<f32> = x
                    .iter()
                    .map(|v| {
                        let d = f64::from(uniform(&mut rng)) - f64::from(uniform(&mut rng));
                        (f64::from(*v) + d * lsb) as f32
                    })
                    .collect();
                let whole = x.len() / nicam::BLOCK * nicam::BLOCK;
                let mut blocks = Vec::new();
                n.encode(&mut n.state(), &x[..whole], &mut blocks);
                n.decode(&mut n.state(), &blocks, &mut y[..whole]);
            });
            assert!(g.abs() < 0.5, "NICAM {f} Hz {level} dB: {g:+.3} dB");
        }
    }
}

/// The companders and NICAM give the same bits on every machine.
#[test]
fn nr_golden_checksum() {
    let len = 48_000;
    let mut rng = Pcg64Mcg::from_seed([5; 16]);
    let mut x = vec![0.0f32; len];
    white_gaussian(&mut rng, 0.1, &mut x);
    for (n, v) in x.iter_mut().enumerate() {
        let t = n as f64 / AUDIO_FS;
        *v += (0.3 * libm::sin(2.0 * PI * 3.0 * t) * libm::sin(2.0 * PI * 800.0 * t)) as f32;
    }
    let mut sums = Vec::new();
    for c in [
        Compander::dbx_type_i(AUDIO_FS),
        Compander::dbx_type_ii(AUDIO_FS),
        Compander::cx(AUDIO_FS),
        Compander::hifi(AUDIO_FS),
        Compander::btsc(AUDIO_FS),
        Compander::dolby_b(AUDIO_FS),
        Compander::dolby_c(AUDIO_FS),
    ] {
        let mut e = vec![0.0; len];
        c.encode(&mut c.state(), &x, &mut e);
        let d = c.with_mistracking(
            AUDIO_FS,
            Mistracking {
                level_db: 1.0,
                hf_db: -2.0,
            },
        );
        let mut y = vec![0.0; len];
        d.decode(&mut d.state(), &e, &mut y);
        sums.push(checksum(&e));
        sums.push(checksum(&y));
    }
    let n = Nicam::new(AUDIO_FS);
    let mut blocks = Vec::new();
    n.encode(&mut n.state(), &x, &mut blocks);
    let mut y = vec![0.0; len];
    n.decode(&mut n.state(), &blocks, &mut y);
    sums.push(checksum(&y));
    assert_eq!(sums, NR_GOLDEN, "{sums:#x?}");
}

const NR_GOLDEN: [u64; 15] = [
    0x5c6a_5282_3572_9044,
    0x73ad_55cd_998e_5811,
    0x98cf_52f2_0240_74fc,
    0x61a9_6a90_28b7_f184,
    0x04e9_37c2_072c_9bd8,
    0xba68_8e54_cd07_491d,
    0x4573_b98f_2030_2216,
    0x352b_fa18_f4ff_0de9,
    0x5507_3e43_14da_ad0f,
    0xb1b7_9b08_2cc8_5116,
    0x1683_53c6_2a8e_6571,
    0xcee1_4404_87db_63b7,
    0xadb3_b22a_121a_8272,
    0x68e8_9d18_5d29_3e24,
    0x58e0_5f45_1f05_7ace,
];
