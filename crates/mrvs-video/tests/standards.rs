//! The standards converter (#18): 625/50 → 525/59.94 with a moving bar. Field blend leaves the
//! familiar double image on motion, motion compensation doesn't, and drop/repeat judders.

use mrvs_core::Rational;
use mrvs_core::module::ParamValue;
use mrvs_core::signal::{
    ChromaSiting, ColorModel, Colorimetry, FieldOrder, Frame, FrameFormat, Range, Scan, Subsampling,
};
use mrvs_measure::harness::{Source, Stage, capture};
use mrvs_measure::test_registry;
use mrvs_video::digital::Scaling;
use mrvs_video::digital::standards::{Method, StandardsConverter, StandardsSpec, Target};

/// Background and bar levels.
const BG: f32 = 0.1;
/// The bar's left edge at source field 0, its width and its speed (pixels per source field).
const START: f64 = 80.0;
const WIDTH: f64 = 60.0;
const SPEED: f64 = 6.0;

/// A smooth random value: a hashed lattice `cell` pixels apart, linear between.
fn noise(u: f64, cell: f64) -> f32 {
    let hash = |i: i64| {
        let mut h = (i as u32).wrapping_mul(0x9e37_79b1) ^ 0x5bd1_e995;
        h ^= h >> 15;
        h = h.wrapping_mul(0x2c1b_3c6d);
        h ^= h >> 12;
        (h & 0xffff) as f32 / 65535.0
    };
    let x = u / cell;
    let i = x.floor() as i64;
    let f = (x - x.floor()) as f32;
    hash(i) * (1.0 - f) + hash(i + 1) * f
}

/// The picture's row at time `t` (in 50 Hz fields): a textured bar moving right on a flat
/// background, with box-filtered edges.
fn profile(width: usize, t: f64) -> Vec<f32> {
    let left = START + SPEED * t;
    (0..width)
        .map(|x| {
            let x = x as f64;
            let cover = ((x + 0.5).min(left + WIDTH) - (x - 0.5).max(left)).clamp(0.0, 1.0) as f32;
            let texture = 0.6 + 0.3 * noise(x - left, 3.0);
            BG + cover * (texture - BG)
        })
        .collect()
}

fn format(height: u32, rate: Rational, order: FieldOrder, colorimetry: Colorimetry) -> FrameFormat {
    FrameFormat {
        width: 720,
        height,
        color_model: ColorModel::YCbCr,
        subsampling: Subsampling::S422,
        siting: ChromaSiting::Left,
        bit_depth: 8,
        range: Range::Limited,
        colorimetry,
        scan: Scan::Interlaced(order),
        frame_rate: rate,
        par: Rational::new(12, 11),
    }
}

/// `n` frames of 576i (top field first), each field drawn at its own time.
fn pal_frames(n: u64) -> Vec<Frame> {
    frames_at(n, |field| field as f64)
}

/// `n` frames of 576i, source field `q` drawn at time `time(q)`.
fn frames_at(n: u64, time: impl Fn(u64) -> f64) -> Vec<Frame> {
    let f = format(
        576,
        Rational::integer(25),
        FieldOrder::Tff,
        Colorimetry::Bt601_625,
    );
    (0..n)
        .map(|k| {
            let mut frame = Frame::new(f).unwrap();
            let rows = [profile(720, time(2 * k)), profile(720, time(2 * k + 1))];
            for y in 0..576 {
                frame.plane_mut(0).row_mut(y).copy_from_slice(&rows[y % 2]);
            }
            frame
        })
        .collect()
}

fn convert(method: Method, frames: &[Frame]) -> (StandardsConverter, Vec<Frame>) {
    let spec = StandardsSpec {
        target: Target::Auto,
        method,
        vertical: Scaling::Bicubic,
        search_range: 32,
    };
    let mut c = StandardsConverter::new(*frames[0].format(), &spec).unwrap();
    let mut out = Vec::new();
    for f in frames {
        c.push(f.clone()).unwrap();
        while let Some(o) = c.pop().unwrap() {
            out.push(o);
        }
    }
    c.finish();
    while let Some(o) = c.pop().unwrap() {
        out.push(o);
    }
    (c, out)
}

/// Output field `n` (in time order) of 480i BFF: its row in the middle of the picture.
fn field_row(frames: &[Frame], n: usize) -> &[f32] {
    // Bottom field first: field 2m is the odd rows of frame m.
    let row = if n.is_multiple_of(2) { 241 } else { 240 };
    frames[n / 2].plane(0).row(row)
}

/// Where output field `n` sits in source fields: its display midpoint.
fn time_of(n: usize) -> f64 {
    (n as f64 + 0.5) * 50.0 / (60000.0 / 1001.0) - 0.5
}

/// Samples between the background and the bar (a ghost is the half-and-half mix).
fn ghost_samples(row: &[f32]) -> usize {
    row.iter().filter(|&&v| v > 0.2 && v < 0.5).count()
}

/// PSNR (peak 1) of `row` against `truth` over the bar's region.
fn psnr(row: &[f32], truth: &[f32]) -> f64 {
    let mse: f64 = row[40..500]
        .iter()
        .zip(&truth[40..500])
        .map(|(a, b)| f64::from(a - b).powi(2))
        .sum::<f64>()
        / 460.0;
    -10.0 * mse.max(1e-12).log10()
}

/// The left edge: where the row first crosses half way from the background to the bar.
fn left_edge(row: &[f32]) -> f64 {
    let level = 0.35;
    let i = row.iter().position(|&v| v > level).unwrap();
    let (a, b) = (row[i - 1], row[i]);
    // Samples are box-filtered: sample i covers i ± ½, so a crossing at fraction f between
    // samples i − 1 and i is the edge at i − 1 + f.
    (i - 1) as f64 + f64::from((level - a) / (b - a))
}

/// The acceptance: on output fields half way between two source fields, the field blend shows
/// the bar twice (a band of half-and-half samples at each edge) and is far from the picture at
/// that time; motion compensation puts one bar where it should be.
#[test]
fn field_blend_doubles_motion_and_mc_does_not() {
    let source = pal_frames(8);
    let (_, blend) = convert(Method::FieldBlend, &source);
    let (_, mc) = convert(Method::MotionCompensated, &source);
    let mut checked = 0;
    for n in 2..18 {
        let t = time_of(n);
        let frac = t - t.floor();
        if !(0.3..=0.7).contains(&frac) {
            continue;
        }
        checked += 1;
        let truth = profile(720, t);
        let (b, m) = (field_row(&blend, n), field_row(&mc, n));
        println!(
            "field {n} at {t:.3}: blend {} ghost samples, {:.1} dB; MC {} ghost samples, {:.1} \
             dB, edge {:+.2} px",
            ghost_samples(b),
            psnr(b, &truth),
            ghost_samples(m),
            psnr(m, &truth),
            left_edge(m) - left_edge(&truth)
        );
        // The truth has one sample of edge at each side.
        assert!(ghost_samples(&truth) <= 2);
        // The double image: about SPEED samples of half-and-half at each edge.
        assert!(
            ghost_samples(b) >= 8,
            "field {n} (blend): {}",
            ghost_samples(b)
        );
        assert!(
            psnr(b, &truth) < 25.0,
            "field {n} (blend): {:.1} dB",
            psnr(b, &truth)
        );
        // Motion compensated: one bar, at the right place.
        assert!(
            ghost_samples(m) <= 3,
            "field {n} (MC): {}",
            ghost_samples(m)
        );
        assert!(
            psnr(m, &truth) > 30.0,
            "field {n} (MC): {:.1} dB",
            psnr(m, &truth)
        );
        let error = left_edge(m) - left_edge(&truth);
        assert!(error.abs() < 0.5, "field {n} (MC): edge {error:+.2} px off");
    }
    assert!(checked >= 4, "{checked}");
}

/// Drop/repeat keeps the bar sharp but in the wrong place: the nearest field's position, so
/// the error comes and goes (judder).
#[test]
fn drop_repeat_judders() {
    let source = pal_frames(8);
    let (_, out) = convert(Method::DropRepeat, &source);
    let errors: Vec<f64> = (2..18)
        .map(|n| {
            let row = field_row(&out, n);
            assert!(ghost_samples(row) <= 2, "field {n}: {}", ghost_samples(row));
            left_edge(row) - left_edge(&profile(720, time_of(n)))
        })
        .collect();
    let worst = errors.iter().fold(0.0f64, |a, e| a.max(e.abs()));
    assert!(worst > 2.0 && worst <= SPEED / 2.0 + 0.5, "{errors:?}");
    // Each output field shows the nearest source field: the error is within half a field's
    // motion, and changes sign as the fields slip.
    assert!(
        errors.iter().any(|&e| e > 1.0) && errors.iter().any(|&e| e < -1.0),
        "{errors:?}"
    );
}

/// Counts and formats both ways.
#[test]
fn formats_and_counts() {
    let source = pal_frames(4);
    for method in [
        Method::DropRepeat,
        Method::FieldBlend,
        Method::MotionCompensated,
    ] {
        let (c, out) = convert(method, &source);
        assert_eq!(c.output_count(250), 300);
        assert_eq!(out.len() as u64, c.output_count(4));
        assert_eq!(
            out[0].format().to_string(),
            "720×480 Y'CbCr 4:2:2 8-bit limited BT.601-525 59.94i BFF PAR 10:11",
            "{method:?}"
        );
        // And back.
        let (back, again) = convert(method, &out);
        assert_eq!(back.output(), *source[0].format());
        assert_eq!(again.len() as u64, back.output_count(out.len() as u64));
    }
}

/// Without motion the three methods agree.
#[test]
fn a_still_picture_is_the_same_by_every_method() {
    let still = frames_at(3, |_| 0.0);
    let row = |frames: &[Frame]| frames[1].plane(0).row(241).to_vec();
    let (_, drop) = convert(Method::DropRepeat, &still);
    let (_, blend) = convert(Method::FieldBlend, &still);
    let (_, mc) = convert(Method::MotionCompensated, &still);
    let truth = profile(720, 0.0);
    for (name, out) in [("drop", &drop), ("blend", &blend), ("mc", &mc)] {
        let p = psnr(&row(out), &truth);
        assert!(p > 40.0, "{name}: {p:.1} dB");
    }
}

/// The module is the engine, in a pipeline from a moving test pattern.
#[test]
fn module_is_the_engine() {
    let r = test_registry();
    let e = |s: &str| ParamValue::Enum(s.into());
    let pattern = [
        ("pattern", e("moving_edges")),
        ("duration_s", ParamValue::Float(0.12)),
    ];
    let source: Vec<Frame> = capture(&r, Source::digital("576i"), &pattern, None)
        .frames()
        .into_iter()
        .cloned()
        .collect();
    for (preset, method, vertical) in [
        ("drop_repeat", Method::DropRepeat, Scaling::Bilinear),
        ("electronic_1980s", Method::FieldBlend, Scaling::Bicubic),
        (
            "motion_compensated_1990s",
            Method::MotionCompensated,
            Scaling::Lanczos,
        ),
    ] {
        let stage = Stage {
            module: "utility.standards_converter",
            preset: Some(preset),
            params: &[],
        };
        let got = capture(&r, Source::digital("576i"), &pattern, Some(&stage));
        let spec = StandardsSpec {
            method,
            vertical,
            ..StandardsSpec::default()
        };
        let mut c = StandardsConverter::new(*source[0].format(), &spec).unwrap();
        let mut want = Vec::new();
        for f in &source {
            c.push(f.clone()).unwrap();
            while let Some(o) = c.pop().unwrap() {
                want.push(o);
            }
        }
        c.finish();
        while let Some(o) = c.pop().unwrap() {
            want.push(o);
        }
        let got: Vec<Frame> = got.frames().into_iter().cloned().collect();
        assert_eq!(got.len(), 4, "{preset}");
        assert_eq!(got, want, "{preset}");
    }
}

/// The motion-compensated output is bit-identical on every machine.
#[test]
fn deterministic_checksum() {
    let (_, out) = convert(Method::MotionCompensated, &pal_frames(3));
    let all: Vec<f32> = out
        .iter()
        .flat_map(|f| f.planes().iter().flat_map(|p| p.data().iter().copied()))
        .collect();
    let sum = mrvs_dsp::math::checksum(&all);
    println!("standards converter checksum: {sum:#018x}");
    // Locked once the conversion is final; see docs/DEVELOPMENT.md.
    assert_eq!(
        sum, CHECKSUM,
        "standards converter output changed: {sum:#018x}"
    );
}

const CHECKSUM: u64 = 0x0d25_7fac_7324_c2ec;
