//! Betamax (#29) on the colour-under engine: luma −6 dB near 3.1 MHz (about 250 lines) and near
//! 3.6 MHz on SuperBeta, on NTSC and PAL; the chroma; SNR a little above VHS SP at Beta II, by
//! speed; the "PI" (NTSC) and track-offset (PAL) schemes' comb; the Hi-Fi deck's AFM leak; the
//! bars; refusals; locked checksums.

use mrvs_core::module::{ParamValue, Registry, Seeder};
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm, SignalFormat};
use mrvs_core::standards::ColorSystem;
use mrvs_measure::Line;
use mrvs_measure::measure::{
    component_vectors, minus_3db, multiburst_response, snr, sweep_response,
};
use mrvs_tape::colour_under::{ColourUnder, ColourUnderFormat, DeckSettings};
use mrvs_tape::formats::betamax::{BetaRecording, betamax};
use mrvs_video::pattern::Channel;

mod common;
use common::*;

const B: fn(bool) -> ParamValue = ParamValue::Bool;

/// The luma response at `freqs` (MHz) from the sweep, through Betamax with `extra`.
fn sweep(
    source: (&str, &str, &str),
    extra: &[(&'static str, ParamValue)],
    freqs: &[f64],
) -> Vec<(f64, f64)> {
    let r = registry();
    let mut params = deck(&[("noise", ParamValue::Float(0.0))]);
    params.extend(extra.iter().cloned());
    let out = chain(
        &r,
        source,
        &[("pattern", e("sweep"))],
        2,
        &[(BETAMAX, &params)],
    );
    let field = out.last().unwrap();
    let g = geometry(*field.format());
    let max = g.family.sweep_max_mhz();
    sweep_response(&g, Channel::Luma, max, &lines(field, 0), freqs)
}

/// A recording's name, its parameters, and the frequencies either side of its −6 dB point.
type Case<'a> = (&'a str, &'a [(&'static str, ParamValue)], (f64, f64));

#[test]
fn luma_response() {
    let cases: [Case<'_>; 3] = [
        ("standard", &[], (2.8, 3.4)),
        ("Hi-Fi", &[("hifi", B(true))], (2.5, 3.1)),
        ("SuperBeta", &[("superbeta", B(true))], (3.4, 4.0)),
    ];
    for (name, extra, (above, below)) in cases {
        for source in [NTSC_Y_C, PAL_Y_C] {
            let freqs = [0.5, 1.0, 2.0, 2.5, 2.8, 3.1, 3.4, 3.7, 4.0, 4.6];
            let swept = sweep(source, extra, &freqs);
            for (mhz, db) in &swept {
                println!(
                    "{} Betamax {name} luma sweep {mhz:.2} MHz: {db:+.2} dB",
                    source.0
                );
            }
            let at = |f: f64| swept.iter().find(|(m, _)| *m == f).unwrap().1;
            assert!(
                at(0.5).abs() < 1.0 && at(1.0).abs() < 1.5,
                "{name} {swept:?}"
            );
            assert!(at(above) > -6.0 && at(below) < -6.0, "{name} {swept:?}");
        }
    }
}

#[test]
fn chroma_bandwidth() {
    let r = registry();
    let decode = [("form", e("ypbpr"))];
    let quiet = deck(&[("noise", ParamValue::Float(0.0))]);
    for source in [NTSC_Y_C, PAL_Y_C] {
        let response = |steps: &[Step]| {
            let out = chain(&r, source, &[("pattern", e("chroma_multiburst"))], 3, steps);
            let field = out.last().unwrap();
            let g = geometry(AnalogFormat::composite(system_of(source), 4));
            multiburst_response(&g, Channel::Chroma, &lines(field, 1))
        };
        let direct = response(&[(A2A, &decode)]);
        let taped = response(&[(BETAMAX, &quiet), (A2A, &decode)]);
        let relative: Vec<(f64, f64)> = direct
            .iter()
            .zip(&taped)
            .map(|((f, d), (_, t))| (*f, t - d))
            .collect();
        let bandwidth = minus_3db(&relative).expect("a −3 dB point");
        println!("{} Betamax chroma bandwidth {bandwidth:.3} MHz", source.0);
        assert!((0.4..=0.6).contains(&bandwidth), "{bandwidth} MHz");
    }
}

fn luma_snr(module: &str, source: (&str, &str, &str), extra: &[(&'static str, ParamValue)]) -> f64 {
    let r = registry();
    let params = deck(extra);
    let flat = [("pattern", e("flat")), ("flat_y", ParamValue::Float(0.5))];
    let out = chain(&r, source, &flat, 2, &[(module, &params)]);
    let field = out.last().unwrap();
    let n = field.line_count();
    let lines: Vec<Line> = (40..n - 20)
        .map(|k| Line::from_field(field, 0, k))
        .collect();
    let bandwidth = if source.0 == "625" { 5.0 } else { 4.2 };
    snr(&lines, 10.0, 45.0, bandwidth).unweighted_db
}

/// Beta II a little cleaner than VHS SP; Beta I cleaner still, Beta III noisier.
#[test]
fn snr_by_speed() {
    let mut measured = Vec::new();
    for source in [NTSC_Y_C, PAL_Y_C] {
        let vhs = luma_snr(VHS, source, &[]);
        let speed = |id| luma_snr(BETAMAX, source, &[("speed", e(id))]);
        let (b1, b2, b3) = (speed("beta1"), speed("beta2"), speed("beta3"));
        println!(
            "{} Betamax Beta I {b1:.2} dB, II {b2:.2} dB, III {b3:.2} dB; VHS SP {vhs:.2} dB",
            source.0
        );
        measured.push((vhs, b1, b2, b3));
    }
    for (vhs, b1, b2, b3) in measured {
        assert!(
            (vhs + 0.3..=vhs + 2.5).contains(&b2),
            "{b2} against VHS {vhs}"
        );
        assert!(b1 >= b2 + 2.0, "{b1} against {b2}");
        assert!(b3 <= b2 - 1.0, "{b3} against {b2}");
    }
}

/// The r.m.s. chroma (V) a grey field picks up from the neighbouring track holding colour bars.
fn crosstalk_error(
    format: &ColourUnderFormat,
    speed: &str,
    system: ColorSystem,
    comb: bool,
) -> f64 {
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
    let speed = format.speed(speed).unwrap().clone();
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

/// The acceptance: NTSC's "PI" scheme with a 1H comb, and PAL's track offset (track A 90° a
/// line behind track B) with a 2H comb, both cancel the neighbouring track's colour.
#[test]
fn comb_cancels_the_crosstalk() {
    for (system, speed) in [(ColorSystem::NtscM, "beta3"), (ColorSystem::Pal, "beta2")] {
        let format = betamax(lines_of(system), Some(system), BetaRecording::default()).unwrap();
        let (with, without) = (
            crosstalk_error(&format, speed, system, true),
            crosstalk_error(&format, speed, system, false),
        );
        println!(
            "{system:?} Betamax {speed} chroma crosstalk: {without:.4} without the comb, {with:.4} \
             with it"
        );
        assert!(without > 0.01, "{without}");
        assert!(with < without / 10.0, "{with} against {without}");
    }
}

/// The r.m.s. luma (V) a quiet Hi-Fi deck adds to a flat grey field, with the AFM at `afm`.
fn afm_error(source: (&str, &str, &str), afm: f64) -> f64 {
    let r = registry();
    let params = deck(&[
        ("noise", ParamValue::Float(0.0)),
        ("crosstalk", ParamValue::Float(0.0)),
        ("hifi", B(true)),
        ("afm", ParamValue::Float(afm)),
    ]);
    let flat = [("pattern", e("flat")), ("flat_y", ParamValue::Float(0.5))];
    let out = chain(&r, source, &flat, 2, &[(BETAMAX, &params)]);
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

/// The Hi-Fi deck's AFM carriers beat with the luma FM: faint at the nominal level (the SNR
/// drops by 0.5 dB at most), growing on a misaligned deck.
#[test]
fn hifi_afm_leaks() {
    let f = ParamValue::Float;
    for source in [NTSC_Y_C, PAL_Y_C] {
        let (off, nominal, hot) = (
            afm_error(source, 0.0),
            afm_error(source, 1.0),
            afm_error(source, 4.0),
        );
        let clean = luma_snr(BETAMAX, source, &[("hifi", B(true)), ("afm", f(0.0))]);
        let with = luma_snr(BETAMAX, source, &[("hifi", B(true))]);
        println!(
            "{} Betamax Hi-Fi luma r.m.s. mV: afm 0 {:.2}, 1 {:.2}, 4 {:.2}; SNR {clean:.2} dB \
             without, {with:.2} dB with",
            source.0,
            1e3 * off,
            1e3 * nominal,
            1e3 * hot
        );
        assert!(clean - with <= 0.5, "{clean} against {with}");
        assert!(hot > 2.0 * nominal.max(off), "{hot} against {nominal}");
    }
}

/// The colour bars through Betamax, quiet and decoded, keep the hue and saturation they decode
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
        let got = vectors(&[(BETAMAX, &quiet), (A2A, &decode)]);
        for (k, (a, b)) in got.iter().zip(&want).enumerate() {
            let da = (a.angle_deg() - b.angle_deg() + 540.0).rem_euclid(360.0) - 180.0;
            println!(
                "{} Betamax bar {k}: Y {:.3}, {:.3} at {:.1}° (direct Y {:.3}, {:.3})",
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
        .params_for(BETAMAX, None, params)
        .map_err(|e| e.to_string())?;
    let mut m = r.instantiate(BETAMAX, &p).map_err(|e| e.to_string())?;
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
    let hypothetical = ("hypothetical", B(true));
    assert_eq!(configure(&r, &[], pal).unwrap(), pal);
    assert_eq!(configure(&r, &[("speed", e("beta3"))], ntsc).unwrap(), ntsc);
    // No S-Video: an ED Beta deck, or hypothetical.
    let yc = [("output", e("svideo"))];
    let err = configure(&r, &yc, ntsc).unwrap_err();
    assert!(
        err.contains("Betamax decks had no S-Video output (set deck to ED Beta, or hypothetical"),
        "{err}"
    );
    let svideo = AnalogFormat {
        form: SignalForm::SVideo,
        ..ntsc
    };
    assert_eq!(
        configure(&r, &[yc[0].clone(), hypothetical.clone()], ntsc).unwrap(),
        svideo
    );
    // PAL had one speed, and no SuperBeta.
    for speed in ["beta1", "beta3"] {
        let err = configure(&r, &[("speed", e(speed))], pal).unwrap_err();
        assert!(err.contains("Betamax had no Beta"), "{err}");
        assert!(configure(&r, &[("speed", e(speed)), hypothetical.clone()], pal).is_ok());
    }
    let superbeta = ("superbeta", B(true));
    let err = configure(&r, std::slice::from_ref(&superbeta), pal).unwrap_err();
    assert!(err.contains("no SuperBeta on 625"), "{err}");
    assert!(configure(&r, &[superbeta.clone(), hypothetical.clone()], pal).is_ok());
    assert!(configure(&r, &[superbeta, ("hifi", B(true))], ntsc).is_ok());
    // PAL-M, PAL-N and SECAM (as MESECAM) are real; no SP.
    for system in [ColorSystem::PalM, ColorSystem::PalN, ColorSystem::Secam] {
        assert!(configure(&r, &[], AnalogFormat::composite(system, 2)).is_ok());
    }
    assert!(r.params_for(BETAMAX, None, &[("speed", e("sp"))]).is_err());
    // Every preset configures on NTSC; those not NTSC-only on PAL too.
    for p in &r.get(BETAMAX).unwrap().presets {
        let params = r.params_for(BETAMAX, Some(p.id), &[]).unwrap();
        for input in [ntsc, pal] {
            let mut m = r.instantiate(BETAMAX, &params).unwrap();
            let ok = m.configure(&[SignalFormat::AnalogVideo(input)]).is_ok();
            let ntsc_only = matches!(p.id, "beta3" | "superbeta_hifi");
            assert_eq!(ok, input == ntsc || !ntsc_only, "{}", p.id);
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
    let hifi = BetaRecording {
        superbeta: true,
        hifi: true,
    };
    let n = checksum_of(
        &betamax(525, Some(ColorSystem::NtscM), hifi).unwrap(),
        "beta3",
    );
    let p = checksum_of(
        &betamax(625, Some(ColorSystem::Pal), BetaRecording::default()).unwrap(),
        "beta2",
    );
    assert_eq!((n, p), CHECKSUMS);
}

const CHECKSUMS: (u64, u64) = (0xe4f4_a3f2_b4de_5590, 0x9c7a_7604_ba7b_e7b9);
