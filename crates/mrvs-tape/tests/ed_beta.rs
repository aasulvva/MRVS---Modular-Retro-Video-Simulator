//! ED Beta (#29) on the colour-under engine: luma −6 dB near 5.8 MHz (about 460 lines) on NTSC (and on PAL, a
//! hypothetical); Betamax's chroma; SNR a little above S-VHS's at Beta II, by speed; the comb;
//! the Hi-Fi carriers' leak; the bars; an ED Beta deck playing Betamax; refusals; locked
//! checksums. ED Beta's figures are uncertain (few recordings measured): these hold the model
//! to them.

use mrvs_core::module::{ParamValue, Registry, Seeder};
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm, SignalFormat};
use mrvs_core::standards::ColorSystem;
use mrvs_measure::Line;
use mrvs_measure::measure::{
    component_vectors, minus_3db, multiburst_response, snr, sweep_response,
};
use mrvs_tape::colour_under::{ColourUnder, ColourUnderFormat, DeckSettings};
use mrvs_tape::formats::betamax::ed_beta;
use mrvs_video::pattern::Channel;

mod common;
use common::*;

const F: fn(f64) -> ParamValue = ParamValue::Float;

#[test]
fn luma_response() {
    let r = registry();
    for source in [NTSC_Y_C, PAL_Y_C] {
        let out = chain(
            &r,
            source,
            &[("pattern", e("sweep"))],
            2,
            &[(ED_BETA, &deck(&[("noise", F(0.0))]))],
        );
        let field = out.last().unwrap();
        let g = geometry(*field.format());
        let freqs = [0.5, 1.0, 2.0, 3.0, 4.0, 4.6, 5.0, 5.4, 5.7, 6.0];
        let max = g.family.sweep_max_mhz();
        let swept = sweep_response(&g, Channel::Luma, max, &lines(field, 0), &freqs);
        for (mhz, db) in &swept {
            println!("{} ED Beta luma sweep {mhz:.2} MHz: {db:+.2} dB", source.0);
        }
        let at = |f: f64| swept.iter().find(|(m, _)| *m == f).unwrap().1;
        assert!(at(0.5).abs() < 1.0 && at(1.0).abs() < 1.5, "{swept:?}");
        assert!(at(5.4) > -6.0 && at(6.0) < -6.0, "{swept:?}");
    }
}

#[test]
fn chroma_bandwidth() {
    let r = registry();
    let decode = [("form", e("ypbpr"))];
    let quiet = deck(&[("noise", F(0.0))]);
    for source in [NTSC_Y_C, PAL_Y_C] {
        let response = |steps: &[Step]| {
            let out = chain(&r, source, &[("pattern", e("chroma_multiburst"))], 3, steps);
            let field = out.last().unwrap();
            let g = geometry(AnalogFormat::composite(system_of(source), 4));
            multiburst_response(&g, Channel::Chroma, &lines(field, 1))
        };
        let direct = response(&[(A2A, &decode)]);
        let taped = response(&[(ED_BETA, &quiet), (A2A, &decode)]);
        let relative: Vec<(f64, f64)> = direct
            .iter()
            .zip(&taped)
            .map(|((f, d), (_, t))| (*f, t - d))
            .collect();
        let bandwidth = minus_3db(&relative).expect("a −3 dB point");
        println!("{} ED Beta chroma bandwidth {bandwidth:.3} MHz", source.0);
        assert!((0.4..=0.6).contains(&bandwidth), "{bandwidth} MHz");
    }
}

fn luma_snr(module: &str, source: (&str, &str, &str), extra: &[(&'static str, ParamValue)]) -> f64 {
    let r = registry();
    let params = deck(extra);
    let flat = [("pattern", e("flat")), ("flat_y", F(0.5))];
    let out = chain(&r, source, &flat, 2, &[(module, &params)]);
    let field = out.last().unwrap();
    let n = field.line_count();
    let lines: Vec<Line> = (40..n - 20)
        .map(|k| Line::from_field(field, 0, k))
        .collect();
    let bandwidth = if source.0 == "625" { 5.0 } else { 4.2 };
    snr(&lines, 10.0, 45.0, bandwidth).unweighted_db
}

/// ED Beta II a little cleaner than S-VHS SP; Beta I cleaner still.
#[test]
fn snr_by_speed() {
    let mut measured = Vec::new();
    for source in [NTSC_Y_C, PAL_Y_C] {
        let svhs = luma_snr(SVHS, source, &[]);
        let b1 = luma_snr(ED_BETA, source, &[("speed", e("beta1"))]);
        let b2 = luma_snr(ED_BETA, source, &[]);
        println!(
            "{} ED Beta Beta I {b1:.2} dB, II {b2:.2} dB; S-VHS SP {svhs:.2} dB",
            source.0
        );
        measured.push((svhs, b1, b2));
    }
    for (svhs, b1, b2) in measured {
        assert!(
            (svhs + 0.3..=svhs + 2.0).contains(&b2),
            "{b2} against S-VHS {svhs}"
        );
        assert!(b1 >= b2 + 2.0, "{b1} against {b2}");
    }
}

/// The r.m.s. chroma (V) a grey field picks up from the neighbouring track holding colour bars.
fn crosstalk_error(format: &ColourUnderFormat, system: ColorSystem, comb: bool) -> f64 {
    let r = registry();
    let source = y_c(system);
    let bars = chain(&r, source, &[("pattern", e("smpte_bars"))], 2, &[]);
    let grey = chain(
        &r,
        source,
        &[("pattern", e("flat")), ("flat_y", F(0.5))],
        2,
        &[],
    );
    let speed = format.speed("beta2").unwrap().clone();
    let settings = DeckSettings {
        noise: 0.0,
        crosstalk: 1.0,
        comb,
        ..DeckSettings::default()
    };
    let mut deck = ColourUnder::new(*bars[0].format(), format, &speed, &settings, 0).unwrap();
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

/// Betamax's schemes, so the comb cancels the neighbouring track's colour as on Betamax.
#[test]
fn comb_cancels_the_crosstalk() {
    for system in [ColorSystem::NtscM, ColorSystem::Pal] {
        let format = ed_beta(lines_of(system), Some(system)).unwrap();
        let (with, without) = (
            crosstalk_error(&format, system, true),
            crosstalk_error(&format, system, false),
        );
        println!(
            "{system:?} ED Beta chroma crosstalk: {without:.4} without the comb, {with:.4} with it"
        );
        assert!(without > 0.005, "{without}");
        assert!(with < without / 10.0, "{with} against {without}");
    }
}

/// The r.m.s. luma (V) a quiet deck adds to a flat grey field, with the AFM at `afm`.
fn afm_error(source: (&str, &str, &str), afm: f64) -> f64 {
    let r = registry();
    let params = deck(&[("noise", F(0.0)), ("crosstalk", F(0.0)), ("afm", F(afm))]);
    let flat = [("pattern", e("flat")), ("flat_y", F(0.5))];
    let out = chain(&r, source, &flat, 2, &[(ED_BETA, &params)]);
    let field = out.last().unwrap();
    let (mut sum, mut count) = (0.0, 0usize);
    for k in 40..field.line_count() - 20 {
        let line = Line::from_field(field, 0, k);
        let range = line.range(10.0, 45.0);
        let mean = range
            .clone()
            .map(|i| f64::from(line.samples[i]))
            .sum::<f64>()
            / range.len() as f64;
        for i in range {
            sum += (f64::from(line.samples[i]) - mean).powi(2);
            count += 1;
        }
    }
    (sum / count as f64).sqrt()
}

/// The Hi-Fi carriers sit far below ED Beta's luma carrier: they cost 0.5 dB of SNR at most at
/// nominal, and still show on a misaligned deck.
#[test]
fn hifi_afm_leaks() {
    for source in [NTSC_Y_C, PAL_Y_C] {
        let (off, nominal, hot) = (
            afm_error(source, 0.0),
            afm_error(source, 1.0),
            afm_error(source, 4.0),
        );
        let clean = luma_snr(ED_BETA, source, &[("afm", F(0.0))]);
        let with = luma_snr(ED_BETA, source, &[]);
        println!(
            "{} ED Beta luma r.m.s. mV: afm 0 {:.3}, 1 {:.3}, 4 {:.3}; SNR {clean:.2} dB \
             without, {with:.2} dB with",
            source.0,
            1e3 * off,
            1e3 * nominal,
            1e3 * hot
        );
        assert!(clean - with <= 0.5, "{clean} against {with}");
        assert!(hot > off, "{hot} against {off}");
    }
}

/// The colour bars through ED Beta, quiet and decoded, keep the hue and saturation they decode
/// to directly.
#[test]
fn bars_survive_the_round_trip() {
    let r = registry();
    let decode = [("form", e("ypbpr"))];
    let quiet = deck(&[("noise", F(0.0)), ("crosstalk", F(0.0))]);
    for source in [NTSC_Y_C, PAL_Y_C] {
        let vectors = |steps: &[Step]| {
            let out = chain(&r, source, &[("pattern", e("smpte_bars"))], 4, steps);
            let field = out.last().unwrap();
            let g = geometry(AnalogFormat::composite(system_of(source), 4));
            component_vectors(&g, field, field.line_count() / 2, 7)
        };
        let want = vectors(&[(A2A, &decode)]);
        let got = vectors(&[(ED_BETA, &quiet), (A2A, &decode)]);
        for (k, (a, b)) in got.iter().zip(&want).enumerate() {
            let da = (a.angle_deg() - b.angle_deg() + 540.0).rem_euclid(360.0) - 180.0;
            println!(
                "{} ED Beta bar {k}: Y {:.3}, {:.3} at {:.1}° (direct Y {:.3}, {:.3})",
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
    module: &str,
    params: &[(&str, ParamValue)],
    input: AnalogFormat,
) -> Result<AnalogFormat, String> {
    let p = r
        .params_for(module, None, params)
        .map_err(|e| e.to_string())?;
    let mut m = r.instantiate(module, &p).map_err(|e| e.to_string())?;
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
    let pal = AnalogFormat::composite(ColorSystem::Pal, 2);
    let svideo = |f: AnalogFormat| AnalogFormat {
        form: SignalForm::SVideo,
        ..f
    };
    let hypothetical = ("hypothetical", ParamValue::Bool(true));
    // ED Beta: S-Video by default, and over an S-Video dubbing link; NTSC only.
    assert_eq!(configure(&r, ED_BETA, &[], ntsc).unwrap(), svideo(ntsc));
    let dub = [
        ("generations", ParamValue::Int(2)),
        ("dub_link", e("svideo")),
    ];
    assert_eq!(configure(&r, ED_BETA, &dub, ntsc).unwrap(), svideo(ntsc));
    let composite = [("output", e("composite"))];
    assert_eq!(configure(&r, ED_BETA, &composite, ntsc).unwrap(), ntsc);
    for system in [ColorSystem::Pal, ColorSystem::Secam, ColorSystem::PalM] {
        let input = AnalogFormat::composite(system, 2);
        let err = configure(&r, ED_BETA, &[], input).unwrap_err();
        assert!(err.contains("ED Beta recorded NTSC"), "{err}");
        assert!(configure(&r, ED_BETA, std::slice::from_ref(&hypothetical), input).is_ok());
    }
    assert!(
        r.params_for(ED_BETA, None, &[("speed", e("beta3"))])
            .is_err()
    );
    // Betamax: S-Video from an ED Beta deck, or as a hypothetical.
    let yc = [("output", e("svideo"))];
    let err = configure(&r, BETAMAX, &yc, ntsc).unwrap_err();
    assert!(
        err.contains("Betamax decks had no S-Video output (set deck to ED Beta"),
        "{err}"
    );
    let on_ed = [("output", e("svideo")), ("deck", e("ed_beta"))];
    assert_eq!(configure(&r, BETAMAX, &on_ed, ntsc).unwrap(), svideo(ntsc));
    assert_eq!(configure(&r, BETAMAX, &on_ed, pal).unwrap(), svideo(pal));
    // Every preset configures on NTSC, none on PAL.
    for p in &r.get(ED_BETA).unwrap().presets {
        let params = r.params_for(ED_BETA, Some(p.id), &[]).unwrap();
        for input in [ntsc, pal] {
            let mut m = r.instantiate(ED_BETA, &params).unwrap();
            let ok = m.configure(&[SignalFormat::AnalogVideo(input)]).is_ok();
            assert_eq!(ok, input == ntsc, "{}", p.id);
        }
    }
}

/// Noise and crosstalk on, the same with 1 and 7 threads.
fn checksum_of(format: &ColourUnderFormat, speed: &str) -> u64 {
    let r = registry();
    let source = if format.lines == 625 {
        PAL_Y_C
    } else {
        NTSC_Y_C
    };
    let input = chain(&r, source, &[("pattern", e("smpte_bars"))], 3, &[]);
    let speed = format.speed(speed).unwrap().clone();
    let run = |threads| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap()
            .install(|| {
                let mut deck = ColourUnder::new(
                    *input[0].format(),
                    format,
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
    println!("{} {} checksum {a:#018x}", format.name, format.lines);
    assert_eq!(a, b);
    a
}

#[test]
fn deterministic_checksums() {
    let n = checksum_of(&ed_beta(525, Some(ColorSystem::NtscM)).unwrap(), "beta1");
    let p = checksum_of(&ed_beta(625, Some(ColorSystem::Pal)).unwrap(), "beta2");
    assert_eq!((n, p), CHECKSUMS);
}

const CHECKSUMS: (u64, u64) = (0x6b3d_387e_3418_6ee9, 0x08b1_b06c_5a07_aee1);
