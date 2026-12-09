//! U-matic (#30) on the colour-under engine: luma −6 dB near 3.2 MHz (about 250 lines) on Low
//! Band and near 4.2 MHz (about 330 lines) on High Band and SP, on NTSC and PAL; the chroma; SNR
//! about Betamax's on Low Band, better on High Band and SP; the guard bands (a small tracking
//! error reads none of the neighbour, no comb needed); the bars; refusals; locked checksums.

use mrvs_core::module::{ParamValue, Registry, Seeder};
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm, SignalFormat};
use mrvs_core::standards::ColorSystem;
use mrvs_measure::Line;
use mrvs_measure::measure::{component_vectors, multiburst_response, snr, sweep_response};
use mrvs_tape::colour_under::{ColourUnder, ColourUnderFormat, Condition, DeckSettings};
use mrvs_tape::formats::umatic::{UmaticBand, umatic};
use mrvs_video::pattern::Channel;

mod common;
use common::*;

const BANDS: [(&str, UmaticBand); 3] = [
    ("low", UmaticBand::Low),
    ("high", UmaticBand::High),
    ("sp", UmaticBand::Sp),
];

/// The luma response at `freqs` (MHz) from the sweep, through U-matic in `band`.
fn sweep(source: (&str, &str, &str), band: &str, freqs: &[f64]) -> Vec<(f64, f64)> {
    let r = registry();
    let params = deck(&[("noise", ParamValue::Float(0.0)), ("band", e(band))]);
    let out = chain(
        &r,
        source,
        &[("pattern", e("sweep"))],
        2,
        &[(UMATIC, &params)],
    );
    let field = out.last().unwrap();
    let g = geometry(*field.format());
    let max = g.family.sweep_max_mhz();
    sweep_response(&g, Channel::Luma, max, &lines(field, 0), freqs)
}

#[test]
fn luma_response() {
    for (band, (above, below)) in [
        ("low", (2.9, 3.5)),
        ("high", (3.9, 4.5)),
        ("sp", (3.9, 4.5)),
    ] {
        for source in [NTSC_Y_C, PAL_Y_C] {
            let freqs = [0.5, 1.0, 2.0, 2.6, 2.9, 3.2, 3.5, 3.9, 4.2, 4.5, 4.8];
            let swept = sweep(source, band, &freqs);
            for (mhz, db) in &swept {
                println!(
                    "{} U-matic {band} luma sweep {mhz:.2} MHz: {db:+.2} dB",
                    source.0
                );
            }
            let at = |f: f64| swept.iter().find(|(m, _)| *m == f).unwrap().1;
            assert!(
                at(0.5).abs() < 1.0 && at(1.0).abs() < 1.5,
                "{band} {swept:?}"
            );
            assert!(at(above) > -6.0 && at(below) < -6.0, "{band} {swept:?}");
        }
    }
}

/// The chroma's response at 0.5 MHz against the same bars decoded directly: the multiburst's
/// lowest packet. Its steps (0.5, 0.75 MHz) are too coarse for a −3 dB point: the response falls
/// 20 dB or more between them.
#[test]
fn chroma_bandwidth() {
    let r = registry();
    let decode = [("form", e("ypbpr"))];
    // Low Band's two 0.5 MHz filters (−6 dB each there), High Band's and SP's 0.6 MHz ones.
    for (band, range) in [
        ("low", -14.0..=-6.0),
        ("high", -4.5..=-1.5),
        ("sp", -4.5..=-1.5),
    ] {
        let quiet = deck(&[("noise", ParamValue::Float(0.0)), ("band", e(band))]);
        for source in [NTSC_Y_C, PAL_Y_C] {
            let response = |steps: &[Step]| {
                let out = chain(&r, source, &[("pattern", e("chroma_multiburst"))], 3, steps);
                let field = out.last().unwrap();
                let g = geometry(AnalogFormat::composite(system_of(source), 4));
                multiburst_response(&g, Channel::Chroma, &lines(field, 1))
            };
            let (direct, taped) = (
                response(&[(A2A, &decode)]),
                response(&[(UMATIC, &quiet), (A2A, &decode)]),
            );
            let (mhz, db) = (direct[0].0, taped[0].1 - direct[0].1);
            println!(
                "{} U-matic {band} chroma at {mhz} MHz: {db:+.2} dB",
                source.0
            );
            assert_eq!(mhz, 0.5);
            assert!(range.contains(&db), "{band} {db} dB");
        }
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

/// Low Band about as clean as Betamax at Beta II; High Band and SP cleaner; a tracking error
/// inside the guard band costs SNR.
#[test]
fn snr_by_band() {
    let mut measured = Vec::new();
    for source in [NTSC_Y_C, PAL_Y_C] {
        let beta = luma_snr(BETAMAX, source, &[]);
        let band = |id| luma_snr(UMATIC, source, &[("band", e(id))]);
        let (lb, hb, sp) = (band("low"), band("high"), band("sp"));
        let off = luma_snr(UMATIC, source, &[("tracking", ParamValue::Float(0.3))]);
        println!(
            "{} U-matic Low Band {lb:.2} dB, High Band {hb:.2} dB, SP {sp:.2} dB, Low Band \
             0.3 off track {off:.2} dB; Betamax Beta II {beta:.2} dB",
            source.0
        );
        measured.push((beta, lb, hb, sp, off));
    }
    for (beta, lb, hb, sp, off) in measured {
        assert!(
            (beta - 1.5..=beta + 1.5).contains(&lb),
            "{lb} against {beta}"
        );
        assert!(hb >= lb + 0.5, "{hb} against {lb}");
        assert!(sp >= lb + 1.5, "{sp} against {lb}");
        assert!(off <= lb - 1.0, "{off} against {lb}");
    }
}

/// The r.m.s. chroma (V) a grey field picks up from the neighbouring track holding colour bars,
/// with the heads `tracking` off track.
fn neighbour_chroma(format: &ColourUnderFormat, system: ColorSystem, tracking: f64) -> f64 {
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
    let settings = DeckSettings {
        noise: 0.0,
        crosstalk: 1.0,
        condition: Condition {
            tracking,
            ..Condition::default()
        },
        ..DeckSettings::default()
    };
    let mut deck =
        ColourUnder::new(*bars[0].format(), format, &format.speeds[0], &settings, 0).unwrap();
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

/// The acceptance: no crosstalk on track (no phase scheme, no comb needed), none from a small
/// tracking error inside the guard band, and the neighbour's colour once the head reaches it.
#[test]
fn guard_bands_keep_the_neighbour_out() {
    for system in [ColorSystem::NtscM, ColorSystem::Pal] {
        let format = umatic(lines_of(system), Some(system), UmaticBand::Low).unwrap();
        let [on, inside, over] = [0.0, 0.2, 0.7].map(|t| neighbour_chroma(&format, system, t));
        println!(
            "{system:?} U-matic neighbour's chroma: {on:.4} on track, {inside:.4} 0.2 off, \
             {over:.4} 0.7 off"
        );
        assert!(on < 0.002 && inside < 0.002, "{on} {inside}");
        assert!(over > 0.01, "{over}");
    }
}

/// The colour bars through U-matic, quiet and decoded, keep the hue and saturation they decode
/// to directly.
#[test]
fn bars_survive_the_round_trip() {
    let r = registry();
    let decode = [("form", e("ypbpr"))];
    for (band, _) in BANDS {
        let quiet = deck(&[("noise", ParamValue::Float(0.0)), ("band", e(band))]);
        for source in [NTSC_Y_C, PAL_Y_C] {
            let vectors = |steps: &[Step]| {
                let out = chain(&r, source, &[("pattern", e("smpte_bars"))], 4, steps);
                let field = out.last().unwrap();
                let g = geometry(AnalogFormat::composite(system_of(source), 4));
                component_vectors(&g, field, field.line_count() / 2, 7)
            };
            let want = vectors(&[(A2A, &decode)]);
            let got = vectors(&[(UMATIC, &quiet), (A2A, &decode)]);
            for (k, (a, b)) in got.iter().zip(&want).enumerate() {
                let da = (a.angle_deg() - b.angle_deg() + 540.0).rem_euclid(360.0) - 180.0;
                assert!((a.luma - b.luma).abs() < 0.02, "{band} bar {k} luma");
                if b.amplitude() > 0.05 {
                    assert!(da.abs() < 3.0, "{band} bar {k}: {da:.2}°");
                    assert!(
                        (a.amplitude() / b.amplitude() - 1.0).abs() < 0.1,
                        "{band} bar {k}"
                    );
                }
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
        .params_for(UMATIC, None, params)
        .map_err(|e| e.to_string())?;
    let mut m = r.instantiate(UMATIC, &p).map_err(|e| e.to_string())?;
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
    let hypothetical = ("hypothetical", ParamValue::Bool(true));
    for (band, _) in BANDS {
        assert_eq!(configure(&r, &[("band", e(band))], pal).unwrap(), pal);
    }
    assert_eq!(configure(&r, &[("band", e("sp"))], ntsc).unwrap(), ntsc);
    // High Band was a PAL format.
    let high = ("band", e("high"));
    let err = configure(&r, std::slice::from_ref(&high), ntsc).unwrap_err();
    assert!(err.contains("no High Band on 525 lines"), "{err}");
    assert!(configure(&r, &[high, hypothetical.clone()], ntsc).is_ok());
    // No S-Video but hypothetically.
    let yc = [("output", e("svideo"))];
    let err = configure(&r, &yc, pal).unwrap_err();
    assert!(
        err.contains("U-matic decks had no S-Video output (set hypothetical"),
        "{err}"
    );
    let svideo = AnalogFormat {
        form: SignalForm::SVideo,
        ..pal
    };
    assert_eq!(
        configure(&r, &[yc[0].clone(), hypothetical], pal).unwrap(),
        svideo
    );
    // PAL-M, PAL-N and SECAM (as MESECAM) are real; no speed.
    for system in [ColorSystem::PalM, ColorSystem::PalN, ColorSystem::Secam] {
        for (band, _) in [BANDS[0], BANDS[2]] {
            let input = AnalogFormat::composite(system, 2);
            assert!(
                configure(&r, &[("band", e(band))], input).is_ok(),
                "{system:?} {band}"
            );
        }
    }
    assert!(r.params_for(UMATIC, None, &[("speed", e("sp"))]).is_err());
    // Every preset configures on PAL; those not PAL-only on NTSC too.
    for p in &r.get(UMATIC).unwrap().presets {
        let params = r.params_for(UMATIC, Some(p.id), &[]).unwrap();
        for input in [ntsc, pal] {
            let mut m = r.instantiate(UMATIC, &params).unwrap();
            let ok = m.configure(&[SignalFormat::AnalogVideo(input)]).is_ok();
            assert_eq!(ok, input == pal || p.id != "hb_broadcast", "{}", p.id);
        }
    }
}

/// Noise on, the same with 1 and 7 threads.
fn checksum_of(format: &ColourUnderFormat) -> u64 {
    let r = registry();
    let source = if format.lines == 625 {
        PAL_Y_C
    } else {
        NTSC_Y_C
    };
    let input = chain(&r, source, &[("pattern", e("smpte_bars"))], 3, &[]);
    let run = |threads| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap()
            .install(|| {
                let mut deck = ColourUnder::new(
                    *input[0].format(),
                    format,
                    &format.speeds[0],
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
    let n = checksum_of(&umatic(525, Some(ColorSystem::NtscM), UmaticBand::Low).unwrap());
    let p = checksum_of(&umatic(625, Some(ColorSystem::Pal), UmaticBand::High).unwrap());
    assert_eq!((n, p), CHECKSUMS);
}

const CHECKSUMS: (u64, u64) = (0x1fd0_c297_9a3e_b44c, 0x96f5_113b_ed7e_b9b5);
