//! `format.vhs`'s options (#20): VHS HQ (JVC's raised white clip, detail enhancer, YNR and CNR),
//! the chroma delay, MESECAM, VHS on an S-VHS deck (#27), and the presets.

use mrvs_core::module::{ParamValue, Registry, Seeder};
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm, SignalFormat};
use mrvs_core::standards::ColorSystem;
use mrvs_measure::Line;
use mrvs_measure::measure::{
    component_vectors, demodulate, multiburst_response, snr, sweep_response,
};
use mrvs_tape::colour_under::{ColourUnder, Condition, DeckSettings};
use mrvs_tape::deck::{DubSpec, Machine, Tier};
use mrvs_tape::formats::vhs::vhs;
use mrvs_video::pattern::Channel;
use mrvs_video::raster::Raster;

mod common;
use common::*;

fn f(id: &'static str, v: f64) -> (&'static str, ParamValue) {
    (id, ParamValue::Float(v))
}

#[test]
fn hq_raises_the_white_clip() {
    for (lines, white) in [(525, 2.0), (625, 1.9)] {
        let conventional = vhs(lines, None, false).unwrap();
        let hq = vhs(lines, None, true).unwrap();
        assert_eq!(conventional.luma.white_clip, 1.6);
        assert_eq!(conventional.luma.dark_clip, -0.4);
        assert_eq!(hq.luma.white_clip, white);
        assert!(conventional.luma.detail.is_none() && hq.luma.detail.is_some());
        // Nothing else changes: HQ tapes play on any deck.
        assert_eq!(
            hq.luma.emphasis, conventional.luma.emphasis,
            "{lines}: the emphasis"
        );
        assert_eq!(hq.chroma, conventional.chroma);
    }
}

/// `field` with its picture's luma brought to `scale` of itself about mid grey.
fn scaled(field: &AnalogField, scale: f32) -> AnalogField {
    let mut out = field.clone();
    let raster = Raster::new(*field.format()).unwrap();
    let fs_mhz = raster.fs_mhz();
    let spl = field.samples_per_line() as usize;
    let mid = 0.5 * (field.format().levels.black_v + field.format().levels.white_v) as f32;
    for n in 0..field.line_count() {
        let Some(a) = raster.active(raster.frame_line(field.field_in_frame(), n)) else {
            continue;
        };
        let line = out.line_mut(0, n);
        for v in &mut line[((a.from_us * fs_mhz) as usize)..((a.to_us * fs_mhz) as usize).min(spl)]
        {
            *v = mid + scale * (*v - mid);
        }
    }
    out
}

/// The luma multiburst at `scale` of full amplitude through the engine, conventional or HQ.
fn small_detail(scale: f32, hq: bool) -> Vec<(f64, f64)> {
    let r = registry();
    let input = chain(&r, NTSC_Y_C, &[("pattern", e("multiburst"))], 2, &[]);
    let format = vhs(525, None, hq).unwrap();
    let speed = format.speed("sp").unwrap().clone();
    let settings = DeckSettings {
        noise: 0.0,
        crosstalk: 0.0,
        ..DeckSettings::default()
    };
    let mut deck = ColourUnder::new(*input[0].format(), &format, &speed, &settings, 0).unwrap();
    let seeder = Seeder::new(7, mrvs_core::graph::NodeId(1));
    let out: Vec<AnalogField> = input
        .iter()
        .map(|field| deck.process(&scaled(field, scale), &seeder).unwrap())
        .collect();
    let field = out.last().unwrap();
    multiburst_response(&geometry(*field.format()), Channel::Luma, &lines(field, 0))
}

/// The detail enhancer lifts small detail and leaves large detail nearly alone.
#[test]
fn hq_enhances_small_detail() {
    for (scale, low, high) in [(0.1, 2.0, 6.0), (1.0, -0.5, 1.0)] {
        let plain = small_detail(scale, false);
        let hq = small_detail(scale, true);
        for ((mhz, a), (_, b)) in plain.iter().zip(&hq) {
            println!("{scale}: {mhz:.2} MHz {a:+.2} dB, HQ {b:+.2} dB");
        }
        let at = |r: &[(f64, f64)], mhz: f64| r.iter().find(|(f, _)| *f == mhz).unwrap().1;
        let gain = at(&hq, 2.0) - at(&plain, 2.0);
        assert!((low..=high).contains(&gain), "{scale}: {gain} dB at 2 MHz");
        // The lowest packet is below the split.
        assert!((hq[0].1 - plain[0].1).abs() < 0.5, "{hq:?} {plain:?}");
    }
}

/// The unweighted luma SNR (dB) of a flat grey field through `format.vhs` with `extra`.
fn luma_snr(extra: &[(&'static str, ParamValue)]) -> f64 {
    let r = registry();
    let params = deck(extra);
    let flat = [("pattern", e("flat")), ("flat_y", ParamValue::Float(0.5))];
    let out = chain(&r, NTSC_Y_C, &flat, 2, &[(VHS, &params)]);
    let field = out.last().unwrap();
    let n = field.line_count();
    let lines: Vec<Line> = (40..n - 20)
        .map(|k| Line::from_field(field, 0, k))
        .collect();
    snr(&lines, 10.0, 45.0, 4.2).unweighted_db
}

#[test]
fn hq_ynr_raises_the_snr() {
    let plain = luma_snr(&[]);
    let hq = luma_snr(&[("hq", ParamValue::Bool(true))]);
    println!("SP luma SNR {plain:.2} dB, with HQ {hq:.2} dB");
    assert!(hq > plain + 2.0, "{hq} against {plain}");
}

/// VHS Hi-Fi's carriers left in the video heads' RF beat faintly with the luma FM: the SNR
/// drops by 0.5 dB at most, more on a deck whose AFM level is misaligned.
#[test]
fn hifi_residue_is_faint() {
    let b = ParamValue::Bool;
    let off = luma_snr(&[("hifi", b(false))]);
    let on = luma_snr(&[("hifi", b(true))]);
    let hot = luma_snr(&[("hifi", b(true)), ("afm", ParamValue::Float(4.0))]);
    println!("SP luma SNR {off:.2} dB, with Hi-Fi {on:.2} dB, its AFM at 4: {hot:.2} dB");
    assert!(off - on <= 0.5, "{on} against {off}");
    assert!(hot < on - 0.5, "{hot} against {on}");
}

/// The r.m.s. noise (V) of the decoded B−Y over a flat coloured field.
fn chroma_noise(extra: &[(&'static str, ParamValue)]) -> f64 {
    let r = registry();
    let params = deck(extra);
    let decode = [("form", e("ypbpr"))];
    let flat = [
        ("pattern", e("flat")),
        f("flat_y", 0.5),
        f("flat_pb", 0.15),
        f("flat_pr", -0.1),
    ];
    let out = chain(&r, NTSC_Y_C, &flat, 3, &[(VHS, &params), (A2A, &decode)]);
    let field = out.last().unwrap();
    let n = field.line_count();
    let samples: Vec<f64> = (40..n - 20)
        .flat_map(|k| {
            let line = Line::from_field(field, 1, k);
            let r = line.range(10.0, 45.0);
            line.samples[r]
                .iter()
                .map(|v| f64::from(*v))
                .collect::<Vec<_>>()
        })
        .collect();
    let mean = samples.iter().sum::<f64>() / samples.len() as f64;
    (samples.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / samples.len() as f64).sqrt()
}

#[test]
fn hq_cnr_lowers_the_chroma_noise() {
    let plain = chroma_noise(&[]);
    let hq = chroma_noise(&[("hq", ParamValue::Bool(true))]);
    let db = 20.0 * (plain / hq).log10();
    println!("chroma noise {plain:.5} V, with HQ {hq:.5} V ({db:.2} dB less)");
    assert!(db > 1.5, "{db} dB");
}

/// Where along line `n` (µs, pattern axis) the transition between bars `k` and `k + 1` is
/// centred, in the luma (channel 0) and in the chroma (channel 1, projected on the change). The
/// centre of a step p(t) going 0 → 1 over [t₀, t₁] is t₁ − ∫p dt, which ripple doesn't move.
fn edges(field: &AnalogField, n: u32, k: usize) -> (f64, f64) {
    let g = geometry(*field.format());
    let width = g.width_us / 7.0;
    let edge = (k + 1) as f64 * width;
    let (t0, t1) = (edge - 0.3 * width, edge + 0.3 * width);
    let centre = |p: &dyn Fn(f64) -> f64| {
        let step = 0.005;
        let count = ((t1 - t0) / step) as usize;
        t1 - (0..count)
            .map(|i| p(t0 + (i as f64 + 0.5) * step))
            .sum::<f64>()
            * step
    };
    // Luma.
    let y = Line::from_field(field, 0, n);
    let at = |t: f64| f64::from(y.samples[y.position(t).round() as usize]);
    let a = y.mean(edge - 0.6 * width, edge - 0.35 * width);
    let b = y.mean(edge + 0.35 * width, edge + 0.6 * width);
    let luma = centre(&|t| (at(t) - a) / (b - a));
    // Chroma: a one-cycle window slid across, its vector's share of the way between the bars'.
    let at = |t: f64| chroma_at(field, n, t);
    let (va, vb) = (at(edge - 0.45 * width), at(edge + 0.45 * width));
    let (du, dv) = (vb.0 - va.0, vb.1 - va.1);
    let chroma = centre(&|t| {
        let v = at(t);
        ((v.0 - va.0) * du + (v.1 - va.1) * dv) / (du * du + dv * dv)
    });
    (luma, chroma)
}

/// The chroma's (U, V) on line `n` at `t` (µs), over one subcarrier cycle.
fn chroma_at(field: &AnalogField, n: u32, t: f64) -> (f64, f64) {
    let fsc = field.format().color_system.unwrap().fsc().unwrap().to_f64() / 1e6;
    let v = demodulate(field, 1, n, t - 0.5 / fsc, t + 0.5 / fsc);
    (v.u, v.v)
}

/// How much later (ns) the chroma of `b` is than `a`'s across the green-to-magenta edge of line
/// `n`: the shift that best fits one's (U, V) to the other's. Both are mixed down against the
/// subcarrier and smoothed by a Hann window of six cycles, which leaves no ripple at 2·fsc (that
/// would stay with the carrier, not move with the chroma).
fn chroma_shift(a: &AnalogField, b: &AnalogField, n: u32) -> f64 {
    let g = geometry(*a.format());
    let edge = 4.0 * g.width_us / 7.0;
    let step = 0.005;
    let trace = |f: &AnalogField, half: f64| -> Vec<(f64, f64)> {
        let system = f.format().color_system.unwrap();
        let fsc = system.fsc().unwrap().to_f64() / 1e6;
        let line = Line::from_field(f, 1, n);
        let abs = f.absolute_line(n);
        let spl = f.samples_per_line();
        let w = 3.0 / fsc;
        let count = (2.0 * half / step) as usize;
        (0..=count)
            .map(|k| {
                let t = edge - half + k as f64 * step;
                let (mut u, mut v, mut sum) = (0.0, 0.0, 0.0);
                for i in line.range(t - w, t + w) {
                    let x = (line.time_us(i) - t) / w;
                    let weight = 0.5 * (1.0 + (std::f64::consts::PI * x).cos());
                    let turns = system.subcarrier_phase_at(abs, i as u32, spl).unwrap();
                    let (s, c) = (std::f64::consts::TAU * turns).sin_cos();
                    let y = 2.0 * f64::from(line.samples[i]);
                    u += weight * y * s;
                    v += weight * y * c;
                    sum += weight;
                }
                (u / sum, v / sum)
            })
            .collect()
    };
    // `a` over a wider span, so it can slide ±0.6 µs under `b`.
    let (wide, narrow) = (trace(a, 2.1), trace(b, 1.5));
    let slide = ((2.1 - 1.5) / step).round() as usize;
    let error = |k: usize| -> f64 {
        narrow
            .iter()
            .zip(&wide[k..])
            .map(|(p, q)| (p.0 - q.0).powi(2) + (p.1 - q.1).powi(2))
            .sum()
    };
    // b(t) = a(t − d): b's sample i matches a's wide sample i + slide − d/step.
    let errors: Vec<f64> = (0..=2 * slide).map(error).collect();
    let k = (1..errors.len() - 1)
        .min_by(|&i, &j| errors[i].total_cmp(&errors[j]))
        .unwrap();
    let (l, c, r) = (errors[k - 1], errors[k], errors[k + 1]);
    let fine = k as f64 + 0.5 * (l - r) / (l - 2.0 * c + r);
    (slide as f64 - fine) * step * 1e3
}

#[test]
fn chroma_comes_out_as_late_as_set() {
    let r = registry();
    for source in [NTSC_Y_C, PAL_Y_C] {
        let bars = [("pattern", e("smpte_bars"))];
        let input = chain(&r, source, &bars, 3, &[]);
        let through = |delay: f64| {
            let params = deck(&[f("noise", 0.0), f("chroma_delay", delay)]);
            chain(&r, source, &bars, 3, &[(VHS, &params)])
                .pop()
                .unwrap()
        };
        // At 0 the deck keeps Y and C together.
        let aligned = through(0.0);
        let n = aligned.line_count() / 3;
        let lag = |f: &AnalogField| {
            let (y, c) = edges(f, n, 3);
            (c - y) * 1e3
        };
        let skew = lag(&aligned) - lag(input.last().unwrap());
        println!("{}: Y/C skew at 0 ns {skew:.1} ns", source.0);
        assert!(skew.abs() < 20.0, "{skew}");
        for want in [100.0, 300.0, -100.0] {
            let got = chroma_shift(&aligned, &through(want), n);
            println!("{}: chroma delay {want} ns → {got:.1} ns", source.0);
            assert!((got - want).abs() < 10.0, "{got} against {want}");
        }
    }
}

const SECAM: (&str, &str, &str) = ("625", "composite", "secam");

/// SECAM recorded as MESECAM keeps its colours: the oscillator mixes the band down and back
/// up exactly, and FM chroma doesn't mind the phase or the timing.
#[test]
fn mesecam_keeps_the_colours() {
    let r = registry();
    let decode = [("form", e("ypbpr"))];
    let bars = [("pattern", e("ebu_bars"))];
    let g = geometry(AnalogFormat::composite(ColorSystem::Secam, 2));
    let vectors = |f: &AnalogField| component_vectors(&g, f, f.line_count() / 3, 8);
    let reference = chain(&r, SECAM, &bars, 2, &[(A2A, &decode)]);
    let want = vectors(reference.last().unwrap());
    // As the module comes (a used tape: noise, dropouts, timing errors), and a copy of it.
    for generations in [1, 2] {
        let params = [("generations", ParamValue::Int(generations))];
        let out = chain(&r, SECAM, &bars, 6, &[(VHS, &params), (A2A, &decode)]);
        for field in &out[2..] {
            for (k, (a, b)) in vectors(field).iter().zip(&want).enumerate().skip(1) {
                let turn = (a.angle_deg() - b.angle_deg() + 540.0).rem_euclid(360.0) - 180.0;
                let ratio = a.amplitude() / b.amplitude();
                assert!(
                    turn.abs() < 3.0 && (ratio - 1.0).abs() < 0.1,
                    "generation {generations}, bar {k}: {a:?} against {b:?}"
                );
            }
        }
    }
}

/// The r.m.s. error (Pb and Pr) of a flat coloured field through `format.vhs` with `extra`
/// and no tape noise: what the neighbouring track adds.
fn crosstalk(source: (&str, &str, &str), extra: &[(&'static str, ParamValue)]) -> f64 {
    let r = registry();
    let decode = [("form", e("ypbpr"))];
    let mut params = deck(&[f("noise", 0.0)]);
    params.extend(extra.iter().cloned());
    let flat = [
        ("pattern", e("flat")),
        f("flat_y", 0.5),
        f("flat_pb", 0.15),
        f("flat_pr", -0.1),
    ];
    let out = chain(&r, source, &flat, 4, &[(VHS, &params), (A2A, &decode)]);
    let field = out.last().unwrap();
    let n = field.line_count();
    let mut total = 0.0;
    for ch in [1, 2] {
        let samples: Vec<f64> = (40..n - 20)
            .flat_map(|k| {
                let line = Line::from_field(field, ch, k);
                let r = line.range(10.0, 45.0);
                line.samples[r]
                    .iter()
                    .map(|v| f64::from(*v))
                    .collect::<Vec<_>>()
            })
            .collect();
        let mean = samples.iter().sum::<f64>() / samples.len() as f64;
        total += samples.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / samples.len() as f64;
    }
    total.sqrt()
}

/// MESECAM has no phase scheme and no comb, so the neighbouring track's chroma comes through
/// (worse at LP), where PAL's comb cancels it.
#[test]
fn mesecam_keeps_the_crosstalk() {
    let none = crosstalk(SECAM, &[f("crosstalk", 0.0)]);
    let sp = crosstalk(SECAM, &[]);
    let lp = crosstalk(SECAM, &[("speed", e("lp"))]);
    let pal = crosstalk(("625", "composite", "pal"), &[("speed", e("lp"))]);
    println!(
        "MESECAM chroma error: {none:.5} without crosstalk, SP {sp:.5}, LP {lp:.5}; PAL LP {pal:.5}"
    );
    assert!(sp > 10.0 * none.max(1e-4), "{sp} against {none}");
    assert!(lp > 1.5 * sp, "{lp} against {sp}");
    assert!(pal < lp / 10.0, "{pal} against {lp}");
}

/// A MESECAM deck with everything on, through two generations, with 1 and 7 threads.
#[test]
fn mesecam_checksum() {
    let r = registry();
    let input = chain(&r, SECAM, &[("pattern", e("ebu_bars"))], 4, &[]);
    let format = vhs(625, Some(ColorSystem::Secam), true).unwrap();
    let speed = format.speed("lp").unwrap().clone();
    let settings = DeckSettings {
        condition: Condition {
            dropouts_per_s: 100.0,
            dropout_us: 10.0,
            edge_damage: 2.0,
            jitter_ns: 50.0,
            wow_us: 2.0,
            switch_skew_us: 1.0,
            switch_transient_us: 0.3,
            tension_us: 1.0,
            tracking: 0.2,
            tracking_slant: 0.3,
            head_wear: 0.3,
            clog: 0.2,
        },
        chroma_delay_s: 150e-9,
        ..DeckSettings::default()
    };
    let deck = Tier::Consumer.deck();
    let dub = DubSpec {
        generations: 2,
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
                    &speed,
                    &settings,
                    &deck,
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
    println!("checksum {a:#018x}");
    assert_eq!(a, b);
    assert_eq!(a, MESECAM_CHECKSUM);
}

const MESECAM_CHECKSUM: u64 = 0x4dd7_cba1_8952_3129;

/// `format.vhs` configured on `input` with `preset`.
fn configure(r: &Registry, preset: &str, input: AnalogFormat) -> Result<AnalogFormat, String> {
    let p = r
        .params_for(VHS, Some(preset), &[])
        .map_err(|e| e.to_string())?;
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
fn presets_configure() {
    let r = registry();
    let presets: Vec<&str> = r.get(VHS).unwrap().presets.iter().map(|p| p.id).collect();
    assert!(presets.len() >= 7, "{presets:?}");
    let ntsc = AnalogFormat::composite(ColorSystem::NtscM, 2);
    let pal = AnalogFormat {
        form: SignalForm::Composite,
        ..AnalogFormat::composite(ColorSystem::Pal, 2)
    };
    for id in presets {
        let speed = r.params_for(VHS, Some(id), &[]).unwrap();
        // The S-VHS deck's preset comes out over S-Video.
        let out = |f: AnalogFormat| match speed.enum_id("output") {
            "svideo" => AnalogFormat {
                form: SignalForm::SVideo,
                ..f
            },
            _ => f,
        };
        assert_eq!(configure(&r, id, ntsc), Ok(out(ntsc)), "{id}");
        // EP is NTSC's; on PAL it is refused.
        match configure(&r, id, pal) {
            Ok(f) => assert_eq!(f, out(pal), "{id}"),
            Err(e) => {
                assert_eq!(speed.enum_id("speed"), "ep", "{id}: {e}");
                assert!(e.contains("hypothetical"), "{id}: {e}");
            }
        }
    }
}

/// `format.vhs` configured on `input` with `params`.
fn configure_with(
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

/// An S-VHS deck playing VHS has S-Video out and link without `hypothetical`, and VHS's luma.
#[test]
fn svhs_deck_plays_vhs() {
    let r = registry();
    let ntsc = AnalogFormat::composite(ColorSystem::NtscM, 2);
    let svideo = AnalogFormat {
        form: SignalForm::SVideo,
        ..ntsc
    };
    let out = [("output", e("svideo"))];
    let err = configure_with(&r, &out, ntsc).unwrap_err();
    assert!(err.contains("set deck to S-VHS"), "{err}");
    let on_svhs = [("deck", e("svhs")), out[0].clone()];
    assert_eq!(configure_with(&r, &on_svhs, ntsc), Ok(svideo));
    let dub = [
        ("deck", e("svhs")),
        ("generations", ParamValue::Int(2)),
        ("dub_link", e("svideo")),
    ];
    assert_eq!(configure_with(&r, &dub, ntsc), Ok(ntsc));
    assert!(configure_with(&r, &dub[1..], ntsc).is_err());
    // The recording is VHS's: −6 dB at 3.0 ± 0.3 MHz.
    let mut params = deck(&[("noise", ParamValue::Float(0.0)), ("deck", e("svhs"))]);
    params.retain(|(id, _)| *id != "hypothetical");
    let field = chain(
        &r,
        NTSC_Y_C,
        &[("pattern", e("sweep"))],
        2,
        &[(VHS, &params)],
    );
    let field = field.last().unwrap();
    let g = geometry(*field.format());
    let swept = sweep_response(
        &g,
        Channel::Luma,
        g.family.sweep_max_mhz(),
        &lines(field, 0),
        &[2.7, 3.3],
    );
    println!("S-VHS deck, VHS tape: {swept:?}");
    assert!(swept[0].1 > -6.0 && swept[1].1 < -6.0, "{swept:?}");
}
