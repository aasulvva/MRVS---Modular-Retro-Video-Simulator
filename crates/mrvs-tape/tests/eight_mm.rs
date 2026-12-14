//! Video8 and Hi8 (#28) on the colour-under engine: luma −6 dB near 3.1 MHz (Video8) and near
//! 5 MHz (Hi8) on NTSC and PAL; the chroma, the same on both; SNR on MP and ME tape and at LP;
//! the "PI" (NTSC) and 90°-lag (PAL) schemes' comb; the AFM and ATF tones' leaks; the bars;
//! refusals; locked checksums; a transcode of the playback that holds the hue.

use mrvs_core::module::{ParamValue, Registry, Seeder};
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm, SignalFormat};
use mrvs_core::standards::{ColorSystem, HdRate, HdScan, LineStandard};
use mrvs_measure::Line;
use mrvs_measure::measure::{component_vectors, snr, sweep_response};
use mrvs_tape::colour_under::{ColourUnder, ColourUnderFormat, DeckSettings};
use mrvs_tape::colour_under::{RecordedTone, ToneKind};
use mrvs_tape::formats::eight_mm::{
    AFM_DIFFERENCE_LEVEL, AFM_LEVEL, EightMmTape, afm_difference, hi8, video8,
};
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
fn luma_response() {
    // (module, the frequencies either side of the −6 dB point, MHz).
    for (module, (above, below)) in [(VIDEO8, (2.8, 3.4)), (HI8, (4.6, 5.4))] {
        for source in [NTSC_Y_C, PAL_Y_C] {
            let freqs = [0.5, 1.0, 2.0, 2.5, 2.8, 3.1, 3.4, 4.0, 4.6, 5.0, 5.4];
            let swept = sweep(module, source, &freqs);
            for (mhz, db) in &swept {
                println!("{} {module} luma sweep {mhz:.2} MHz: {db:+.2} dB", source.0);
            }
            let at = |f: f64| swept.iter().find(|(m, _)| *m == f).unwrap().1;
            assert!(at(0.5).abs() < 1.0 && at(1.0).abs() < 1.5, "{swept:?}");
            assert!(at(above) > -6.0 && at(below) < -6.0, "{module} {swept:?}");
        }
    }
}

#[test]
fn chroma_bandwidth() {
    let r = registry();
    // With the ATF pilots on: the playback chroma band-pass takes them out.
    let quiet = deck(&[("noise", ParamValue::Float(0.0))]);
    for source in [NTSC_Y_C, PAL_Y_C] {
        let bandwidth = |module| chroma_minus_3db(&r, source, &[(module, &quiet)]);
        let (v, h) = (bandwidth(VIDEO8), bandwidth(HI8));
        println!(
            "{} chroma bandwidth: Video8 {v:.3} MHz, Hi8 {h:.3} MHz",
            source.0
        );
        assert!(CHROMA_BANDWIDTH.contains(&v), "{v} MHz");
        assert!((v - h).abs() <= 0.02, "{v} against {h}");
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

#[test]
fn snr_by_tape_and_speed() {
    let mut measured = Vec::new();
    for (module, range) in [(VIDEO8, 42.0..=46.0), (HI8, 43.0..=47.0)] {
        for source in [NTSC_Y_C, PAL_Y_C] {
            let sp = luma_snr(module, source, &[]);
            let me = luma_snr(module, source, &[("tape_type", e("me"))]);
            let lp = luma_snr(module, source, &[("speed", e("lp"))]);
            println!(
                "{} {module} SP MP {sp:.2} dB, ME {me:.2} dB, LP {lp:.2} dB",
                source.0
            );
            measured.push((module, range.clone(), sp, me, lp));
        }
    }
    for (module, range, sp, me, lp) in measured {
        assert!(range.contains(&sp), "{module} {sp} dB");
        assert!(me >= sp + 1.0, "{module} ME {me} against {sp}");
        assert!(lp <= sp - 2.0, "{module} LP {lp} against {sp}");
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
        &[("pattern", e("flat")), ("flat_y", ParamValue::Float(0.5))],
        2,
        &[],
    );
    let speed = format.speed("lp").unwrap().clone();
    // The tones off: they leak into the chroma whatever the comb does (see `tones_leak`).
    let settings = DeckSettings {
        noise: 0.0,
        crosstalk: 1.0,
        comb,
        afm: 0.0,
        atf: 0.0,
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

#[test]
fn comb_cancels_the_crosstalk() {
    for system in [ColorSystem::NtscM, ColorSystem::Pal] {
        let format = video8(lines_of(system), Some(system), EightMmTape::Mp).unwrap();
        let (with, without) = (
            crosstalk_error(&format, system, true),
            crosstalk_error(&format, system, false),
        );
        println!(
            "{system:?} Video8 LP chroma crosstalk: {without:.4} without the comb, {with:.4} with it"
        );
        assert!(without > 0.01, "{without}");
        assert!(with < without / 10.0, "{with} against {without}");
    }
}

/// The r.m.s. luma and chroma (V) a quiet deck adds to a flat grey field, with the AFM and ATF
/// at `afm` and `atf`.
fn tone_error(module: &str, source: (&str, &str, &str), afm: f64, atf: f64) -> (f64, f64) {
    let r = registry();
    let params = deck(&[
        ("noise", ParamValue::Float(0.0)),
        ("crosstalk", ParamValue::Float(0.0)),
        ("afm", ParamValue::Float(afm)),
        ("atf", ParamValue::Float(atf)),
    ]);
    let flat = [("pattern", e("flat")), ("flat_y", ParamValue::Float(0.5))];
    let out = chain(&r, source, &flat, 2, &[(module, &params)]);
    let field = out.last().unwrap();
    let rms = |ch: usize| {
        let (mut sum, mut count) = (0.0, 0usize);
        for k in 40..field.line_count() - 20 {
            let line = Line::from_field(field, ch, k);
            let range = line.range(10.0, 45.0);
            let mean = range
                .clone()
                .map(|i| f64::from(line.samples[i]))
                .sum::<f64>()
                / range.len() as f64;
            for i in range {
                sum += (f64::from(line.samples[i]) - if ch == 0 { mean } else { 0.0 }).powi(2);
                count += 1;
            }
        }
        (sum / count as f64).sqrt()
    };
    (rms(0), rms(1))
}

/// The AFM carriers (Video8's mono 1.5 MHz, Hi8's stereo pair at 1.5 and 1.7 MHz) beat with the
/// luma FM: faint at the nominal level (the SNR drops by 0.7 dB at most: the LC luma low-passes'
/// gentle roll-off lets a little of the beat through), growing on a misaligned deck. The ATF pilots fall in the colour-under's band, but
/// the playback chroma band-pass takes them out: under 1 mV of chroma even at 4 (70–90 mV
/// without it).
#[test]
fn tones_leak() {
    let f = ParamValue::Float;
    for module in [VIDEO8, HI8] {
        for source in [NTSC_Y_C, PAL_Y_C] {
            let off = tone_error(module, source, 0.0, 0.0);
            let nominal = tone_error(module, source, 1.0, 1.0);
            let afm = tone_error(module, source, 4.0, 0.0);
            let atf = tone_error(module, source, 0.0, 4.0);
            let clean = luma_snr(module, source, &[("afm", f(0.0)), ("atf", f(0.0))]);
            let with = luma_snr(module, source, &[]);
            println!(
                "{} {module} luma/chroma r.m.s. mV: off {:.2}/{:.2}, nominal {:.2}/{:.2}, afm 4 \
                 {:.2}/{:.2}, atf 4 {:.2}/{:.2}; SNR {clean:.2} dB without, {with:.2} dB with",
                source.0,
                1e3 * off.0,
                1e3 * off.1,
                1e3 * nominal.0,
                1e3 * nominal.1,
                1e3 * afm.0,
                1e3 * afm.1,
                1e3 * atf.0,
                1e3 * atf.1,
            );
            assert!(clean - with <= 0.7, "{module} {clean} against {with}");
            assert!(afm.0 > 2.0 * nominal.0.max(off.0), "{module} {afm:?}");
            assert!(atf.1 < 1e-3, "{module} {atf:?}");
        }
    }
}

/// Stereo's L−R carrier: 1.7 MHz, 2 dB under the main one, driven by the Hi-Fi engine's second
/// carrier.
#[test]
fn the_difference_carrier() {
    for lines in [525, 625] {
        assert_eq!(
            afm_difference(lines),
            RecordedTone {
                kind: ToneKind::Afm,
                freqs_hz: vec![1.7e6],
                level: AFM_DIFFERENCE_LEVEL,
                carrier: Some(1),
            }
        );
    }
    let db = 20.0 * (AFM_DIFFERENCE_LEVEL / AFM_LEVEL).log10();
    assert!((db + 2.0).abs() < 0.01, "{db}");
}

/// The colour bars through Video8 and Hi8, quiet and decoded, keep the hue and saturation they
/// decode to directly.
#[test]
fn bars_survive_the_round_trip() {
    let r = registry();
    let decode = [("form", e("ypbpr"))];
    let quiet = deck(&[
        ("noise", ParamValue::Float(0.0)),
        ("crosstalk", ParamValue::Float(0.0)),
    ]);
    for module in [VIDEO8, HI8] {
        for source in [NTSC_Y_C, PAL_Y_C] {
            let vectors = |steps: &[Step]| {
                let out = chain(&r, source, &[("pattern", e("smpte_bars"))], 4, steps);
                let field = out.last().unwrap();
                let g = geometry(AnalogFormat::composite(system_of(source), 4));
                component_vectors(&g, field, field.line_count() / 2, 7)
            };
            let want = vectors(&[(A2A, &decode)]);
            let got = vectors(&[(module, &quiet), (A2A, &decode)]);
            for (k, (a, b)) in got.iter().zip(&want).enumerate() {
                let da = (a.angle_deg() - b.angle_deg() + 540.0).rem_euclid(360.0) - 180.0;
                println!(
                    "{} {module} bar {k}: Y {:.3}, {:.3} at {:.1}° (direct Y {:.3}, {:.3})",
                    source.0,
                    a.luma,
                    a.amplitude(),
                    a.angle_deg(),
                    b.luma,
                    b.amplitude()
                );
                assert!((a.luma - b.luma).abs() < 0.02, "{module} bar {k} luma");
                if b.amplitude() > 0.05 {
                    assert!(da.abs() < 3.0, "{module} bar {k}: {da:.2}°");
                    assert!(
                        (a.amplitude() / b.amplitude() - 1.0).abs() < 0.1,
                        "{module} bar {k}"
                    );
                }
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
        [SignalFormat::AnalogVideo(f), ..] => Ok(*f),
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
    let yc = [("output", e("svideo"))];
    // Video8: composite out; S-Video only from a Hi8 deck or as a hypothetical.
    assert_eq!(configure(&r, VIDEO8, &[], pal).unwrap(), pal);
    let err = configure(&r, VIDEO8, &yc, ntsc).unwrap_err();
    assert!(
        err.contains("Video8 decks had no S-Video") && err.contains("Hi8"),
        "{err}"
    );
    let on_hi8 = [("output", e("svideo")), ("deck", e("hi8"))];
    assert_eq!(configure(&r, VIDEO8, &on_hi8, ntsc).unwrap(), svideo(ntsc));
    let dub = [
        ("generations", ParamValue::Int(2)),
        ("dub_link", e("svideo")),
    ];
    assert!(configure(&r, VIDEO8, &dub, ntsc).is_err());
    // Hi8: S-Video by default, and over an S-Video dubbing link.
    assert_eq!(configure(&r, HI8, &[], pal).unwrap(), svideo(pal));
    assert_eq!(configure(&r, HI8, &dub, ntsc).unwrap(), svideo(ntsc));
    for module in [VIDEO8, HI8] {
        // PAL-M, PAL-N and SECAM only as hypotheticals; no EP.
        for system in [ColorSystem::PalM, ColorSystem::PalN, ColorSystem::Secam] {
            let input = AnalogFormat::composite(system, 2);
            let err = configure(&r, module, &[], input).unwrap_err();
            assert!(err.contains("recorded NTSC, PAL and B/W"), "{err}");
            let hypothetical = [("hypothetical", ParamValue::Bool(true))];
            assert!(
                configure(&r, module, &hypothetical, input).is_ok(),
                "{system:?}"
            );
        }
        assert!(r.params_for(module, None, &[("speed", e("ep"))]).is_err());
        // Refused: component, RF and HD.
        let ypbpr = AnalogFormat::component(LineStandard::Sd525, SignalForm::YPbPr, 2);
        assert!(
            configure(&r, module, &[], ypbpr)
                .unwrap_err()
                .contains("encode it first")
        );
        let rf = AnalogFormat {
            form: SignalForm::Rf,
            ..ntsc
        };
        assert!(configure(&r, module, &[], rf).is_err());
        let hd = AnalogFormat {
            line_standard: LineStandard::Hd1080 {
                rate: HdRate::R25,
                scan: HdScan::Interlaced,
            },
            ..svideo(pal)
        };
        let err = configure(&r, module, &[], hd).unwrap_err();
        assert!(err.contains("standard definition"), "{err}");
        // Every preset configures on NTSC and PAL.
        for p in &r.get(module).unwrap().presets {
            let params = r.params_for(module, Some(p.id), &[]).unwrap();
            for input in [ntsc, pal] {
                let mut m = r.instantiate(module, &params).unwrap();
                assert!(
                    m.configure(&[SignalFormat::AnalogVideo(input)]).is_ok(),
                    "{module} {}",
                    p.id
                );
            }
        }
    }
}

/// Noise and crosstalk on (LP, ME), the same with 1 and 7 threads.
fn checksum_of(format: &ColourUnderFormat) -> u64 {
    let r = registry();
    let source = if format.lines == 625 {
        PAL_Y_C
    } else {
        NTSC_Y_C
    };
    let input = chain(&r, source, &[("pattern", e("smpte_bars"))], 3, &[]);
    let speed = format.speed("lp").unwrap().clone();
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
    let v = checksum_of(&video8(525, Some(ColorSystem::NtscM), EightMmTape::Me).unwrap());
    let h = checksum_of(&hi8(625, Some(ColorSystem::Pal), EightMmTape::Me).unwrap());
    assert_eq!((v, h), CHECKSUMS);
}

const CHECKSUMS: (u64, u64) = (0x717a_7836_df52_7731, 0xecc6_85f1_f36c_ba20);

/// Hi8's NTSC playback, with its time-base errors (jitter, head-switch skew, wow) left in,
/// transcoded on the same lines by the A2A: the encoder's own subcarrier is steady in absolute
/// time, so the decoder after it sees the hue the deck's own chroma gives. (When the encoder's
/// chroma followed the line timing, PAL-60 came out up to 150° off.)
#[test]
fn a_transcode_of_the_playback_holds_the_hue() {
    let r = registry();
    let zero = |id| (id, ParamValue::Float(0.0));
    let mut playback = vec![("output", e("svideo")), zero("noise"), zero("dropouts")];
    playback.extend([
        ("jitter", ParamValue::Float(10.0)),
        ("switch_skew", ParamValue::Float(0.5)),
        ("wow", ParamValue::Float(0.5)),
    ]);
    let bars = [("pattern", e("smpte_bars"))];
    let decode: &[(&str, ParamValue)] = &[];
    let hues = |steps: &[Step]| -> Vec<Vec<f64>> {
        chain(&r, NTSC_Y_C, &bars, 8, steps)[2..7]
            .iter()
            .map(|f| {
                let v = component_vectors(&geometry(*f.format()), f, 100, 7);
                v[1..].iter().map(|b| b.v.atan2(b.u).to_degrees()).collect()
            })
            .collect()
    };
    let direct = hues(&[(HI8, &playback), ("convert.a2a", decode)]);
    for system in ["pal_60", "pal_m", "ntsc_443"] {
        let to = [("form", e("composite")), ("system", e(system))];
        let got = hues(&[
            (HI8, &playback),
            ("convert.a2a", &to),
            ("convert.a2a", decode),
        ]);
        for (k, (g, d)) in got.iter().zip(&direct).enumerate() {
            for (bar, (g, d)) in g.iter().zip(d).enumerate() {
                let err = (g - d + 180.0).rem_euclid(360.0) - 180.0;
                assert!(err.abs() < 5.0, "{system} field {k} bar {bar}: {err:+.1}°");
            }
        }
    }
}
