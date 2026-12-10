//! U-matic (#30) on the colour-under engine: luma −6 dB near 3.2 MHz (about 250 lines) on Low
//! Band and near 4.2 MHz (about 330 lines) on High Band and SP, on NTSC and PAL; the chroma; SNR
//! about Betamax's on Low Band, better on High Band and SP; the guard bands (a small tracking
//! error reads none of the neighbour, no comb needed); the bars; the dub link (Y/688) against
//! composite over generations; refusals; locked checksums.

use mrvs_core::module::{ParamValue, Registry, Seeder};
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm, SignalFormat};
use mrvs_core::standards::ColorSystem;
use mrvs_measure::Line;
use mrvs_measure::measure::{component_vectors, multiburst_response, snr, sweep_response};
use mrvs_tape::colour_under::{ColourUnder, ColourUnderFormat, Condition, DeckSettings};
use mrvs_tape::deck::{DubLink, DubSpec, Machine, Tier};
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
    sweep_with(source, &[("band", e(band))], freqs)
}

/// The luma response at `freqs` (MHz) from the sweep, through U-matic set by `extra`.
fn sweep_with(
    source: (&str, &str, &str),
    extra: &[(&'static str, ParamValue)],
    freqs: &[f64],
) -> Vec<(f64, f64)> {
    let r = registry();
    let mut extra = extra.to_vec();
    extra.push(("noise", ParamValue::Float(0.0)));
    let params = deck(&extra);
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

/// The chroma's −3 dB point from the chroma sweep: Low Band's two 0.5 MHz filters (−6 dB each
/// there) put it near 0.4 MHz, High Band's and SP's 0.6 MHz ones near 0.5 MHz.
#[test]
fn chroma_bandwidth() {
    let r = registry();
    for (band, range) in [
        ("low", 0.35..=0.45),
        ("high", CHROMA_BANDWIDTH),
        ("sp", CHROMA_BANDWIDTH),
    ] {
        let quiet = deck(&[("noise", ParamValue::Float(0.0)), ("band", e(band))]);
        for source in [NTSC_Y_C, PAL_Y_C] {
            let bw = chroma_minus_3db(&r, source, &[(UMATIC, &quiet)]);
            println!("{} U-matic {band} chroma bandwidth {bw:.3} MHz", source.0);
            assert!(range.contains(&bw), "{band} {bw} MHz");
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

/// A Low Band tape plays the same on a High Band or SP deck (they switch down to Low Band).
#[test]
fn sp_deck_plays_low_band_as_low_band() {
    let r = registry();
    let run = |deck_band: &str| {
        let params = deck(&[("band", e("low")), ("deck", e(deck_band))]);
        let out = chain(
            &r,
            PAL_Y_C,
            &[("pattern", e("smpte_bars"))],
            3,
            &[(UMATIC, &params)],
        );
        checksum(&out)
    };
    let own = run("tape");
    assert_eq!(run("low"), own);
    assert_eq!(run("high"), own);
    assert_eq!(run("sp"), own);
}

/// A PAL High Band tape on a Low Band deck: no colour (the colour-under is at 924 kHz, the deck
/// looks at 688 kHz), the levels held by the sync-tip clamp, and the Low Band deck's narrower
/// luma.
#[test]
fn low_band_deck_plays_high_band_in_black_and_white() {
    let r = registry();
    let decode = [("form", e("ypbpr"))];
    let quiet = |deck_band: &'static str| {
        deck(&[
            ("noise", ParamValue::Float(0.0)),
            ("band", e("high")),
            ("deck", e(deck_band)),
        ])
    };
    let (own, low) = (quiet("tape"), quiet("low"));
    let fields = |steps: &[Step]| chain(&r, PAL_Y_C, &[("pattern", e("smpte_bars"))], 4, steps);
    let g = geometry(AnalogFormat::composite(ColorSystem::Pal, 4));
    let vectors = |field: &AnalogField| component_vectors(&g, field, field.line_count() / 2, 7);
    let want = fields(&[(UMATIC, &own), (A2A, &decode)]);
    let got = fields(&[(UMATIC, &low), (A2A, &decode)]);
    let (want, got) = (want.last().unwrap(), got.last().unwrap());
    for (k, (a, b)) in vectors(got).iter().zip(&vectors(want)).enumerate() {
        println!(
            "bar {k}: luma {:.3} (HB deck {:.3}), chroma {:.3} (HB deck {:.3})",
            a.luma,
            b.luma,
            a.amplitude(),
            b.amplitude()
        );
        assert!(a.amplitude() < 0.01, "bar {k}: {:.3}", a.amplitude());
        assert!((a.luma - b.luma).abs() < 0.03, "bar {k} luma");
    }
    // The sync tip and blanking (the S-Video out's luma, before the decoder), mid-field.
    let raw = |steps: &[Step]| {
        let out = fields(steps);
        let field = out.last().unwrap();
        let raster = mrvs_video::raster::Raster::new(*field.format()).unwrap();
        let spl = raster.samples_per_line() as usize;
        let n = field.line_count() as usize / 2;
        let at = |us: f64| field.channel(0)[n * spl + (us * raster.fs_mhz()) as usize];
        (at(2.0), at(9.0))
    };
    let ((tip, blank), (tip_hb, blank_hb)) = (raw(&[(UMATIC, &low)]), raw(&[(UMATIC, &own)]));
    println!("sync tip {tip:.3} V (HB deck {tip_hb:.3}), blanking {blank:.3} V ({blank_hb:.3})");
    assert!((tip - tip_hb).abs() < 0.02 && (blank - blank_hb).abs() < 0.02);
    // The Low Band deck's low-pass: −6 dB where Low Band's is (2.9–3.5 MHz), below High Band's
    // (above 3.9). The tape's 800 ns pre-emphasis against the deck's 600 ns de-emphasis lifts
    // the lows a little.
    let freqs = [0.5, 1.0, 2.0, 2.9, 3.5, 3.9];
    let swept = sweep_with(PAL_Y_C, &[("band", e("high")), ("deck", e("low"))], &freqs);
    println!("HB tape on an LB deck: {swept:?}");
    let at = |f: f64| swept.iter().find(|(m, _)| *m == f).unwrap().1;
    assert!(at(0.5).abs() < 2.0 && at(1.0).abs() < 1.5, "{swept:?}");
    assert!(at(2.9) > -6.0 && at(3.5) < -6.0, "{swept:?}");
}

/// Low Band, 3 generations over `link` (the last deck's S-Video out, decoded): the chroma
/// multiburst's 0.5 MHz packet against the bars decoded directly (dB), and the chroma's SNR on
/// a grey field (Pb and Pr's noise to 1.5 MHz, dB).
fn three_generations(source: (&str, &str, &str), link: &str) -> (f64, f64) {
    let r = registry();
    let decode = [("form", e("ypbpr"))];
    let dubbed = deck(&[("generations", ParamValue::Int(3)), ("dub_link", e(link))]);
    let quiet = {
        let mut p = dubbed.clone();
        p.push(("noise", ParamValue::Float(0.0)));
        p
    };
    let g = geometry(AnalogFormat::composite(system_of(source), 4));
    let response = |steps: &[Step]| {
        let out = chain(&r, source, &[("pattern", e("chroma_multiburst"))], 5, steps);
        multiburst_response(&g, Channel::Chroma, &lines(out.last().unwrap(), 1))
    };
    let direct = response(&[(A2A, &decode)]);
    let taped = response(&[(UMATIC, &quiet), (A2A, &decode)]);
    let flat = [("pattern", e("flat")), ("flat_y", ParamValue::Float(0.5))];
    let out = chain(&r, source, &flat, 5, &[(UMATIC, &dubbed), (A2A, &decode)]);
    let field = out.last().unwrap();
    let n = field.line_count();
    let noise = |ch: usize| {
        let l: Vec<Line> = (40..n - 20)
            .map(|k| Line::from_field(field, ch, k))
            .collect();
        snr(&l, 10.0, 45.0, 1.5).unweighted_db
    };
    (taped[0].1 - direct[0].1, (noise(1) + noise(2)) / 2.0)
}

/// The acceptance: over three generations the dub link, which keeps the chroma under, loses
/// less of the chroma's bandwidth than composite (Y/C split, the chroma down to baseband and up
/// again at each copy) and picks up a little less chroma noise (each tape's own noise in the
/// colour-under band builds either way: about 0.8 dB better on NTSC, 0.2 dB on PAL).
#[test]
fn dub_link_keeps_the_chroma() {
    for source in [NTSC_Y_C, PAL_Y_C] {
        let (c_bw, c_snr) = three_generations(source, "composite");
        let (d_bw, d_snr) = three_generations(source, "dub");
        println!(
            "{} U-matic Low Band, 3 generations: chroma at 0.5 MHz {c_bw:+.2} dB composite, \
             {d_bw:+.2} dB dub; chroma SNR {c_snr:.2} dB composite, {d_snr:.2} dB dub",
            source.0
        );
        assert!(d_bw >= c_bw + 1.0, "{d_bw} against {c_bw}");
        assert!(d_snr > c_snr + 0.1, "{d_snr} against {c_snr}");
    }
}

/// One generation doesn't use the link: the output is the same whichever is set.
#[test]
fn one_generation_ignores_the_link() {
    let r = registry();
    let run = |link: &str| {
        let params = deck(&[("dub_link", e(link)), ("noise", ParamValue::Float(1.0))]);
        let out = chain(
            &r,
            PAL_Y_C,
            &[("pattern", e("smpte_bars"))],
            3,
            &[(UMATIC, &params)],
        );
        checksum(&out)
    };
    let composite = run("composite");
    assert_eq!(run("dub"), composite);
    assert_eq!(run("svideo"), composite);
}

/// Three generations over the dub link with a worn tape and transport: the same with 1 and 7
/// threads, and locked.
#[test]
fn dub_link_is_deterministic() {
    let r = registry();
    let input = chain(&r, NTSC_Y_C, &[("pattern", e("smpte_bars"))], 4, &[]);
    let format = umatic(525, Some(ColorSystem::NtscM), UmaticBand::Low).unwrap();
    let settings = DeckSettings {
        condition: Condition {
            dropouts_per_s: 100.0,
            dropout_us: 10.0,
            jitter_ns: 50.0,
            wow_us: 2.0,
            tension_us: 1.0,
            tracking: 0.2,
            head_wear: 0.3,
            ..Condition::default()
        },
        ..DeckSettings::default()
    };
    let dub = DubSpec {
        generations: 3,
        link: DubLink::Dub,
        ..DubSpec::default()
    };
    let run = |threads| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap()
            .install(|| {
                let mut m = Machine::new(
                    *input[0].format(),
                    &format,
                    &format,
                    &format.speeds[0],
                    &settings,
                    &Tier::Prosumer.deck(),
                    &dub,
                    SignalForm::Composite,
                )
                .unwrap();
                let seeder = Seeder::new(42, mrvs_core::graph::NodeId(3));
                let mut out = Vec::new();
                for f in &input {
                    out.extend(m.push(f.clone(), &seeder).unwrap());
                }
                out.extend(m.finish(&seeder).unwrap());
                assert_eq!(out.len(), input.len());
                checksum(&out)
            })
    };
    let (a, b) = (run(1), run(7));
    println!("dub link checksum {a:#018x}");
    assert_eq!(a, b);
    assert_eq!(a, DUB_CHECKSUM);
}

const DUB_CHECKSUM: u64 = 0x51b6_9f94_8a98_0db6;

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
        [SignalFormat::AnalogVideo(f), ..] => Ok(*f),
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
        configure(&r, &[yc[0].clone(), hypothetical.clone()], pal).unwrap(),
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
    // The dub link takes no TBC; only U-matic has one.
    let dub = [("generations", ParamValue::Int(2)), ("dub_link", e("dub"))];
    assert!(configure(&r, &dub, pal).is_ok());
    let with_tbc = [dub[0].clone(), dub[1].clone(), ("dub_tbc", e("full"))];
    let err = configure(&r, &with_tbc, pal).unwrap_err();
    assert!(err.contains("a TBC can't take the dub link"), "{err}");
    assert!(r.params_for(VHS, None, &dub).is_err());
    // Decks of another band: SP tapes only on SP decks, High Band decks only on 625 lines.
    for deck_band in ["low", "high"] {
        let params = [("band", e("sp")), ("deck", e(deck_band))];
        let err = configure(&r, &params, pal).unwrap_err();
        assert!(
            err.contains("SP tapes don't play on Low or High Band decks"),
            "{err}"
        );
        let params = [params[0].clone(), params[1].clone(), hypothetical.clone()];
        assert!(configure(&r, &params, pal).is_ok(), "{deck_band}");
    }
    let hb_deck = [("band", e("low")), ("deck", e("high"))];
    let err = configure(&r, &hb_deck, ntsc).unwrap_err();
    assert!(err.contains("no High Band decks on 525 lines"), "{err}");
    let with = [hb_deck[0].clone(), hb_deck[1].clone(), hypothetical.clone()];
    assert!(configure(&r, &with, ntsc).is_ok());
    assert!(configure(&r, &[("band", e("high")), ("deck", e("sp"))], pal).is_ok());
    assert!(configure(&r, &[("band", e("low")), ("deck", e("sp"))], ntsc).is_ok());
    // Every preset configures on PAL; those not PAL-only on NTSC too.
    for p in &r.get(UMATIC).unwrap().presets {
        let params = r.params_for(UMATIC, Some(p.id), &[]).unwrap();
        for input in [ntsc, pal] {
            let mut m = r.instantiate(UMATIC, &params).unwrap();
            let ok = m.configure(&[SignalFormat::AnalogVideo(input)]).is_ok();
            let pal_only = matches!(p.id, "hb_broadcast" | "hb_on_lb");
            assert_eq!(ok, input == pal || !pal_only, "{}", p.id);
        }
    }
}

/// Noise on, the same with 1 and 7 threads; the tape on `format`, played on a deck for `played`.
fn checksum_of(format: &ColourUnderFormat, played: &ColourUnderFormat) -> u64 {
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
                .unwrap()
                .played_on(played);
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
    let lb = umatic(525, Some(ColorSystem::NtscM), UmaticBand::Low).unwrap();
    let n = checksum_of(&lb, &lb);
    let hb = umatic(625, Some(ColorSystem::Pal), UmaticBand::High).unwrap();
    let p = checksum_of(&hb, &hb);
    // A High Band tape on a Low Band deck.
    let lb_625 = umatic(625, Some(ColorSystem::Pal), UmaticBand::Low).unwrap();
    let m = checksum_of(&hb, &lb_625);
    assert_eq!((n, p, m), CHECKSUMS);
}

const CHECKSUMS: (u64, u64, u64) = (
    0x1fd0_c297_9a3e_b44c,
    0x96f5_113b_ed7e_b9b5,
    0x9fd2_7273_924f_eebe,
);
