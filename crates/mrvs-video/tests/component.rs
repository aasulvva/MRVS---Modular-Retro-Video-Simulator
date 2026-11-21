//! The component link: YPbPr ↔ RGB, levels, sync, and the link errors against what they're set
//! to — the bandwidths and the Pb/Pr skew are #13's acceptance — plus a checksum.

use mrvs_core::graph::NodeId;
use mrvs_core::module::Seeder;
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm, SyncType};
use mrvs_core::standards::{HdRate, HdScan, LineStandard};
use mrvs_measure::Line;
use mrvs_measure::measure::{minus_3db, snr};
use mrvs_video::analog_out::{Lowpass, Shape};
use mrvs_video::colour::Matrix;
use mrvs_video::component::{
    Cable, CableKind, ChannelErrors, ComponentLevels, ComponentLink, ComponentSpec,
};
use mrvs_video::composite::{Encoder, EncoderSpec};
use mrvs_video::generate::{analog_geometry, render_field};
use mrvs_video::pattern::Pattern;
use mrvs_video::raster::Raster;

const I1080: LineStandard = LineStandard::Hd1080 {
    rate: HdRate::R25,
    scan: HdScan::Interlaced,
};

fn seeder() -> Seeder {
    Seeder::new(11, NodeId(3))
}

fn format(standard: LineStandard, form: SignalForm) -> AnalogFormat {
    AnalogFormat::component(standard, form, 4)
}

fn bars_of(standard: LineStandard) -> Pattern {
    match standard {
        LineStandard::Sd525 => Pattern::SmpteBars,
        _ => Pattern::EbuBars,
    }
}

fn run(input: &AnalogField, spec: &ComponentSpec) -> AnalogField {
    ComponentLink::new(*input.format(), spec)
        .unwrap()
        .process(input, &seeder())
        .unwrap()
}

fn max_diff(a: &AnalogField, b: &AnalogField, channels: usize) -> f32 {
    (0..channels)
        .flat_map(|ch| a.channel(ch).iter().zip(b.channel(ch)))
        .map(|(x, y)| (x - y).abs())
        .fold(0.0f32, f32::max)
}

/// A picture line in the middle of the field.
const N: u32 = 100;

/// The mean of bar `k` (of `count`) on channel `ch`, in volts.
fn bar_volts(field: &AnalogField, ch: usize, k: usize, count: usize) -> f64 {
    let raster = Raster::new(*field.format()).unwrap();
    let w = analog_geometry(&raster).width_us / count as f64;
    let (a, b) = (
        raster.active_start_us() + (k as f64 + 0.3) * w,
        raster.active_start_us() + (k as f64 + 0.7) * w,
    );
    let fs = raster.fs_mhz();
    let line = field.line(ch, N);
    let r = (a * fs) as usize..(b * fs) as usize;
    line[r.clone()].iter().map(|v| f64::from(*v)).sum::<f64>() / r.len() as f64
}

/// EBU 100/0/75/0 bars as R'G'B'.
fn ebu_bar(t: f64) -> [f64; 3] {
    const BARS: [[f64; 3]; 8] = [
        [1.0, 1.0, 1.0],
        [0.75, 0.75, 0.0],
        [0.0, 0.75, 0.75],
        [0.0, 0.75, 0.0],
        [0.75, 0.0, 0.75],
        [0.75, 0.0, 0.0],
        [0.0, 0.0, 0.75],
        [0.0, 0.0, 0.0],
    ];
    BARS[((t * 8.0).max(0.0) as usize).min(7)]
}

/// An HD field (the analog pattern generator is SD only) of `colour(t)` R'G'B' across the
/// active line (t from 0 to 1), at N10 levels with BT.709 Y'PbPr, gated and with sync.
fn hd_field(fmt: AnalogFormat, colour: impl Fn(f64) -> [f64; 3]) -> AnalogField {
    let raster = Raster::new(fmt).unwrap();
    let mut field = AnalogField::new(fmt, 0).unwrap();
    let fim = field.field_in_frame();
    for n in 0..field.line_count() {
        let Some(active) = raster.active(raster.frame_line(fim, n)) else {
            continue;
        };
        for i in raster.gate_samples(&active) {
            let t = raster.time_us(i);
            let g = raster.gate(&active, t);
            let rgb = colour((t - raster.active_start_us()) / raster.active_width_us());
            let v = match fmt.form {
                SignalForm::Rgb => rgb,
                _ => Matrix::BT709.to_ypbpr(rgb),
            };
            for (ch, v) in v.iter().enumerate() {
                field.line_mut(ch, n)[i as usize] = (g * 0.7 * v) as f32;
            }
        }
    }
    raster.write_sync(&mut field);
    field
}

/// Bars on `fmt`: SMPTE (525) or EBU (625) from the generator, or EBU on HD.
fn bars(fmt: AnalogFormat) -> AnalogField {
    if fmt.line_standard.is_hd() {
        hd_field(fmt, ebu_bar)
    } else {
        render_field(&bars_of(fmt.line_standard), &fmt, 0).unwrap()
    }
}

fn spec(form: SignalForm) -> ComponentSpec {
    ComponentSpec::new(form)
}

#[test]
fn ypbpr_and_rgb_round_trip() {
    for standard in [LineStandard::Sd525, LineStandard::Sd625, I1080] {
        let ypbpr = bars(format(standard, SignalForm::YPbPr));
        let rgb = run(&ypbpr, &spec(SignalForm::Rgb));
        // The same as the generator's own RGB, sync included.
        let want = bars(format(standard, SignalForm::Rgb));
        assert_eq!(rgb.format(), want.format());
        let d = max_diff(&rgb, &want, 3);
        assert!(d < 1e-3, "{standard:?}: RGB off by {d} V");
        let back = run(&rgb, &spec(SignalForm::YPbPr));
        let d = max_diff(&back, &ypbpr, 3);
        assert!(d < 1e-3, "{standard:?}: YPbPr off by {d} V");
    }
}

#[test]
fn sd_and_hd_matrices() {
    // EBU bars as R'G'B' to YPbPr: the red bar follows BT.601 on SD and BT.709 on HD.
    // (Pure red's Pr is 0.375 on both; its Y and Pb differ.)
    let mut seen = Vec::new();
    for (standard, matrix) in [(LineStandard::Sd625, Matrix::BT601), (I1080, Matrix::BT709)] {
        let rgb = bars(format(standard, SignalForm::Rgb));
        let ypbpr = run(&rgb, &spec(SignalForm::YPbPr));
        let want = matrix.to_ypbpr([0.75, 0.0, 0.0]);
        let got = [0, 1, 2].map(|ch| bar_volts(&ypbpr, ch, 5, 8));
        for ch in 0..3 {
            assert!(
                (got[ch] - 0.7 * want[ch]).abs() < 1e-3,
                "{standard:?} ch {ch}: {got:?}"
            );
        }
        seen.push(got);
    }
    assert!((seen[0][0] - seen[1][0]).abs() > 0.01, "{seen:?}");
    assert!((seen[0][1] - seen[1][1]).abs() > 0.01, "{seen:?}");
}

#[test]
fn betacam_and_mii_levels() {
    let n10 = render_field(
        &Pattern::SmpteBars,
        &format(LineStandard::Sd525, SignalForm::YPbPr),
        0,
    )
    .unwrap();
    let blue_n10 = bar_volts(&n10, 1, 6, 7);
    let raster = Raster::new(*n10.format()).unwrap();
    let tip = (2.0 * raster.fs_mhz()) as usize; // inside H sync
    // (levels, sync tip, black, white, Pb/Pr peak), V.
    for (levels, sync, black, white, peak) in [
        (ComponentLevels::BetacamUs, -0.2857, 0.0536, 0.7143, 0.4667),
        (ComponentLevels::BetacamJapan, -0.2857, 0.0, 0.7143, 0.5045),
        (ComponentLevels::MiiUs, -0.3, 0.0525, 0.7, 0.32375),
    ] {
        let s = ComponentSpec {
            levels: Some(levels),
            ..spec(SignalForm::YPbPr)
        };
        let out = run(&n10, &s);
        assert!(
            (f64::from(out.line(0, N)[tip]) - sync).abs() < 1e-3,
            "{levels:?} sync"
        );
        // SMPTE bars: the first bar is 75% grey, the PLUGE's black on line 3/4 down is black.
        let grey = black + 0.75 * (white - black);
        assert!(
            (bar_volts(&out, 0, 0, 7) - grey).abs() < 1e-3,
            "{levels:?} grey"
        );
        let blue = bar_volts(&out, 1, 6, 7);
        assert!((blue - 0.75 * peak).abs() < 1e-3, "{levels:?} blue {blue}");
        assert!((blue / blue_n10 - peak / 0.35).abs() < 1e-3);
        // Pedestal: a black flat field sits at black.
        let flat = Pattern::Flat {
            y: 0.0,
            pb: 0.0,
            pr: 0.0,
        };
        let f = render_field(&flat, &format(LineStandard::Sd525, SignalForm::YPbPr), 0).unwrap();
        let f = run(&f, &s);
        assert!(
            (bar_volts(&f, 0, 3, 7) - black).abs() < 1e-4,
            "{levels:?} black"
        );
        let flat = Pattern::Flat {
            y: 1.0,
            pb: 0.0,
            pr: 0.0,
        };
        let f = render_field(&flat, &format(LineStandard::Sd525, SignalForm::YPbPr), 0).unwrap();
        let f = run(&f, &s);
        assert!(
            (bar_volts(&f, 0, 3, 7) - white).abs() < 1e-4,
            "{levels:?} white"
        );
        // And back to N10.
        let back = run(
            &out,
            &ComponentSpec {
                levels: Some(ComponentLevels::N10),
                ..spec(SignalForm::YPbPr)
            },
        );
        let d = max_diff(&back, &n10, 3);
        assert!(d < 1e-3, "{levels:?}: {d}");
        // And to RGB, which is 700 mV.
        let rgb = run(&out, &spec(SignalForm::Rgb));
        let want = render_field(
            &Pattern::SmpteBars,
            &format(LineStandard::Sd525, SignalForm::Rgb),
            0,
        )
        .unwrap();
        assert!(max_diff(&rgb, &want, 3) < 1e-3, "{levels:?} to RGB");
        // The encoder reads them the same way.
        let a = Encoder::new(*out.format(), &EncoderSpec::new(SignalForm::Composite))
            .unwrap()
            .process(&out, &seeder())
            .unwrap();
        let b = Encoder::new(*n10.format(), &EncoderSpec::new(SignalForm::Composite))
            .unwrap()
            .process(&n10, &seeder())
            .unwrap();
        assert!(max_diff(&a, &b, 1) < 1e-4, "{levels:?} encoded");
    }
    // Refused where they weren't used.
    for standard in [LineStandard::Sd625, I1080] {
        for levels in [ComponentLevels::BetacamUs, ComponentLevels::MiiUs] {
            let s = ComponentSpec {
                levels: Some(levels),
                ..spec(SignalForm::YPbPr)
            };
            let err = ComponentLink::new(format(standard, SignalForm::YPbPr), &s).unwrap_err();
            assert!(err.to_string().contains("525-line"), "{err}");
        }
    }
    let s = ComponentSpec {
        levels: Some(ComponentLevels::BetacamUs),
        ..spec(SignalForm::Rgb)
    };
    assert!(ComponentLink::new(format(LineStandard::Sd525, SignalForm::YPbPr), &s).is_err());
}

/// A field whose channel `ch` is a continuous sine of `f_mhz` (0.1 V around 0.35 V), the
/// other channels at blanking.
fn tone_field(fmt: AnalogFormat, ch: usize, f_mhz: f64) -> AnalogField {
    let mut field = AnalogField::new(fmt, 0).unwrap();
    let fs = Raster::new(fmt).unwrap().fs_mhz();
    for (i, v) in field.channel_mut(ch).iter_mut().enumerate() {
        let t = i as f64 / fs;
        *v = (0.35 + 0.1 * libm::sin(std::f64::consts::TAU * f_mhz * t)) as f32;
    }
    field
}

/// The amplitude (V) and phase (rad) of `f_mhz` on line `N` of channel `ch`, by least squares
/// over the middle of the line.
fn tone(field: &AnalogField, ch: usize, f_mhz: f64) -> (f64, f64) {
    let fs = Raster::new(*field.format()).unwrap().fs_mhz();
    let spl = field.samples_per_line() as usize;
    let start = N as usize * spl;
    let x = &field.channel(ch)[start + spl / 4..start + 3 * spl / 4];
    let (mut s, mut c) = (0.0, 0.0);
    // Whole cycles only.
    let cycles = libm::floor(x.len() as f64 * f_mhz / fs);
    let n = (cycles * fs / f_mhz) as usize;
    for (k, v) in x[..n].iter().enumerate() {
        let t = (start + spl / 4 + k) as f64 / fs;
        let (sn, cs) = libm::sincos(std::f64::consts::TAU * f_mhz * t);
        s += f64::from(*v) * sn;
        c += f64::from(*v) * cs;
    }
    let (s, c) = (2.0 * s / n as f64, 2.0 * c / n as f64);
    (libm::hypot(s, c), libm::atan2(c, s))
}

fn gain_db(fmt: AnalogFormat, s: &ComponentSpec, ch: usize, f_mhz: f64) -> f64 {
    let out = run(&tone_field(fmt, ch, f_mhz), s);
    20.0 * libm::log10(tone(&out, ch, f_mhz).0 / 0.1)
}

/// #13's acceptance: the measured bandwidths match the settings.
#[test]
fn bandwidths_match_the_settings() {
    let cases = [
        (LineStandard::Sd525, 0, 2.0, Shape::Gaussian),
        (LineStandard::Sd525, 1, 1.0, Shape::Gaussian),
        (LineStandard::Sd625, 2, 1.5, Shape::Sharp),
        (I1080, 0, 15.0, Shape::Gaussian),
    ];
    for (standard, ch, mhz, shape) in cases {
        let fmt = format(standard, SignalForm::YPbPr);
        let mut s = ComponentSpec {
            shape,
            ..spec(SignalForm::YPbPr)
        };
        s.channels[ch].bandwidth_mhz = Some(mhz);
        let lp = Lowpass::new(shape, mhz);
        let freqs: Vec<f64> = (1..=30).map(|k| k as f64 * mhz / 20.0).collect();
        let response: Vec<(f64, f64)> = freqs
            .iter()
            .map(|&f| (f, gain_db(fmt, &s, ch, f)))
            .collect();
        for &(f, db) in &response {
            let want = 20.0 * libm::log10(lp.response(f));
            if want > -20.0 {
                assert!(
                    (db - want).abs() < 0.3,
                    "{standard:?} ch {ch} at {f} MHz: {db} vs {want}"
                );
            }
        }
        let f3 = minus_3db(&response).unwrap();
        assert!(
            (f3 / mhz - 1.0).abs() < 0.03,
            "{standard:?} ch {ch}: −3 dB at {f3} MHz"
        );
        // The other channels are untouched.
        let other = (ch + 1) % 3;
        let db = gain_db(fmt, &s, other, mhz);
        assert!(db.abs() < 0.01, "ch {other}: {db} dB");
    }
}

/// The time (µs from 0H) where line `N` of channel `ch` crosses halfway from `a` to `b` V
/// between `from_us` and `to_us`, interpolated.
fn crossing(field: &AnalogField, ch: usize, from_us: f64, to_us: f64, a: f64, b: f64) -> f64 {
    let fs = Raster::new(*field.format()).unwrap().fs_mhz();
    let line = field.line(ch, N);
    let level = (a + b) / 2.0;
    let rising = b > a;
    let (i0, i1) = ((from_us * fs) as usize, (to_us * fs) as usize);
    for i in i0..i1 {
        let (x, y) = (f64::from(line[i]), f64::from(line[i + 1]));
        let crosses = if rising {
            x < level && y >= level
        } else {
            x > level && y <= level
        };
        if crosses {
            return (i as f64 + (level - x) / (y - x)) / fs;
        }
    }
    panic!("no crossing on channel {ch} in {from_us}–{to_us} µs");
}

/// The 50% points of the bar edges on channel `ch` (SMPTE bars, 525), where it changes by more
/// than 50 mV.
fn bar_edges(field: &AnalogField, ch: usize) -> Vec<f64> {
    let raster = Raster::new(*field.format()).unwrap();
    let w = analog_geometry(&raster).width_us / 7.0;
    let t0 = raster.active_start_us();
    (0..6)
        .filter_map(|k| {
            let (a, b) = (bar_volts(field, ch, k, 7), bar_volts(field, ch, k + 1, 7));
            let edge = t0 + (k + 1) as f64 * w;
            ((a - b).abs() > 0.05)
                .then(|| crossing(field, ch, edge - 0.4 * w, edge + 0.4 * w, a, b))
        })
        .collect()
}

/// #13's acceptance: a Pb/Pr skew shifts edges by the expected amount.
#[test]
fn skew_shifts_edges() {
    let input = render_field(
        &Pattern::SmpteBars,
        &format(LineStandard::Sd525, SignalForm::YPbPr),
        0,
    )
    .unwrap();
    for bandwidth in [None, Some(1.5)] {
        let mut base = spec(SignalForm::YPbPr);
        for c in &mut base.channels[1..] {
            c.bandwidth_mhz = bandwidth;
        }
        let mut skewed = base;
        skewed.channels[1].delay_ns = 100.0;
        skewed.channels[2].delay_ns = -40.0;
        let (a, b) = (run(&input, &base), run(&input, &skewed));
        for (ch, want_ns) in [(0, 0.0), (1, 100.0), (2, -40.0)] {
            let (ea, eb) = (bar_edges(&a, ch), bar_edges(&b, ch));
            assert!(!ea.is_empty() && ea.len() == eb.len(), "ch {ch}");
            for (x, y) in ea.iter().zip(&eb) {
                let ns = (y - x) * 1000.0;
                assert!(
                    (ns - want_ns).abs() < 2.0,
                    "{bandwidth:?} ch {ch}: {ns} ns, not {want_ns}"
                );
            }
        }
    }
}

#[test]
fn gain_scales_the_channel() {
    let input = render_field(
        &Pattern::SmpteBars,
        &format(LineStandard::Sd525, SignalForm::YPbPr),
        0,
    )
    .unwrap();
    let mut s = spec(SignalForm::YPbPr);
    s.channels[2].gain = 0.9;
    let out = run(&input, &s);
    for k in 0..7 {
        let (a, b) = (bar_volts(&input, 2, k, 7), bar_volts(&out, 2, k, 7));
        assert!((b - 0.9 * a).abs() < 1e-5, "bar {k}: {a} {b}");
        assert!((bar_volts(&out, 1, k, 7) - bar_volts(&input, 1, k, 7)).abs() < 1e-6);
    }
}

#[test]
fn cable_loss() {
    let fmt = format(LineStandard::Sd525, SignalForm::YPbPr);
    let input = render_field(&Pattern::SmpteBars, &fmt, 0).unwrap();
    // No length, no change.
    let none = ComponentSpec {
        cable: Some(Cable {
            kind: CableKind::Rg59,
            length_m: 0.0,
        }),
        ..spec(SignalForm::YPbPr)
    };
    let link = ComponentLink::new(fmt, &none).unwrap();
    assert!(link.passes_through());
    assert_eq!(link.process(&input, &seeder()).unwrap(), input);

    // 100 m of RG-59: the loss is α·L·√f, on every channel.
    let cable = Cable {
        kind: CableKind::Rg59,
        length_m: 100.0,
    };
    let s = ComponentSpec {
        cable: Some(cable),
        ..spec(SignalForm::YPbPr)
    };
    for ch in 0..3 {
        for f in [1.0, 3.0, 5.0] {
            let db = gain_db(fmt, &s, ch, f);
            let want = -cable.loss_db(f);
            assert!(
                (db - want).abs() < 0.2,
                "ch {ch} at {f} MHz: {db} vs {want}"
            );
        }
    }

    // A step: the 50% point stays put, and the tail settles as erfc(k/2√t), far slower than a
    // Gaussian with the same −3 dB bandwidth.
    let thin = Cable {
        kind: CableKind::ThinLead,
        length_m: 50.0,
    };
    let s = ComponentSpec {
        cable: Some(thin),
        ..spec(SignalForm::YPbPr)
    };
    let mut step = AnalogField::new(fmt, 0).unwrap();
    let spl = step.samples_per_line() as usize;
    let fs = Raster::new(fmt).unwrap().fs_mhz();
    let edge = N as usize * spl + spl / 2;
    for v in &mut step.channel_mut(0)[edge..] {
        *v = 0.5;
    }
    let out = run(&step, &s);
    let mid = spl as f64 / 2.0 / fs;
    let t50 = crossing(&out, 0, mid - 1.0, mid + 1.0, 0.0, 0.5);
    let t50_in = crossing(&step, 0, mid - 1.0, mid + 1.0, 0.0, 0.5);
    assert!(
        ((t50 - t50_in) * 1000.0).abs() < 2.0,
        "50% moved {} ns",
        (t50 - t50_in) * 1000.0
    );
    let f3 = (3.0 / thin.loss_db(1.0)).powi(2);
    let gauss = Lowpass::new(Shape::Gaussian, f3);
    for t in [0.5, 2.0, 8.0] {
        let i = edge + (t * fs) as usize;
        let short = 1.0 - f64::from(out.channel(0)[i]) / 0.5;
        // The input's edge is at t50_in; the link takes the cable's half-step time off.
        let after = (i - N as usize * spl) as f64 / fs - t50_in;
        let want = 1.0 - thin.step(after + thin.half_step_us());
        assert!(
            (short / want - 1.0).abs() < 0.15,
            "at {t} µs: {short} short, not {want}"
        );
        assert!(short > 1e-3);
        assert!(1.0 - gauss.step(t) < 1e-6);
    }
}

#[test]
fn noise_has_the_set_snr() {
    for (standard, band) in [(LineStandard::Sd625, 5.75), (I1080, 30.0)] {
        let fmt = format(standard, SignalForm::Rgb);
        let flat = Pattern::Flat {
            y: 0.5,
            pb: 0.0,
            pr: 0.0,
        };
        let input = if standard.is_hd() {
            hd_field(fmt, |_| [0.5; 3])
        } else {
            render_field(&flat, &fmt, 0).unwrap()
        };
        let s = ComponentSpec {
            snr_db: Some(42.0),
            ..spec(SignalForm::Rgb)
        };
        let out = run(&input, &s);
        let raster = Raster::new(fmt).unwrap();
        let w = raster.active_width_us();
        for ch in 0..3 {
            let lines: Vec<Line> = (60..160).map(|n| Line::from_field(&out, ch, n)).collect();
            let got = snr(&lines, 0.1 * w, 0.9 * w, band).unweighted_db;
            assert!((got - 42.0).abs() < 1.0, "{standard:?} ch {ch}: {got} dB");
        }
    }
}

/// Whether line `n` of channel `ch` is below −100 mV at `t_us`.
fn low(field: &AnalogField, ch: usize, n: u32, t_us: f64) -> bool {
    let fs = Raster::new(*field.format()).unwrap().fs_mhz();
    field.line(ch, n)[(t_us * fs) as usize] < -0.1
}

#[test]
fn sync_types() {
    let sd = render_field(
        &Pattern::SmpteBars,
        &format(LineStandard::Sd525, SignalForm::YPbPr),
        0,
    )
    .unwrap();
    let to = |form, sync| {
        let s = ComponentSpec {
            sync: Some(sync),
            ..spec(form)
        };
        run(&sd, &s)
    };
    // RGB with embedded sync on all three; sync on green on G only; RGBS on a fourth channel.
    for (sync, channels, count) in [
        (SyncType::Embedded, vec![0, 1, 2], 3),
        (SyncType::SyncOnGreen, vec![1], 3),
        (SyncType::Separate, vec![3], 4),
    ] {
        let out = to(SignalForm::Rgb, sync);
        assert_eq!(out.format().channel_count(), count);
        for ch in 0..count {
            assert_eq!(
                low(&out, ch, N, 2.0),
                channels.contains(&ch),
                "{sync:?} ch {ch}"
            );
        }
        let want = render_field(
            &Pattern::SmpteBars,
            &AnalogFormat {
                sync,
                ..format(LineStandard::Sd525, SignalForm::Rgb)
            },
            0,
        )
        .unwrap();
        assert!(max_diff(&out, &want, count) < 1e-3, "{sync:?}");
    }
    // RGBHV: H on every line (the vertical interval too), V over the broad pulses.
    let hv = to(SignalForm::Rgb, SyncType::SeparateHv);
    assert_eq!(hv.format().channel_count(), 5);
    for n in [0, 4, 8, N] {
        assert!(low(&hv, 3, n, 2.0), "H on line {n}");
    }
    for ch in 0..3 {
        assert!(!low(&hv, ch, 4, 2.0) && !low(&hv, ch, N, 2.0));
    }
    // 525 field 1: broad pulses on lines 4–6.
    assert!(low(&hv, 4, 4, 20.0) && low(&hv, 4, 5, 40.0));
    assert!(!low(&hv, 4, N, 20.0) && !low(&hv, 4, 10, 20.0));
    // Sync on green is RGB only.
    let s = ComponentSpec {
        sync: Some(SyncType::SyncOnGreen),
        ..spec(SignalForm::YPbPr)
    };
    assert!(ComponentLink::new(*sd.format(), &s).is_err());
    // HD: "embedded" is tri-level, on every channel.
    let hd = bars(format(I1080, SignalForm::Rgb));
    let s = ComponentSpec {
        sync: Some(SyncType::Embedded),
        ..spec(SignalForm::YPbPr)
    };
    let out = run(&hd, &s);
    assert_eq!(out.format().sync, SyncType::TriLevel);
    let want = bars(format(I1080, SignalForm::YPbPr));
    assert!(max_diff(&out, &want, 3) < 1e-3);
    // And back to RGBHV on HD.
    let s = ComponentSpec {
        sync: Some(SyncType::SeparateHv),
        ..spec(SignalForm::Rgb)
    };
    let out = run(&want, &s);
    assert_eq!(out.format().channel_count(), 5);
    assert!(
        max_diff(&out, &hd, 3) < 0.31,
        "the video channels lose their sync only"
    );
}

#[test]
fn pass_through_and_refusals() {
    let fmt = format(LineStandard::Sd625, SignalForm::YPbPr);
    let input = render_field(&Pattern::EbuBars, &fmt, 3).unwrap();
    let link = ComponentLink::new(fmt, &spec(SignalForm::YPbPr)).unwrap();
    assert!(link.passes_through());
    assert_eq!(link.format(), fmt);
    assert_eq!(link.process(&input, &seeder()).unwrap(), input);
    let mut s = spec(SignalForm::YPbPr);
    s.channels[0] = ChannelErrors {
        gain: 1.01,
        ..ChannelErrors::default()
    };
    assert!(!ComponentLink::new(fmt, &s).unwrap().passes_through());
    assert!(
        !ComponentLink::new(fmt, &spec(SignalForm::Rgb))
            .unwrap()
            .passes_through()
    );

    // Encoded inputs need a decoder.
    let cvbs = AnalogFormat::composite(mrvs_core::standards::ColorSystem::Pal, 4);
    let err = ComponentLink::new(cvbs, &spec(SignalForm::YPbPr)).unwrap_err();
    assert!(err.to_string().contains("convert.a2a"), "{err}");
    assert!(ComponentLink::new(fmt, &spec(SignalForm::Composite)).is_err());
    // Bandwidths the sample rate can't carry, negative gains and lengths.
    let mut s = spec(SignalForm::YPbPr);
    s.channels[0].bandwidth_mhz = Some(20.0);
    assert!(
        ComponentLink::new(
            AnalogFormat::component(LineStandard::Sd625, SignalForm::YPbPr, 4),
            &s
        )
        .is_err()
    );
    let mut s = spec(SignalForm::YPbPr);
    s.channels[1].gain = -1.0;
    assert!(ComponentLink::new(fmt, &s).is_err());
    let s = ComponentSpec {
        cable: Some(Cable {
            kind: CableKind::Rg6,
            length_m: -1.0,
        }),
        ..spec(SignalForm::YPbPr)
    };
    assert!(ComponentLink::new(fmt, &s).is_err());
}

#[test]
fn timing_offsets_are_carried() {
    let fmt = format(LineStandard::Sd625, SignalForm::YPbPr);
    let mut input = render_field(&Pattern::EbuBars, &fmt, 0).unwrap();
    for (n, o) in input.timing_offsets_mut().iter_mut().enumerate() {
        *o = (n % 3) as f32 * 0.25;
    }
    let mut s = spec(SignalForm::Rgb);
    s.channels[0].bandwidth_mhz = Some(4.0);
    let out = run(&input, &s);
    assert_eq!(out.timing_offsets(), input.timing_offsets());
}

/// Locks the link's output: the same on every machine and in every build. If a deliberate
/// change moves it, update `CHECKSUM` (the test prints the new value).
#[test]
fn deterministic_checksum() {
    const CHECKSUM: u64 = 0x492b_02a6_fb3d_0bdd;
    let fmt = format(LineStandard::Sd525, SignalForm::YPbPr);
    let mut all = Vec::new();
    for index in 0..2 {
        let input = render_field(&Pattern::SmpteBars, &fmt, index).unwrap();
        let mut s = ComponentSpec {
            form: SignalForm::Rgb,
            levels: None,
            sync: Some(SyncType::SyncOnGreen),
            channels: [ChannelErrors::default(); 3],
            shape: Shape::Gaussian,
            cable: Some(Cable {
                kind: CableKind::ThinLead,
                length_m: 15.0,
            }),
            bandwidth_share: None,
            snr_db: Some(46.0),
        };
        s.channels[0].bandwidth_mhz = Some(4.2);
        s.channels[1].delay_ns = 30.0;
        s.channels[2].gain = 0.95;
        let out = run(&input, &s);
        for ch in 0..out.format().channel_count() {
            all.extend_from_slice(out.channel(ch));
        }
    }
    let sum = mrvs_dsp::math::checksum(&all);
    println!("component link checksum: {sum:#018x}");
    assert_eq!(sum, CHECKSUM, "component link output changed: {sum:#018x}");
}

/// #142: a bandwidth share filters every channel at that share of the standard's band (Y 5.5
/// MHz on SD, 30 MHz on HD, Pb and Pr half), and a narrower channel bandwidth wins.
#[test]
fn a_bandwidth_share_follows_the_standard() {
    let cases = [
        (LineStandard::Sd625, 0, None, 2.75),
        (LineStandard::Sd625, 1, None, 1.375),
        (I1080, 0, None, 15.0),
        (I1080, 2, None, 7.5),
        (LineStandard::Sd625, 0, Some(2.0), 2.0),
        (LineStandard::Sd625, 0, Some(4.0), 2.75),
    ];
    for (standard, ch, own, mhz) in cases {
        let fmt = format(standard, SignalForm::YPbPr);
        let mut s = ComponentSpec {
            bandwidth_share: Some(0.5),
            ..spec(SignalForm::YPbPr)
        };
        s.channels[ch].bandwidth_mhz = own;
        let db = gain_db(fmt, &s, ch, mhz);
        assert!(
            (db + 3.0).abs() < 0.3,
            "{standard:?} ch {ch} at {mhz} MHz: {db} dB"
        );
    }
    let s = ComponentSpec {
        bandwidth_share: Some(1.5),
        ..spec(SignalForm::YPbPr)
    };
    let fmt = format(LineStandard::Sd625, SignalForm::YPbPr);
    assert!(ComponentLink::new(fmt, &s).is_err());
}
