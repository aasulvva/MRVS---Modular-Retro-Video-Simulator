//! S-VHS (#27) on the colour-under engine: luma −6 dB at 5.0 ± 0.4 MHz on NTSC, PAL and PAL-M;
//! the chroma VHS's; SNR on S-VHS tape and on VHS tape (ET), and at EP; the bars and the
//! crosstalk-cancelling comb; refusals; a locked checksum. VHS on an S-VHS deck is in
//! `tests/vhs.rs`.

use mrvs_core::module::{ParamValue, Registry, Seeder};
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm, SignalFormat};
use mrvs_core::standards::{ColorSystem, LineStandard};
use mrvs_measure::Line;
use mrvs_measure::measure::{
    component_vectors, minus_3db, multiburst_response, snr, sweep_response,
};
use mrvs_tape::colour_under::{ColourUnder, DeckSettings};
use mrvs_tape::formats::svhs::{SvhsTape, svhs};
use mrvs_video::pattern::Channel;

mod common;
use common::*;

/// The luma response at `freqs` (MHz) from the sweep, through `module`.
fn sweep(module: &str, source: (&str, &str, &str), freqs: &[f64]) -> Vec<(f64, f64)> {
    let r = registry();
    let params = deck(&[("noise", ParamValue::Float(0.0))]);
    let out = chain(
        &r,
        source,
        &[("pattern", e("sweep"))],
        2,
        &[(module, &params)],
    );
    let field = out.last().unwrap();
    let g = geometry(*field.format());
    let max = g.family.sweep_max_mhz();
    sweep_response(&g, Channel::Luma, max, &lines(field, 0), freqs)
}

#[test]
fn luma_response_matches_svhs() {
    for source in [NTSC_Y_C, PAL_Y_C, PAL_M_Y_C] {
        let swept = sweep(SVHS, source, &[0.5, 2.0, 3.0, 4.0, 4.6, 5.0, 5.4, 5.8]);
        for (mhz, db) in &swept {
            println!("{} S-VHS luma sweep {mhz:.2} MHz: {db:+.2} dB", source.0);
        }
        let at = |f: f64| swept.iter().find(|(m, _)| *m == f).unwrap().1;
        // Flat at low frequencies; −6 dB at 5.0 ± 0.4 MHz.
        assert!(at(0.5).abs() < 1.0 && at(2.0).abs() < 2.0, "{swept:?}");
        assert!(at(4.6) > -6.0 && at(5.4) < -6.0, "{swept:?}");
    }
}

#[test]
fn chroma_matches_vhs() {
    let r = registry();
    let decode = [("form", e("ypbpr"))];
    let quiet = deck(&[("noise", ParamValue::Float(0.0))]);
    for source in [NTSC_Y_C, PAL_Y_C, PAL_M_Y_C] {
        let response = |steps: &[Step]| {
            let out = chain(&r, source, &[("pattern", e("chroma_multiburst"))], 3, steps);
            let field = out.last().unwrap();
            let g = geometry(AnalogFormat::composite(system_of(source), 4));
            multiburst_response(&g, Channel::Chroma, &lines(field, 1))
        };
        let direct = response(&[(A2A, &decode)]);
        let bandwidth = |module| {
            let taped = response(&[(module, &quiet), (A2A, &decode)]);
            let relative: Vec<(f64, f64)> = direct
                .iter()
                .zip(&taped)
                .map(|((f, d), (_, t))| (*f, t - d))
                .collect();
            minus_3db(&relative).expect("a −3 dB point")
        };
        let (s, v) = (bandwidth(SVHS), bandwidth(VHS));
        println!(
            "{} chroma bandwidth: S-VHS {s:.3} MHz, VHS {v:.3} MHz",
            source.0
        );
        assert!((0.4..=0.6).contains(&s), "{s} MHz");
        assert!((s - v).abs() <= 0.05, "{s} against {v}");
    }
}

fn luma_snr(source: (&str, &str, &str), extra: &[(&'static str, ParamValue)]) -> f64 {
    let r = registry();
    let params = deck(extra);
    let flat = [("pattern", e("flat")), ("flat_y", ParamValue::Float(0.5))];
    let out = chain(&r, source, &flat, 2, &[(SVHS, &params)]);
    let field = out.last().unwrap();
    let n = field.line_count();
    let lines: Vec<Line> = (40..n - 20)
        .map(|k| Line::from_field(field, 0, k))
        .collect();
    let bandwidth = if source.0 == "625" { 5.0 } else { 4.2 };
    snr(&lines, 10.0, 45.0, bandwidth).unweighted_db
}

#[test]
fn snr_on_svhs_and_vhs_tape() {
    for source in [NTSC_Y_C, PAL_Y_C] {
        let sp = luma_snr(source, &[]);
        let et = luma_snr(source, &[("tape_type", e("vhs"))]);
        println!("{} S-VHS SP {sp:.2} dB, ET {et:.2} dB", source.0);
        assert!((43.0..=47.0).contains(&sp), "{sp} dB");
        assert!(et <= sp - 2.0, "{et} against {sp}");
    }
    let sp = luma_snr(NTSC_Y_C, &[]);
    let ep = luma_snr(NTSC_Y_C, &[("speed", e("ep"))]);
    println!("525 S-VHS EP {ep:.2} dB");
    assert!(ep <= sp - 3.0, "{ep} against {sp}");
}

/// The r.m.s. chroma (V) a grey field picks up from the neighbouring track holding colour bars.
fn crosstalk_error(system: ColorSystem, comb: bool) -> f64 {
    let r = registry();
    let source = y_c(system);
    let bars = chain(&r, source, &[("pattern", e("smpte_bars"))], 2, &[]);
    let grey = chain(
        &r,
        source,
        &[("pattern", e("flat")), ("flat_y", ParamValue::Float(0.5))],
        2,
        &[],
    );
    let format = svhs(lines_of(system), Some(system), SvhsTape::Svhs).unwrap();
    let speed = format.speed("ep").unwrap().clone();
    let settings = DeckSettings {
        noise: 0.0,
        crosstalk: 1.0,
        comb,
        ..DeckSettings::default()
    };
    let mut deck = ColourUnder::new(*bars[0].format(), &format, &speed, &settings, 0).unwrap();
    let seeder = Seeder::new(7, mrvs_core::graph::NodeId(1));
    deck.process(&bars[0], &seeder).unwrap();
    let out = deck.process(&grey[1], &seeder).unwrap();
    let n = out.line_count();
    let (mut sum, mut count) = (0.0, 0usize);
    for k in n / 4..3 * n / 4 {
        let line = Line::from_field(&out, 1, k);
        for i in line.range(5.0, 45.0) {
            sum += f64::from(line.samples[i]).powi(2);
            count += 1;
        }
    }
    (sum / count as f64).sqrt()
}

#[test]
fn comb_cancels_the_crosstalk() {
    for system in [ColorSystem::NtscM, ColorSystem::Pal] {
        let (with, without) = (
            crosstalk_error(system, true),
            crosstalk_error(system, false),
        );
        println!(
            "{system:?} S-VHS EP chroma crosstalk: {without:.4} without the comb, {with:.4} with it"
        );
        assert!(without > 0.01, "{without}");
        assert!(with < without / 10.0, "{with} against {without}");
    }
}

/// The colour bars through S-VHS, quiet and decoded, keep the hue and saturation they decode
/// to directly.
#[test]
fn bars_survive_the_round_trip() {
    let r = registry();
    let decode = [("form", e("ypbpr"))];
    let quiet = deck(&[
        ("noise", ParamValue::Float(0.0)),
        ("crosstalk", ParamValue::Float(0.0)),
    ]);
    for source in [NTSC_Y_C, PAL_Y_C] {
        let vectors = |steps: &[Step]| {
            let out = chain(&r, source, &[("pattern", e("smpte_bars"))], 4, steps);
            let field = out.last().unwrap();
            let g = geometry(AnalogFormat::composite(system_of(source), 4));
            component_vectors(&g, field, field.line_count() / 2, 7)
        };
        let want = vectors(&[(A2A, &decode)]);
        let got = vectors(&[(SVHS, &quiet), (A2A, &decode)]);
        for (k, (a, b)) in got.iter().zip(&want).enumerate() {
            let da = (a.angle_deg() - b.angle_deg() + 540.0).rem_euclid(360.0) - 180.0;
            println!(
                "{} bar {k}: Y {:.3}, {:.3} at {:.1}° (direct Y {:.3}, {:.3})",
                source.0,
                a.luma,
                a.amplitude(),
                a.angle_deg(),
                b.luma,
                b.amplitude()
            );
            assert!((a.luma - b.luma).abs() < 0.02, "bar {k} luma");
            if b.amplitude() > 0.05 {
                assert!(da.abs() < 3.0, "bar {k}: {da:.2}°");
                assert!((a.amplitude() / b.amplitude() - 1.0).abs() < 0.1, "bar {k}");
            }
        }
    }
}

fn configure(
    r: &Registry,
    params: &[(&str, ParamValue)],
    input: AnalogFormat,
) -> Result<AnalogFormat, String> {
    let p = r
        .params_for(SVHS, None, params)
        .map_err(|e| e.to_string())?;
    let mut m = r.instantiate(SVHS, &p).map_err(|e| e.to_string())?;
    let out = m
        .configure(&[SignalFormat::AnalogVideo(input)])
        .map_err(|e| e.to_string())?;
    match &out[..] {
        [SignalFormat::AnalogVideo(f)] => Ok(*f),
        other => panic!("{other:?}"),
    }
}

#[test]
fn routes_and_refusals() {
    let r = registry();
    let ntsc = AnalogFormat::composite(ColorSystem::NtscM, 2);
    let svideo = |f: AnalogFormat| AnalogFormat {
        form: SignalForm::SVideo,
        ..f
    };
    // S-Video out by default, and over an S-Video dubbing link, without hypothetical.
    assert_eq!(configure(&r, &[], ntsc).unwrap(), svideo(ntsc));
    let dub = [
        ("generations", ParamValue::Int(2)),
        ("dub_link", e("svideo")),
    ];
    assert_eq!(configure(&r, &dub, ntsc).unwrap(), svideo(ntsc));
    assert_eq!(
        configure(&r, &[("output", e("composite"))], ntsc).unwrap(),
        ntsc
    );
    // EP on PAL and PAL-60 only as hypotheticals; messages name S-VHS.
    let pal = AnalogFormat::composite(ColorSystem::Pal, 2);
    let err = configure(&r, &[("speed", e("ep"))], pal).unwrap_err();
    assert!(
        err.contains("S-VHS had no") && err.contains("hypothetical"),
        "{err}"
    );
    let pal60 = AnalogFormat::composite(ColorSystem::Pal60, 2);
    assert!(
        configure(&r, &[], pal60)
            .unwrap_err()
            .contains("S-VHS recorded")
    );
    // Refused: component and RF.
    let ypbpr = AnalogFormat::component(LineStandard::Sd525, SignalForm::YPbPr, 2);
    assert!(
        configure(&r, &[], ypbpr)
            .unwrap_err()
            .contains("encode it first")
    );
    let rf = AnalogFormat {
        form: SignalForm::Rf,
        ..ntsc
    };
    assert!(configure(&r, &[], rf).is_err());
    // Every preset configures on NTSC.
    for p in &r.get(SVHS).unwrap().presets {
        let params = r.params_for(SVHS, Some(p.id), &[]).unwrap();
        let mut m = r.instantiate(SVHS, &params).unwrap();
        assert!(
            m.configure(&[SignalFormat::AnalogVideo(ntsc)]).is_ok(),
            "{}",
            p.id
        );
    }
}

/// Noise and crosstalk on (EP, ET), the same with 1 and 7 threads.
#[test]
fn deterministic_checksum() {
    let r = registry();
    let input = chain(&r, NTSC_Y_C, &[("pattern", e("smpte_bars"))], 3, &[]);
    let format = svhs(525, None, SvhsTape::Et).unwrap();
    let speed = format.speed("ep").unwrap().clone();
    let run = |threads| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap()
            .install(|| {
                let mut deck = ColourUnder::new(
                    *input[0].format(),
                    &format,
                    &speed,
                    &DeckSettings::default(),
                    0,
                )
                .unwrap();
                let seeder = Seeder::new(42, mrvs_core::graph::NodeId(3));
                let out: Vec<AnalogField> = input
                    .iter()
                    .map(|f| deck.process(f, &seeder).unwrap())
                    .collect();
                checksum(&out)
            })
    };
    let (a, b) = (run(1), run(7));
    println!("checksum {a:#018x}");
    assert_eq!(a, b);
    assert_eq!(a, CHECKSUM);
}

const CHECKSUM: u64 = 0x1bdf_3645_87d3_f4cc;
