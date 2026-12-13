//! The colour-under engine (#19) with the VHS parameter sets (#20's figures) on NTSC, PAL and
//! PAL-M: SP luma −6 dB at 3.0 ± 0.3 MHz, chroma −3 dB at 0.45–0.55 MHz, unweighted luma SNR
//! 42–46 dB (SP) and EP at least 3 dB worse (PAL's LP 2.5); the playback comb cancelling the
//! neighbouring track's chroma crosstalk (PAL-N too); chroma that holds its hue through timing
//! offsets; refusals; and a locked checksum.

use mrvs_core::module::{ParamValue, Registry, Seeder};
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm, SignalFormat};
use mrvs_core::standards::{ColorSystem, HdRate, HdScan, LineStandard};
use mrvs_measure::Line;
use mrvs_measure::measure::{
    Vector, component_vectors, demodulate, multiburst_response, snr, sweep_response,
};
use mrvs_tape::colour_under::{ColourUnder, DeckSettings, PhaseScheme};

mod common;
use common::*;
use mrvs_tape::formats::vhs::vhs;
use mrvs_video::pattern::{Channel, Geometry};
use mrvs_video::raster::Raster;

fn luma_response(source: (&str, &str, &str), speed: &str) -> Vec<(f64, f64)> {
    let r = registry();
    let quiet = deck(&[]);
    let mut params = quiet.clone();
    params.extend([("noise", ParamValue::Float(0.0)), ("speed", e(speed))]);
    let out = chain(
        &r,
        source,
        &[("pattern", e("multiburst"))],
        2,
        &[(VHS, &params)],
    );
    let field = out.last().unwrap();
    multiburst_response(&geometry(*field.format()), Channel::Luma, &lines(field, 0))
}

/// The luma response at `freqs` (MHz) from the sweep.
fn sweep(source: (&str, &str, &str), freqs: &[f64]) -> Vec<(f64, f64)> {
    let r = registry();
    let params = deck(&[("noise", ParamValue::Float(0.0))]);
    let out = chain(&r, source, &[("pattern", e("sweep"))], 2, &[(VHS, &params)]);
    let field = out.last().unwrap();
    let g = geometry(*field.format());
    let max = g.family.sweep_max_mhz();
    sweep_response(&g, Channel::Luma, max, &lines(field, 0), freqs)
}

#[test]
fn luma_response_matches_vhs() {
    for source in [NTSC_Y_C, PAL_Y_C, PAL_M_Y_C] {
        let response = luma_response(source, "sp");
        for (mhz, db) in &response {
            println!("{} luma multiburst {mhz:.2} MHz: {db:+.2} dB", source.0);
        }
        // Flat at low frequencies.
        assert!(response[0].1.abs() < 1.0, "{response:?}");
        // −6 dB at 3.0 ± 0.3 MHz: above −6 dB at 2.7, below at 3.3, from the sweep, which
        // reads between the packets.
        let swept = sweep(source, &[2.0, 2.7, 3.0, 3.3]);
        for (mhz, db) in &swept {
            println!("{} luma sweep {mhz:.2} MHz: {db:+.2} dB", source.0);
        }
        let (at_27, at_33) = (swept[1].1, swept[3].1);
        assert!(at_27 > -6.0 && at_33 < -6.0, "{swept:?}");
        // The sweep agrees with the multiburst packet at 3 MHz.
        let packet = response.iter().find(|(f, _)| *f == 3.0).unwrap().1;
        assert!((swept[2].1 - packet).abs() < 1.0, "{swept:?} {packet}");
    }
}

#[test]
fn chroma_bandwidth_matches_vhs() {
    let r = registry();
    let quiet = deck(&[("noise", ParamValue::Float(0.0))]);
    for source in [NTSC_Y_C, PAL_Y_C, PAL_M_Y_C] {
        let bw = chroma_minus_3db(&r, source, &[(VHS, &quiet)]);
        println!("{} VHS chroma bandwidth {bw:.3} MHz", source.0);
        assert!(CHROMA_BANDWIDTH.contains(&bw), "{bw} MHz");
    }
}

fn luma_snr(source: (&str, &str, &str), speed: &str) -> f64 {
    let r = registry();
    let params = deck(&[("speed", e(speed))]);
    let flat = [("pattern", e("flat")), ("flat_y", ParamValue::Float(0.5))];
    let out = chain(&r, source, &flat, 2, &[(VHS, &params)]);
    let field = out.last().unwrap();
    let n = field.line_count();
    let lines: Vec<Line> = (40..n - 20)
        .map(|k| Line::from_field(field, 0, k))
        .collect();
    let bandwidth = if source.0 == "625" { 5.0 } else { 4.2 };
    snr(&lines, 10.0, 45.0, bandwidth).unweighted_db
}

#[test]
fn snr_matches_vhs() {
    for source in [NTSC_Y_C, PAL_Y_C, PAL_M_Y_C] {
        let sp = luma_snr(source, "sp");
        println!("{} SP luma SNR {sp:.2} dB", source.0);
        assert!((42.0..=46.0).contains(&sp), "{sp} dB");
        // EP (NTSC's third of SP's track) at least 3 dB worse; PAL's LP, on half the track,
        // about 3 dB worse.
        let (slow, by) = if source.0 == "625" {
            ("lp", 2.5)
        } else {
            ("ep", 3.0)
        };
        let worse = luma_snr(source, slow);
        println!("{} {slow} luma SNR {worse:.2} dB", source.0);
        assert!(worse <= sp - by, "{worse} against {sp}");
    }
}

/// The seven bars' vectors on line `n` of S-Video `field`, each over the middle 60% of the bar,
/// turned back by the line's burst if `burst_locked` (what a burst-locked vectorscope shows).
fn bars(g: &Geometry, field: &AnalogField, n: u32, burst_locked: bool) -> Vec<Vector> {
    let system = field.format().color_system.unwrap();
    let spec = system.burst().unwrap();
    let fsc = system.fsc().unwrap().to_f64() / 1e6;
    // Times are on the pattern's axis, from the active line's start.
    let raster = Raster::new(*field.format()).unwrap();
    let start = spec.start_us - raster.active_start_us();
    let burst = demodulate(field, 1, n, start + 0.5, start + spec.cycles / fsc - 0.5);
    let want = mrvs_video::encode::burst_angle_deg(system, field.absolute_line(n)).unwrap();
    let turn = if burst_locked {
        (want - burst.angle_deg()).to_radians()
    } else {
        0.0
    };
    let (s, c) = (turn.sin(), turn.cos());
    let width = g.width_us / 7.0;
    (0..7)
        .map(|k| {
            let centre = (k as f64 + 0.5) * width;
            let v = demodulate(field, 1, n, centre - 0.3 * width, centre + 0.3 * width);
            Vector {
                luma: v.luma,
                u: v.u * c - v.v * s,
                v: v.u * s + v.v * c,
            }
        })
        .collect()
}

/// The colour bars after a deck, with noise off.
fn bars_through(
    system: ColorSystem,
    scheme: Option<PhaseScheme>,
    settings: DeckSettings,
    offsets: Option<f32>,
    locked: bool,
) -> Vec<Vec<Vector>> {
    let r = registry();
    let input = chain(&r, y_c(system), &[("pattern", e("smpte_bars"))], 4, &[]);
    let mut format = vhs(lines_of(system), Some(system), false).unwrap();
    if let Some(s) = scheme {
        format.chroma.scheme = s;
    }
    let speed = format.speed("ep").unwrap().clone();
    let mut deck = ColourUnder::new(*input[0].format(), &format, &speed, &settings, 0).unwrap();
    let seeder = Seeder::new(7, mrvs_core::graph::NodeId(1));
    let g = geometry(*input[0].format());
    input
        .into_iter()
        .map(|mut field| {
            if let Some(o) = offsets {
                // A different offset on every line.
                for (n, t) in field.timing_offsets_mut().iter_mut().enumerate() {
                    *t = o * ((n % 7) as f32 - 3.0);
                }
            }
            let out = deck.process(&field, &seeder).unwrap();
            let n = out.line_count() / 2;
            // Two neighbouring lines.
            let mut v = bars(&g, &out, n, locked);
            v.extend(bars(&g, &out, n + 1, locked));
            v
        })
        .collect()
}

#[test]
fn bars_survive_the_round_trip() {
    for system in [
        ColorSystem::NtscM,
        ColorSystem::Pal,
        ColorSystem::PalM,
        ColorSystem::PalN,
    ] {
        let quiet = DeckSettings {
            noise: 0.0,
            crosstalk: 0.0,
            ..DeckSettings::default()
        };
        let reference = bars_through(system, None, quiet.clone(), None, true);
        let r = registry();
        let input = chain(&r, y_c(system), &[("pattern", e("smpte_bars"))], 1, &[]);
        let g = geometry(*input[0].format());
        let n = input[0].line_count() / 2;
        let mut want = bars(&g, &input[0], n, true);
        want.extend(bars(&g, &input[0], n + 1, true));
        let got = reference.last().unwrap();
        for (k, (a, b)) in got.iter().zip(&want).enumerate() {
            let da = (a.angle_deg() - b.angle_deg() + 540.0).rem_euclid(360.0) - 180.0;
            println!(
                "{system:?} bar {k}: {:.3} at {:.1}° (input {:.3} at {:.1}°)",
                a.amplitude(),
                a.angle_deg(),
                b.amplitude(),
                b.angle_deg()
            );
            if b.amplitude() > 0.05 {
                assert!(da.abs() < 3.0, "bar {k}: {da:.2}°");
                assert!(
                    (a.amplitude() / b.amplitude() - 1.0).abs() < 0.1,
                    "bar {k}: {} against {}",
                    a.amplitude(),
                    b.amplitude()
                );
            }
        }
        // Timing offsets leave the hue against the burst: the chroma (burst and all) is put back
        // on the subcarrier at each line's actual time, as AFC and APC make it. This source is
        // direct colour with up to ±400 ns of jitter, different on every line: its chroma phase
        // jitters in absolute time, the record APC can't follow that, so it is recorded, and the
        // chroma low-passes blur each line's turn a little into the next line's burst.
        let jittered = bars_through(system, None, quiet, Some(3.7), true);
        for (k, (a, b)) in jittered.last().unwrap().iter().zip(got).enumerate() {
            let da = (a.angle_deg() - b.angle_deg() + 540.0).rem_euclid(360.0) - 180.0;
            if b.amplitude() > 0.05 {
                assert!(da.abs() < 2.5, "{system:?} bar {k} turned {da:.2}°");
            }
        }
    }
}

/// The r.m.s. chroma (V) a grey field picks up from the neighbouring track holding colour bars:
/// bars on field 0, then grey on field 1.
fn crosstalk_error(system: ColorSystem, scheme: Option<PhaseScheme>, comb: bool) -> f64 {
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
    let mut format = vhs(lines_of(system), Some(system), false).unwrap();
    if let Some(s) = scheme {
        format.chroma.scheme = s;
    }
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
    for system in [
        ColorSystem::NtscM,
        ColorSystem::Pal,
        ColorSystem::PalM,
        ColorSystem::PalN,
    ] {
        let with = crosstalk_error(system, None, true);
        let without = crosstalk_error(system, None, false);
        let unshifted = crosstalk_error(system, Some(PhaseScheme::None), true);
        println!(
            "{system:?} EP chroma crosstalk: {without:.4} without the comb, {with:.4} with it, \
             {unshifted:.4} with the comb but no phase shift"
        );
        assert!(without > 0.01, "{without}");
        assert!(with < without / 10.0, "{with} against {without}");
        assert!(unshifted > without / 2.0, "{unshifted} against {without}");
    }
}

/// `format.vhs` configured on `input` with `params`: its output format, or the refusal.
fn configure(
    r: &Registry,
    params: &[(&str, ParamValue)],
    input: AnalogFormat,
) -> Result<AnalogFormat, String> {
    let p = r.params_for(VHS, None, params).map_err(|e| e.to_string())?;
    let mut m = r.instantiate(VHS, &p).map_err(|e| e.to_string())?;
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
    let hypothetical = ("hypothetical", ParamValue::Bool(true));
    let ntsc = AnalogFormat::composite(ColorSystem::NtscM, 2);
    let pal_yc = AnalogFormat {
        form: SignalForm::SVideo,
        ..AnalogFormat::composite(ColorSystem::Pal, 2)
    };
    // Composite or S-Video in, composite out.
    assert_eq!(configure(&r, &[], ntsc).unwrap(), ntsc);
    let pal = AnalogFormat {
        form: SignalForm::Composite,
        ..pal_yc
    };
    assert_eq!(configure(&r, &[], pal_yc).unwrap(), pal);
    // S-Video out, EP on PAL and other colour systems only as hypotheticals.
    let svideo = [("output", e("svideo"))];
    let err = configure(&r, &svideo, ntsc).unwrap_err();
    assert!(err.contains("no S-Video output"), "{err}");
    let out = configure(&r, &[svideo[0].clone(), hypothetical.clone()], ntsc).unwrap();
    assert_eq!(out.form, SignalForm::SVideo);
    let ep = [("speed", e("ep"))];
    assert!(configure(&r, &ep, ntsc).is_ok());
    let err = configure(&r, &ep, pal).unwrap_err();
    assert!(err.contains("hypothetical"), "{err}");
    assert!(configure(&r, &[ep[0].clone(), hypothetical.clone()], pal).is_ok());
    // PAL-M and PAL-N decks were real.
    for system in [ColorSystem::PalM, ColorSystem::PalN] {
        let f = AnalogFormat::composite(system, 2);
        assert_eq!(configure(&r, &[], f).unwrap(), f);
    }
    let pal60 = AnalogFormat::composite(ColorSystem::Pal60, 2);
    assert!(configure(&r, &[], pal60).is_err());
    assert!(configure(&r, std::slice::from_ref(&hypothetical), pal60).is_ok());
    // B/W records luma only.
    let mono = AnalogFormat::composite(ColorSystem::Mono625, 2);
    assert_eq!(configure(&r, &[], mono).unwrap(), mono);
    // SECAM goes on tape as MESECAM.
    let secam = AnalogFormat::composite(ColorSystem::Secam, 2);
    assert_eq!(configure(&r, &[], secam).unwrap(), secam);
    // Refused: component, RF and HD.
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
    let hd = AnalogFormat {
        form: SignalForm::Composite,
        color_system: Some(ColorSystem::NtscM),
        levels: ntsc.levels,
        ..AnalogFormat::component(
            LineStandard::Hd1080 {
                rate: HdRate::R25,
                scan: HdScan::Interlaced,
            },
            SignalForm::YPbPr,
            1,
        )
    };
    assert!(configure(&r, &[], hd).is_err());
}

/// The module end to end: composite colour bars through VHS EP and decoded.
#[test]
fn composite_round_trip_decodes() {
    let r = registry();
    let decode = [("form", e("ypbpr"))];
    let ep = [("speed", e("ep"))];
    let out = chain(
        &r,
        ("525", "composite", "ntsc_m"),
        &[("pattern", e("smpte_bars"))],
        3,
        &[(VHS, &ep), (A2A, &decode)],
    );
    assert_eq!(out.len(), 3);
    let field = out.last().unwrap();
    let g = geometry(AnalogFormat::composite(ColorSystem::NtscM, 2));
    let bars = component_vectors(&g, field, field.line_count() / 2, 7);
    // Yellow, cyan and green keep their order of hue and most of their saturation.
    for (k, v) in bars.iter().enumerate() {
        println!(
            "bar {k}: Y {:.3}, {:.3} at {:.1}°",
            v.luma,
            v.amplitude(),
            v.angle_deg()
        );
    }
    assert!(bars[0].luma > bars[6].luma, "white above blue");
    assert!(bars[1].amplitude() > 0.2 && bars[2].amplitude() > 0.2);
}

/// Noise and crosstalk on (EP), the same with 1 and 7 threads.
#[test]
fn deterministic_checksum() {
    let r = registry();
    let input = chain(&r, NTSC_Y_C, &[("pattern", e("smpte_bars"))], 3, &[]);
    let format = vhs(525, None, false).unwrap();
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
    // Locked once the engine is final; see docs/DEVELOPMENT.md.
    assert_eq!(a, CHECKSUM);
}

const CHECKSUM: u64 = 0xeb38_331d_6985_123b;

/// #225: composite PAL through VHS SP (notch split, luma low-passes, picture control): the
/// 2T pulse rings only after itself, as through the deck's LC circuits; nothing moves below
/// black ahead of it beyond 1 % of its height. The picture control still peaks it, more as it goes sharper.
#[test]
fn edges_ring_only_after_them() {
    let r = registry();
    let source = ("625", "composite", "pal");
    let mut peaks = vec![];
    for picture in ["edit", "normal", "sharp"] {
        let params = deck(&[("noise", ParamValue::Float(0.0)), ("picture", e(picture))]);
        let out = chain(
            &r,
            source,
            &[("pattern", e("pulse_bar"))],
            2,
            &[(VHS, &params)],
        );
        let field = out.last().unwrap();
        let y = field.line(0, field.line_count() / 2);
        // The 2T pulse: the highest point of the line's first two fifths.
        let (p, peak) = y[..y.len() * 2 / 5]
            .iter()
            .enumerate()
            .fold(
                (0, f32::MIN),
                |m, (i, v)| if *v > m.1 { (i, *v) } else { m },
            );
        let black = y[p - 80];
        let before = y[p - 50..p].iter().fold(f32::MAX, |m, v| m.min(*v)) - black;
        let after = y[p..p + 60].iter().fold(f32::MAX, |m, v| m.min(*v)) - black;
        println!("{picture}: 2T peak {peak:.3} V, dip before {before:+.4} V, after {after:+.4} V");
        // What is left ahead (the FM path's filters, ~0.4 %) is under the tape's noise; the
        // linear-phase notch, luma low-passes and picture control put 2–12 % there.
        assert!(
            before > -0.01 * peak,
            "{picture}: {before} V ahead of the pulse"
        );
        assert!(
            after < -0.02 * peak,
            "{picture}: no ringing after ({after} V)"
        );
        peaks.push(peak);
    }
    assert!(peaks[0] < peaks[1] && peaks[1] < peaks[2], "{peaks:?}");
}
