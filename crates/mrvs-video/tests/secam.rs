//! The SECAM encoder against ITU-R BT.470/BT.1700: rest frequencies, deviation and clipping,
//! the bell's amplitude, the subcarrier phase pattern, the line sequence, the identification
//! bottles, and a checksum.

use mrvs_core::graph::NodeId;
use mrvs_core::module::Seeder;
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm};
use mrvs_core::standards::{ColorSystem, LineStandard};
use mrvs_dsp::fm::{DemodScratch, FmMap, QuadratureDemod};
use mrvs_video::composite::secam::{
    DB_PER_PB, DR_PER_PR, F_MAX_MHZ, M0, bell_gain, carrier, is_dr_line, start_phase,
};
use mrvs_video::composite::{Encoder, EncoderSpec, Errors, Secam};
use mrvs_video::generate::{analog_geometry, render_field};
use mrvs_video::pattern::Pattern;
use mrvs_video::raster::Raster;

fn seeder() -> Seeder {
    Seeder::new(7, NodeId(1))
}

fn ypbpr() -> AnalogFormat {
    AnalogFormat::component(LineStandard::Sd625, SignalForm::YPbPr, 4)
}

fn spec(form: SignalForm, secam: Secam) -> EncoderSpec {
    EncoderSpec {
        system: Some(ColorSystem::Secam),
        secam,
        ..EncoderSpec::new(form)
    }
}

/// Field `index` of `pattern` in SECAM `form`, with `secam` settings; and the component field it
/// came from.
fn encode(
    pattern: &Pattern,
    index: u64,
    form: SignalForm,
    secam: Secam,
) -> (AnalogField, AnalogField) {
    let input = render_field(pattern, &ypbpr(), index).unwrap();
    let out = Encoder::new(ypbpr(), &spec(form, secam))
        .unwrap()
        .process(&input, &seeder())
        .unwrap();
    (out, input)
}

/// The instantaneous frequency (MHz) along line `n` of S-Video's C.
fn frequency(field: &AnalogField, n: u32) -> Vec<f32> {
    let raster = Raster::new(*field.format()).unwrap();
    let fs = raster.fs_mhz() * 1e6;
    let demod = QuadratureDemod::new(fs, FmMap::new((0.0, 0.0), (1.0, 1e6)), 4.33e6, 1.2e6);
    let c = field.line(1, n);
    let mut out = vec![0.0f32; c.len()];
    demod.demod(c, &mut out, &mut DemodScratch::default());
    out
}

/// The mean of `x` between `a` and `b` µs from 0H.
fn mean(raster: &Raster, x: &[f32], a: f64, b: f64) -> f64 {
    let fs = raster.fs_mhz();
    let (i, j) = ((a * fs) as usize, (b * fs) as usize);
    x[i..j].iter().map(|v| f64::from(*v)).sum::<f64>() / (j - i) as f64
}

/// The amplitude of C between `a` and `b` µs (√2 × r.m.s.).
fn amplitude(raster: &Raster, c: &[f32], a: f64, b: f64) -> f64 {
    let fs = raster.fs_mhz();
    let (i, j) = ((a * fs) as usize, (b * fs) as usize);
    libm::sqrt(2.0 * c[i..j].iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / (j - i) as f64)
}

/// Where each of the eight EBU bars is measured (µs from 0H): from its centre to 80% across,
/// after the low-frequency pre-emphasis's overshoot (0.6 µs time constant) has settled.
fn bar_windows(raster: &Raster) -> Vec<(f64, f64)> {
    let g = analog_geometry(raster);
    let w = g.width_us / 8.0;
    (0..8)
        .map(|k| {
            let start = raster.active_start_us() + k as f64 * w;
            (start + 0.5 * w, start + 0.8 * w)
        })
        .collect()
}

/// Each bar's frequency is the rest frequency plus the deviation times its D'R or D'B, and
/// the back porch carries the rest frequency: on both line types, at nominal and 150%
/// deviation (where a 75% cyan's D'R clips at 4.756 MHz).
#[test]
fn frequencies_follow_the_colour_differences() {
    for deviation in [1.0, 1.5] {
        let secam = Secam {
            deviation,
            ..Secam::default()
        };
        let (out, input) = encode(&Pattern::EbuBars, 0, SignalForm::SVideo, secam);
        let raster = Raster::new(*out.format()).unwrap();
        let levels = input.format().levels;
        for n in [100, 101] {
            let dr = is_dr_line(out.absolute_line(n));
            let (f0, df) = carrier(dr);
            let f = frequency(&out, n);
            let porch = mean(&raster, &f, 6.5, 9.5);
            assert!((porch - f0).abs() < 0.002, "line {n} porch {porch}");
            for (k, (a, b)) in bar_windows(&raster).into_iter().enumerate() {
                let i = (a * raster.fs_mhz()) as usize;
                let d = if dr {
                    DR_PER_PR * levels.volts_to_colour_difference(f64::from(input.line(2, n)[i]))
                } else {
                    DB_PER_PB * levels.volts_to_colour_difference(f64::from(input.line(1, n)[i]))
                };
                let want = (f0 + deviation * df * d).min(F_MAX_MHZ);
                let got = mean(&raster, &f, a, b);
                assert!(
                    (got - want).abs() < 0.005,
                    "deviation {deviation}, line {n}, bar {k}: {got} MHz, want {want}"
                );
                if deviation == 1.5 && dr && k == 2 {
                    assert_eq!(want, F_MAX_MHZ, "cyan clips");
                }
            }
        }
    }
}

/// The subcarrier's amplitude is M0 times the bell's gain at its frequency.
#[test]
fn the_bell_sets_the_amplitude() {
    let (out, _) = encode(&Pattern::EbuBars, 0, SignalForm::SVideo, Secam::default());
    let raster = Raster::new(*out.format()).unwrap();
    let span = out.format().levels.white_v - out.format().levels.black_v;
    for n in [100, 101] {
        let f = frequency(&out, n);
        // The seven coloured and white bars (black is the same as white).
        for (k, (a, b)) in bar_windows(&raster).into_iter().enumerate().take(7) {
            let mhz = mean(&raster, &f, a, b);
            let got = amplitude(&raster, out.line(1, n), a, b);
            let want = M0 * span * bell_gain(16.0, mhz);
            assert!(
                (got / want - 1.0).abs() < 0.02,
                "line {n} bar {k} at {mhz:.3} MHz: {got} V, want {want}"
            );
        }
    }
    // A lower bell Q boosts less away from the centre.
    let flat = Secam {
        bell_q: 8.0,
        ..Secam::default()
    };
    let (soft, _) = encode(&Pattern::EbuBars, 0, SignalForm::SVideo, flat);
    let (a, b) = bar_windows(&raster)[5];
    let n = if is_dr_line(out.absolute_line(100)) {
        100
    } else {
        101
    };
    let red = amplitude(&raster, out.line(1, n), a, b);
    let red_soft = amplitude(&raster, soft.line(1, n), a, b);
    assert!(red_soft < red, "{red_soft} {red}");
}

/// The carrier at 0H is inverted on every third line, and the pattern on the next field.
#[test]
fn phase_pattern() {
    for index in [0, 1] {
        let (out, _) = encode(
            &Pattern::EbuBars,
            index,
            SignalForm::SVideo,
            Secam::default(),
        );
        let raster = Raster::new(*out.format()).unwrap();
        let fs = raster.fs_mhz();
        let porch = (6.5 * fs) as usize..(9.5 * fs) as usize;
        // Lines two apart carry the same colour difference at the same rest frequency, so
        // their back porches match or are inverted.
        for n in 100..112 {
            let (a, b) = (out.line(1, n), out.line(1, n + 2));
            let dot: f64 = porch
                .clone()
                .map(|i| f64::from(a[i]) * f64::from(b[i]))
                .sum();
            let (pa, pb) = (
                start_phase(out.absolute_line(n), index),
                start_phase(out.absolute_line(n + 2), index),
            );
            assert_eq!(
                dot > 0.0,
                pa == pb,
                "field {index}, lines {n} and {}",
                n + 2
            );
        }
    }
}

/// A frame line carries D'R in one frame and D'B in the next.
#[test]
fn line_sequence() {
    let raster = Raster::new(AnalogFormat {
        form: SignalForm::SVideo,
        ..AnalogFormat::composite(ColorSystem::Secam, 4)
    })
    .unwrap();
    let porch = |index| {
        let (out, _) = encode(
            &Pattern::EbuBars,
            index,
            SignalForm::SVideo,
            Secam::default(),
        );
        mean(&raster, &frequency(&out, 100), 6.5, 9.5)
    };
    let (a, b) = (porch(0), porch(2));
    let mut both = [a, b];
    both.sort_by(f64::total_cmp);
    assert!(
        (both[0] - 4.25).abs() < 0.002 && (both[1] - 4.406_25).abs() < 0.002,
        "{a} {b}"
    );
}

/// Lines 7–15 carry the bottles when they are on: D'R lines ramp up to 4.756 MHz, D'B lines
/// down to 3.9 MHz.
#[test]
fn bottles() {
    let (out, _) = encode(&Pattern::EbuBars, 0, SignalForm::SVideo, Secam::default());
    let raster = Raster::new(*out.format()).unwrap();
    for n in 6..15 {
        let f = mean(&raster, &frequency(&out, n), 35.0, 55.0);
        let want = if is_dr_line(out.absolute_line(n)) {
            4.756
        } else {
            3.9
        };
        assert!((f - want).abs() < 0.005, "line {}: {f}", n + 1);
    }
    let off = Secam {
        bottles: false,
        ..Secam::default()
    };
    let (out, _) = encode(&Pattern::EbuBars, 0, SignalForm::SVideo, off);
    assert!(out.line(1, 10).iter().all(|v| *v == 0.0));
    // Not on the other blanking lines either way.
    assert!(out.line(1, 20).iter().all(|v| *v == 0.0));
}

/// Composite is Y + C, with no burst and no setup; 13.5 MHz is too slow.
#[test]
fn composite_and_refusals() {
    let (c, _) = encode(
        &Pattern::EbuBars,
        0,
        SignalForm::Composite,
        Secam::default(),
    );
    let (s, _) = encode(&Pattern::EbuBars, 0, SignalForm::SVideo, Secam::default());
    for n in [5, 100] {
        let sum: Vec<f32> = s
            .line(0, n)
            .iter()
            .zip(s.line(1, n))
            .map(|(y, c)| y + c)
            .collect();
        assert_eq!(c.line(0, n), &sum[..]);
    }
    assert_eq!(c.format().color_system, Some(ColorSystem::Secam));
    let slow = AnalogFormat::component(LineStandard::Sd625, SignalForm::YPbPr, 1);
    let err = Encoder::new(slow, &spec(SignalForm::Composite, Secam::default()))
        .unwrap_err()
        .to_string();
    assert!(err.contains("raise the sample rate"), "{err}");
    let bad = Secam {
        bell_q: 1.0,
        ..Secam::default()
    };
    assert!(Encoder::new(ypbpr(), &spec(SignalForm::Composite, bad)).is_err());
}

/// Link errors on a SECAM signal: a hue (phase) error and a level error change the subcarrier
/// but not its frequency, where the colour is; a chroma delay moves the frequency along.
#[test]
fn link_errors() {
    let (svideo, _) = encode(&Pattern::EbuBars, 0, SignalForm::SVideo, Secam::default());
    let raster = Raster::new(*svideo.format()).unwrap();
    let link = |errors: Errors| {
        Encoder::new(
            *svideo.format(),
            &EncoderSpec {
                errors,
                ..EncoderSpec::new(SignalForm::SVideo)
            },
        )
        .unwrap()
        .process(&svideo, &seeder())
        .unwrap()
    };
    let n = 100;
    let f = frequency(&svideo, n);
    let windows = bar_windows(&raster);
    for errors in [
        Errors {
            hue_deg: 90.0,
            ..Errors::default()
        },
        Errors {
            chroma_level: 0.5,
            ..Errors::default()
        },
    ] {
        let out = link(errors);
        let moved = out
            .line(1, n)
            .iter()
            .zip(svideo.line(1, n))
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(
            moved > 0.02,
            "{errors:?}: the subcarrier changed by {moved}"
        );
        let g = frequency(&out, n);
        for &(a, b) in &windows[..7] {
            let (want, got) = (mean(&raster, &f, a, b), mean(&raster, &g, a, b));
            assert!(
                (got - want).abs() < 0.002,
                "{errors:?}: {got} MHz, want {want}"
            );
        }
    }
    let half = link(Errors {
        chroma_level: 0.5,
        ..Errors::default()
    });
    let (a, b) = windows[3];
    let ratio =
        amplitude(&raster, half.line(1, n), a, b) / amplitude(&raster, svideo.line(1, n), a, b);
    assert!((ratio - 0.5).abs() < 0.01, "{ratio}");
    // 500 ns of chroma delay: the frequency is the original's 500 ns earlier.
    let delayed = frequency(
        &link(Errors {
            chroma_delay_ns: 500.0,
            ..Errors::default()
        }),
        n,
    );
    let shift = (0.5 * raster.fs_mhz()).round() as usize;
    let span = (15.0 * raster.fs_mhz()) as usize..(60.0 * raster.fs_mhz()) as usize;
    let worst = span
        .map(|i| (delayed[i] - f[i - shift]).abs())
        .fold(0.0f32, f32::max);
    assert!(worst < 0.03, "delayed frequency off by {worst} MHz");
}

#[test]
fn deterministic_checksum() {
    let mut all = Vec::new();
    for index in 0..2 {
        let (out, _) = encode(
            &Pattern::EbuBars,
            index,
            SignalForm::Composite,
            Secam::default(),
        );
        all.extend_from_slice(out.channel(0));
    }
    let sum = mrvs_dsp::math::checksum(&all);
    println!("SECAM encoder checksum: {sum:#018x}");
    assert_eq!(sum, CHECKSUM);
}

const CHECKSUM: u64 = 0xd14e_1895_5623_a22d;
