//! The tape's condition, the deck and dubbing (#19's second part): dropouts flagged and filled
//! by the DOC, the head switch where it belongs with its skew, jitter that follows its setting
//! and that a TBC takes out, hue that the APC keeps to the colour-under carrier's share of the
//! timing error, tracking bands, clogged heads, head wear, noise reduction, generations that
//! add their noise (a little under 10·log10 N: each copy's filters trim the last one's
//! high-frequency noise), and a locked checksum.

use mrvs_core::module::{ParamValue, Seeder};
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm};
use mrvs_core::standards::ColorSystem;
use mrvs_measure::Line;
use mrvs_measure::measure::{component_vectors, demodulate, jitter, multiburst_response, snr};
use mrvs_tape::colour_under::{Condition, DeckSettings};
use mrvs_tape::deck::{DubSpec, Machine, Tier};
use mrvs_tape::formats::vhs::vhs;
use mrvs_video::pattern::Channel;
use mrvs_video::raster::Raster;

mod common;
use common::*;

fn f(id: &'static str, v: f64) -> (&'static str, ParamValue) {
    (id, ParamValue::Float(v))
}

/// A flat 50% field through VHS SP with `extra`, `fields` of it.
fn flat(extra: &[(&'static str, ParamValue)], fields: u32) -> Vec<AnalogField> {
    let r = registry();
    let params = deck(extra);
    let pattern = [("pattern", e("flat")), ("flat_y", ParamValue::Float(0.5))];
    chain(&r, NTSC_Y_C, &pattern, fields, &[(VHS, &params)])
}

/// The luma SNR of `lines` of a flat field.
fn snr_of(field: &AnalogField, lines: impl Iterator<Item = u32>) -> f64 {
    let lines: Vec<Line> = lines.map(|k| Line::from_field(field, 0, k)).collect();
    snr(&lines, 10.0, 45.0, 4.2).unweighted_db
}

/// The luma SNR of the middle of a flat field.
fn middle_snr(field: &AnalogField) -> f64 {
    snr_of(field, 40..field.line_count() - 20)
}

#[test]
fn dropouts_are_flagged_and_filled() {
    let busy = [f("dropouts", 300.0), f("dropout_length", 20.0)];
    let mut off = busy.to_vec();
    off.push(("doc", e("off")));
    let mut on = busy.to_vec();
    on.push(("doc", e("on")));
    let clean = flat(&[], 3);
    let raw = flat(&off, 3);
    let filled = flat(&on, 3);
    let (clean, raw, filled) = (&clean[2], &raw[2], &filled[2]);
    let spans = raw.dropouts();
    println!("{} dropouts flagged", spans.len());
    // 300 a second is 5 a field; a long one covers several lines.
    assert!(spans.len() >= 2, "{spans:?}");
    // The DOC leaves nothing flagged.
    assert!(filled.dropouts().is_empty());
    // In the flagged spans the raw RF is lost (sparkle); the DOC's copy is close to the
    // picture.
    let err = |field: &AnalogField| {
        let (mut sum, mut count) = (0.0, 0);
        for d in spans {
            let (a, b) = (field.line(0, d.line), clean.line(0, d.line));
            for i in d.start..d.end {
                sum += f64::from(a[i as usize] - b[i as usize]).powi(2);
                count += 1;
            }
        }
        (sum / f64::from(count.max(1))).sqrt()
    };
    let (raw_err, filled_err) = (err(raw), err(filled));
    println!("r.m.s. error in the dropouts: {raw_err:.4} V raw, {filled_err:.4} V filled");
    assert!(raw_err > 0.05, "{raw_err}");
    assert!(filled_err < raw_err / 5.0, "{filled_err} against {raw_err}");
}

#[test]
fn head_switch_skews_the_bottom() {
    let out = flat(&[f("switch_skew", 2.0)], 2);
    let field = &out[1];
    let n = field.line_count() as usize;
    let fs = field.format().sample_rate.hz().to_f64();
    let offsets = field.timing_offsets();
    // NTSC: 6.5 H before the vertical sync, 3 lines into the next field: 3.5 lines before the
    // end, so the last three whole lines are the next head's.
    let skew = (2e-6 * fs) as f32;
    for (k, o) in offsets.iter().enumerate() {
        let want = if k >= n - 3 { skew } else { 0.0 };
        assert!((o - want).abs() < 1e-3, "line {k}: {o}");
    }
    // The transient: the RF is gone for a moment halfway along the line before.
    let clean = flat(&[], 2);
    let hit = flat(&[f("switch_transient", 0.5)], 2);
    let line = (n - 4) as u32;
    let spl = field.samples_per_line() as usize;
    let diff = |range: std::ops::Range<usize>| {
        let (a, b) = (hit[1].line(0, line), clean[1].line(0, line));
        range
            .map(|i| f64::from((a[i] - b[i]).abs()))
            .fold(0.0, f64::max)
    };
    let (first, second) = (diff(spl / 8..spl * 3 / 8), diff(spl / 2..spl * 5 / 8));
    println!("switch line: {first:.4} V before the switch, {second:.4} V after");
    assert!(second > 0.1 && first < 0.02, "{first} {second}");
}

#[test]
fn jitter_follows_the_setting_and_a_tbc_removes_it() {
    let base = [f("jitter", 100.0)];
    let out = flat(&base, 4);
    let fields: Vec<&AnalogField> = out.iter().skip(1).collect();
    let j = jitter(&fields);
    println!("jitter {j:?}");
    // White per line: successive lines differ by √2·σ.
    let want = 100.0 * std::f64::consts::SQRT_2;
    assert!((j.line_to_line_ns / want - 1.0).abs() < 0.15, "{j:?}");
    // The professional deck's full TBC takes it out.
    let mut pro = base.to_vec();
    pro.push(("tier", e("pro")));
    let out = flat(&pro, 4);
    let fields: Vec<&AnalogField> = out.iter().skip(2).collect();
    let corrected = jitter(&fields);
    println!("with a full TBC {corrected:?}");
    assert!(corrected.rms_ns < 10.0, "{corrected:?}");
}

#[test]
fn hue_error_is_the_colour_under_share_of_the_jitter() {
    let r = registry();
    let sigma_ns = 100.0;
    let params = deck(&[f("jitter", sigma_ns)]);
    let bars = chain(
        &r,
        NTSC_Y_C,
        &[("pattern", e("smpte_bars"))],
        3,
        &[(VHS, &params)],
    );
    let field = &bars[2];
    let g = geometry(*field.format());
    let spl = f64::from(field.samples_per_line());
    let cycles = 227.5;
    // The yellow bar's middle, on the pattern's axis.
    let width = g.width_us / 7.0;
    let (from, to) = (1.2 * width, 1.8 * width);
    // Each line's hue against a TV's reference: the subcarrier at the line's actual time (its
    // timing offset). What's left is the APC's error.
    let errors = |sign: f64| -> Vec<f64> {
        let wrap = |a: f64| (a + 540.0).rem_euclid(360.0) - 180.0;
        // The bars proper (the top two thirds of the picture).
        let raw: Vec<f64> = (40..150)
            .map(|n| {
                let v = demodulate(field, 1, n, from, to);
                let shift = 360.0 * cycles * f64::from(field.timing_offsets()[n as usize]) / spl;
                v.angle_deg() + sign * shift
            })
            .collect();
        // About the first line, then about the mean.
        let about: Vec<f64> = raw.iter().map(|a| wrap(a - raw[0])).collect();
        let mean = about.iter().sum::<f64>() / about.len() as f64;
        about.iter().map(|a| wrap(a - mean)).collect()
    };
    let rms = |v: &[f64]| (v.iter().map(|a| a * a).sum::<f64>() / v.len() as f64).sqrt();
    let hue = rms(&errors(1.0)).min(rms(&errors(-1.0)));
    let f_under = 40.0 * 15_734.264;
    let colour_under_deg = f_under * sigma_ns * 1e-9 * 360.0;
    let fsc_deg = 3_579_545.0 * sigma_ns * 1e-9 * 360.0;
    println!(
        "hue error r.m.s. {hue:.1}° (the colour-under carrier's share of the jitter \
         {colour_under_deg:.1}°, the subcarrier's {fsc_deg:.1}°)"
    );
    // The chroma comes back on a crystal: only the colour-under carrier's share is left, and
    // the APC follows part of that.
    assert!(
        hue > 0.5 * colour_under_deg && hue < 1.2 * colour_under_deg,
        "{hue}"
    );
}

#[test]
fn tracking_puts_a_noise_band_where_the_head_is_off_track() {
    let clean = flat(&[], 2);
    // 0.2 of a track off in the middle, slanting to all of it at the bottom.
    let slanted = flat(&[f("tracking", 0.2), f("tracking_slant", 1.0)], 2);
    let off = flat(&[f("tracking", 0.5)], 2);
    let (c, s, o) = (&clean[1], &slanted[1], &off[1]);
    let n = c.line_count();
    let top = |f: &AnalogField| snr_of(f, 22..32);
    let middle = |f: &AnalogField| snr_of(f, n / 2 - 5..n / 2 + 5);
    let bottom = |f: &AnalogField| snr_of(f, n - 14..n - 6);
    println!(
        "clean {:.1} / {:.1} / {:.1} dB; slanted {:.1} / {:.1} / {:.1}; half a track off {:.1}",
        top(c),
        middle(c),
        bottom(c),
        top(s),
        middle(s),
        bottom(s),
        middle_snr(o)
    );
    // The band at the bottom, where the head has left its track; the top, 0.6 off, between.
    assert!(bottom(s) < middle(c) - 15.0, "{}", bottom(s));
    assert!(top(s) > bottom(s) + 5.0 && top(s) < middle(s));
    // 0.2 off: 2 dB more noise; half a track: about 6 dB.
    let lost = middle(c) - middle(s);
    assert!((1.0..3.5).contains(&lost), "{lost}");
    let lost = middle_snr(c) - middle_snr(o);
    assert!((4.0..9.0).contains(&lost), "{lost}");
}

#[test]
fn a_clogged_head_snows_its_fields() {
    let out = flat(&[f("clog", 0.99)], 4);
    let snrs: Vec<f64> = out.iter().map(middle_snr).collect();
    println!("{snrs:?}");
    for (k, s) in snrs.iter().enumerate() {
        if out[k].field_index() % 2 == 1 {
            assert!(*s < 15.0, "field {k}: {s}");
        } else {
            assert!(*s > 40.0, "field {k}: {s}");
        }
    }
}

#[test]
fn worn_heads_lose_detail_and_signal() {
    let r = registry();
    let response = |wear: f64| {
        let params = deck(&[f("noise", 0.0), f("head_wear", wear)]);
        let out = chain(
            &r,
            NTSC_Y_C,
            &[("pattern", e("multiburst"))],
            2,
            &[(VHS, &params)],
        );
        let field = out.last().unwrap();
        let g = geometry(*field.format());
        let raster = Raster::new(*field.format()).unwrap();
        let n = field.line_count();
        let lines: Vec<Line> = (0..8)
            .map(|k| Line::from_field_with(&raster, field, 0, n / 3 + k * n / 24))
            .collect();
        multiburst_response(&g, Channel::Luma, &lines)
    };
    let (new, worn) = (response(0.0), response(1.0));
    let at = |r: &[(f64, f64)], f: f64| r.iter().find(|p| p.0 == f).unwrap().1;
    println!(
        "3 MHz: {:.2} dB new, {:.2} dB worn",
        at(&new, 3.0),
        at(&worn, 3.0)
    );
    assert!(at(&worn, 3.0) < at(&new, 3.0) - 1.0);
    let (snr_new, snr_worn) = (
        middle_snr(&flat(&[], 2)[1]),
        middle_snr(&flat(&[f("head_wear", 1.0)], 2)[1]),
    );
    println!("SNR {snr_new:.1} dB new, {snr_worn:.1} dB worn");
    assert!(snr_worn < snr_new - 3.0);
}

#[test]
fn noise_reduction_raises_the_snr() {
    let plain = flat(&[], 6);
    let reduced = flat(&[("nr", e("high"))], 6);
    let (a, b) = (middle_snr(&plain[5]), middle_snr(&reduced[5]));
    println!("SNR {a:.1} dB without NR, {b:.1} dB with");
    assert!(b > a + 3.0, "{a} {b}");
}

#[test]
fn generations_add_their_noise() {
    let snr_after = |n: i64, link: &str| {
        let out = flat(
            &[("generations", ParamValue::Int(n)), ("dub_link", e(link))],
            3,
        );
        middle_snr(out.last().unwrap())
    };
    for link in ["svideo", "composite"] {
        let one = snr_after(1, link);
        let two = snr_after(2, link);
        let four = snr_after(4, link);
        println!("{link}: SNR {one:.1} dB first generation, {two:.1} second, {four:.1} fourth");
        // Each copy adds a recording's noise, but its filters trim some of the last one's
        // (most of it is high-frequency): a little under 10·log10(N).
        assert!(one > two && two > four);
        if link == "svideo" {
            assert!((1.5..3.5).contains(&(one - two)), "{one} {two}");
            assert!((3.5..7.0).contains(&(one - four)), "{one} {four}");
        }
    }
}

/// A copy of a copy keeps its colour under time-base errors: the first deck's chroma is on a
/// crystal and its sync jitters, and the second deck's record APC, following the burst in
/// absolute time, records it as it is. Decoded, the hue holds to within the two decks' APC
/// residuals.
#[test]
fn copies_keep_their_colour_under_time_base_errors() {
    let r = registry();
    let params = deck(&[
        ("generations", ParamValue::Int(2)),
        f("jitter", 40.0),
        f("wow", 3.0),
        f("switch_skew", 3.0),
    ]);
    let decode = [("form", e("ypbpr"))];
    for (source, system) in [
        (("525", "composite", "ntsc_m"), ColorSystem::NtscM),
        (("625", "composite", "pal"), ColorSystem::Pal),
    ] {
        let reference = chain(
            &r,
            source,
            &[("pattern", e("smpte_bars"))],
            1,
            &[(A2A, &decode)],
        );
        let out = chain(
            &r,
            source,
            &[("pattern", e("smpte_bars"))],
            10,
            &[(VHS, &params), (A2A, &decode)],
        );
        let g = geometry(AnalogFormat::composite(system, 2));
        let want = component_vectors(&g, &reference[0], reference[0].line_count() / 3, 7)[2];
        for field in &out[4..] {
            let got = component_vectors(&g, field, field.line_count() / 3, 7)[2];
            let turn = (got.angle_deg() - want.angle_deg() + 540.0).rem_euclid(360.0) - 180.0;
            println!(
                "{system:?} field {}: cyan {:.3} at {turn:+.1}°",
                field.field_index(),
                got.amplitude()
            );
            assert!(got.amplitude() > 0.8 * want.amplitude(), "{got:?}");
            assert!(turn.abs() < 25.0, "{turn}");
        }
    }
}

/// Everything on, through two generations, the same with 1 and 7 threads.
#[test]
fn deterministic_checksum() {
    let r = registry();
    let input = chain(
        &r,
        ("525", "composite", "ntsc_m"),
        &[("pattern", e("smpte_bars"))],
        4,
        &[],
    );
    let format = vhs(525, None, false).unwrap();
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
        ..DeckSettings::default()
    };
    let deck = Tier::Prosumer.deck();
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
    assert_eq!(a, CHECKSUM);
}

const CHECKSUM: u64 = 0xd482_c9d9_7576_aa49;

/// #149: a deck's jitter leaves hue error on its chroma (the colour-under carrier's share), but
/// a clean playback keeps its colour on a TV: on NTSC and PAL the noise killer doesn't take the
/// hue's wobble for noise (it used to turn the picture black and white from about 80 ns), and
/// SECAM, whose FM chroma has no hue to wobble, was never hit. Every picture line decodes as it
/// does with the killers off, once the decoder has settled.
#[test]
fn a_jittery_deck_keeps_its_colour() {
    use mrvs_video::decode::{Decoder, DecoderSpec};
    let r = registry();
    let decode = |fields: &[AnalogField], spec: &DecoderSpec| -> Vec<AnalogField> {
        let mut d = Decoder::new(*fields[0].format(), spec).unwrap();
        let mut out: Vec<AnalogField> = fields.iter().flat_map(|f| d.push(f.clone())).collect();
        out.extend(d.finish());
        out
    };
    let off = DecoderSpec {
        killer_percent: 0.0,
        killer_noise_db: 0.0,
        ..DecoderSpec::default()
    };
    // The colour of a picture line: the mean |Pb| + |Pr| over its middle.
    let colour = |f: &AnalogField, n: u32| -> f64 {
        let (pb, pr) = (f.line(1, n), f.line(2, n));
        let (from, to) = (pb.len() / 4, pb.len() * 3 / 4);
        (from..to)
            .map(|i| f64::from(pb[i].abs() + pr[i].abs()))
            .sum::<f64>()
            / (to - from) as f64
    };
    for source in [NTSC_Y_C, PAL_Y_C, ("625", "svideo", "secam")] {
        for jitter in [100.0, 300.0] {
            let played = chain(
                &r,
                source,
                &[("pattern", e("smpte_bars"))],
                8,
                &[(VHS, &deck(&[f("jitter", jitter)]))],
            );
            let (on, off) = (
                decode(&played, &DecoderSpec::default()),
                decode(&played, &off),
            );
            let raster = Raster::new(*on[0].format()).unwrap();
            let mut coloured = 0;
            for (a, b) in on[4..].iter().zip(&off[4..]) {
                let fim = a.field_in_frame();
                for n in (0..a.line_count())
                    .filter(|&n| raster.active(raster.frame_line(fim, n)).is_some())
                {
                    let (x, y) = (colour(a, n), colour(b, n));
                    assert!(
                        (x - y).abs() < 1e-6,
                        "{} {jitter} ns: line {n} of field {}: colour {x:.4} V, {y:.4} V with \
                         the killers off",
                        source.2,
                        a.field_index()
                    );
                    coloured += usize::from(x > 0.02);
                }
            }
            assert!(coloured > 0, "{} {jitter} ns: no colour at all", source.2);
        }
    }
}
