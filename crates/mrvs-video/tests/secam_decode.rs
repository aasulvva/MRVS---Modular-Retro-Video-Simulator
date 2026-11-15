//! The SECAM decoder (#15): bars round trips, a phase error that shifts no hue, noise
//! sparkles, the vertical smear of the 1H delay line, line identification, the killer,
//! "fire", the Y/C splitter, refusals and a checksum.

use mrvs_core::graph::NodeId;
use mrvs_core::module::Seeder;
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm};
use mrvs_core::standards::{ColorSystem, LineStandard};
use mrvs_measure::Line;
use mrvs_measure::measure::Vector;
use mrvs_video::colour::pbpr_to_uv;
use mrvs_video::composite::secam::is_dr_line;
use mrvs_video::composite::{Axes, Encoder, EncoderSpec, Errors, Secam};
use mrvs_video::decode::{
    DEFAULT_TRANSFORM_THRESHOLD, Decoder, DecoderSpec, PalMode, Resolved, SecamDecode, SecamIdent,
    Separation, YcSplitter,
};
use mrvs_video::generate::{analog_geometry, render_field};
use mrvs_video::pattern::{Channel, Pattern};
use mrvs_video::raster::Raster;

fn seeder() -> Seeder {
    Seeder::new(7, NodeId(1))
}

fn ypbpr() -> AnalogFormat {
    AnalogFormat::component(LineStandard::Sd625, SignalForm::YPbPr, 4)
}

fn source(pattern: &Pattern, fields: std::ops::Range<u64>) -> Vec<AnalogField> {
    fields
        .map(|i| render_field(pattern, &ypbpr(), i).unwrap())
        .collect()
}

fn encode_with(fields: &[AnalogField], spec: &EncoderSpec) -> Vec<AnalogField> {
    let encoder = Encoder::new(*fields[0].format(), spec).unwrap();
    fields
        .iter()
        .map(|f| encoder.process(f, &seeder()).unwrap())
        .collect()
}

fn secam(form: SignalForm, secam: Secam) -> EncoderSpec {
    EncoderSpec {
        system: Some(ColorSystem::Secam),
        secam,
        ..EncoderSpec::new(form)
    }
}

fn decode(fields: &[AnalogField], spec: &DecoderSpec) -> Vec<AnalogField> {
    let mut d = Decoder::new(*fields[0].format(), spec).unwrap();
    let mut out: Vec<AnalogField> = fields.iter().flat_map(|f| d.push(f.clone())).collect();
    out.extend(d.finish());
    assert_eq!(out.len(), fields.len());
    out
}

fn ident(ident: SecamIdent) -> DecoderSpec {
    DecoderSpec {
        secam: SecamDecode {
            ident,
            ..SecamDecode::default()
        },
        ..DecoderSpec::default()
    }
}

/// The vectors of the first seven of `bars` bars on line `n` of a YPbPr field, each measured
/// over `(a, b)` of its width.
fn vectors_in(field: &AnalogField, n: u32, bars: usize, (a, b): (f64, f64)) -> Vec<Vector> {
    let raster = Raster::new(*field.format()).unwrap();
    let w = analog_geometry(&raster).width_us / bars as f64;
    let [y, pb, pr] = [0, 1, 2].map(|ch| Line::from_field_with(&raster, field, ch, n));
    (0..bars.min(7))
        .map(|k| {
            let (from, to) = ((k as f64 + a) * w, (k as f64 + b) * w);
            let (u, v) = pbpr_to_uv(pb.mean(from, to), pr.mean(from, to));
            Vector {
                luma: y.mean(from, to),
                u,
                v,
            }
        })
        .collect()
}

/// Where SECAM bars are measured: from 60% to 90% across each bar. The pre-emphasised step
/// between saturated bars overshoots the deviation limits and is clipped (as in any SECAM
/// encoder), and the de-emphasis turns what was clipped off into a tail (1.9 µs time
/// constant) that [`clipped_steps_smear`] measures.
const SETTLED: (f64, f64) = (0.6, 0.9);

fn vectors(field: &AnalogField, n: u32) -> Vec<Vector> {
    vectors_in(field, n, 8, SETTLED)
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

/// The decoded bars of `fields` against the YPbPr bars `input` on two lines of every field.
fn assert_round_trip(decoded: &[AnalogField], input: &[AnalogField], what: &str) {
    for (k, field) in decoded.iter().enumerate() {
        for n in [100, 101] {
            let want = vectors(&input[k], n);
            assert_bars(
                &vectors(field, n),
                &want,
                2.0,
                0.03,
                0.01,
                &format!("{what} field {k} line {n}"),
            );
        }
    }
}

/// The largest |Pb| or |Pr| over the picture of `field`.
fn peak_chroma(field: &AnalogField) -> f32 {
    [1, 2]
        .iter()
        .flat_map(|&ch| field.channel(ch).iter())
        .fold(0.0f32, |m, v| m.max(v.abs()))
}

/// EBU bars through SECAM composite and S-Video and back match the YPbPr bars (2°, 3%, 1%
/// luma), with horizontal and vertical identification, over four fields (the next frame's
/// lines carry the other colour difference).
#[test]
fn bars_round_trip() {
    let input = source(&Pattern::EbuBars, 0..4);
    for form in [SignalForm::Composite, SignalForm::SVideo] {
        let encoded = encode_with(&input, &secam(form, Secam::default()));
        for id in [SecamIdent::Horizontal, SecamIdent::Vertical] {
            let decoded = decode(&encoded, &ident(id));
            assert_round_trip(&decoded, &input, &format!("{form:?} {id:?}"));
        }
    }
}

/// A big step between saturated bars (yellow to cyan) is clipped at the deviation limit, so
/// the new colour arrives slowly: early in the cyan bar its Pr is well short, and by its end
/// it has settled.
#[test]
fn clipped_steps_smear() {
    let input = source(&Pattern::EbuBars, 0..1);
    let encoded = encode_with(&input, &secam(SignalForm::SVideo, Secam::default()));
    let decoded = decode(&encoded, &DecoderSpec::default());
    let ratio = |window| {
        let got = vectors_in(&decoded[0], 100, 8, window)[2];
        let want = vectors_in(&input[0], 100, 8, window)[2];
        got.amplitude() / want.amplitude()
    };
    let (early, late) = (ratio((0.15, 0.3)), ratio(SETTLED));
    assert!(early < 0.85, "early {early}");
    assert!((late - 1.0).abs() < 0.03, "late {late}");
}

/// #15's acceptance: a chroma phase (hue) error on the SECAM link moves no hue, because the
/// colour is in the subcarrier's frequency. The same error on NTSC turns the hue, and on PAL
/// with a simple decoder gives Hanover bars.
#[test]
fn a_phase_error_shifts_no_hue() {
    let hue = Errors {
        hue_deg: 30.0,
        ..Errors::default()
    };
    // SECAM: within 1° and 1% of the error-free decode.
    let input = source(&Pattern::EbuBars, 0..1);
    let clean = encode_with(&input, &secam(SignalForm::Composite, Secam::default()));
    let link = |fields: &[AnalogField]| {
        encode_with(
            fields,
            &EncoderSpec {
                errors: hue,
                ..EncoderSpec::new(SignalForm::Composite)
            },
        )
    };
    let shifted = link(&clean);
    assert_ne!(shifted[0], clean[0]);
    let (a, b) = (
        decode(&clean, &DecoderSpec::default()),
        decode(&shifted, &DecoderSpec::default()),
    );
    for n in [100, 101] {
        assert_bars(
            &vectors(&b[0], n),
            &vectors(&a[0], n),
            1.0,
            0.01,
            0.002,
            "SECAM",
        );
    }
    // NTSC and PAL do move.
    for (system, pal, n) in [
        (ColorSystem::NtscM, PalMode::DelayLine, 100),
        (ColorSystem::Pal, PalMode::Simple, 100),
        (ColorSystem::Pal, PalMode::Simple, 101),
    ] {
        let format = AnalogFormat::component(system.line_standard(), SignalForm::YPbPr, 4);
        let pattern = if system == ColorSystem::NtscM {
            Pattern::SmpteBars
        } else {
            Pattern::EbuBars
        };
        let input = vec![render_field(&pattern, &format, 0).unwrap()];
        let encoded = encode_with(
            &input,
            &EncoderSpec {
                system: Some(system),
                errors: hue,
                ..EncoderSpec::new(SignalForm::Composite)
            },
        );
        let spec = DecoderSpec {
            pal,
            ..DecoderSpec::default()
        };
        let decoded = decode(&encoded, &spec);
        let bars = if system == ColorSystem::NtscM { 7 } else { 8 };
        let (got, want) = (
            vectors_in(&decoded[0], n, bars, SETTLED),
            vectors_in(&input[0], n, bars, SETTLED),
        );
        let turn = angle_diff(got[5].angle_deg(), want[5].angle_deg());
        assert!(turn.abs() > 20.0, "{system:?} line {n}: {turn}°");
    }
}

/// Noise near the FM threshold makes clicks: sparkles of wrong colour, few and then suddenly
/// many as the SNR falls; at the same chroma noise level, PAL's noise has far fewer.
#[test]
fn noise_makes_sparkles() {
    let input = source(
        &Pattern::Flat {
            y: 0.5,
            pb: 0.1,
            pr: -0.1,
        },
        0..1,
    );
    // Impulses (> 0.1 V away from the clean decode) and the r.m.s. noise of Pb and Pr.
    let noise = |system: ColorSystem, snr: f64| {
        let spec = |snr_db| EncoderSpec {
            system: Some(system),
            errors: Errors {
                snr_db,
                ..Errors::default()
            },
            ..EncoderSpec::new(SignalForm::Composite)
        };
        let clean = decode(&encode_with(&input, &spec(None)), &DecoderSpec::default());
        let noisy = decode(
            &encode_with(&input, &spec(Some(snr))),
            &DecoderSpec::default(),
        );
        let (mut impulses, mut sum, mut count) = (0usize, 0.0, 0usize);
        for n in 30..300 {
            for ch in [1, 2] {
                let (a, b) = (clean[0].line(ch, n), noisy[0].line(ch, n));
                for i in 900..3200 {
                    let d = f64::from(b[i] - a[i]);
                    sum += d * d;
                    count += 1;
                    impulses += usize::from(d.abs() > 0.1);
                }
            }
        }
        (impulses, libm::sqrt(sum / count as f64))
    };
    let secam: Vec<_> = [30.0, 24.0, 21.0]
        .iter()
        .map(|&snr| noise(ColorSystem::Secam, snr))
        .collect();
    assert_eq!(secam[0].0, 0, "none at 30 dB");
    assert!(secam[1].0 > 0, "some at 24 dB");
    assert!(secam[2].0 > 20 * secam[1].0, "a threshold: {secam:?}");
    let pal = noise(ColorSystem::Pal, 18.0);
    assert!(
        (pal.1 / secam[2].1 - 1.0).abs() < 0.2,
        "similar noise: {pal:?} {secam:?}"
    );
    assert!(secam[2].0 > 3 * pal.0, "{secam:?} vs {pal:?}");
}

/// The 1H delay line: on the first line of a new colour, one colour difference is still the
/// line before's; the next line is all new.
#[test]
fn vertical_smear() {
    let flat = |pb, pr| render_field(&Pattern::Flat { y: 0.5, pb, pr }, &ypbpr(), 0).unwrap();
    let (a, b) = (flat(0.15, -0.1), flat(-0.1, 0.15));
    let edge = 150;
    let mut input = a.clone();
    for n in edge..input.line_count() {
        for ch in 0..3 {
            input.line_mut(ch, n).copy_from_slice(b.line(ch, n));
        }
    }
    let input = vec![input];
    let decoded = decode(
        &encode_with(&input, &secam(SignalForm::SVideo, Secam::default())),
        &DecoderSpec::default(),
    );
    let raster = Raster::new(*input[0].format()).unwrap();
    let mid =
        |field: &AnalogField, ch, n| Line::from_field_with(&raster, field, ch, n).mean(20.0, 30.0);
    let close = |got: f64, want: f64| (got - want).abs() < 0.01;
    let first_dr = is_dr_line(decoded[0].absolute_line(edge));
    let (own, other) = if first_dr { (2, 1) } else { (1, 2) };
    assert!(close(
        mid(&decoded[0], own, edge),
        mid(&input[0], own, edge)
    ));
    assert!(close(
        mid(&decoded[0], other, edge),
        mid(&input[0], other, edge - 1)
    ));
    for ch in [1, 2] {
        assert!(close(
            mid(&decoded[0], ch, edge + 1),
            mid(&input[0], ch, edge + 1)
        ));
        assert!(close(
            mid(&decoded[0], ch, edge - 1),
            mid(&input[0], ch, edge - 1)
        ));
    }
}

/// Horizontal identification needs no bottles; vertical needs them (without, no colour); a
/// switch locked the wrong way swaps D'R and D'B; and the identification is right from the
/// first field, whichever field the stream starts on.
#[test]
fn identification() {
    let no_bottles = Secam {
        bottles: false,
        ..Secam::default()
    };
    let input = source(&Pattern::EbuBars, 0..2);
    let encoded = encode_with(&input, &secam(SignalForm::Composite, no_bottles));
    let horizontal = decode(&encoded, &ident(SecamIdent::Horizontal));
    assert_round_trip(&horizontal, &input, "horizontal without bottles");
    let vertical = decode(&encoded, &ident(SecamIdent::Vertical));
    assert!(vertical.iter().all(|f| peak_chroma(f) == 0.0));
    // Swapped: each colour difference is measured from the other's rest frequency, so even
    // white takes a strong cast, and most bars are far off.
    let encoded = encode_with(&input, &secam(SignalForm::Composite, Secam::default()));
    let swapped = decode(&encoded, &ident(SecamIdent::Swapped));
    let (got, want) = (vectors(&swapped[0], 100), vectors(&input[0], 100));
    assert!(got[0].amplitude() > 0.2, "white {:?}", got[0]);
    let off = got
        .iter()
        .zip(&want)
        .filter(|(a, b)| libm::hypot(a.u - b.u, a.v - b.v) > 0.1)
        .count();
    assert!(off >= 5, "{got:?}");
    for start in [1, 2, 3] {
        let input = source(&Pattern::EbuBars, start..start + 1);
        let encoded = encode_with(&input, &secam(SignalForm::Composite, Secam::default()));
        for id in [SecamIdent::Horizontal, SecamIdent::Vertical] {
            let decoded = decode(&encoded, &ident(id));
            assert_round_trip(&decoded, &input, &format!("{id:?} from field {start}"));
        }
    }
}

/// The killer cuts colour when the subcarrier is weak; without it, the limiter restores a
/// weak subcarrier to full saturation. With no subcarrier at all there is no identification
/// and no colour either way.
#[test]
fn killer() {
    let input = source(&Pattern::EbuBars, 0..1);
    let weak = |level| {
        let spec = EncoderSpec {
            errors: Errors {
                chroma_level: level,
                ..Errors::default()
            },
            ..secam(SignalForm::Composite, Secam::default())
        };
        encode_with(&input, &spec)
    };
    let killer = |percent| DecoderSpec {
        killer_percent: percent,
        ..DecoderSpec::default()
    };
    let faint = weak(0.15);
    assert_eq!(peak_chroma(&decode(&faint, &killer(20.0))[0]), 0.0);
    assert_round_trip(&decode(&faint, &killer(0.0)), &input, "no killer");
    let none = weak(0.0);
    for percent in [0.0, 20.0] {
        assert_eq!(peak_chroma(&decode(&none, &killer(percent))[0]), 0.0);
    }
}

/// "Fire": composite luma detail inside the chroma band reaches the FM demodulator as colour.
/// On S-Video, where luma has its own wire, there is next to none.
#[test]
fn fire() {
    let input = source(&Pattern::Multiburst(Channel::Luma), 0..1);
    let chroma_rms = |form| {
        let decoded = decode(
            &encode_with(&input, &secam(form, Secam::default())),
            &DecoderSpec::default(),
        );
        let (mut sum, mut count) = (0.0, 0usize);
        for n in 50..250 {
            for ch in [1, 2] {
                for v in decoded[0].line(ch, n) {
                    sum += f64::from(*v).powi(2);
                    count += 1;
                }
            }
        }
        libm::sqrt(sum / count as f64)
    };
    let (composite, svideo) = (
        chroma_rms(SignalForm::Composite),
        chroma_rms(SignalForm::SVideo),
    );
    assert!(composite > 0.01, "composite {composite}");
    assert!(
        composite > 10.0 * svideo,
        "composite {composite}, S-Video {svideo}"
    );
}

/// The SECAM Y/C split: Y + C is the input, the separation is a band split (reported as the
/// notch), and the S-Video decodes like the composite.
#[test]
fn splitter() {
    let input = source(&Pattern::EbuBars, 0..2);
    let composite = encode_with(&input, &secam(SignalForm::Composite, Secam::default()));
    let mut splitter = YcSplitter::new(
        *composite[0].format(),
        Separation::default(),
        DEFAULT_TRANSFORM_THRESHOLD,
    )
    .unwrap();
    assert_eq!(
        splitter.resolved(),
        Resolved {
            comb: None,
            frame: None,
            transform: None
        }
    );
    assert_eq!(splitter.latency(), 0);
    let mut svideo: Vec<AnalogField> = composite
        .iter()
        .flat_map(|f| splitter.push(f.clone()))
        .collect();
    svideo.extend(splitter.finish());
    assert_eq!(svideo.len(), 2);
    for (s, c) in svideo.iter().zip(&composite) {
        assert_eq!(s.format().form, SignalForm::SVideo);
        let worst = s
            .channel(0)
            .iter()
            .zip(s.channel(1))
            .zip(c.channel(0))
            .map(|((y, c), x)| (y + c - x).abs())
            .fold(0.0f32, f32::max);
        assert!(worst < 1e-6, "{worst}");
    }
    assert_round_trip(&decode(&svideo, &DecoderSpec::default()), &input, "split");
    let d = Decoder::new(*composite[0].format(), &DecoderSpec::default()).unwrap();
    assert_eq!(d.resolved(), splitter.resolved());
    assert_eq!(d.latency(), 0);
}

#[test]
fn refusals() {
    let format = AnalogFormat::composite(ColorSystem::Secam, 4);
    let iq = DecoderSpec {
        axes: Axes::Iq,
        ..DecoderSpec::default()
    };
    assert!(Decoder::new(format, &iq).is_err());
    let flat_cloche = DecoderSpec {
        secam: SecamDecode {
            cloche_q: 1.0,
            ..SecamDecode::default()
        },
        ..DecoderSpec::default()
    };
    assert!(Decoder::new(format, &flat_cloche).is_err());
    let slow = AnalogFormat::composite(ColorSystem::Secam, 1);
    assert!(Decoder::new(slow, &DecoderSpec::default()).is_err());
    assert!(YcSplitter::new(slow, Separation::default(), DEFAULT_TRANSFORM_THRESHOLD).is_err());
    assert!(
        Decoder::new(
            AnalogFormat::composite(ColorSystem::Secam, 2),
            &DecoderSpec::default()
        )
        .is_ok()
    );
}

#[test]
fn deterministic_checksum() {
    let input = source(&Pattern::EbuBars, 0..2);
    let mut all = Vec::new();
    for form in [SignalForm::Composite, SignalForm::SVideo] {
        let encoded = encode_with(&input, &secam(form, Secam::default()));
        for field in decode(&encoded, &DecoderSpec::default()) {
            for ch in 0..3 {
                all.extend_from_slice(field.channel(ch));
            }
        }
    }
    let sum = mrvs_dsp::math::checksum(&all);
    println!("SECAM decoder checksum: {sum:#018x}");
    assert_eq!(sum, CHECKSUM);
}

const CHECKSUM: u64 = 0xab4f_4efb_46bb_1c75;
