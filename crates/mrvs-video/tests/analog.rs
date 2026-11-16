//! The analog generator against the standards: burst phase and amplitude, the NTSC 4-field and
//! PAL 8-field sequences, and colour bars decoded by exact demodulation. Plus a checksum that
//! locks the generator's output on every platform.

use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm};
use mrvs_core::standards::{ColorSystem, LineStandard};
use mrvs_video::colour::{Matrix, pbpr_to_uv};
use mrvs_video::encode::v_switch;
use mrvs_video::generate::{analog_geometry, render_field};
use mrvs_video::pattern::Pattern;
use mrvs_video::raster::Raster;

/// Least-squares fit of `a + b·sin(2πφ) + c·cos(2πφ)` over samples `range` of field line `n`,
/// with φ the exact subcarrier phase. Returns (DC, U-axis, V-axis) components.
fn demodulate(field: &AnalogField, ch: usize, n: u32, range: std::ops::Range<u32>) -> [f64; 3] {
    let system = field.format().color_system.unwrap();
    let spl = field.samples_per_line();
    let abs = field.absolute_line(n);
    let line = field.line(ch, n);
    let mut m = [[0.0f64; 3]; 3];
    let mut r = [0.0f64; 3];
    for i in range {
        let phi = system.subcarrier_phase_at(abs, i, spl).unwrap() * std::f64::consts::TAU;
        let basis = [1.0, phi.sin(), phi.cos()];
        let x = f64::from(line[i as usize]);
        for j in 0..3 {
            r[j] += basis[j] * x;
            for k in 0..3 {
                m[j][k] += basis[j] * basis[k];
            }
        }
    }
    solve3(m, r)
}

fn solve3(mut m: [[f64; 3]; 3], mut r: [f64; 3]) -> [f64; 3] {
    for col in 0..3 {
        let pivot = (col..3)
            .max_by(|a, b| m[*a][col].abs().total_cmp(&m[*b][col].abs()))
            .unwrap();
        m.swap(col, pivot);
        r.swap(col, pivot);
        for row in 0..3 {
            if row != col {
                let f = m[row][col] / m[col][col];
                for k in 0..3 {
                    m[row][k] -= f * m[col][k];
                }
                r[row] -= f * r[col];
            }
        }
    }
    [r[0] / m[0][0], r[1] / m[1][1], r[2] / m[2][2]]
}

fn samples(raster: &Raster, from_us: f64, to_us: f64) -> std::ops::Range<u32> {
    (from_us * raster.fs_mhz()) as u32..(to_us * raster.fs_mhz()) as u32
}

#[test]
fn burst_amplitude_and_phase() {
    for (system, amplitude) in [
        (ColorSystem::NtscM, 20.0 / 140.0),
        (ColorSystem::Pal, 0.15),
        (ColorSystem::PalM, 20.0 / 140.0),
        (ColorSystem::PalN, 0.15),
        (ColorSystem::Pal60, 0.15),
        (ColorSystem::Ntsc443, 20.0 / 140.0),
        (ColorSystem::Ntsc50, 20.0 / 140.0),
    ] {
        let fmt = AnalogFormat::composite(system, 4);
        let raster = Raster::new(fmt).unwrap();
        let field = render_field(&Pattern::Ramp, &fmt, 0).unwrap();
        let spec = system.burst().unwrap();
        let fsc = system.fsc().unwrap().to_f64() / 1e6;
        // The flat part of the burst.
        let range = samples(
            &raster,
            spec.start_us + 0.5,
            spec.start_us + spec.cycles / fsc - 0.5,
        );
        for n in [40, 41] {
            let [dc, u, v] = demodulate(&field, 0, n, range.clone());
            let amp = (u * u + v * v).sqrt();
            let angle = v.atan2(u).to_degrees().rem_euclid(360.0);
            let expected =
                mrvs_video::encode::burst_angle_deg(system, field.absolute_line(n)).unwrap();
            assert!(dc.abs() < 1e-4, "{system:?}: burst sits on blanking ({dc})");
            assert!((amp / amplitude - 1.0).abs() < 1e-3, "{system:?}: {amp}");
            assert!(
                (angle - expected).abs() < 0.05,
                "{system:?} line {n}: {angle}° vs {expected}°"
            );
        }
    }
}

#[test]
fn colour_field_sequences() {
    let bars = Pattern::SmpteBars;
    let ntsc = AnalogFormat::composite(ColorSystem::NtscM, 4);
    let f = |fmt: &AnalogFormat, k| render_field(&bars, fmt, k).unwrap();
    // NTSC repeats every 4 fields; 2 fields on, the subcarrier is inverted.
    assert_eq!(f(&ntsc, 0).channel(0), f(&ntsc, 4).channel(0));
    assert_ne!(f(&ntsc, 0).channel(0), f(&ntsc, 2).channel(0));
    // PAL (with its 25 Hz offset) repeats every 8 fields, not 4.
    let pal = AnalogFormat::composite(ColorSystem::Pal, 4);
    assert_eq!(f(&pal, 1).channel(0), f(&pal, 9).channel(0));
    assert_ne!(f(&pal, 1).channel(0), f(&pal, 5).channel(0));
    // SCH: the burst phase relative to 0H follows the field sequence.
    let raster = Raster::new(ntsc).unwrap();
    let spec = ColorSystem::NtscM.burst().unwrap();
    let range = samples(&raster, spec.start_us + 0.5, spec.start_us + 2.0);
    let (f0, f2) = (f(&ntsc, 0), f(&ntsc, 2));
    // Relative to the subcarrier the burst is the same (180°) ...
    let a = demodulate(&f0, 0, 40, range.clone());
    let b = demodulate(&f2, 0, 40, range.clone());
    assert!((a[1] - b[1]).abs() < 1e-6 && (a[2] - b[2]).abs() < 1e-6);
    // ... but relative to 0H it is inverted one frame later.
    for i in range {
        let (x, y) = (f0.line(0, 40)[i as usize], f2.line(0, 40)[i as usize]);
        assert!((x + y).abs() < 1e-5, "sample {i}: {x} vs {y}");
    }
}

#[test]
fn composite_bars_decode_to_their_targets() {
    for system in [
        ColorSystem::NtscM,
        ColorSystem::Pal,
        ColorSystem::Pal60,
        ColorSystem::Ntsc443,
        ColorSystem::Ntsc50,
    ] {
        let fmt = AnalogFormat::composite(system, 4);
        let raster = Raster::new(fmt).unwrap();
        let g = analog_geometry(&raster);
        let field = render_field(&Pattern::SmpteBars, &fmt, 0).unwrap();
        let levels = fmt.levels;
        let span = levels.white_v - levels.black_v;
        let bw = g.width_us / 7.0;
        let colours = [
            [0.75, 0.75, 0.75],
            [0.75, 0.75, 0.0],
            [0.0, 0.75, 0.75],
            [0.0, 0.75, 0.0],
            [0.75, 0.0, 0.75],
            [0.75, 0.0, 0.0],
            [0.0, 0.0, 0.75],
        ];
        // A line in the top two thirds of the picture.
        let n = 80;
        let switch = v_switch(system, field.absolute_line(n));
        for (k, rgb) in colours.iter().enumerate() {
            let centre = raster.active_start_us() + (k as f64 + 0.5) * bw;
            let range = samples(&raster, centre - 2.5, centre + 2.5);
            let [dc, u, v] = demodulate(&field, 0, n, range);
            let [y, pb, pr] = Matrix::BT601.to_ypbpr(*rgb);
            let (eu, ev) = pbpr_to_uv(pb, pr);
            let (eu, ev) = (eu * span, ev * span * switch);
            assert!(
                (dc - (levels.black_v + span * y)).abs() < 1e-4,
                "{system:?} bar {k}: luma"
            );
            let (amp, eamp) = ((u * u + v * v).sqrt(), (eu * eu + ev * ev).sqrt());
            if eamp > 1e-9 {
                assert!(
                    (amp / eamp - 1.0).abs() < 1e-3,
                    "{system:?} bar {k}: {amp} vs {eamp}"
                );
                let d = (v.atan2(u) - ev.atan2(eu)).to_degrees();
                let d = (d + 180.0).rem_euclid(360.0) - 180.0;
                assert!(d.abs() < 0.1, "{system:?} bar {k}: phase off by {d}°");
            } else {
                assert!(amp < 1e-4);
            }
        }
    }
}

#[test]
fn every_form_renders() {
    for standard in [LineStandard::Sd525, LineStandard::Sd625] {
        for form in [SignalForm::YPbPr, SignalForm::Rgb] {
            let fmt = AnalogFormat::component(standard, form, 2);
            for k in 0..2 {
                let f = render_field(&Pattern::SmpteBars, &fmt, k).unwrap();
                assert_eq!(f.format().channel_count(), 3);
            }
        }
    }
    let svideo = AnalogFormat {
        form: SignalForm::SVideo,
        ..AnalogFormat::composite(ColorSystem::NtscJ, 2)
    };
    let f = render_field(&Pattern::EbuBars, &svideo, 0).unwrap();
    // Y has sync, C has none but carries burst.
    assert!(f.line(0, 40).iter().any(|v| *v < -0.25));
    let raster = Raster::new(svideo).unwrap();
    let tip = samples(&raster, 0.5, 4.0);
    assert!(
        f.line(1, 40)[tip.start as usize..tip.end as usize]
            .iter()
            .all(|v| v.abs() < 1e-6)
    );
    assert!(f.line(1, 40).iter().any(|v| *v > 0.1));
}

/// Locks the generator's output: the same on every machine and in every build. If a deliberate
/// change moves it, update the value (the test prints the new one).
#[test]
fn generator_checksum() {
    let mut all = Vec::new();
    let patterns = [
        Pattern::SmpteBars,
        Pattern::PulseBar,
        Pattern::Staircase {
            steps: 5,
            modulated: true,
        },
        Pattern::ZonePlate {
            h_mhz: 4.0,
            v_cph: 200.0,
            speed: 0.25,
        },
    ];
    for system in [ColorSystem::NtscM, ColorSystem::Pal] {
        let fmt = AnalogFormat::composite(system, 4);
        for p in &patterns {
            all.extend_from_slice(render_field(p, &fmt, 1).unwrap().channel(0));
        }
    }
    let r = mrvs_video::generate::DigitalRaster::find("1080i50").unwrap();
    let frame = mrvs_video::generate::render_frame(
        &Pattern::MovingEdges { speed_us: 0.5 },
        &r,
        false,
        10,
        3,
    )
    .unwrap();
    for p in 0..3 {
        all.extend_from_slice(frame.plane(p).data());
    }
    let sum = mrvs_dsp::math::checksum(&all);
    println!("generator checksum: {sum:#018x}");
    assert_eq!(sum, 0xe1c0f887498f5fe5);
}

#[test]
fn rendered_sync_puts_0h_at_sample_0() {
    for (system, width_us) in [(ColorSystem::NtscM, 4.7), (ColorSystem::Pal, 4.7)] {
        let fmt = AnalogFormat::composite(system, 4);
        let raster = Raster::new(fmt).unwrap();
        let field = render_field(&Pattern::Ramp, &fmt, 0).unwrap();
        let line = field.line(0, 40);
        let half = fmt.levels.sync_tip_v / 2.0;
        assert!(
            (f64::from(line[0]) - half).abs() < 1e-4,
            "{system:?}: {}",
            line[0]
        );
        // The trailing edge's 50% crossing, interpolated.
        let i = line
            .iter()
            .skip(10)
            .position(|v| f64::from(*v) > half)
            .unwrap()
            + 10;
        let (a, b) = (f64::from(line[i - 1]), f64::from(line[i]));
        let crossing = (i - 1) as f64 + (half - a) / (b - a);
        let expected = width_us * raster.fs_mhz();
        assert!(
            (crossing - expected).abs() < 0.1,
            "{system:?}: {crossing} vs {expected}"
        );
    }
}
