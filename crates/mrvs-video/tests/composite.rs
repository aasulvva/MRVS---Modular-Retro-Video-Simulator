//! The composite and S-Video encoder against the ideal encoder and the standards: 75% bars on a
//! vectorscope (#11's acceptance), burst phase and SC/H over the NTSC 4-field and PAL 8-field
//! sequences, the filter bandwidths, the errors, encoded inputs, B/W (#64's acceptance: no
//! burst on the full raster, no chroma), and a checksum.

use mrvs_core::graph::NodeId;
use mrvs_core::module::Seeder;
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm};
use mrvs_core::standards::{ColorSystem, HdRate, LineStandard, SampleRate};
use mrvs_measure::Line;
use mrvs_measure::measure::{
    Vector, chroma_luma_composite, demodulate, fit_tone, least_squares, sch_phase, snr,
};
use mrvs_video::colour::{iq_to_uv, uv_to_pbpr};
use mrvs_video::composite::{Axes, Encoder, EncoderSpec, Errors};
use mrvs_video::generate::{analog_geometry, render_field};
use mrvs_video::pattern::Pattern;
use mrvs_video::raster::Raster;

const ALL: [ColorSystem; 8] = [
    ColorSystem::NtscM,
    ColorSystem::NtscJ,
    ColorSystem::Pal,
    ColorSystem::PalM,
    ColorSystem::PalN,
    ColorSystem::Pal60,
    ColorSystem::Ntsc443,
    ColorSystem::Ntsc50,
];

fn seeder() -> Seeder {
    Seeder::new(7, NodeId(1))
}

fn component(system: ColorSystem, form: SignalForm) -> AnalogFormat {
    AnalogFormat::component(system.line_standard(), form, 4)
}

/// The ideal encoder's output: the reference.
fn ideal(system: ColorSystem, form: SignalForm) -> AnalogFormat {
    AnalogFormat {
        form,
        ..AnalogFormat::composite(system, 4)
    }
}

fn bars_of(system: ColorSystem) -> Pattern {
    match system.line_standard() {
        LineStandard::Sd525 => Pattern::SmpteBars,
        _ => Pattern::EbuBars,
    }
}

fn spec(system: ColorSystem, form: SignalForm) -> EncoderSpec {
    EncoderSpec {
        system: Some(system),
        ..EncoderSpec::new(form)
    }
}

fn encode(input: &AnalogField, spec: &EncoderSpec) -> AnalogField {
    Encoder::new(*input.format(), spec)
        .unwrap()
        .process(input, &seeder())
        .unwrap()
}

/// The first seven bars' vectors on line `n` of channel `ch`, over the middle 60% of each bar
/// (SMPTE bars have seven, EBU bars eight).
fn bars(field: &AnalogField, ch: usize, n: u32) -> Vec<Vector> {
    let raster = Raster::new(*field.format()).unwrap();
    let count = match field.format().line_standard {
        LineStandard::Sd525 => 7.0,
        _ => 8.0,
    };
    let w = analog_geometry(&raster).width_us / count;
    (0..7)
        .map(|k| {
            let centre = (k as f64 + 0.5) * w;
            demodulate(field, ch, n, centre - 0.3 * w, centre + 0.3 * w)
        })
        .collect()
}

fn angle_diff(a: f64, b: f64) -> f64 {
    (a - b + 180.0).rem_euclid(360.0) - 180.0
}

#[test]
fn bars_land_on_their_targets() {
    // #11's acceptance: 75% bars within 2° and 2% of the ideal encoder, whatever the system,
    // input form and output form.
    for system in ALL {
        let pattern = bars_of(system);
        for input_form in [SignalForm::YPbPr, SignalForm::Rgb] {
            let input = render_field(&pattern, &component(system, input_form), 0).unwrap();
            for form in [SignalForm::Composite, SignalForm::SVideo] {
                let out = encode(&input, &spec(system, form));
                let reference = render_field(&pattern, &ideal(system, form), 0).unwrap();
                let n = out.line_count() / 3;
                let ch = usize::from(form == SignalForm::SVideo);
                let got = bars(&out, ch, n);
                let want = bars(&reference, ch, n);
                for (k, (g, w)) in got.iter().zip(&want).enumerate() {
                    let what = format!("{system:?} {input_form:?} → {form:?} bar {k}");
                    if w.amplitude() > 0.01 {
                        assert!(
                            (g.amplitude() / w.amplitude() - 1.0).abs() < 0.02,
                            "{what}: {} vs {}",
                            g.amplitude(),
                            w.amplitude()
                        );
                        let d = angle_diff(g.angle_deg(), w.angle_deg());
                        assert!(d.abs() < 2.0, "{what}: {d}°");
                    } else {
                        assert!(g.amplitude() < 0.005, "{what}: {}", g.amplitude());
                    }
                }
                // Luma (with setup), on the luma channel.
                let luma_got = bars(&out, 0, n);
                let luma_want = bars(&reference, 0, n);
                for (k, (g, w)) in luma_got.iter().zip(&luma_want).enumerate() {
                    assert!(
                        (g.luma - w.luma).abs() < 0.01,
                        "{system:?} {input_form:?} → {form:?} bar {k} luma: {} vs {}",
                        g.luma,
                        w.luma
                    );
                }
            }
        }
    }
}

/// The burst's vector on line `n` (in luma units) and its expected angle.
fn burst(field: &AnalogField, n: u32) -> (Vector, f64) {
    let system = field.format().color_system.unwrap();
    let spec = system.burst().unwrap();
    let raster = Raster::new(*field.format()).unwrap();
    let fsc = system.fsc().unwrap().to_f64() / 1e6;
    let a = raster.active_start_us();
    let ch = usize::from(field.format().form == SignalForm::SVideo);
    let v = demodulate(
        field,
        ch,
        n,
        spec.start_us + 0.4 - a,
        spec.start_us + spec.cycles / fsc - 0.4 - a,
    );
    let abs = field.absolute_line(n);
    let angle = mrvs_video::encode::burst_angle_deg(system, abs).unwrap();
    // `demodulate` undoes PAL's V switch, which mirrors −V lines' burst (225° → 135°).
    let angle = if mrvs_video::encode::v_switch(system, abs) < 0.0 {
        360.0 - angle
    } else {
        angle
    };
    (v, angle)
}

#[test]
fn burst_and_sch_over_the_colour_field_sequences() {
    // #11's acceptance: burst phase and the SC/H relationship over 4 (NTSC) and 8 (PAL) fields.
    for (system, fields) in [(ColorSystem::NtscM, 4), (ColorSystem::Pal, 8)] {
        let levels = AnalogFormat::composite(system, 4).levels;
        let span = levels.white_v - levels.black_v;
        let cpl = system.cycles_per_line().unwrap();
        let amplitude = system.burst().unwrap().amplitude_pp_v / 2.0 / span;
        let grey = Pattern::Flat {
            y: 0.5,
            pb: 0.0,
            pr: 0.0,
        };
        let mut sequence = Vec::new();
        for k in 0..fields + 1 {
            let input = render_field(&grey, &component(system, SignalForm::YPbPr), k).unwrap();
            let out = encode(&input, &spec(system, SignalForm::Composite));
            let raster = Raster::new(*out.format()).unwrap();
            let mut measured = 0;
            for n in 1..out.line_count() {
                let Some(sch) = sch_phase(&out, n) else {
                    continue;
                };
                measured += 1;
                // The burst is at its angle and amplitude against the exact subcarrier ...
                let (v, angle) = burst(&out, n);
                assert!((v.amplitude() / amplitude - 1.0).abs() < 0.01, "{system:?}");
                assert!(angle_diff(v.angle_deg(), angle).abs() < 0.5, "{system:?}");
                // ... and against the sync edge, independently of the phase table: the +U
                // reference at 0H advances by the cycles per line from 0° at the stream's first
                // line (SMPTE 170M field I / EBU field 1).
                let abs = out.absolute_line(n) as f64;
                let want = (abs * cpl).fract() * 360.0;
                assert!(
                    angle_diff(sch, want).abs() < 1.0,
                    "{system:?} field {k} line {n}: SC/H {sch}° vs {want}°"
                );
                // SMPTE 170M: field I's line 10 starts its burst with a positive-going zero
                // crossing, so the burst-locked sine (the reference + 180°) is at 0° at 0H.
                if system == ColorSystem::NtscM && k == 0 && raster.frame_line(0, n) == 10 {
                    assert!(angle_diff(sch + 180.0, 0.0).abs() < 1.0, "{sch}");
                }
            }
            assert!(measured > 200, "{system:?}: {measured} lines with burst");
            sequence.push(out);
        }
        // The sequence repeats after 4 (NTSC) or 8 (PAL) fields and is inverted half way.
        let same = |a: &AnalogField, b: &AnalogField| a.channel(0) == b.channel(0);
        assert!(same(&sequence[0], &sequence[fields as usize]), "{system:?}");
        assert!(
            !same(&sequence[0], &sequence[fields as usize / 2]),
            "{system:?}"
        );
    }
}

#[test]
fn hybrids_keep_their_subcarrier() {
    // PAL-60, NTSC-4.43 and NTSC-50: the burst is at the hybrid's own subcarrier frequency and
    // angle, and the phase runs on continuously from field to field.
    for system in [
        ColorSystem::Pal60,
        ColorSystem::Ntsc443,
        ColorSystem::Ntsc50,
    ] {
        let fsc = system.fsc().unwrap().to_f64() / 1e6;
        let cpl = system.cycles_per_line().unwrap();
        for k in 0..3 {
            let input =
                render_field(&Pattern::Ramp, &component(system, SignalForm::YPbPr), k).unwrap();
            let out = encode(&input, &spec(system, SignalForm::Composite));
            let raster = Raster::new(*out.format()).unwrap();
            let n = 40;
            // The frequency, fitted over a long stretch of flat colour.
            let colour = Pattern::Flat {
                y: 0.5,
                pb: 0.2,
                pr: 0.0,
            };
            let flat = render_field(&colour, &component(system, SignalForm::YPbPr), k).unwrap();
            let cvbs = encode(&flat, &spec(system, SignalForm::Composite));
            let line = Line::from_field_with(&raster, &cvbs, 0, n);
            let best = [-0.05, 0.0, 0.05]
                .map(|d| mrvs_measure::measure::fit_tone(&line, 5.0, 45.0, fsc + d).amplitude);
            assert!(best[1] > 2.0 * best[0].max(best[2]), "{system:?}: {best:?}");
            let (v, angle) = burst(&out, n);
            assert!(angle_diff(v.angle_deg(), angle).abs() < 0.5, "{system:?}");
            let sch = sch_phase(&out, n).unwrap();
            let want = (out.absolute_line(n) as f64 * cpl).fract() * 360.0;
            assert!(
                angle_diff(sch, want).abs() < 1.0,
                "{system:?} field {k}: {sch} vs {want}"
            );
        }
    }
}

/// A component field with Y 0.5 and a colour-difference tone of frequency `f_mhz` and amplitude
/// 0.1 (in U/V units) on the axis at `axis_deg` (0° U, 90° V, 33° Q, 123° I), or a luma tone of
/// amplitude 0.2 when `axis_deg` is `None`.
fn tone_field(system: ColorSystem, f_mhz: f64, axis_deg: Option<f64>) -> AnalogField {
    let fmt = component(system, SignalForm::YPbPr);
    let raster = Raster::new(fmt).unwrap();
    let mut field = AnalogField::new(fmt, 0).unwrap();
    let span = fmt.levels.white_v - fmt.levels.black_v;
    for n in 0..field.line_count() {
        let Some(active) = raster.active(raster.frame_line(0, n)) else {
            continue;
        };
        for i in raster.gate_samples(&active) {
            let t = raster.time_us(i);
            let g = raster.gate(&active, t);
            let s = libm::sin(std::f64::consts::TAU * f_mhz * t);
            let (y, pb, pr) = match axis_deg {
                None => (0.5 + 0.2 * s, 0.0, 0.0),
                Some(axis) => {
                    let a = axis.to_radians();
                    let (pb, pr) = uv_to_pbpr(0.1 * s * a.cos(), 0.1 * s * a.sin());
                    (0.5, pb, pr)
                }
            };
            for (ch, v) in [y, pb, pr].into_iter().enumerate() {
                field.line_mut(ch, n)[i as usize] = (g * span * v) as f32;
            }
        }
    }
    raster.write_sync(&mut field);
    field
}

/// The amplitude of a chroma tone at `f_mhz` on the axis at `axis_deg`, on S-Video C, line
/// 100, over the middle of the picture.
fn chroma_tone(out: &AnalogField, f_mhz: f64, axis_deg: f64) -> f64 {
    let system = out.format().color_system.unwrap();
    let raster = Raster::new(*out.format()).unwrap();
    let n = 100;
    let abs = out.absolute_line(n);
    let spl = out.samples_per_line();
    let line = out.line(1, n);
    let span = out.format().levels.white_v - out.format().levels.black_v;
    let a = raster.active_start_us();
    let from = ((a + 10.0) * raster.fs_mhz()) as u32;
    let to = ((a + 40.0) * raster.fs_mhz()) as u32;
    let [p, q] = least_squares((from..to).map(|i| {
        let t = raster.time_us(i);
        let phi = system.subcarrier_phase_at(abs, i, spl).unwrap();
        let carrier = libm::sin(std::f64::consts::TAU * phi + axis_deg.to_radians());
        let w = std::f64::consts::TAU * f_mhz * t;
        (
            [libm::sin(w) * carrier, libm::cos(w) * carrier],
            f64::from(line[i as usize]) / span,
        )
    }));
    libm::hypot(p, q) / 0.1
}

fn db(x: f64) -> f64 {
    20.0 * libm::log10(x)
}

#[test]
fn chroma_and_luma_bandwidths() {
    let svideo = |system| spec(system, SignalForm::SVideo);
    // Equiband U/V at 1.3 MHz: −3 dB at 1.3 MHz, flat at 0.2 MHz.
    for system in [ColorSystem::NtscM, ColorSystem::Pal] {
        for axis in [0.0, 90.0] {
            if system == ColorSystem::Pal && axis == 90.0 {
                continue; // V is switched line by line; the U axis is enough here.
            }
            let at = |f| {
                chroma_tone(
                    &encode(&tone_field(system, f, Some(axis)), &svideo(system)),
                    f,
                    axis,
                )
            };
            assert!(
                db(at(0.2)).abs() < 0.1,
                "{system:?} {axis}°: {}",
                db(at(0.2))
            );
            assert!(
                (db(at(1.3)) + 3.0).abs() < 0.2,
                "{system:?} {axis}°: {}",
                db(at(1.3))
            );
        }
    }
    // NTSC I/Q: I at 1.3 MHz, Q at 0.5 MHz.
    let iq = EncoderSpec {
        axes: Axes::Iq,
        ..svideo(ColorSystem::NtscM)
    };
    let at = |f, axis| {
        chroma_tone(
            &encode(&tone_field(ColorSystem::NtscM, f, Some(axis)), &iq),
            f,
            axis,
        )
    };
    assert!(
        (db(at(1.3, 123.0)) + 3.0).abs() < 0.2,
        "I: {}",
        db(at(1.3, 123.0))
    );
    assert!(
        (db(at(0.5, 33.0)) + 3.0).abs() < 0.2,
        "Q: {}",
        db(at(0.5, 33.0))
    );
    // I/Q round trip at low frequencies is lossless.
    let (u, v) = iq_to_uv(0.0, 1.0);
    assert!((libm::atan2(v, u).to_degrees() - 33.0).abs() < 1e-9);

    // Luma: a 4.2 MHz low-pass, and the notch at fsc.
    let luma = |spec: &EncoderSpec, system: ColorSystem, f: f64| {
        let out = encode(&tone_field(system, f, None), spec);
        let raster = Raster::new(*out.format()).unwrap();
        let line = Line::from_field_with(&raster, &out, 0, 100);
        mrvs_measure::measure::fit_tone(&line, 10.0, 40.0, f).amplitude / 0.2
    };
    let lp = EncoderSpec {
        luma_bandwidth_mhz: Some(4.2),
        ..svideo(ColorSystem::NtscM)
    };
    assert!((db(luma(&lp, ColorSystem::NtscM, 4.2)) + 3.0).abs() < 0.2);
    assert!(db(luma(&lp, ColorSystem::NtscM, 0.5)).abs() < 0.1);
    for system in [ColorSystem::NtscM, ColorSystem::Pal] {
        let notch = EncoderSpec {
            luma_notch: true,
            ..svideo(system)
        };
        let fsc = system.fsc().unwrap().to_f64() / 1e6;
        let depth = db(luma(&notch, system, fsc));
        assert!(depth < -20.0, "{system:?}: {depth} dB at fsc");
        assert!(db(luma(&notch, system, 0.5)).abs() < 0.2);
    }
}

/// The encoded SMPTE/EBU bars of `system` with `errors`.
fn bars_with(system: ColorSystem, form: SignalForm, errors: Errors) -> AnalogField {
    let input = render_field(&bars_of(system), &component(system, SignalForm::YPbPr), 0).unwrap();
    encode(
        &input,
        &EncoderSpec {
            errors,
            ..spec(system, form)
        },
    )
}

#[test]
fn errors_change_what_they_say() {
    let system = ColorSystem::NtscM;
    let form = SignalForm::Composite;
    let clean = bars_with(system, form, Errors::default());
    let n = 80;
    let base = bars(&clean, 0, n);
    // Hue +10°: every vector turns by 10°. Chroma 80%: amplitudes drop by 20%.
    let turned = bars(
        &bars_with(
            system,
            form,
            Errors {
                hue_deg: 10.0,
                chroma_level: 0.8,
                ..Errors::default()
            },
        ),
        0,
        n,
    );
    for (k, (a, b)) in base.iter().zip(&turned).enumerate().skip(1) {
        assert!(
            (angle_diff(b.angle_deg(), a.angle_deg()) - 10.0).abs() < 0.1,
            "bar {k}"
        );
        assert!(
            (b.amplitude() / a.amplitude() - 0.8).abs() < 0.005,
            "bar {k}"
        );
    }
    // Burst at half level; sync at 90%.
    let levels = clean.format().levels;
    let f = bars_with(
        system,
        form,
        Errors {
            burst_level: 0.5,
            sync_level: 0.9,
            ..Errors::default()
        },
    );
    let (b0, _) = burst(&clean, n);
    let (b1, _) = burst(&f, n);
    assert!((b1.amplitude() / b0.amplitude() - 0.5).abs() < 0.005);
    let tip = |f: &AnalogField| f64::from(f.line(0, n)[(2.0 * 54.0) as usize]);
    assert!(
        (tip(&f) - 0.9 * levels.sync_tip_v).abs() < 1e-4,
        "{}",
        tip(&f)
    );
    assert!((tip(&clean) - levels.sync_tip_v).abs() < 1e-4);
    // Video level 110% and black level +5 IRE: on the grey bar (75%, Y 0.75).
    let f = bars_with(
        system,
        form,
        Errors {
            video_level: 1.1,
            black_level_ire: 5.0,
            ..Errors::default()
        },
    );
    let grey = |f: &AnalogField| bars(f, 0, n)[0].luma;
    let span = levels.white_v - levels.black_v;
    // Luma units: (v − black) / span, so 0.75 → 1.1 × (setup + 0.75·span) − setup + 5 IRE.
    let want = (1.1 * 0.75 * span + 5.0 * levels.ire_v) / span;
    assert!((grey(&f) - want).abs() < 1e-3, "{} vs {want}", grey(&f));

    // PAL: a phase error turns the +V and −V lines opposite ways (after the V switch), so the
    // pair averages to the right hue at cos θ of the saturation.
    let pal = ColorSystem::Pal;
    let clean = bars_with(pal, form, Errors::default());
    let off = bars_with(
        pal,
        form,
        Errors {
            hue_deg: 20.0,
            ..Errors::default()
        },
    );
    let avg = |f: &AnalogField, k: usize| {
        let (a, b) = (bars(f, 0, 100)[k], bars(f, 0, 101)[k]);
        ((a.u + b.u) / 2.0, (a.v + b.v) / 2.0)
    };
    for k in 1..7 {
        let (u0, v0) = avg(&clean, k);
        let (u1, v1) = avg(&off, k);
        let ratio = libm::hypot(u1, v1) / libm::hypot(u0, v0);
        assert!(
            (ratio - 20f64.to_radians().cos()).abs() < 0.005,
            "bar {k}: {ratio}"
        );
        let d = angle_diff(
            libm::atan2(v1, u1).to_degrees(),
            libm::atan2(v0, u0).to_degrees(),
        );
        assert!(d.abs() < 0.2, "bar {k}: {d}°");
    }
}

#[test]
fn noise_has_the_set_snr() {
    for (system, band) in [(ColorSystem::NtscM, 4.2), (ColorSystem::Pal, 5.0)] {
        let flat = Pattern::Flat {
            y: 0.5,
            pb: 0.0,
            pr: 0.0,
        };
        let input = render_field(&flat, &component(system, SignalForm::YPbPr), 0).unwrap();
        let out = encode(
            &input,
            &EncoderSpec {
                errors: Errors {
                    snr_db: Some(40.0),
                    ..Errors::default()
                },
                ..spec(system, SignalForm::Composite)
            },
        );
        let raster = Raster::new(*out.format()).unwrap();
        let lines: Vec<Line> = (60..160)
            .map(|n| Line::from_field_with(&raster, &out, 0, n))
            .collect();
        let s = snr(&lines, 5.0, 45.0, band);
        assert!(
            (s.unweighted_db - 40.0).abs() < 0.5,
            "{system:?}: {}",
            s.unweighted_db
        );
        // The same seed gives the same noise; another field gets different noise.
        let noisy = EncoderSpec {
            errors: Errors {
                snr_db: Some(40.0),
                ..Errors::default()
            },
            ..spec(system, SignalForm::Composite)
        };
        assert_eq!(encode(&input, &noisy), out);
        let next = render_field(&flat, &component(system, SignalForm::YPbPr), 2).unwrap();
        let other = encode(&next, &noisy);
        assert_ne!(other.line(0, 100), out.line(0, 100));
    }
}

#[test]
fn encoded_inputs_get_link_errors() {
    let system = ColorSystem::NtscM;
    let bars_p = Pattern::SmpteBars;
    let composite = render_field(&bars_p, &ideal(system, SignalForm::Composite), 1).unwrap();
    // Neutral settings: passed through unchanged.
    let neutral = Encoder::new(
        *composite.format(),
        &EncoderSpec::new(SignalForm::Composite),
    )
    .unwrap();
    assert!(neutral.passes_through());
    let out = neutral.process(&composite, &seeder()).unwrap();
    assert_eq!(out, composite);
    // A 10° phase error on composite (through the band split) turns the bars by 10°.
    let hue = EncoderSpec {
        errors: Errors {
            hue_deg: 10.0,
            ..Errors::default()
        },
        ..EncoderSpec::new(SignalForm::Composite)
    };
    let n = 80;
    let turned = bars(&encode(&composite, &hue), 0, n);
    for (k, (a, b)) in bars(&composite, 0, n)
        .iter()
        .zip(&turned)
        .enumerate()
        .skip(1)
    {
        let d = angle_diff(b.angle_deg(), a.angle_deg());
        assert!((d - 10.0).abs() < 0.5, "bar {k}: {d}°");
        assert!(
            (b.amplitude() / a.amplitude() - 1.0).abs() < 0.01,
            "bar {k}"
        );
        assert!((b.luma - a.luma).abs() < 0.005, "bar {k} luma");
    }
    // The burst isn't touched.
    let (b0, _) = burst(&composite, n);
    let (b1, _) = burst(&encode(&composite, &hue), n);
    assert!(angle_diff(b1.angle_deg(), b0.angle_deg()).abs() < 0.01);
    // S-Video → composite is Y + C; timing offsets are carried through.
    let mut svideo = render_field(&bars_p, &ideal(system, SignalForm::SVideo), 0).unwrap();
    svideo.timing_offsets_mut()[50] = 0.25;
    let summed = encode(&svideo, &EncoderSpec::new(SignalForm::Composite));
    for (i, v) in summed.channel(0).iter().enumerate() {
        assert_eq!(*v, svideo.channel(0)[i] + svideo.channel(1)[i]);
    }
    assert_eq!(summed.timing_offsets()[50], 0.25);
    // S-Video C rotated directly.
    let sv = encode(
        &svideo,
        &EncoderSpec {
            errors: Errors {
                hue_deg: -15.0,
                ..Errors::default()
            },
            ..EncoderSpec::new(SignalForm::SVideo)
        },
    );
    for (k, (a, b)) in bars(&svideo, 1, n)
        .iter()
        .zip(&bars(&sv, 1, n))
        .enumerate()
        .skip(1)
    {
        let d = angle_diff(b.angle_deg(), a.angle_deg());
        assert!((d + 15.0).abs() < 0.5, "bar {k}: {d}°");
    }
}

/// Chroma/luma delay on line `n` of `field`, composite or S-Video (summed to composite).
fn chroma_delay_ns(field: &AnalogField, n: u32) -> f64 {
    let composite = if field.format().form == SignalForm::SVideo {
        encode(field, &EncoderSpec::new(SignalForm::Composite))
    } else {
        field.clone()
    };
    let raster = Raster::new(*composite.format()).unwrap();
    chroma_luma_composite(&analog_geometry(&raster), &composite, n).delay_ns
}

#[test]
fn chroma_delay_moves_the_envelope_only() {
    let n = 100;
    let with_delay = |form, ns| EncoderSpec {
        errors: Errors {
            chroma_delay_ns: ns,
            ..Errors::default()
        },
        ..EncoderSpec::new(form)
    };
    for system in [ColorSystem::NtscM, ColorSystem::Pal] {
        let pulse_in =
            render_field(&Pattern::PulseBar, &component(system, SignalForm::YPbPr), 0).unwrap();
        for form in [SignalForm::Composite, SignalForm::SVideo] {
            let encoded = render_field(&Pattern::PulseBar, &ideal(system, form), 0).unwrap();
            let base_enc = chroma_delay_ns(&encode(&pulse_in, &with_delay(form, 0.0)), n);
            assert!(base_enc.abs() < 2.0, "{system:?} {form:?}: {base_enc} ns");
            let base_link = chroma_delay_ns(&encoded, n);
            for ns in [-200.0, -50.0, 50.0, 200.0] {
                // Encoding (component in) and a link (encoded in).
                let enc = chroma_delay_ns(&encode(&pulse_in, &with_delay(form, ns)), n);
                assert!(
                    (enc - base_enc - ns).abs() < 2.0,
                    "{system:?} {form:?} encode {ns} ns: {enc}"
                );
                let link = chroma_delay_ns(&encode(&encoded, &with_delay(form, ns)), n);
                assert!(
                    (link - base_link - ns).abs() < 2.0,
                    "{system:?} {form:?} link {ns} ns: {link}"
                );
            }
        }
        // The hue and the burst stay: bars through a delayed link keep their angles mid-bar.
        let bars_in =
            render_field(&bars_of(system), &ideal(system, SignalForm::Composite), 0).unwrap();
        let late = encode(&bars_in, &with_delay(SignalForm::Composite, 150.0));
        for (k, (a, b)) in bars(&bars_in, 0, n)
            .iter()
            .zip(&bars(&late, 0, n))
            .enumerate()
            .skip(1)
        {
            let d = angle_diff(b.angle_deg(), a.angle_deg());
            assert!(d.abs() < 0.5, "{system:?} bar {k}: {d}°");
            assert!(
                (b.amplitude() / a.amplitude() - 1.0).abs() < 0.01,
                "bar {k}"
            );
        }
        let (b0, _) = burst(&bars_in, n);
        let (b1, _) = burst(&late, n);
        assert!(angle_diff(b1.angle_deg(), b0.angle_deg()).abs() < 0.01);
    }
}

/// #64's acceptance: a B/W composite signal has no burst on any line of the full raster, and
/// no chroma; S-Video's C is silent. Luma is the colour encoder's (BT.601 Y', with NTSC-M's
/// setup on 525 lines).
#[test]
fn black_and_white_has_no_burst_and_no_chroma() {
    for (mono, colour) in [
        (ColorSystem::Mono525, ColorSystem::NtscM),
        (ColorSystem::Mono625, ColorSystem::Pal),
    ] {
        let pattern = bars_of(colour);
        // Where the colour system's burst would be, and at its subcarrier.
        let b = colour.burst().unwrap();
        let fsc = colour.fsc().unwrap().to_f64() / 1e6;
        // On the measuring time axis (from the start of active video).
        let burst_us = (b.start_us + 0.4, b.start_us + b.cycles / fsc - 0.4);
        for input_form in [SignalForm::YPbPr, SignalForm::Rgb] {
            let input = render_field(&pattern, &component(colour, input_form), 0).unwrap();
            for form in [SignalForm::Composite, SignalForm::SVideo] {
                let what = format!("{mono:?} {input_form:?} → {form:?}");
                let out = encode(&input, &spec(mono, form));
                assert_eq!(out.format().color_system, Some(mono));
                let raster = Raster::new(*out.format()).unwrap();
                let a = raster.active_start_us();
                let window = (burst_us.0 - a, burst_us.1 - a);
                let fim = out.field_in_frame();
                let mut lines = 0;
                for n in 0..out.line_count() {
                    if !raster.has_hsync(raster.frame_line(fim, n)) {
                        continue;
                    }
                    lines += 1;
                    let fit = fit_tone(&Line::from_field(&out, 0, n), window.0, window.1, fsc);
                    assert!(fit.amplitude < 1e-6, "{what} line {n}: {}", fit.amplitude);
                }
                assert!(lines > 200, "{what}: {lines} lines with sync");
                if form == SignalForm::SVideo {
                    for n in 0..out.line_count() {
                        assert!(out.line(1, n).iter().all(|v| *v == 0.0), "{what}: C");
                    }
                }
                // Luma matches the colour encoder's Y (S-Video's Y channel) sample for sample.
                let reference = encode(&input, &spec(colour, SignalForm::SVideo));
                let n = out.line_count() / 3;
                let worst = out
                    .line(0, n)
                    .iter()
                    .zip(reference.line(0, n))
                    .fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
                assert!(worst < 1e-5, "{what}: luma off by {worst} V");
            }
        }
    }
}

/// A B/W signal's link errors: the luma and sync ones act, the chroma ones have nothing to act
/// on.
#[test]
fn black_and_white_link_errors() {
    let input = render_field(
        &Pattern::SmpteBars,
        &component(ColorSystem::NtscM, SignalForm::YPbPr),
        0,
    )
    .unwrap();
    let bw = encode(&input, &spec(ColorSystem::Mono525, SignalForm::Composite));
    let chroma_only = Errors {
        chroma_level: 0.5,
        hue_deg: 30.0,
        chroma_delay_ns: 100.0,
        burst_level: 0.0,
        ..Errors::default()
    };
    let linked = encode(
        &bw,
        &EncoderSpec {
            errors: chroma_only,
            ..spec(ColorSystem::Mono525, SignalForm::Composite)
        },
    );
    for n in 0..bw.line_count() {
        assert_eq!(linked.line(0, n), bw.line(0, n), "line {n}");
    }
    let darker = encode(
        &bw,
        &EncoderSpec {
            errors: Errors {
                video_level: 0.5,
                ..Errors::default()
            },
            ..spec(ColorSystem::Mono525, SignalForm::Composite)
        },
    );
    let n = bw.line_count() / 3;
    let peak = |f: &AnalogField| f.line(0, n).iter().fold(0.0f32, |m, v| m.max(*v));
    assert!(
        peak(&darker) < 0.6 * peak(&bw),
        "{} vs {}",
        peak(&darker),
        peak(&bw)
    );
}

#[test]
fn impossible_encodings_are_refused() {
    let new = |fmt: AnalogFormat, spec: EncoderSpec| Encoder::new(fmt, &spec).map(|_| ());
    let c = EncoderSpec::new(SignalForm::Composite);
    // HD.
    let hd = LineStandard::Hd720 { rate: HdRate::R50 };
    let hd_fmt = AnalogFormat {
        sample_rate: SampleRate::for_standard(hd, 2),
        ..AnalogFormat::component(hd, SignalForm::YPbPr, 2)
    };
    assert!(new(hd_fmt, c).is_err());
    // A system on the wrong lines, I/Q on PAL or SECAM (SECAM itself is fine on 625).
    let sd = component(ColorSystem::Pal, SignalForm::YPbPr);
    let with = |system, axes| EncoderSpec {
        system: Some(system),
        axes,
        ..c
    };
    assert!(new(sd, with(ColorSystem::Secam, Axes::Uv)).is_ok());
    assert!(new(sd, with(ColorSystem::Secam, Axes::Iq)).is_err());
    let sd525 = component(ColorSystem::NtscM, SignalForm::YPbPr);
    assert!(new(sd525, with(ColorSystem::Secam, Axes::Uv)).is_err());
    assert!(new(sd, with(ColorSystem::NtscM, Axes::Uv)).is_err());
    assert!(new(sd, with(ColorSystem::Pal, Axes::Iq)).is_err());
    assert!(new(sd, with(ColorSystem::Ntsc50, Axes::Uv)).is_ok());
    // 13.5 MHz is too slow for 4.43 MHz chroma.
    let slow = AnalogFormat::component(LineStandard::Sd625, SignalForm::YPbPr, 1);
    let err = Encoder::new(slow, &c).unwrap_err().to_string();
    assert!(err.contains("raise the sample rate"), "{err}");
    // Composite can't become S-Video, or change system.
    let cvbs = ideal(ColorSystem::NtscM, SignalForm::Composite);
    assert!(new(cvbs, EncoderSpec::new(SignalForm::SVideo)).is_err());
    assert!(new(cvbs, with(ColorSystem::PalM, Axes::Uv)).is_err());
    assert!(new(cvbs, with(ColorSystem::NtscM, Axes::Uv)).is_ok());
}

#[test]
fn rgb_matches_ypbpr() {
    // The same picture as YPbPr or RGB encodes the same.
    let system = ColorSystem::Pal;
    let a = render_field(&Pattern::EbuBars, &component(system, SignalForm::YPbPr), 0).unwrap();
    let b = render_field(&Pattern::EbuBars, &component(system, SignalForm::Rgb), 0).unwrap();
    let (ea, eb) = (
        encode(&a, &spec(system, SignalForm::Composite)),
        encode(&b, &spec(system, SignalForm::Composite)),
    );
    let max = ea
        .channel(0)
        .iter()
        .zip(eb.channel(0))
        .map(|(x, y)| (x - y).abs())
        .fold(0.0f32, f32::max);
    assert!(max < 1e-4, "{max}");
}

#[test]
fn component_levels_encode_the_same() {
    // SMPTE bars as N10, Betacam (US and Japan) and MII component encode to the same NTSC.
    use mrvs_core::standards::Levels;
    let system = ColorSystem::NtscM;
    let reference = render_field(
        &Pattern::SmpteBars,
        &component(system, SignalForm::YPbPr),
        0,
    )
    .unwrap();
    let want = encode(&reference, &spec(system, SignalForm::Composite));
    for levels in [Levels::betacam(true), Levels::betacam(false), Levels::mii()] {
        let fmt = AnalogFormat {
            levels,
            ..component(system, SignalForm::YPbPr)
        };
        let input = render_field(&Pattern::SmpteBars, &fmt, 0).unwrap();
        // The 75% blue bar's Pb is ¾ of the level's peak.
        let raster = Raster::new(fmt).unwrap();
        let w = analog_geometry(&raster).width_us / 7.0;
        let blue = Line::from_field(&input, 1, 100).mean(6.2 * w, 6.8 * w);
        assert!((blue - 0.375).abs() < 1e-3, "{levels:?}: {blue}");
        let i = ((raster.active_start_us() + 6.5 * w) * raster.fs_mhz()) as usize;
        let volts = f64::from(input.line(1, 100)[i]);
        assert!(
            (volts - 0.75 * levels.chroma_peak_v).abs() < 2e-3,
            "{levels:?}: {volts}"
        );
        // White is the level's white, black its setup.
        let white = f64::from(
            input.line(0, 100)[((raster.active_start_us() + 0.5 * w) * raster.fs_mhz()) as usize],
        );
        let grey = levels.black_v + 0.75 * (levels.white_v - levels.black_v);
        assert!((white - grey).abs() < 2e-3, "{levels:?}: {white}");
        let got = encode(&input, &spec(system, SignalForm::Composite));
        let max = got
            .channel(0)
            .iter()
            .zip(want.channel(0))
            .map(|(x, y)| (x - y).abs())
            .fold(0.0f32, f32::max);
        assert!(max < 1e-4, "{levels:?}: {max}");
    }
}

/// Locks the encoder's output: the same on every machine and in every build. If a deliberate
/// change moves it, update `CHECKSUM` (the test prints the new value).
#[test]
fn deterministic_checksum() {
    let errors = Errors {
        video_level: 0.95,
        black_level_ire: 2.0,
        chroma_level: 1.1,
        hue_deg: 3.0,
        chroma_delay_ns: 0.0,
        burst_level: 0.9,
        sync_level: 1.05,
        snr_db: Some(45.0),
    };
    let mut all = Vec::new();
    for (system, axes, form) in [
        (ColorSystem::NtscM, Axes::Iq, SignalForm::Composite),
        (ColorSystem::Pal, Axes::Uv, SignalForm::SVideo),
    ] {
        let input = render_field(&bars_of(system), &component(system, SignalForm::Rgb), 1).unwrap();
        let out = encode(
            &input,
            &EncoderSpec {
                axes,
                luma_bandwidth_mhz: Some(4.2),
                luma_notch: true,
                errors,
                ..spec(system, form)
            },
        );
        for ch in 0..out.format().channel_count() {
            all.extend_from_slice(out.channel(ch));
        }
    }
    let sum = mrvs_dsp::math::checksum(&all);
    println!("composite encoder checksum: {sum:#018x}");
    assert_eq!(
        sum, CHECKSUM,
        "composite encoder output changed: {sum:#018x}"
    );
}

const CHECKSUM: u64 = 0x60e2_41c9_1659_7354;
