//! Every measurement against an answer known analytically: a filter's designed response, noise of
//! known power, injected delays, non-linearities and timing errors.

use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm};
use mrvs_core::standards::{ColorSystem, LineStandard};
use mrvs_dsp::fir::Fir;
use mrvs_dsp::hilbert::Hilbert;
use mrvs_dsp::noise::white_gaussian;
use mrvs_dsp::resample::Interpolator;
use mrvs_dsp::response::FrequencyResponse;
use mrvs_measure::Line;
use mrvs_measure::measure::*;
use mrvs_video::colour::{Matrix, pbpr_to_uv};
use mrvs_video::generate::{DigitalRaster, analog_geometry, render_field, render_frame};
use mrvs_video::pattern::{Channel, Pattern};
use mrvs_video::raster::Raster;
use rand_pcg::Pcg64Mcg;
use rand_pcg::rand_core::SeedableRng;

/// Responses agree within 0.1 dB in the pass band, and within 0.002 of full amplitude (−54 dB)
/// in the stop band, where dB magnify tiny absolute errors.
fn close(measured_db: f64, expected_db: f64) -> bool {
    let lin = |db: f64| 10f64.powf(db / 20.0);
    (measured_db - expected_db).abs() < 0.1 || (lin(measured_db) - lin(expected_db)).abs() < 0.002
}

fn filtered(line: &Line, fir: &Fir) -> Line {
    Line::new(fir.apply_vec(&line.samples), line.fs_mhz, line.t0_us)
}

/// Middle rows of a digital frame of `pattern`.
fn digital_lines(pattern: &Pattern, raster: &str, plane: usize) -> (DigitalRaster, Vec<Line>) {
    let r = DigitalRaster::find(raster).unwrap();
    let frame = render_frame(pattern, &r, false, 10, 0).unwrap();
    let w = r.geometry().width_us;
    let lines = (200..208)
        .map(|row| Line::from_frame(&frame, plane, row, w))
        .collect();
    (r, lines)
}

#[test]
fn multiburst_and_sweep_match_a_designed_filter() {
    // Digital 576i (13.5 MHz) through a 4 MHz low-pass.
    let (r, lines) = digital_lines(&Pattern::Multiburst(Channel::Luma), "576i", 0);
    let g = r.geometry();
    let fs = r.fs_mhz * 1e6;
    let fir = Fir::lowpass(fs, 4.0e6, 1.5e6, 50.0);
    let out: Vec<Line> = lines.iter().map(|l| filtered(l, &fir)).collect();
    for (f, measured) in multiburst_response(&g, Channel::Luma, &out) {
        let expected = fir.magnitude_db(f * 1e6, fs);
        assert!(
            close(measured, expected),
            "multiburst {f} MHz: {measured:.3} vs {expected:.3} dB"
        );
    }
    let sweep = Pattern::Sweep {
        channel: Channel::Luma,
        max_mhz: 6.0,
    };
    let (_, lines) = digital_lines(&sweep, "576i", 0);
    // The sweep needs a response that changes slowly against the sweep rate (≈10 dB/MHz at
    // most); steeper ones are for the multiburst.
    let fir = Fir::lowpass(fs, 4.0e6, 3.0e6, 50.0);
    let out: Vec<Line> = lines.iter().map(|l| filtered(l, &fir)).collect();
    let freqs = [0.5, 1.0, 2.0, 3.0, 3.5, 4.0, 4.5, 5.0, 5.5];
    for (f, measured) in sweep_response(&g, Channel::Luma, 6.0, &out, &freqs) {
        let expected = fir.magnitude_db(f * 1e6, fs);
        assert!(
            close(measured, expected),
            "sweep {f} MHz: {measured:.3} vs {expected:.3} dB"
        );
    }
}

#[test]
fn sweep_on_an_analog_line_finds_the_minus_3db_point() {
    // NTSC composite at 54 MHz through a Gaussian low-pass that is −3 dB at 3 MHz.
    let fmt = AnalogFormat::composite(ColorSystem::NtscM, 4);
    let raster = Raster::new(fmt).unwrap();
    let g = analog_geometry(&raster);
    let sweep = Pattern::Sweep {
        channel: Channel::Luma,
        max_mhz: 6.0,
    };
    let field = render_field(&sweep, &fmt, 0).unwrap();
    let fs = raster.fs_mhz() * 1e6;
    let fir = mrvs_dsp::pulse::gaussian(fs, 3.0e6);
    let lines: Vec<Line> = (60..66)
        .map(|n| filtered(&Line::from_field(&field, 0, n), &fir))
        .collect();
    let freqs: Vec<f64> = (1..=55).map(|k| 0.1 * f64::from(k)).collect();
    let response = sweep_response(&g, Channel::Luma, 6.0, &lines, &freqs);
    for &(f, measured) in &response {
        let expected = fir.magnitude_db(f * 1e6, fs);
        assert!(
            close(measured, expected),
            "{f} MHz: {measured:.3} vs {expected:.3} dB"
        );
    }
    let f3 = minus_3db(&response).unwrap();
    assert!((f3 - 3.0).abs() < 0.05, "−3 dB at {f3} MHz");
    // A delayed system is found by its sweep all the same.
    let delayed: Vec<Line> = lines
        .iter()
        .map(|l| {
            let mut out = vec![0.0; l.len()];
            Interpolator::new().fractional_delay(&l.samples, 20.3, &mut out);
            Line::new(out, l.fs_mhz, l.t0_us)
        })
        .collect();
    for ((f, a), (_, b)) in
        response
            .iter()
            .zip(sweep_response(&g, Channel::Luma, 6.0, &delayed, &freqs))
    {
        assert!((a - b).abs() < 0.05, "{f} MHz delayed: {b} vs {a}");
    }
}

#[test]
fn chroma_multiburst_on_component() {
    let (r, lines) = digital_lines(&Pattern::Multiburst(Channel::Chroma), "480i", 1);
    let fs = r.fs_mhz * 1e6;
    // A chroma low-pass with its −6 dB point at 1.3 MHz (gentle: a filter with a long impulse
    // response smears the packets' edges into their flat middles).
    let fir = Fir::lowpass(fs, 1.3e6, 2.0e6, 40.0);
    let out: Vec<Line> = lines.iter().map(|l| filtered(l, &fir)).collect();
    let response = multiburst_response(&r.geometry(), Channel::Chroma, &out);
    for &(f, measured) in &response {
        let expected = fir.magnitude_db(f * 1e6, fs);
        assert!(
            close(measured, expected),
            "{f} MHz: {measured} vs {expected}"
        );
    }
    assert!(minus_3db(&response).is_some());
}

#[test]
fn unified_weighting_matches_its_published_factors() {
    // ITU-T J.61 (quoted in ITU-R F.1331): in a 5 MHz band, 7.4 dB for flat noise and 12.2 dB
    // for triangular noise.
    let factor = |power: i32| {
        let n = 100_000;
        let (mut plain, mut weighted) = (0.0, 0.0);
        for k in 0..n {
            let f = 5.0 * (f64::from(k) + 0.5) / f64::from(n);
            let p = f.powi(power);
            plain += p;
            weighted += p * 10f64.powf(-unified_weighting_db(f) / 10.0);
        }
        10.0 * (plain / weighted).log10()
    };
    assert!((factor(0) - 7.4).abs() < 0.05, "{}", factor(0));
    assert!((factor(2) - 12.2).abs() < 0.05, "{}", factor(2));
    assert!(unified_weighting_db(0.0).abs() < 1e-12);
}

#[test]
fn snr_of_white_noise() {
    let fs = 54.0;
    let sigma = 0.01f32;
    let mut rng = Pcg64Mcg::from_seed([3; 16]);
    let lines: Vec<Line> = (0..300)
        .map(|_| {
            let mut noise = vec![0.0f32; 3000];
            white_gaussian(&mut rng, sigma, &mut noise);
            let samples = noise.iter().map(|n| 0.5 + n).collect();
            Line::new(samples, fs, -5.0)
        })
        .collect();
    let b = 5.0;
    let s = snr(&lines, 0.5, 51.5, b);
    // White noise of variance σ² spread over fs/2; the band holds 2B/fs of it.
    let expected = -10.0 * (f64::from(sigma).powi(2) * 2.0 * b / fs).log10();
    assert!(
        (s.unweighted_db - expected).abs() < 0.2,
        "{s:?} vs {expected}"
    );
    let gain = s.weighted_db - s.unweighted_db;
    assert!(
        (gain - 7.36).abs() < 0.2,
        "weighting improves white noise by {gain} dB"
    );
}

#[test]
fn chroma_luma_delay_and_gain() {
    // Component: Pb delayed by a known fraction of a sample, and attenuated.
    let fmt = AnalogFormat::component(LineStandard::Sd525, SignalForm::YPbPr, 4);
    let raster = Raster::new(fmt).unwrap();
    let g = analog_geometry(&raster);
    let field = render_field(&Pattern::PulseBar, &fmt, 0).unwrap();
    let n = 80;
    let y = Line::from_field(&field, 0, n);
    let pb = Line::from_field(&field, 1, n);
    let ideal = chroma_luma_component(&g, &y, &pb);
    assert!(
        ideal.delay_ns.abs() < 0.5 && (ideal.gain - 1.0).abs() < 1e-3,
        "{ideal:?}"
    );
    let delay_samples = 2.7;
    let mut late = vec![0.0; pb.len()];
    Interpolator::new().fractional_delay(&pb.samples, delay_samples, &mut late);
    let late: Vec<f32> = late.iter().map(|v| v * 0.9).collect();
    let m = chroma_luma_component(&g, &y, &Line::new(late, pb.fs_mhz, pb.t0_us));
    let expected = 1000.0 * delay_samples / raster.fs_mhz();
    assert!(
        (m.delay_ns - expected).abs() < 2.0,
        "{m:?} vs {expected} ns"
    );
    assert!((m.gain - 0.9).abs() < 0.005, "{m:?}");

    // Composite: ideal, then with the chroma band delayed by 50 ns.
    for system in [ColorSystem::NtscM, ColorSystem::Pal] {
        let fmt = AnalogFormat::composite(system, 4);
        let raster = Raster::new(fmt).unwrap();
        let g = analog_geometry(&raster);
        let mut field = render_field(&Pattern::PulseBar, &fmt, 0).unwrap();
        let ideal = chroma_luma_composite(&g, &field, n);
        assert!(
            ideal.delay_ns.abs() < 2.0 && (ideal.gain - 1.0).abs() < 0.01,
            "{system:?}: {ideal:?}"
        );
        let fs = raster.fs_mhz();
        let line = field.line(0, n).to_vec();
        let low = Fir::lowpass(fs * 1e6, 2.0e6, 1.0e6, 70.0).apply_vec(&line);
        let high: Vec<f32> = line.iter().zip(&low).map(|(x, l)| x - l).collect();
        let mut late = vec![0.0; high.len()];
        Interpolator::new().fractional_delay(&high, 0.050 * fs, &mut late);
        for (o, (l, h)) in field.line_mut(0, n).iter_mut().zip(low.iter().zip(&late)) {
            *o = l + h;
        }
        let m = chroma_luma_composite(&g, &field, n);
        assert!((m.delay_ns - 50.0).abs() < 2.0, "{system:?}: {m:?}");
    }
}

#[test]
fn differential_gain_and_phase() {
    let steps = 5;
    let k = 0.02;
    let p_deg = 3.0;
    for system in [ColorSystem::NtscM, ColorSystem::Pal] {
        let fmt = AnalogFormat::composite(system, 4);
        let raster = Raster::new(fmt).unwrap();
        let g = analog_geometry(&raster);
        let modulated = Pattern::Staircase {
            steps,
            modulated: true,
        };
        let plain = Pattern::Staircase {
            steps,
            modulated: false,
        };
        let field = render_field(&modulated, &fmt, 0).unwrap();
        let lines: Vec<u32> = (60..64).collect();
        let ideal = dg_dp(&g, &[&field], &lines, steps);
        assert!(
            ideal.dg_percent < 0.05 && ideal.dp_deg < 0.05,
            "{system:?}: {ideal:?}"
        );

        let levels = fmt.levels;
        let span = levels.white_v - levels.black_v;
        let luma = render_field(&plain, &fmt, 0).unwrap();
        let hilbert = Hilbert::new(raster.fs_mhz() * 1e6, 0.5e6, 70.0);
        let distort = |gain: bool| -> AnalogField {
            let mut out = field.clone();
            for &n in &lines {
                let y = luma.line(0, n).to_vec();
                let c: Vec<f32> = field
                    .line(0, n)
                    .iter()
                    .zip(&y)
                    .map(|(a, b)| a - b)
                    .collect();
                let (mut re, mut im) = (vec![0.0; c.len()], vec![0.0; c.len()]);
                hilbert.analytic(&c, &mut re, &mut im, &mut Default::default());
                for (i, o) in out.line_mut(0, n).iter_mut().enumerate() {
                    let u = (f64::from(y[i]) - levels.black_v) / span;
                    let x = if gain {
                        // u' = u + k·u² on the whole signal: subcarrier gain 1 + 2k·Y.
                        let v = (f64::from(*o) - levels.black_v) / span;
                        levels.black_v + span * (v + k * v * v)
                    } else {
                        // Rotate the subcarrier by p·Y.
                        let phi = (p_deg * u).to_radians();
                        f64::from(y[i]) + f64::from(c[i]) * phi.cos() - f64::from(im[i]) * phi.sin()
                    };
                    *o = x as f32;
                }
            }
            out
        };
        let dg = dg_dp(&g, &[&distort(true)], &lines, steps);
        assert!(
            (dg.dg_percent - 200.0 * k).abs() < 0.05,
            "{system:?}: {dg:?}"
        );
        let dp = dg_dp(&g, &[&distort(false)], &lines, steps);
        assert!((dp.dp_deg - p_deg).abs() < 0.1, "{system:?}: {dp:?}");
        assert!(dp.dg_percent < 0.1, "{system:?}: {dp:?}");
    }
}

#[test]
fn pulse_and_bar() {
    let fmt = AnalogFormat::composite(ColorSystem::NtscM, 4);
    let raster = Raster::new(fmt).unwrap();
    let g = analog_geometry(&raster);
    let field = render_field(&Pattern::PulseBar, &fmt, 0).unwrap();
    let y = Line::from_field(&field, 0, 80);
    let ideal = pulse_bar(&g, &y);
    assert!((ideal.pulse_bar_ratio - 1.0).abs() < 2e-3, "{ideal:?}");
    assert!((ideal.had_ns - 250.0).abs() < 1.0, "{ideal:?}");
    assert!(ideal.tilt_percent.abs() < 0.01, "{ideal:?}");
    // A narrower bandwidth lowers the 2T pulse and widens it; the bar is unchanged.
    let fs = raster.fs_mhz() * 1e6;
    let soft = filtered(&y, &mrvs_dsp::pulse::gaussian(fs, 3.0e6));
    let m = pulse_bar(&g, &soft);
    assert!(m.pulse_bar_ratio < 0.95 && m.had_ns > 260.0, "{m:?}");
    assert!((m.k_pb_percent - 25.0 * (1.0 - m.pulse_bar_ratio)).abs() < 1e-9);
    // A level falling 2% across the bar.
    let l = Pattern::pulse_bar_layout(&g);
    let (a, b) = (l.bar.0 + l.rise_us + 1.25, l.bar.1 - l.rise_us - 1.25);
    let mut sloped = y.clone();
    for (i, v) in sloped.samples.iter_mut().enumerate() {
        let t = y.time_us(i);
        if t > l.bar.0 - 1.0 && t < l.bar.1 + 1.0 {
            *v -= (0.02 * (t - a) / (b - a)) as f32;
        }
    }
    let m = pulse_bar(&g, &sloped);
    assert!((m.tilt_percent - 2.0).abs() < 0.05, "{m:?}");
}

#[test]
fn timing_jitter() {
    let fmt = AnalogFormat::composite(ColorSystem::NtscM, 4);
    let mut field = render_field(&Pattern::Ramp, &fmt, 0).unwrap();
    let ideal = jitter(&[&field]);
    assert!(ideal.peak_to_peak_ns < 0.1, "{ideal:?}");
    assert!(ideal.lines > 230, "{ideal:?}");
    let ns_per_sample = 1000.0 / 54.0;
    // Carried offsets: ±0.5 samples on alternate lines.
    for (n, o) in field.timing_offsets_mut().iter_mut().enumerate() {
        *o = if n % 2 == 0 { 0.5 } else { -0.5 };
    }
    let m = jitter(&[&field]);
    assert!((m.line_to_line_ns - ns_per_sample).abs() < 0.1, "{m:?}");
    assert!((m.rms_ns - 0.5 * ns_per_sample).abs() < 0.1, "{m:?}");
    // Resampled: line 100's sync edge moved 0.25 samples later.
    field.timing_offsets_mut().fill(0.0);
    let spl = field.samples_per_line() as usize;
    let s = 100 * spl;
    let window = field.channel(0)[s - 200..s + 200].to_vec();
    let mut moved = vec![0.0; window.len()];
    Interpolator::new().fractional_delay(&window, 0.25, &mut moved);
    field.channel_mut(0)[s - 150..s + 150].copy_from_slice(&moved[50..350]);
    let points = zero_h(&field);
    let at = |n: u32| points.iter().find(|p| p.0 == n).unwrap().1;
    assert!((at(100) - 0.25).abs() < 0.01, "{}", at(100));
    assert!(at(99).abs() < 0.01 && at(101).abs() < 0.01);
}

#[test]
fn bar_vectors_land_on_their_targets() {
    let fmt = AnalogFormat::composite(ColorSystem::Pal, 4);
    let raster = Raster::new(fmt).unwrap();
    let g = analog_geometry(&raster);
    let field = render_field(&Pattern::EbuBars, &fmt, 1).unwrap();
    let colours = [
        [1.0, 1.0, 1.0],
        [0.75, 0.75, 0.0],
        [0.0, 0.75, 0.75],
        [0.0, 0.75, 0.0],
        [0.75, 0.0, 0.75],
        [0.75, 0.0, 0.0],
        [0.0, 0.0, 0.75],
    ];
    for n in [100, 101] {
        for (v, rgb) in bar_vectors(&g, &field, n, 8).iter().zip(colours) {
            let [y, pb, pr] = Matrix::BT601.to_ypbpr(rgb);
            let (u, w) = pbpr_to_uv(pb, pr);
            assert!((v.luma - y).abs() < 1e-4, "{v:?} vs {rgb:?}");
            assert!(
                (v.u - u).abs() < 1e-4 && (v.v - w).abs() < 1e-4,
                "{v:?} vs {rgb:?}"
            );
        }
    }
}
