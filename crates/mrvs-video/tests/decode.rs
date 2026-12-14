//! The composite and S-Video decoder: round trips through the encoder, the separation
//! artefacts real decoders show (dot crawl, hanging dots, cross-colour, Hanover bars), Transform
//! PAL, burst lock, ACC and the killer, sync separation, bandwidths, the Y/C splitter,
//! checksums, and decoders set to the wrong colour system.

use mrvs_core::graph::NodeId;
use mrvs_core::module::Seeder;
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm};
use mrvs_core::standards::{ColorSystem, LineStandard, SampleRate};
use mrvs_measure::Line;
use mrvs_measure::measure::{Vector, component_vectors, demodulate, fit_tone, psnr_db, sch_phase};
use mrvs_video::analog_out::{Lowpass, Shape};
use mrvs_video::colour::{iq_to_uv, uv_to_pbpr};
use mrvs_video::composite::{Axes, Encoder, EncoderSpec, Errors};
use mrvs_video::decode::{
    Decoder, DecoderSpec, PalMode, Resolved, Separation, TransformDims, YcSplitter, frame_distance,
};
use mrvs_video::encode::v_switch;
use mrvs_video::generate::{analog_geometry, render_field};
use mrvs_video::pattern::Channel;
use mrvs_video::pattern::Pattern;
use mrvs_video::raster::Raster;

const ALL: [ColorSystem; 8] = [
    ColorSystem::NtscM,
    ColorSystem::NtscJ,
    ColorSystem::Pal,
    ColorSystem::PalM,
    ColorSystem::PalN,
    ColorSystem::Pal60,
    ColorSystem::Ntsc443,
    ColorSystem::Ntsc50,
];

fn seeder() -> Seeder {
    Seeder::new(7, NodeId(1))
}

fn component(system: ColorSystem) -> AnalogFormat {
    AnalogFormat::component(system.line_standard(), SignalForm::YPbPr, 4)
}

fn bars_of(system: ColorSystem) -> Pattern {
    match system.line_standard() {
        LineStandard::Sd525 => Pattern::SmpteBars,
        _ => Pattern::EbuBars,
    }
}

fn bar_count(system: ColorSystem) -> usize {
    match system.line_standard() {
        LineStandard::Sd525 => 7,
        _ => 8,
    }
}

/// `pattern` as component fields `0..count`.
fn source(pattern: &Pattern, system: ColorSystem, count: u64) -> Vec<AnalogField> {
    (0..count)
        .map(|i| render_field(pattern, &component(system), i).unwrap())
        .collect()
}

fn encode_with(fields: &[AnalogField], spec: &EncoderSpec) -> Vec<AnalogField> {
    let encoder = Encoder::new(*fields[0].format(), spec).unwrap();
    fields
        .iter()
        .map(|f| encoder.process(f, &seeder()).unwrap())
        .collect()
}

fn encode(fields: &[AnalogField], system: ColorSystem, form: SignalForm) -> Vec<AnalogField> {
    encode_with(
        fields,
        &EncoderSpec {
            system: Some(system),
            ..EncoderSpec::new(form)
        },
    )
}

fn decode(fields: &[AnalogField], spec: &DecoderSpec) -> Vec<AnalogField> {
    let mut d = Decoder::new(*fields[0].format(), spec).unwrap();
    let mut out: Vec<AnalogField> = fields.iter().flat_map(|f| d.push(f.clone())).collect();
    out.extend(d.finish());
    assert_eq!(out.len(), fields.len());
    out
}

fn vectors(field: &AnalogField, n: u32, bars: usize) -> Vec<Vector> {
    let raster = Raster::new(*field.format()).unwrap();
    component_vectors(&analog_geometry(&raster), field, n, bars)
}

fn angle_diff(a: f64, b: f64) -> f64 {
    let d = (a - b).rem_euclid(360.0);
    if d > 180.0 { d - 360.0 } else { d }
}

/// Every bar of `got` against `want`: within `deg` and `ratio` on chroma, `luma` on luma.
fn assert_bars(got: &[Vector], want: &[Vector], deg: f64, ratio: f64, luma: f64, what: &str) {
    for (k, (a, b)) in got.iter().zip(want).enumerate() {
        assert!(
            (a.luma - b.luma).abs() < luma,
            "{what} bar {k} luma {a:?} vs {b:?}"
        );
        if b.amplitude() > 0.05 {
            let d = angle_diff(a.angle_deg(), b.angle_deg());
            assert!(d.abs() < deg, "{what} bar {k}: {d}° ({a:?} vs {b:?})");
            let r = a.amplitude() / b.amplitude();
            assert!(
                (r - 1.0).abs() < ratio,
                "{what} bar {k}: ×{r} ({a:?} vs {b:?})"
            );
        } else {
            assert!(a.amplitude() < 0.02, "{what} bar {k}: {a:?}");
        }
    }
}

#[test]
fn bars_round_trip() {
    for system in ALL {
        let input = source(&bars_of(system), system, 1);
        let want = vectors(&input[0], 100, bar_count(system));
        for form in [SignalForm::Composite, SignalForm::SVideo] {
            let decoded = decode(&encode(&input, system, form), &DecoderSpec::default());
            let got = vectors(&decoded[0], 100, bar_count(system));
            assert_bars(
                &got,
                &want,
                2.0,
                0.02,
                0.01,
                &format!("{system:?} {form:?}"),
            );
        }
    }
}

fn spec(separation: Separation) -> DecoderSpec {
    DecoderSpec {
        separation,
        ..DecoderSpec::default()
    }
}

/// Field lines with picture, `margin` lines in from the top and bottom.
fn picture_lines(field: &AnalogField, margin: u32) -> Vec<u32> {
    let raster = Raster::new(*field.format()).unwrap();
    let fim = field.field_in_frame();
    let lines: Vec<u32> = (0..field.line_count())
        .filter(|&n| raster.active(raster.frame_line(fim, n)).is_some())
        .collect();
    lines[margin as usize..lines.len() - margin as usize].to_vec()
}

/// The active line's width, µs.
fn width(field: &AnalogField) -> f64 {
    Raster::new(*field.format()).unwrap().active_width_us()
}

/// R.m.s. of `a − b` on channel `ch`, line `n`, over `[from_us, to_us)` of the active line.
fn rms_diff(a: &AnalogField, b: &AnalogField, ch: usize, n: u32, from_us: f64, to_us: f64) -> f64 {
    let (la, lb) = (Line::from_field(a, ch, n), Line::from_field(b, ch, n));
    let r = la.range(from_us, to_us);
    let len = r.len() as f64;
    let sum: f64 = r
        .map(|i| {
            let d = f64::from(la.samples[i]) - f64::from(lb.samples[i]);
            d * d
        })
        .sum();
    libm::sqrt(sum / len)
}

/// The mean U/V of line `n` over the middle of the active line.
fn mean_uv(field: &AnalogField, n: u32) -> Vector {
    let w = width(field);
    let (y, pb, pr) = (
        Line::from_field(field, 0, n),
        Line::from_field(field, 1, n),
        Line::from_field(field, 2, n),
    );
    let (a, b) = (0.3 * w, 0.7 * w);
    let (u, v) = uv_of(pb.mean(a, b), pr.mean(a, b));
    Vector {
        luma: y.mean(a, b),
        u,
        v,
    }
}

fn uv_of(pb: f64, pr: f64) -> (f64, f64) {
    mrvs_video::colour::pbpr_to_uv(pb, pr)
}

/// A flat colour of amplitude 0.3 at `angle_deg` on U/V.
fn flat(angle_deg: f64) -> Pattern {
    let a = angle_deg.to_radians();
    let (pb, pr) = uv_to_pbpr(0.3 * libm::cos(a), 0.3 * libm::sin(a));
    Pattern::Flat { y: 0.5, pb, pr }
}

/// 240p and 288p (consoles and home computers) decode too: the frame comb has nothing to
/// cancel against there, so the adaptive decoder is the line comb.
#[test]
fn progressive_round_trip() {
    for (system, standard) in [
        (ColorSystem::NtscM, LineStandard::P240 { lines: 262 }),
        (ColorSystem::Pal, LineStandard::P288 { lines: 312 }),
    ] {
        let fmt = AnalogFormat::component(standard, SignalForm::YPbPr, 4);
        let input: Vec<AnalogField> = (0..3)
            .map(|i| render_field(&bars_of(system), &fmt, i).unwrap())
            .collect();
        let decoded = decode(
            &encode(&input, system, SignalForm::Composite),
            &spec(Separation::Adaptive3D),
        );
        let bars = bar_count(system);
        for f in 0..3 {
            assert_bars(
                &vectors(&decoded[f], 100, bars),
                &vectors(&input[f], 100, bars),
                2.0,
                0.02,
                0.01,
                &format!("{standard:?} field {f}"),
            );
        }
    }
}

#[test]
fn separation_follows_the_system() {
    let cvbs = |s| AnalogFormat::composite(s, 4);
    let resolved = |s, sep| Decoder::new(cvbs(s), &spec(sep)).unwrap().resolved();
    assert_eq!(
        resolved(ColorSystem::NtscM, Separation::Adaptive3D),
        Resolved {
            comb: Some((1, true)),
            frame: Some(2),
            transform: None,
        }
    );
    assert_eq!(
        resolved(ColorSystem::Pal, Separation::Comb2Line),
        Resolved {
            comb: Some((2, false)),
            frame: None,
            transform: None,
        }
    );
    assert_eq!(
        resolved(ColorSystem::Pal, Separation::Adaptive3D).frame,
        Some(4)
    );
    // The hybrids have no inverting neighbour: the combs become the notch, as on real
    // multi-standard sets.
    for system in [
        ColorSystem::Pal60,
        ColorSystem::Ntsc443,
        ColorSystem::Ntsc50,
    ] {
        assert_eq!(
            resolved(system, Separation::Adaptive3D),
            Resolved {
                comb: None,
                frame: None,
                transform: None,
            },
            "{system:?}"
        );
    }
    // 240p has no frame with inverted subcarrier.
    let p240 = AnalogFormat {
        line_standard: LineStandard::P240 { lines: 262 },
        sample_rate: SampleRate::for_standard(LineStandard::P240 { lines: 262 }, 4),
        ..cvbs(ColorSystem::NtscM)
    };
    let d = Decoder::new(p240, &spec(Separation::Adaptive3D)).unwrap();
    assert_eq!(d.resolved().frame, None);
    assert_eq!(d.latency(), 0);
    // Transform PAL on PAL, PAL-M and PAL-N (and their 288p/240p), in place of the combs;
    // elsewhere the comb it replaces.
    let transform = |dims| Resolved {
        comb: None,
        frame: None,
        transform: Some(dims),
    };
    for system in [ColorSystem::Pal, ColorSystem::PalM, ColorSystem::PalN] {
        let r2 = resolved(system, Separation::TransformPal2D);
        assert_eq!(r2, transform(TransformDims::TwoD), "{system:?}");
        let d3 = Decoder::new(cvbs(system), &spec(Separation::TransformPal3D)).unwrap();
        assert_eq!(
            d3.resolved(),
            transform(TransformDims::ThreeD),
            "{system:?}"
        );
        assert_eq!(d3.latency(), 7);
    }
    for (system, standard) in [
        (ColorSystem::Pal, LineStandard::P288 { lines: 312 }),
        (ColorSystem::PalM, LineStandard::P240 { lines: 262 }),
    ] {
        let fmt = AnalogFormat {
            line_standard: standard,
            sample_rate: SampleRate::for_standard(standard, 4),
            ..cvbs(system)
        };
        let d = Decoder::new(fmt, &spec(Separation::TransformPal3D)).unwrap();
        assert_eq!(
            d.resolved(),
            transform(TransformDims::ThreeD),
            "{standard:?}"
        );
    }
    for system in [ColorSystem::NtscM, ColorSystem::NtscJ] {
        assert_eq!(
            resolved(system, Separation::TransformPal2D),
            resolved(system, Separation::Comb3Line),
            "{system:?}"
        );
        assert_eq!(
            resolved(system, Separation::TransformPal3D),
            resolved(system, Separation::Adaptive3D),
            "{system:?}"
        );
    }
    for system in [
        ColorSystem::Pal60,
        ColorSystem::Ntsc443,
        ColorSystem::Ntsc50,
    ] {
        for sep in [Separation::TransformPal2D, Separation::TransformPal3D] {
            assert_eq!(
                resolved(system, sep),
                resolved(system, Separation::Notch),
                "{system:?} {sep:?}"
            );
        }
    }
    // S-Video needs no separation.
    let yc = AnalogFormat {
        form: SignalForm::SVideo,
        ..cvbs(ColorSystem::NtscM)
    };
    assert_eq!(
        Decoder::new(yc, &spec(Separation::Adaptive3D))
            .unwrap()
            .resolved(),
        Resolved {
            comb: None,
            frame: None,
            transform: None,
        }
    );
}

/// #12's acceptance: with a stable source, the adaptive comb gives a decode(encode(x)) PSNR
/// above 40 dB on static content. Luma is compared with the input; chroma with the same decoder
/// fed S-Video (so only the separation is measured, not the chroma bandwidth).
#[test]
fn adaptive_comb_round_trip_on_static_pictures() {
    let zone = Pattern::ZonePlate {
        h_mhz: 5.0,
        v_cph: 300.0,
        speed: 0.0,
    };
    for system in [ColorSystem::NtscM, ColorSystem::Pal] {
        let k = frame_distance(system, system.line_standard()).unwrap() as u64;
        for pattern in [zone, bars_of(system)] {
            let input = source(&pattern, system, 2 * k + 1);
            let composite = encode(&input, system, SignalForm::Composite);
            let svideo = encode(&input, system, SignalForm::SVideo);
            let three_d = decode(&composite, &spec(Separation::Adaptive3D));
            let two_d = decode(&composite, &spec(Separation::Comb3Line));
            let reference = decode(&svideo, &spec(Separation::Adaptive3D));
            let f = k as usize;
            let lines = picture_lines(&input[f], 4);
            let w = width(&input[f]);
            let psnr =
                |a: &AnalogField, b: &AnalogField, ch| psnr_db(a, b, ch, &lines, 1.5, w - 1.5);
            let y = psnr(&input[f], &three_d[f], 0);
            let pb = psnr(&reference[f], &three_d[f], 1);
            let pr = psnr(&reference[f], &three_d[f], 2);
            let what = format!("{system:?} {pattern:?}");
            assert!(
                y > 40.0 && pb > 40.0 && pr > 40.0,
                "{what}: Y {y:.1}, Pb {pb:.1}, Pr {pr:.1} dB"
            );
            if pattern == zone {
                // The line comb can't separate a picture that changes line to line.
                let y2 = psnr(&input[f], &two_d[f], 0);
                assert!(y2 < y - 10.0, "{what}: 2D {y2:.1} dB vs 3D {y:.1} dB");
            }
        }
    }
}

/// Transform PAL round trips bars on PAL, PAL-M and PAL-N, interlaced and progressive.
#[test]
fn transform_pal_round_trip() {
    for (system, standard) in [
        (ColorSystem::Pal, LineStandard::Sd625),
        (ColorSystem::PalM, LineStandard::Sd525),
        (ColorSystem::PalN, LineStandard::Sd625),
        (ColorSystem::Pal, LineStandard::P288 { lines: 312 }),
        (ColorSystem::PalM, LineStandard::P240 { lines: 262 }),
    ] {
        let fmt = AnalogFormat::component(standard, SignalForm::YPbPr, 4);
        let input: Vec<AnalogField> = (0..8)
            .map(|i| render_field(&bars_of(system), &fmt, i).unwrap())
            .collect();
        let composite = encode(&input, system, SignalForm::Composite);
        let bars = bar_count(system);
        for (sep, fields) in [
            (Separation::TransformPal2D, 1),
            (Separation::TransformPal3D, 8),
        ] {
            let decoded = decode(&composite[..fields], &spec(sep));
            let f = fields / 2;
            assert_eq!(decoded[f].field_index(), input[f].field_index());
            assert_bars(
                &vectors(&decoded[f], 100, bars),
                &vectors(&input[f], 100, bars),
                2.0,
                0.02,
                0.01,
                &format!("{system:?} {standard:?} {sep:?}"),
            );
        }
    }
}

/// R.m.s. chroma (Pb and Pr together) over `lines` of the active picture.
fn chroma_rms(field: &AnalogField, lines: &[u32]) -> f64 {
    let w = width(field);
    let zero = AnalogField::new(*field.format(), 0).unwrap();
    let sum: f64 = lines
        .iter()
        .map(|&n| {
            rms_diff(field, &zero, 1, n, 1.5, w - 1.5).powi(2)
                + rms_diff(field, &zero, 2, n, 1.5, w - 1.5).powi(2)
        })
        .sum();
    libm::sqrt(sum / lines.len() as f64)
}

/// #12's acceptance: Transform PAL removes cross-colour on the zone plate. In 2D it leaves
/// much less false colour than the 2H comb; in 3D, on a still picture, none. 3D also meets the
/// 40 dB static round trip, as the adaptive comb does.
#[test]
fn transform_pal_removes_cross_colour_on_the_zone_plate() {
    let zone = Pattern::ZonePlate {
        h_mhz: 5.0,
        v_cph: 300.0,
        speed: 0.0,
    };
    let system = ColorSystem::Pal;
    let input = source(&zone, system, 12);
    let composite = encode(&input, system, SignalForm::Composite);
    let f = 6;
    let lines = picture_lines(&input[f], 4);
    let false_colour = |sep| chroma_rms(&decode(&composite, &spec(sep))[f], &lines);
    let notch = false_colour(Separation::Notch);
    let comb = false_colour(Separation::Comb3Line);
    let two_d = false_colour(Separation::TransformPal2D);
    let three_d = false_colour(Separation::TransformPal3D);
    assert!(comb < notch, "2H comb {comb} vs notch {notch}");
    assert!(two_d < 0.5 * comb, "Transform 2D {two_d} vs 2H comb {comb}");
    assert!(
        three_d < 0.01 * comb,
        "Transform 3D {three_d} vs 2H comb {comb}"
    );
    // The static round trip, on the zone plate and on bars.
    for pattern in [zone, bars_of(system)] {
        let input = source(&pattern, system, 12);
        let composite = encode(&input, system, SignalForm::Composite);
        let svideo = encode(&input, system, SignalForm::SVideo);
        let three_d = decode(&composite, &spec(Separation::TransformPal3D));
        let two_d = decode(&composite, &spec(Separation::TransformPal2D));
        let comb = decode(&composite, &spec(Separation::Comb3Line));
        let reference = decode(&svideo, &spec(Separation::Comb3Line));
        let w = width(&input[f]);
        let psnr = |a: &AnalogField, b: &AnalogField, ch| psnr_db(a, b, ch, &lines, 1.5, w - 1.5);
        let what = format!("{pattern:?}");
        let (y, pb, pr) = (
            psnr(&input[f], &three_d[f], 0),
            psnr(&reference[f], &three_d[f], 1),
            psnr(&reference[f], &three_d[f], 2),
        );
        assert!(
            y > 40.0 && pb > 40.0 && pr > 40.0,
            "{what}: Y {y:.1}, Pb {pb:.1}, Pr {pr:.1} dB"
        );
        if pattern == zone {
            let (y2, yc) = (psnr(&input[f], &two_d[f], 0), psnr(&input[f], &comb[f], 0));
            assert!(y2 > yc + 6.0, "Transform 2D {y2:.1} vs 2H comb {yc:.1} dB");
        }
    }
}

/// The threshold trades cross-colour for chroma: at 0 every bin in the chroma band is kept (a
/// band-pass, like the notch's); higher thresholds leave less false colour. Bars keep their
/// colour at the default.
#[test]
fn transform_threshold() {
    let system = ColorSystem::Pal;
    let zone = Pattern::ZonePlate {
        h_mhz: 5.0,
        v_cph: 300.0,
        speed: 0.0,
    };
    let input = source(&zone, system, 1);
    let composite = encode(&input, system, SignalForm::Composite);
    let lines = picture_lines(&input[0], 4);
    let with = |t| DecoderSpec {
        transform_threshold: t,
        ..spec(Separation::TransformPal2D)
    };
    let false_colour = |spec: &DecoderSpec| chroma_rms(&decode(&composite, spec)[0], &lines);
    let notch = false_colour(&spec(Separation::Notch));
    let by_threshold: Vec<f64> = [0.0, 0.4, 0.8]
        .iter()
        .map(|t| false_colour(&with(*t)))
        .collect();
    assert!(
        by_threshold[0] > 0.8 * notch,
        "threshold 0: {} vs notch {notch}",
        by_threshold[0]
    );
    assert!(
        by_threshold[1] < 0.5 * by_threshold[0] && by_threshold[2] < by_threshold[1],
        "{by_threshold:?}"
    );
    let bad = Decoder::new(*composite[0].format(), &with(1.5));
    assert!(bad.is_err());
}

/// Transform PAL has no TBC either: lines that arrive at different times don't line up in its
/// tiles, and chroma leaks into luma. Equal offsets line up.
#[test]
fn time_base_errors_upset_transform_pal() {
    let system = ColorSystem::Pal;
    let input = source(&bars_of(system), system, 1);
    let composite = encode(&input, system, SignalForm::Composite);
    let svideo = encode(&input, system, SignalForm::SVideo);
    let w = width(&input[0]);
    let sep = spec(Separation::TransformPal2D);
    let residual = |offset: &dyn Fn(usize) -> f32| {
        let (mut c, mut s) = (composite.clone(), svideo.clone());
        for f in [&mut c[0], &mut s[0]] {
            for (n, o) in f.timing_offsets_mut().iter_mut().enumerate() {
                *o = offset(n);
            }
        }
        let (dc, ds) = (decode(&c, &sep), decode(&s, &sep));
        rms_diff(&dc[0], &ds[0], 0, 100, 1.5, w - 1.5)
    };
    let steady = residual(&|_| 2.0);
    let pairs = residual(&|n| 2.0 * ((n / 2) % 2) as f32);
    assert!(pairs > 20.0 * steady, "{pairs} vs {steady}");
}

/// Field line of the first castellation row of the SMPTE bars.
fn castellation_line(field: &AnalogField) -> u32 {
    let w = width(field);
    let x = w / 14.0; // the first bar's centre
    picture_lines(field, 0)
        .into_iter()
        .find(|&n| {
            // The top row's first bar is 75% grey; the castellation row's is blue.
            Line::from_field(field, 1, n).mean(x - 1.0, x + 1.0) > 0.1
        })
        .expect("a castellation row")
}

/// #12's acceptance, dot crawl: the notch leaves subcarrier in luma at colour edges, and it
/// inverts from frame to frame, so it crawls. The frame comb removes it on still pictures.
#[test]
fn dot_crawl_with_the_notch() {
    let system = ColorSystem::NtscM;
    let input = source(&Pattern::SmpteBars, system, 5);
    let composite = encode(&input, system, SignalForm::Composite);
    let reference = decode(
        &encode(&input, system, SignalForm::SVideo),
        &DecoderSpec::default(),
    );
    let notch = decode(&composite, &spec(Separation::Notch));
    let three_d = decode(&composite, &spec(Separation::Adaptive3D));
    let n = 100;
    let w = width(&input[0]);
    // Around the edge between the yellow and cyan bars.
    let edge = 2.0 * w / 7.0;
    let residual = |f: &AnalogField, ref_f: &AnalogField| -> Vec<f64> {
        let (a, b) = (Line::from_field(f, 0, n), Line::from_field(ref_f, 0, n));
        a.range(edge - 0.6, edge + 0.6)
            .map(|i| f64::from(a.samples[i]) - f64::from(b.samples[i]))
            .collect()
    };
    let (r0, r2) = (
        residual(&notch[0], &reference[0]),
        residual(&notch[2], &reference[2]),
    );
    let norm = |r: &[f64]| libm::sqrt(r.iter().map(|v| v * v).sum::<f64>() / r.len() as f64);
    assert!(norm(&r0) > 0.01, "the notch leaves dots: {}", norm(&r0));
    let correlation = r0.iter().zip(&r2).map(|(a, b)| a * b).sum::<f64>()
        / (norm(&r0) * norm(&r2) * r0.len() as f64);
    assert!(
        correlation < -0.95,
        "the dots invert a frame later: {correlation}"
    );
    let r3 = residual(&three_d[2], &reference[2]);
    assert!(
        norm(&r3) < 0.1 * norm(&r2),
        "3D: {} vs {}",
        norm(&r3),
        norm(&r2)
    );
}

/// #12's acceptance, hanging dots: a line comb leaves subcarrier in luma where the colour
/// changes from one line to the next. The 1H comb puts it on one line, the 2H comb spreads it
/// over two at half the size; the notch puts it at the vertical bar edges instead.
#[test]
fn hanging_dots_on_vertical_colour_transitions() {
    let system = ColorSystem::NtscM;
    let input = source(&Pattern::SmpteBars, system, 1);
    let composite = encode(&input, system, SignalForm::Composite);
    let reference = decode(
        &encode(&input, system, SignalForm::SVideo),
        &DecoderSpec::default(),
    );
    let t = castellation_line(&input[0]);
    let w = width(&input[0]);
    let reference = &reference;
    let composite = &composite;
    let dots = |sep| {
        let d = decode(composite, &spec(sep));
        move |n: u32| rms_diff(&d[0], &reference[0], 0, n, 1.5, w - 1.5)
    };
    let one = dots(Separation::Comb2Line);
    let two = dots(Separation::Comb3Line);
    let notch = dots(Separation::Notch);
    // The 1H comb: the first line of the new row only.
    assert!(one(t) > 0.02, "1H at the transition: {}", one(t));
    for n in [t - 2, t - 1, t + 1, t + 2] {
        assert!(
            one(n) < 0.1 * one(t),
            "1H on line {n}: {} vs {}",
            one(n),
            one(t)
        );
    }
    // The 2H comb: the lines either side, about half as strong.
    for n in [t - 1, t] {
        let r = two(n) / one(t);
        assert!((0.35..0.65).contains(&r), "2H on line {n}: ×{r}");
    }
    assert!(two(t + 1) < 0.1 * one(t) && two(t - 2) < 0.1 * one(t));
    // Away from the transition only the chroma outside the comb's band is left in luma; the
    // notch leaves much more.
    assert!(
        one(100) < 0.2 * one(t) && two(100) < 0.2 * one(t),
        "{} {}",
        one(100),
        two(100)
    );
    assert!(
        notch(100) > 3.0 * two(100),
        "notch {} vs {}",
        notch(100),
        two(100)
    );
}

/// Cross-colour: luma near fsc decodes as false colour through the notch; a comb cancels it
/// where the picture doesn't change from line to line.
#[test]
fn cross_colour_from_fine_luma() {
    for system in [ColorSystem::NtscM, ColorSystem::Pal] {
        let input = source(&Pattern::Multiburst(Channel::Luma), system, 1);
        let composite = encode(&input, system, SignalForm::Composite);
        let w = width(&input[0]);
        let chroma = |sep| {
            let d = decode(&composite, &spec(sep));
            let zero = AnalogField::new(*d[0].format(), 0).unwrap();
            rms_diff(&d[0], &zero, 1, 100, 1.5, w - 1.5)
                + rms_diff(&d[0], &zero, 2, 100, 1.5, w - 1.5)
        };
        let (notch, comb) = (chroma(Separation::Notch), chroma(Separation::Comb3Line));
        assert!(notch > 0.02, "{system:?}: notch {notch}");
        assert!(
            comb < 0.05 * notch,
            "{system:?}: comb {comb} vs notch {notch}"
        );
    }
}

/// PAL's V switch turns a phase error into Hanover bars on a simple decoder, and into a small
/// saturation loss on a delay-line decoder; NTSC shows it as a hue error.
#[test]
fn phase_errors_on_pal_and_ntsc() {
    let theta = 10.0;
    let with_hue = |system: ColorSystem| EncoderSpec {
        system: Some(system),
        errors: Errors {
            hue_deg: theta,
            ..Errors::default()
        },
        ..EncoderSpec::new(SignalForm::Composite)
    };
    let angle = 60.0;
    for system in [ColorSystem::Pal, ColorSystem::NtscM] {
        let input = source(&flat(angle), system, 1);
        let clean = decode(
            &encode(&input, system, SignalForm::Composite),
            &DecoderSpec::default(),
        );
        let turned = encode_with(&input, &with_hue(system));
        let n = 100;
        let want = mean_uv(&clean[0], n);
        if system == ColorSystem::NtscM {
            let got = mean_uv(&decode(&turned, &DecoderSpec::default())[0], n);
            let d = angle_diff(got.angle_deg(), want.angle_deg());
            assert!((d - theta).abs() < 0.5, "NTSC: {d}°");
            continue;
        }
        let simple = decode(
            &turned,
            &DecoderSpec {
                pal: PalMode::Simple,
                ..DecoderSpec::default()
            },
        );
        let (a, b) = (mean_uv(&simple[0], n), mean_uv(&simple[0], n + 1));
        let (da, db) = (
            angle_diff(a.angle_deg(), want.angle_deg()),
            angle_diff(b.angle_deg(), want.angle_deg()),
        );
        assert!(
            (da.abs() - theta).abs() < 0.5 && (db.abs() - theta).abs() < 0.5,
            "{da}° {db}°"
        );
        assert!(
            da * db < 0.0,
            "Hanover: alternate lines turn opposite ways ({da}°, {db}°)"
        );
        let delay = mean_uv(&decode(&turned, &DecoderSpec::default())[0], n);
        let d = angle_diff(delay.angle_deg(), want.angle_deg());
        assert!(d.abs() < 0.5, "delay line keeps the hue: {d}°");
        let r = delay.amplitude() / want.amplitude();
        let expected = libm::cos(theta.to_radians());
        assert!((r - expected).abs() < 0.01, "saturation ×{r} vs {expected}");
    }
}

/// Hue on each line of a decoded flat field, against `want`.
fn hue_errors(field: &AnalogField, want: &Vector, lines: std::ops::Range<u32>) -> Vec<f64> {
    lines
        .map(|n| angle_diff(mean_uv(field, n).angle_deg(), want.angle_deg()))
        .collect()
}

/// A time-base step makes the burst jump; the burst PLL follows it at its bandwidth, and the
/// chroma shows what it hasn't followed yet as a hue error.
#[test]
fn burst_pll_follows_a_time_base_step() {
    let system = ColorSystem::NtscM;
    let input = source(&flat(60.0), system, 1);
    let clean = encode(&input, system, SignalForm::SVideo);
    let want = mean_uv(&decode(&clean, &DecoderSpec::default())[0], 100);
    let mut stepped = clean.clone();
    let fs = Raster::new(*clean[0].format()).unwrap().fs_mhz();
    let step = 0.010 * fs; // 10 ns
    for o in &mut stepped[0].timing_offsets_mut()[50..] {
        *o = step as f32;
    }
    // The step turns the burst by −fsc·τ.
    let jump = -360.0 * 3.579_545 * 0.010;
    let with_pll = |hz| DecoderSpec {
        burst_pll_hz: hz,
        ..DecoderSpec::default()
    };
    let narrow = hue_errors(&decode(&stepped, &with_pll(500.0))[0], &want, 45..240);
    let wide = hue_errors(&decode(&stepped, &with_pll(5000.0))[0], &want, 45..240);
    assert!(
        narrow[..5].iter().all(|e| e.abs() < 0.05),
        "before the step: {:?}",
        &narrow[..5]
    );
    assert!(
        narrow[5] < 0.8 * jump && narrow[5] > 1.05 * jump,
        "at the step: {}° (jump {jump}°)",
        narrow[5]
    );
    assert!(
        wide[5].abs() < 0.6 * narrow[5].abs(),
        "wide {}° vs narrow {}°",
        wide[5],
        narrow[5]
    );
    assert!(narrow[190].abs() < 0.5, "settled: {}°", narrow[190]);
}

/// PAL ident reads the burst's swing against the burst PLL's reference, so a burst whose whole
/// phase wanders (a colour-under deck's crystal chroma under wow, which the sync follows and the
/// chroma doesn't) neither flips the V switch nor kills the colour.
#[test]
fn pal_ident_holds_while_the_burst_phase_wanders() {
    let system = ColorSystem::Pal;
    let fields = 6;
    let input = source(&flat(30.0), system, fields);
    let clean = encode(&input, system, SignalForm::SVideo);
    let n = 150;
    let want = mean_uv(&decode(&clean, &DecoderSpec::default())[0], n).amplitude();
    // C later by a smoothly growing delay, a full subcarrier cycle every 600 lines: the
    // burst's phase walks round, as wow walks it.
    let interp = mrvs_dsp::resample::Interpolator::new();
    let mut wandering = clean.clone();
    for field in &mut wandering {
        let spl = field.samples_per_line() as usize;
        let fs = Raster::new(*field.format()).unwrap().fs_mhz();
        let cycle = fs / 4.433_618_75;
        for line in 0..field.line_count() {
            let delay = cycle * field.absolute_line(line) as f64 / 600.0;
            let range = line as usize * spl..(line as usize + 1) * spl;
            let c = field.channel(1)[range.clone()].to_vec();
            interp.fractional_delay(&c, delay % cycle, &mut field.channel_mut(1)[range]);
        }
    }
    let decoded = decode(&wandering, &DecoderSpec::default());
    let last = decoded.last().unwrap();
    let ratios: Vec<f64> = (40..290)
        .map(|n| mean_uv(last, n).amplitude() / want)
        .collect();
    let min = ratios.iter().copied().fold(f64::MAX, f64::min);
    assert!(min > 0.5, "the colour stays on every line: {min}");
}

/// ACC scales chroma by nominal over measured burst; the killer turns colour off on a weak or
/// missing burst.
#[test]
fn acc_and_colour_killer() {
    let system = ColorSystem::Pal;
    let input = source(&flat(30.0), system, 1);
    let with_burst = |level| {
        encode_with(
            &input,
            &EncoderSpec {
                system: Some(system),
                errors: Errors {
                    burst_level: level,
                    ..Errors::default()
                },
                ..EncoderSpec::new(SignalForm::Composite)
            },
        )
    };
    let n = 150;
    let want = mean_uv(&decode(&with_burst(1.0), &DecoderSpec::default())[0], n).amplitude();
    let half = with_burst(0.5);
    let acc = mean_uv(&decode(&half, &DecoderSpec::default())[0], n).amplitude();
    assert!((acc / want - 2.0).abs() < 0.03, "ACC: ×{}", acc / want);
    let no_acc = DecoderSpec {
        acc: false,
        ..DecoderSpec::default()
    };
    let fixed = mean_uv(&decode(&half, &no_acc)[0], n).amplitude();
    assert!(
        (fixed / want - 1.0).abs() < 0.02,
        "no ACC: ×{}",
        fixed / want
    );
    for level in [0.1, 0.0] {
        let got = mean_uv(&decode(&with_burst(level), &DecoderSpec::default())[0], n);
        assert!(got.amplitude() < 1e-6, "burst {level}: {got:?}");
        assert!((got.luma - 0.5).abs() < 0.01, "luma stays: {got:?}");
    }
    // With the killer off, a weak burst still gives colour, boosted by ACC up to its ×4 limit.
    let no_killer = DecoderSpec {
        killer_percent: 0.0,
        ..DecoderSpec::default()
    };
    let weak = mean_uv(&decode(&with_burst(0.1), &no_killer)[0], n).amplitude();
    assert!((weak / want - 4.0).abs() < 0.1, "×{}", weak / want);
}

/// #64's acceptance: B/W composite and S-Video decode with zero chroma, and luma is the
/// colour picture's Y' (bars come back as a grey scale at their luma).
#[test]
fn black_and_white_decodes_with_zero_chroma() {
    for (mono, colour) in [
        (ColorSystem::Mono525, ColorSystem::NtscM),
        (ColorSystem::Mono625, ColorSystem::Pal),
    ] {
        let input = source(&bars_of(colour), colour, 2);
        let mut want = vectors(&input[0], 100, bar_count(colour));
        for w in &mut want {
            (w.u, w.v) = (0.0, 0.0);
        }
        for form in [SignalForm::Composite, SignalForm::SVideo] {
            let what = format!("{mono:?} {form:?}");
            let encoded = encode(&input, mono, form);
            for spec in [
                DecoderSpec::default(),
                DecoderSpec {
                    killer_percent: 0.0,
                    ..spec(Separation::Adaptive3D)
                },
            ] {
                let decoded = decode(&encoded, &spec);
                for f in &decoded {
                    for n in 0..f.line_count() {
                        assert!(
                            f.line(1, n).iter().chain(f.line(2, n)).all(|v| *v == 0.0),
                            "{what}: chroma on line {n}"
                        );
                    }
                }
                let got = vectors(&decoded[0], 100, bar_count(colour));
                assert_bars(&got, &want, 0.0, 0.0, 0.01, &what);
            }
        }
    }
}

/// The Y/C separator on B/W: everything is Y, C is silent.
#[test]
fn black_and_white_splits_into_y_only() {
    let input = source(&Pattern::SmpteBars, ColorSystem::NtscM, 1);
    let bw = encode(&input, ColorSystem::Mono525, SignalForm::Composite);
    let mut splitter = YcSplitter::new(*bw[0].format(), Separation::default(), 0.4).unwrap();
    let out = splitter.push(bw[0].clone());
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].format().form, SignalForm::SVideo);
    for n in 0..out[0].line_count() {
        assert_eq!(out[0].line(0, n), bw[0].line(0, n));
        assert!(out[0].line(1, n).iter().all(|v| *v == 0.0));
    }
}

/// The H-PLL follows a time-base step with its time constant (flagging); what it hasn't
/// followed is in the output's timing offsets.
#[test]
fn h_pll_follows_with_its_time_constant() {
    let system = ColorSystem::NtscM;
    let input = source(&flat(0.0), system, 1);
    let clean = encode(&input, system, SignalForm::Composite);
    // Clean: nothing to follow, through the vertical interval too.
    let out = decode(&clean, &DecoderSpec::default());
    let worst = out[0]
        .timing_offsets()
        .iter()
        .fold(0.0f32, |m, o| m.max(o.abs()));
    assert!(worst < 1e-3, "{worst}");
    let mut stepped = clean.clone();
    for o in &mut stepped[0].timing_offsets_mut()[40..] {
        *o = 20.0;
    }
    let with = |lines| DecoderSpec {
        h_pll_lines: lines,
        ..DecoderSpec::default()
    };
    let slow = decode(&stepped, &with(20.0));
    let fast = decode(&stepped, &with(2.0));
    let (s, f) = (slow[0].timing_offsets(), fast[0].timing_offsets());
    assert!(s[39].abs() < 1e-3);
    assert!(s[40] > 15.0 && s[40] <= 20.0, "{}", s[40]);
    assert!(s[50] > 2.0, "still bending ten lines on: {}", s[50]);
    assert!(s[140].abs() < 0.5, "settled: {}", s[140]);
    assert!(f[48].abs() < 1.0, "a fast loop follows at once: {}", f[48]);
}

/// Noise moves the slicer's edges: a fast H-PLL passes that on as jitter, a slow one
/// averages it out.
#[test]
fn slicer_noise_and_the_h_pll() {
    let system = ColorSystem::NtscM;
    let input = source(&flat(0.0), system, 1);
    let noisy = encode_with(
        &input,
        &EncoderSpec {
            system: Some(system),
            errors: Errors {
                snr_db: Some(26.0),
                ..Errors::default()
            },
            ..EncoderSpec::new(SignalForm::Composite)
        },
    );
    let rms = |lines| {
        let out = decode(
            &noisy,
            &DecoderSpec {
                h_pll_lines: lines,
                ..DecoderSpec::default()
            },
        );
        let o = &out[0].timing_offsets()[60..240];
        libm::sqrt(o.iter().map(|v| f64::from(v * v)).sum::<f64>() / o.len() as f64)
    };
    let (fast, slow) = (rms(1.0), rms(50.0));
    assert!(fast > 0.01, "noise gives jitter: {fast}");
    assert!(slow < 0.4 * fast, "slow {slow} vs fast {fast}");
}

#[test]
fn setup_is_taken_off() {
    let system = ColorSystem::NtscM;
    let black = Pattern::Flat {
        y: 0.0,
        pb: 0.0,
        pr: 0.0,
    };
    let encoded = encode(&source(&black, system, 1), system, SignalForm::Composite);
    let auto = mean_uv(&decode(&encoded, &DecoderSpec::default())[0], 100);
    assert!(auto.luma.abs() < 1e-3, "{auto:?}");
    // A decoder that expects no setup (NTSC-J's) shows NTSC-M's black 7.5 IRE up.
    let off = DecoderSpec {
        setup: Some(false),
        ..DecoderSpec::default()
    };
    let raised = mean_uv(&decode(&encoded, &off)[0], 100);
    assert!((raised.luma - 0.075).abs() < 1e-3, "{raised:?}");
}

/// A component field with a chroma tone of `f_mhz` along `axis` (U, V or Q direction, as
/// (u, v) per unit), amplitude 0.2.
fn chroma_tone(system: ColorSystem, f_mhz: f64, axis: (f64, f64)) -> AnalogField {
    let fmt = component(system);
    let raster = Raster::new(fmt).unwrap();
    let mut field = AnalogField::new(fmt, 0).unwrap();
    let fim = field.field_in_frame();
    let span = (fmt.levels.white_v - fmt.levels.black_v) as f32;
    for n in 0..field.line_count() {
        let Some(active) = raster.active(raster.frame_line(fim, n)) else {
            continue;
        };
        for i in raster.gate_samples(&active) {
            let t = raster.time_us(i);
            let g = raster.gate(&active, t);
            let a = 0.2 * libm::sin(std::f64::consts::TAU * f_mhz * t);
            let (pb, pr) = uv_to_pbpr(a * axis.0, a * axis.1);
            field.line_mut(0, n)[i as usize] = (g * 0.5) as f32 * span;
            field.line_mut(1, n)[i as usize] = (g * pb) as f32 * span;
            field.line_mut(2, n)[i as usize] = (g * pr) as f32 * span;
        }
    }
    raster.write_sync(&mut field);
    field
}

/// The decoded chroma tone's amplitude along `axis`.
fn tone_amplitude(field: &AnalogField, f_mhz: f64, axis: (f64, f64)) -> f64 {
    let raster = Raster::new(*field.format()).unwrap();
    let n = 100;
    let (pb, pr) = (field.line(1, n), field.line(2, n));
    let span = (field.format().levels.white_v - field.format().levels.black_v) as f32;
    let along: Vec<f32> = pb
        .iter()
        .zip(pr)
        .map(|(b, r)| {
            let (u, v) = uv_of(f64::from(b / span), f64::from(r / span));
            (u * axis.0 + v * axis.1) as f32
        })
        .collect();
    let line = Line::new(along, raster.fs_mhz(), 0.0);
    let (a, w) = (raster.active_start_us(), raster.active_width_us());
    fit_tone(&line, a + 0.25 * w, a + 0.75 * w, f_mhz).amplitude / 0.2
}

/// The decoded chroma bandwidths are the decoder's low-passes (on U/V, or I/Q): composite
/// chroma bandwidth is measured here, after a decoder.
#[test]
fn chroma_bandwidths() {
    let system = ColorSystem::NtscM;
    let wide = EncoderSpec {
        system: Some(system),
        chroma_bandwidth_mhz: 3.0,
        ..EncoderSpec::new(SignalForm::Composite)
    };
    let gauss = |bw: f64, f: f64| Lowpass::new(Shape::Gaussian, bw).response(f);
    let q_axis = iq_to_uv(0.0, 1.0);
    for (axis, decoder, bw) in [
        ((1.0, 0.0), DecoderSpec::default(), 1.3),
        ((0.0, 1.0), DecoderSpec::default(), 1.3),
        (
            q_axis,
            DecoderSpec {
                axes: Axes::Iq,
                ..DecoderSpec::default()
            },
            0.5,
        ),
    ] {
        for f in [0.3, 0.5 * bw, bw] {
            let input = [chroma_tone(system, f, axis)];
            let got = tone_amplitude(&decode(&encode_with(&input, &wide), &decoder)[0], f, axis);
            let want = gauss(3.0, f) * gauss(bw, f);
            let db = 20.0 * libm::log10(got / want);
            assert!(
                db.abs() < 0.3,
                "{axis:?} at {f} MHz: {got} vs {want} ({db:.2} dB)"
            );
        }
    }
}

/// A comb's delay line is fixed: lines that arrive at different times don't line up, and the
/// comb leaves chroma in luma. Equal offsets line up.
#[test]
fn time_base_errors_upset_the_comb() {
    let system = ColorSystem::NtscM;
    let input = source(&Pattern::SmpteBars, system, 1);
    let composite = encode(&input, system, SignalForm::Composite);
    let svideo = encode(&input, system, SignalForm::SVideo);
    let w = width(&input[0]);
    let residual = |offset: &dyn Fn(usize) -> f32| {
        let (mut c, mut s) = (composite.clone(), svideo.clone());
        for f in [&mut c[0], &mut s[0]] {
            for (n, o) in f.timing_offsets_mut().iter_mut().enumerate() {
                *o = offset(n);
            }
        }
        let (dc, ds) = (
            decode(&c, &DecoderSpec::default()),
            decode(&s, &DecoderSpec::default()),
        );
        rms_diff(&dc[0], &ds[0], 0, 100, 1.5, w - 1.5)
    };
    let steady = residual(&|_| 2.0);
    let alternating = residual(&|n| if n % 2 == 0 { 0.0 } else { 2.0 });
    assert!(alternating > 5.0 * steady, "{alternating} vs {steady}");
}

/// On a moving picture the adaptive comb gives way to the line comb instead of smearing frames
/// together.
#[test]
fn motion_falls_back_to_the_line_comb() {
    let system = ColorSystem::NtscM;
    let moving = Pattern::MovingEdges { speed_us: 1.0 };
    let input = source(&moving, system, 5);
    let composite = encode(&input, system, SignalForm::Composite);
    let w = width(&input[2]);
    let lines = picture_lines(&input[2], 4);
    let y = |sep| {
        psnr_db(
            &input[2],
            &decode(&composite, &spec(sep))[2],
            0,
            &lines,
            1.5,
            w - 1.5,
        )
    };
    let (adaptive, line) = (y(Separation::Adaptive3D), y(Separation::Comb3Line));
    let blind = {
        let blind = DecoderSpec {
            motion_threshold_percent: 1e6,
            ..spec(Separation::Adaptive3D)
        };
        psnr_db(
            &input[2],
            &decode(&composite, &blind)[2],
            0,
            &lines,
            1.5,
            w - 1.5,
        )
    };
    assert!(
        adaptive > line - 1.0,
        "adaptive {adaptive:.1} vs line comb {line:.1} dB"
    );
    assert!(
        blind < adaptive - 3.0,
        "a frame comb on motion: {blind:.1} vs {adaptive:.1} dB"
    );
}

#[test]
fn y_c_splitter() {
    let system = ColorSystem::NtscM;
    let input = source(&Pattern::SmpteBars, system, 5);
    let composite = encode(&input, system, SignalForm::Composite);
    let ideal = encode(&input, system, SignalForm::SVideo);
    let mut splitter =
        YcSplitter::new(*composite[0].format(), Separation::Adaptive3D, 0.4).unwrap();
    assert_eq!(splitter.latency(), 2);
    assert_eq!(splitter.format().form, SignalForm::SVideo);
    let mut out: Vec<AnalogField> = composite
        .iter()
        .flat_map(|f| splitter.push(f.clone()))
        .collect();
    out.extend(splitter.finish());
    assert_eq!(out.len(), 5);
    for (f, (o, x)) in out.iter().zip(&composite).enumerate() {
        assert_eq!(o.field_index(), x.field_index());
        for (i, ((y, c), x)) in o
            .channel(0)
            .iter()
            .zip(o.channel(1))
            .zip(x.channel(0))
            .enumerate()
        {
            assert!((y + c - x).abs() < 1e-6, "field {f} sample {i}");
        }
    }
    // C matches the encoder's own S-Video C on the bars (and burst).
    let w = width(&input[2]);
    for k in 1..7 {
        let centre = (k as f64 + 0.5) * w / 7.0;
        let a = demodulate(&out[2], 1, 100, centre - 1.0, centre + 1.0);
        let b = demodulate(&ideal[2], 1, 100, centre - 1.0, centre + 1.0);
        assert!(
            angle_diff(a.angle_deg(), b.angle_deg()).abs() < 1.0,
            "bar {k}"
        );
        assert!(
            (a.amplitude() / b.amplitude() - 1.0).abs() < 0.01,
            "bar {k}"
        );
    }
    let sch = |f: &AnalogField| sch_phase(f, 100).unwrap();
    assert!(angle_diff(sch(&out[2]), sch(&ideal[2])).abs() < 1.0);
    assert!(YcSplitter::new(*ideal[0].format(), Separation::Notch, 0.4).is_err());
}

/// The splitter with Transform PAL 3D: Y + C is the input, and the 7 fields of delay drain.
#[test]
fn y_c_splitter_with_transform_pal() {
    let system = ColorSystem::Pal;
    let input = source(&bars_of(system), system, 9);
    let composite = encode(&input, system, SignalForm::Composite);
    let mut splitter =
        YcSplitter::new(*composite[0].format(), Separation::TransformPal3D, 0.4).unwrap();
    assert_eq!(splitter.latency(), 7);
    let mut out: Vec<AnalogField> = Vec::new();
    for (k, f) in composite.iter().enumerate() {
        out.extend(splitter.push(f.clone()));
        assert_eq!(out.len(), (k + 1).saturating_sub(7));
    }
    out.extend(splitter.finish());
    assert_eq!(out.len(), 9);
    for (o, x) in out.iter().zip(&composite) {
        assert_eq!(o.field_index(), x.field_index());
        for ((y, c), x) in o.channel(0).iter().zip(o.channel(1)).zip(x.channel(0)) {
            assert!((y + c - x).abs() < 1e-6);
        }
    }
    assert!(YcSplitter::new(*composite[0].format(), Separation::TransformPal2D, -0.1).is_err());
}

#[test]
fn impossible_decodes_are_refused() {
    let new = |fmt: AnalogFormat, spec: DecoderSpec| Decoder::new(fmt, &spec).map(|_| ());
    let d = DecoderSpec::default();
    assert!(new(component(ColorSystem::NtscM), d).is_err());
    // SECAM decodes (`tests/secam_decode.rs` has its refusals).
    assert!(new(AnalogFormat::composite(ColorSystem::Secam, 4), d).is_ok());
    let slow = AnalogFormat::composite(ColorSystem::Pal, 1);
    let err = Decoder::new(slow, &d).err().unwrap().to_string();
    assert!(err.contains("raise the sample rate"), "{err}");
    let iq = DecoderSpec {
        axes: Axes::Iq,
        ..d
    };
    assert!(new(AnalogFormat::composite(ColorSystem::Pal, 4), iq).is_err());
    assert!(new(AnalogFormat::composite(ColorSystem::NtscM, 4), iq).is_ok());
    let bad = DecoderSpec {
        chroma_bandwidth_mhz: 0.0,
        ..d
    };
    assert!(new(AnalogFormat::composite(ColorSystem::NtscM, 4), bad).is_err());
}

/// Locks the decoder's output: the same on every machine and in every build. If a deliberate
/// change moves it, update `CHECKSUM` (the test prints the new value).
#[test]
fn deterministic_checksum() {
    let mut all = Vec::new();
    // NTSC composite through the adaptive comb, with noise and a time-base wobble.
    let system = ColorSystem::NtscM;
    let input = source(&Pattern::SmpteBars, system, 5);
    let mut composite = encode_with(
        &input,
        &EncoderSpec {
            system: Some(system),
            errors: Errors {
                snr_db: Some(40.0),
                ..Errors::default()
            },
            ..EncoderSpec::new(SignalForm::Composite)
        },
    );
    for f in &mut composite {
        for (n, o) in f.timing_offsets_mut().iter_mut().enumerate() {
            *o = 0.3 * libm::sin(n as f64 / 9.0) as f32;
        }
    }
    let out = decode(&composite, &spec(Separation::Adaptive3D));
    for ch in 0..3 {
        all.extend_from_slice(out[2].channel(ch));
    }
    all.extend_from_slice(out[2].timing_offsets());
    // PAL S-Video with a phase error and a low burst through a simple decoder.
    let system = ColorSystem::Pal;
    let input = source(&Pattern::EbuBars, system, 1);
    let yc = encode_with(
        &input,
        &EncoderSpec {
            system: Some(system),
            errors: Errors {
                hue_deg: 5.0,
                burst_level: 0.8,
                ..Errors::default()
            },
            ..EncoderSpec::new(SignalForm::SVideo)
        },
    );
    let out = decode(
        &yc,
        &DecoderSpec {
            pal: PalMode::Simple,
            chroma_bandwidth_mhz: 0.8,
            ..DecoderSpec::default()
        },
    );
    for ch in 0..3 {
        all.extend_from_slice(out[0].channel(ch));
    }
    let sum = mrvs_dsp::math::checksum(&all);
    println!("decoder checksum: {sum:#018x}");
    assert_eq!(sum, CHECKSUM, "decoder output changed: {sum:#018x}");
}

const CHECKSUM: u64 = 0xe371_514b_325d_a75c;

/// Locks Transform PAL's output, as [`deterministic_checksum`] does the rest of the decoder.
#[test]
fn transform_checksum() {
    let mut all = Vec::new();
    // PAL composite bars with noise and a time-base wobble, through 3D and 2D.
    let system = ColorSystem::Pal;
    let input = source(&Pattern::EbuBars, system, 9);
    let mut composite = encode_with(
        &input,
        &EncoderSpec {
            system: Some(system),
            errors: Errors {
                snr_db: Some(40.0),
                ..Errors::default()
            },
            ..EncoderSpec::new(SignalForm::Composite)
        },
    );
    for f in &mut composite {
        for (n, o) in f.timing_offsets_mut().iter_mut().enumerate() {
            *o = 0.3 * libm::sin(n as f64 / 9.0) as f32;
        }
    }
    let out = decode(&composite, &spec(Separation::TransformPal3D));
    for ch in 0..3 {
        all.extend_from_slice(out[4].channel(ch));
    }
    let out = decode(&composite[..1], &spec(Separation::TransformPal2D));
    for ch in 0..3 {
        all.extend_from_slice(out[0].channel(ch));
    }
    let sum = mrvs_dsp::math::checksum(&all);
    println!("Transform PAL checksum: {sum:#018x}");
    assert_eq!(
        sum, TRANSFORM_CHECKSUM,
        "Transform PAL output changed: {sum:#018x}"
    );
}

const TRANSFORM_CHECKSUM: u64 = 0xf755_adc0_2308_810c;

/// #144: lines whose timing is off (a VCR's wow, with no TBC) keep their chroma to the edges of
/// their picture: Transform PAL's window follows the lines, as a comb (which works on the
/// line-locked samples) does.
#[test]
fn transform_pal_keeps_the_edges_of_late_and_early_lines() {
    let system = ColorSystem::Pal;
    let flat = Pattern::Flat {
        y: 0.4,
        pb: -0.15,
        pr: 0.3,
    };
    let input = source(&flat, system, 8);
    let fs = Raster::new(*input[0].format()).unwrap().fs_mhz();
    let w = width(&input[0]);
    let lines = picture_lines(&input[0], 20);
    let chroma = |d: &AnalogField, from: f64, to: f64| {
        let zero = AnalogField::new(*d.format(), 0).unwrap();
        let sum: f64 = lines
            .iter()
            .map(|&n| {
                libm::hypot(
                    rms_diff(d, &zero, 1, n, from, to),
                    rms_diff(d, &zero, 2, n, from, to),
                )
            })
            .sum();
        sum / lines.len() as f64
    };
    for late_us in [3.0, -3.0] {
        // The encoder puts the subcarrier where the lines really are, as a VCR's colour-under
        // playback does.
        let mut shifted = input.clone();
        for f in &mut shifted {
            f.timing_offsets_mut().fill((late_us * fs) as f32);
        }
        let composite = encode(&shifted, system, SignalForm::Composite);
        let comb = decode(&composite, &spec(Separation::Comb3Line));
        let f = 4;
        for sep in [Separation::TransformPal2D, Separation::TransformPal3D] {
            let decoded = decode(&composite, &spec(sep));
            for (from, to) in [(0.5, 2.0), (w - 2.0, w - 0.5)] {
                let (c, t) = (chroma(&comb[f], from, to), chroma(&decoded[f], from, to));
                assert!(
                    t > 0.9 * c && c > 0.25,
                    "{sep:?}, lines {late_us} µs late, {from:.1}–{to:.1} µs: chroma {t:.3} V, \
                     the comb's {c:.3} V"
                );
            }
        }
    }
}

/// #145: a burst whose phase steps at each field's start (a VCR's head switch, its chroma on a
/// crystal while the heads' timing differs) is a phase error the PLL takes out over some lines,
/// not noise: the noise killer leaves the colour on. (It used to count the error as noise and
/// kill the colour for ~55 lines.)
#[test]
fn a_phase_step_at_the_head_switch_keeps_the_colour() {
    let system = ColorSystem::Pal;
    let fields = 8;
    let input = source(&flat(30.0), system, fields);
    // Noisy enough that the burst's SNR is a few dB above the noise killer's 10 dB (without
    // the step the colour stays on; at 20 dB the killer rightly takes it).
    let clean = encode_with(
        &input,
        &EncoderSpec {
            system: Some(system),
            errors: Errors {
                snr_db: Some(23.0),
                ..Errors::default()
            },
            ..EncoderSpec::new(SignalForm::SVideo)
        },
    );
    let want = mean_uv(&decode(&clean, &DecoderSpec::default())[0], 150).amplitude();
    // Every other field's C a quarter cycle late.
    let interp = mrvs_dsp::resample::Interpolator::new();
    let mut stepped = clean.clone();
    for field in stepped.iter_mut().skip(1).step_by(2) {
        let fs = Raster::new(*field.format()).unwrap().fs_mhz();
        let delay = 0.25 * fs / 4.433_618_75;
        let c = field.channel(1).to_vec();
        interp.fractional_delay(&c, delay, field.channel_mut(1));
    }
    let decoded = decode(&stepped, &DecoderSpec::default());
    for f in &decoded[2..] {
        let lines = picture_lines(f, 1);
        let min = lines
            .iter()
            .map(|&n| mean_uv(f, n).amplitude() / want)
            .fold(f64::MAX, f64::min);
        assert!(
            min > 0.5,
            "field {}: the colour stays on every line ({min:.2})",
            f.field_index()
        );
    }
}

/// #149: a colour-under deck leaves line-to-line jitter on the chroma as hue error, a wobble of
/// the burst's phase from line to line. That isn't noise: on a clean signal the noise killer
/// leaves the colour on (it used to read 23° r.m.s. as a burst SNR of about 8 dB and kill it),
/// while the same wobble on a snowy signal is still killed.
#[test]
fn hue_jitter_keeps_the_colour() {
    // Gaussian phases, seeded (Box–Muller over a small LCG): the same every run.
    let mut state: u64 = 0x149;
    let mut uniform = move || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((state >> 11) as f64 + 0.5) / (1u64 << 53) as f64
    };
    let mut gaussian = move || {
        let (a, b) = (uniform(), uniform());
        libm::sqrt(-2.0 * libm::log(a)) * libm::cos(std::f64::consts::TAU * b)
    };
    let interp = mrvs_dsp::resample::Interpolator::new();
    let fields = 6;
    for system in [ColorSystem::Pal, ColorSystem::NtscM] {
        let input = source(&flat(30.0), system, fields);
        let fsc = system.fsc().unwrap().to_f64() / 1e6;
        let encode = |snr_db: Option<f64>| {
            encode_with(
                &input,
                &EncoderSpec {
                    system: Some(system),
                    errors: Errors {
                        snr_db,
                        ..Errors::default()
                    },
                    ..EncoderSpec::new(SignalForm::SVideo)
                },
            )
        };
        let clean = encode(None);
        let want = mean_uv(&decode(&clean, &DecoderSpec::default())[0], 150).amplitude();
        // Each line's C (its burst with it) turned by its own phase.
        let mut jitter = |fields: &[AnalogField], sigma_deg: f64| -> Vec<AnalogField> {
            let mut out = fields.to_vec();
            for field in &mut out {
                let fs = Raster::new(*field.format()).unwrap().fs_mhz();
                for n in 0..field.line_count() {
                    let delay = sigma_deg * gaussian() / 360.0 * fs / fsc;
                    let c = field.line(1, n).to_vec();
                    interp.fractional_delay(&c, delay, field.line_mut(1, n));
                }
            }
            out
        };
        // 23° and 68° r.m.s.: PAL VHS at 100 and 300 ns of jitter. Every line decodes as it
        // does with the killers off: the colour isn't killed. (At 68° the in-phase level
        // averages about half the nominal, so after the start the level killer takes a field
        // or so to let the colour on; it then stays.)
        let off = DecoderSpec {
            killer_percent: 0.0,
            killer_noise_db: 0.0,
            ..DecoderSpec::default()
        };
        for (sigma, from) in [(23.0, 1), (68.0, 3)] {
            let jittered = jitter(&clean, sigma);
            let on = decode(&jittered, &DecoderSpec::default());
            let off = decode(&jittered, &off);
            for (f, g) in on[from..].iter().zip(&off[from..]) {
                for n in picture_lines(f, 1) {
                    let (a, b) = (mean_uv(f, n).amplitude(), mean_uv(g, n).amplitude());
                    assert!(
                        (a - b).abs() < 1e-6 * want,
                        "{system:?} {sigma}°: line {n} of field {}: {:.2} against {:.2} with \
                         the killers off",
                        f.field_index(),
                        a / want,
                        b / want
                    );
                }
            }
        }
        // Snowy (a burst SNR under the 10 dB threshold) and wobbling: still killed.
        let decoded = decode(&jitter(&encode(Some(14.0)), 23.0), &DecoderSpec::default());
        for f in &decoded[2..] {
            for n in picture_lines(f, 1) {
                let a = mean_uv(f, n).amplitude();
                assert!(
                    a < 0.05 * want,
                    "{system:?}, snowy: colour on line {n} of field {} ({:.2})",
                    f.field_index(),
                    a / want
                );
            }
        }
    }
}

/// A line TBC leaves the slow time-base wander, so a still picture's frames arrive a little
/// apart. The motion detector compares the frames as the frame store holds them, so it sees
/// the moved edges as motion and the line comb takes over there: the adaptive decoder stays
/// as clean as the line comb, instead of the frame comb averaging edges a frame apart into
/// double luma edges and cross-colour.
#[test]
fn the_frame_comb_steps_aside_for_time_base_wander() {
    let system = ColorSystem::NtscM;
    // Bars the same all the way down, so the line comb is clean.
    let still = encode(
        &source(&Pattern::EbuBars, system, 7),
        system,
        SignalForm::Composite,
    );
    let w = width(&still[0]);
    let worst = |fields: &[AnalogField]| {
        let line = decode(fields, &spec(Separation::Comb3Line));
        let adaptive = decode(fields, &spec(Separation::Adaptive3D));
        let lines = picture_lines(&line[3], 10);
        (0..3)
            .map(|ch| {
                lines
                    .iter()
                    .map(|&n| rms_diff(&adaptive[3], &line[3], ch, n, 1.5, w - 1.5))
                    .fold(0.0, f64::max)
            })
            .fold(0.0, f64::max)
    };
    // A slow wander (a 400-line period, two samples either way): the decoder's H PLL follows
    // it with a lag that is about the same on neighbouring lines but not a frame apart.
    let mut wander = still.clone();
    for f in &mut wander {
        let abs: Vec<u64> = (0..f.line_count()).map(|n| f.absolute_line(n)).collect();
        for (o, a) in f.timing_offsets_mut().iter_mut().zip(abs) {
            *o = (2.0 * (std::f64::consts::TAU * a as f64 / 400.0).sin()) as f32;
        }
    }
    let (steady, wandering) = (worst(&still), worst(&wander));
    println!("adaptive vs line comb: steady {steady:.4}, wandering {wandering:.4}");
    assert!(wandering < 0.01, "adaptive vs line comb: {wandering}");
}

// --- Mismatched decoding (#222) --------------------------------------------------------------

/// `spec` set to `system`.
fn set_to(system: ColorSystem, spec: DecoderSpec) -> DecoderSpec {
    DecoderSpec {
        system: Some(system),
        ..spec
    }
}

/// No killer at all.
fn no_killer(spec: DecoderSpec) -> DecoderSpec {
    DecoderSpec {
        killer_percent: 0.0,
        killer_noise_db: 0.0,
        ..spec
    }
}

/// The r.m.s. of channel `ch` about its mean over the middle of line `n`'s active part.
fn ripple(field: &AnalogField, ch: usize, n: u32) -> f64 {
    let w = width(field);
    let line = Line::from_field(field, ch, n);
    let r = line.range(0.3 * w, 0.7 * w);
    let mean = line.mean(0.3 * w, 0.7 * w);
    let len = r.len() as f64;
    let sum: f64 = r
        .map(|i| {
            let d = f64::from(line.samples[i]) - mean;
            d * d
        })
        .sum();
    libm::sqrt(sum / len)
}

/// A decoder set to the signal's own system is the auto decoder, sample for sample.
#[test]
fn a_decoder_set_to_its_own_system_changes_nothing() {
    for system in [ColorSystem::NtscM, ColorSystem::Pal, ColorSystem::Secam] {
        let input = encode(
            &source(&bars_of(system), system, 4),
            system,
            SignalForm::Composite,
        );
        let auto = decode(&input, &DecoderSpec::default());
        let own = decode(&input, &set_to(system, DecoderSpec::default()));
        assert!(auto == own, "{system:?}");
    }
}

/// NTSC-M and PAL-M sit 3.9 kHz apart, beyond the burst PLL's pull range: neither set locks to
/// the other. The killer takes the colour away; without it, the hue rolls from line to line.
#[test]
fn ntsc_m_and_pal_m_cannot_lock_on_each_other() {
    for (signal, set) in [
        (ColorSystem::NtscM, ColorSystem::PalM),
        (ColorSystem::PalM, ColorSystem::NtscM),
    ] {
        let input = encode(
            &source(&flat(60.0), signal, 6),
            signal,
            SignalForm::Composite,
        );
        let killed = decode(&input, &set_to(set, DecoderSpec::default()));
        let last = killed.last().unwrap();
        for n in picture_lines(last, 10) {
            let c = mean_uv(last, n).amplitude();
            assert!(c < 1e-3, "{signal:?} on {set:?}: line {n} chroma {c}");
        }
        let rolling = decode(&input, &set_to(set, no_killer(spec(Separation::Notch))));
        let last = rolling.last().unwrap();
        let lines = picture_lines(last, 10);
        let hues: Vec<f64> = lines
            .iter()
            .map(|&n| mean_uv(last, n).angle_deg())
            .collect();
        let steps: Vec<f64> = hues
            .windows(2)
            .map(|h| angle_diff(h[1], h[0]).abs())
            .collect();
        let mean_step = steps.iter().sum::<f64>() / steps.len() as f64;
        assert!(
            mean_step > 30.0,
            "{signal:?} on {set:?}: the hue steps {mean_step}° a line on average"
        );
        let own = decode(&input, &spec(Separation::Notch));
        let first = |f: &AnalogField| mean_uv(f, lines[0]).angle_deg();
        let fields: Vec<f64> = rolling.iter().map(first).collect();
        assert!(
            fields
                .windows(2)
                .any(|h| angle_diff(h[1], h[0]).abs() > 30.0),
            "{signal:?} on {set:?}: the hue doesn't move from field to field: {fields:?}"
        );
        assert!(own.iter().all(|f| angle_diff(first(f), 60.0).abs() < 2.0));
    }
}

/// NTSC on a 4.43 MHz set: no burst where it looks, so no colour, and the 3.58 MHz chroma it
/// doesn't take out stays in the luma (cross-luma).
#[test]
fn ntsc_on_a_4_43_set_is_black_and_white_with_cross_luma() {
    let input = encode(
        &source(&flat(60.0), ColorSystem::NtscM, 4),
        ColorSystem::NtscM,
        SignalForm::Composite,
    );
    let own = decode(&input, &DecoderSpec::default());
    for set in [ColorSystem::Pal60, ColorSystem::Ntsc443] {
        let got = decode(&input, &set_to(set, DecoderSpec::default()));
        let (last, reference) = (got.last().unwrap(), own.last().unwrap());
        for n in picture_lines(last, 10) {
            let c = mean_uv(last, n).amplitude();
            assert!(c < 1e-3, "{set:?}: line {n} chroma {c}");
            let (cross, clean) = (ripple(last, 0, n), ripple(reference, 0, n));
            assert!(
                cross > 0.05 && cross > 20.0 * clean,
                "{set:?}: line {n} luma ripple {cross} (NTSC set: {clean})"
            );
        }
    }
}

/// PAL-60 on an NTSC-4.43 set: the subcarrier is the same, so the burst locks, but the set
/// doesn't switch V back: every other line shows V mirrored (the hue's sign flipped).
#[test]
fn pal_60_on_an_ntsc_4_43_set_mirrors_v_on_alternate_lines() {
    let system = ColorSystem::Pal60;
    let input = encode(
        &source(&bars_of(system), system, 4),
        system,
        SignalForm::Composite,
    );
    let own = decode(&input, &spec(Separation::Notch));
    let got = decode(
        &input,
        &set_to(ColorSystem::Ntsc443, spec(Separation::Notch)),
    );
    let bars = bar_count(system);
    let (last, reference) = (got.last().unwrap(), own.last().unwrap());
    let mut mirrored_lines = 0;
    for n in picture_lines(last, 20).into_iter().step_by(7) {
        let want = vectors(reference, n, bars);
        let have = vectors(last, n, bars);
        let mirrored = v_switch(system, last.absolute_line(n)) < 0.0;
        mirrored_lines += usize::from(mirrored);
        for (k, (a, b)) in have.iter().zip(&want).enumerate() {
            if b.amplitude() < 0.05 {
                continue;
            }
            let expected = if mirrored {
                -b.angle_deg()
            } else {
                b.angle_deg()
            };
            let d = angle_diff(a.angle_deg(), expected);
            assert!(
                d.abs() < 5.0,
                "line {n} bar {k}: {d}° (mirrored: {mirrored})"
            );
        }
    }
    assert!(mirrored_lines > 0, "both kinds of line are checked");
}

/// NTSC-4.43 on a PAL-60 set: the burst locks but doesn't swing, and the set switches V that
/// was never switched, so the delay line averages V away and leaves U.
#[test]
fn ntsc_4_43_on_a_pal_60_set_loses_v() {
    let system = ColorSystem::Ntsc443;
    let input = encode(
        &source(&flat(60.0), system, 4),
        system,
        SignalForm::Composite,
    );
    let own = decode(&input, &DecoderSpec::default());
    let got = decode(&input, &set_to(ColorSystem::Pal60, DecoderSpec::default()));
    let (last, reference) = (got.last().unwrap(), own.last().unwrap());
    for n in picture_lines(last, 10) {
        let (a, b) = (mean_uv(last, n), mean_uv(reference, n));
        assert!(
            a.v.abs() < 0.05 * b.v.abs(),
            "line {n}: V {} of {}",
            a.v,
            b.v
        );
        assert!(
            (a.u / b.u - 1.0).abs() < 0.15,
            "line {n}: U {} of {}",
            a.u,
            b.u
        );
    }
}

/// PAL on a SECAM set and SECAM on a PAL set decode (to the wrong colour, or none).
#[test]
fn pal_and_secam_misread_each_other() {
    let pal = encode(
        &source(&flat(60.0), ColorSystem::Pal, 4),
        ColorSystem::Pal,
        SignalForm::Composite,
    );
    let secam = encode(
        &source(&flat(60.0), ColorSystem::Secam, 4),
        ColorSystem::Secam,
        SignalForm::Composite,
    );
    let on_pal = decode(&secam, &set_to(ColorSystem::Pal, DecoderSpec::default()));
    let last = on_pal.last().unwrap();
    for n in picture_lines(last, 10) {
        let c = mean_uv(last, n).amplitude();
        assert!(c < 1e-3, "SECAM on PAL: line {n} chroma {c}");
    }
    let right = mean_uv(decode(&pal, &DecoderSpec::default()).last().unwrap(), 100);
    let on_secam = decode(&pal, &set_to(ColorSystem::Secam, DecoderSpec::default()));
    let got = mean_uv(on_secam.last().unwrap(), 100);
    let off = angle_diff(got.angle_deg(), right.angle_deg()).abs();
    let ratio = got.amplitude() / right.amplitude();
    assert!(
        off > 20.0 || !(0.5..2.0).contains(&ratio),
        "PAL on SECAM comes out right: {got:?} vs {right:?}"
    );
}

/// A decoder set to a system on another line count is refused: that's a sync problem, not a
/// colour one.
#[test]
fn a_system_on_another_line_count_is_refused() {
    for (signal, set) in [
        (ColorSystem::NtscM, ColorSystem::Pal),
        (ColorSystem::Pal, ColorSystem::NtscM),
    ] {
        let err = Decoder::new(
            AnalogFormat::composite(signal, 4),
            &set_to(set, DecoderSpec::default()),
        )
        .err()
        .unwrap()
        .to_string();
        assert!(err.contains("525") && err.contains("625"), "{err}");
    }
}
