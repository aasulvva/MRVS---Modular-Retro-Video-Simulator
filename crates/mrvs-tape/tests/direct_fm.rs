//! The direct-FM engine (#34) on its test-only reference parameter set (1-inch-C-like), driven
//! directly: composite → FM → composite with an SNR over 50 dB and the bars intact; moiré that
//! comes out of the FM itself (a beat at |f_c − 2·f_sc| on a saturated flat field, lower with
//! the carrier higher or the chroma weaker, absent on grey); refusals; and a locked checksum.

use mrvs_core::graph::NodeId;
use mrvs_core::module::{ParamValue, Seeder};
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm};
use mrvs_core::standards::{ColorSystem, HdRate, HdScan, LineStandard};
use mrvs_measure::Line;
use mrvs_measure::measure::{Vector, demodulate, snr};
use mrvs_tape::direct_fm::{Condition, DirectFm, DirectFmFormat, DirectFmSettings, reference};

mod common;
use common::*;

const NTSC: (&str, &str, &str) = ("525", "composite", "ntsc_m");
const PAL: (&str, &str, &str) = ("625", "composite", "pal");

/// No noise, no crosstalk, no impairments.
fn quiet() -> DirectFmSettings {
    DirectFmSettings {
        noise: 0.0,
        crosstalk: 0.0,
        ..DirectFmSettings::default()
    }
}

/// `fields` of a pattern (`pattern` overrides) on `source` through the engine on `format`.
fn through(
    source: (&str, &str, &str),
    pattern: &[(&str, ParamValue)],
    fields: u32,
    format: &DirectFmFormat,
    settings: &DirectFmSettings,
) -> (Vec<AnalogField>, Vec<AnalogField>) {
    let r = registry();
    let input = chain(&r, source, pattern, fields, &[]);
    let mut machine = DirectFm::new(*input[0].format(), format, settings, 0).unwrap();
    let seeder = Seeder::new(7, NodeId(1));
    let out = input
        .iter()
        .map(|f| machine.process(f, &seeder).unwrap())
        .collect();
    (input, out)
}

fn lines_of_source(source: (&str, &str, &str)) -> u32 {
    if source.0 == "625" { 625 } else { 525 }
}

fn flat(y: f64, pb: f64, pr: f64) -> Vec<(&'static str, ParamValue)> {
    vec![
        ("pattern", e("flat")),
        ("flat_y", ParamValue::Float(y)),
        ("flat_pb", ParamValue::Float(pb)),
        ("flat_pr", ParamValue::Float(pr)),
    ]
}

fn luma_snr(source: (&str, &str, &str), settings: &DirectFmSettings) -> f64 {
    let format = reference(lines_of_source(source)).unwrap();
    let (_, out) = through(source, &flat(0.5, 0.0, 0.0), 2, &format, settings);
    let field = out.last().unwrap();
    let n = field.line_count();
    let lines: Vec<Line> = (40..n - 20)
        .map(|k| Line::from_field(field, 0, k))
        .collect();
    let bandwidth = if source.0 == "625" { 5.0 } else { 4.2 };
    snr(&lines, 10.0, 45.0, bandwidth).unweighted_db
}

#[test]
fn snr_over_50_db() {
    for source in [NTSC, PAL] {
        let clean = luma_snr(source, &quiet());
        let noisy = luma_snr(source, &DirectFmSettings::default());
        println!(
            "{} luma SNR {clean:.2} dB clean, {noisy:.2} dB with RF noise",
            source.0
        );
        assert!(clean > 50.0, "{clean} dB");
    }
}

/// The seven bars of line `n` (luma and chroma, demodulated against the subcarrier).
fn bars(field: &AnalogField, n: u32) -> Vec<Vector> {
    let g = geometry(*field.format());
    let width = g.width_us / 7.0;
    (0..7)
        .map(|k| {
            let centre = (k as f64 + 0.5) * width;
            demodulate(field, 0, n, centre - 0.3 * width, centre + 0.3 * width)
        })
        .collect()
}

#[test]
fn bars_survive_the_round_trip() {
    for source in [NTSC, PAL] {
        let format = reference(lines_of_source(source)).unwrap();
        let (input, out) = through(
            source,
            &[("pattern", e("smpte_bars"))],
            2,
            &format,
            &quiet(),
        );
        let n = out[1].line_count() / 2;
        for (k, (a, b)) in bars(&input[1], n).iter().zip(bars(&out[1], n)).enumerate() {
            let gain = b.amplitude() / a.amplitude().max(1e-9);
            let turn = (b.angle_deg() - a.angle_deg() + 540.0).rem_euclid(360.0) - 180.0;
            println!(
                "{} bar {k}: Y {:.4} -> {:.4}, C {:.4} -> {:.4} ({gain:.4}), {turn:+.2}°",
                source.0,
                a.luma,
                b.luma,
                a.amplitude(),
                b.amplitude()
            );
            assert!((b.luma - a.luma).abs() < 0.002, "{} bar {k}", source.0);
            if k > 0 {
                assert!((gain - 1.0).abs() < 0.01, "{} bar {k}: {gain}", source.0);
                assert!(turn.abs() < 0.5, "{} bar {k}: {turn}°", source.0);
            }
        }
    }
}

/// A line's amplitude (V) at `mhz`, over 5–45 µs of active video, after its mean and the
/// subcarrier are fitted out.
fn residual_at(line: &Line, fsc_mhz: f64, mhz: f64) -> f64 {
    let r = line.range(5.0, 45.0);
    let x: Vec<f64> = line.samples[r].iter().map(|v| f64::from(*v)).collect();
    let n = x.len() as f64;
    let mean = x.iter().sum::<f64>() / n;
    let component = |x: &[f64], mhz: f64| {
        let w = core::f64::consts::TAU * mhz / line.fs_mhz;
        let (mut c, mut s) = (0.0, 0.0);
        for (i, v) in x.iter().enumerate() {
            c += v * (w * i as f64).cos();
            s += v * (w * i as f64).sin();
        }
        (2.0 * c / n, 2.0 * s / n, w)
    };
    let centred: Vec<f64> = x.iter().map(|v| v - mean).collect();
    let (c, s, w) = component(&centred, fsc_mhz);
    let residual: Vec<f64> = centred
        .iter()
        .enumerate()
        .map(|(i, v)| v - c * (w * i as f64).cos() - s * (w * i as f64).sin())
        .collect();
    let (a, b, _) = component(&residual, mhz);
    a.hypot(b)
}

/// The moiré on a flat field (luma 0.5, `pb`, `pr`) through `format`.
struct Moire {
    /// The carrier at the field's mean level, and the subcarrier, MHz.
    fc: f64,
    fsc: f64,
    /// The strongest beat in the video band, away from the subcarrier: MHz and V.
    peak_mhz: f64,
    peak_v: f64,
}

impl Moire {
    /// The third-order lower sideband f_c − 3·f_sc, below 0 Hz, folds back up to 3·f_sc − f_c:
    /// demodulated against the carrier it beats at |2·f_c − 3·f_sc|.
    fn folded_third(&self) -> f64 {
        (2.0 * self.fc - 3.0 * self.fsc).abs()
    }
}

fn moire(source: (&str, &str, &str), format: &DirectFmFormat, pb: f64, pr: f64) -> Moire {
    let (_, out) = through(source, &flat(0.5, pb, pr), 2, format, &quiet());
    let field = out.last().unwrap();
    let f = field.format();
    let cycles = f.color_system.unwrap().cycles_per_line().unwrap();
    let fs_mhz = f.sample_rate.hz().to_f64() / 1e6;
    let fsc = cycles * fs_mhz / f64::from(field.samples_per_line());
    let count = field.line_count();
    let lines: Vec<Line> = (0..8)
        .map(|k| Line::from_field(field, 0, count / 4 + k * count / 16))
        .collect();
    // The field's level (luma 0.5), in deviation units, sets the carrier.
    let l = f.levels;
    let volts = l.black_v + 0.5 * (l.white_v - l.black_v);
    let dev = (volts - l.sync_tip_v) / (l.white_v - l.sync_tip_v);
    let fc = format.fm_map().freq(dev) / 1e6;
    let band = if source.0 == "625" { 5.0 } else { 4.2 };
    let (mut peak_mhz, mut peak_v) = (0.0, 0.0);
    let mut mhz = 0.3;
    while mhz < band {
        if (mhz - fsc).abs() > 0.4 {
            let v =
                lines.iter().map(|l| residual_at(l, fsc, mhz)).sum::<f64>() / lines.len() as f64;
            if v > peak_v {
                (peak_mhz, peak_v) = (mhz, v);
            }
        }
        mhz += 0.02;
    }
    Moire {
        fc,
        fsc,
        peak_mhz,
        peak_v,
    }
}

/// A quadruplex-low-band-like 525 set (sync tip 4.28 MHz, white 6.8 MHz): the carrier sits
/// below 2·f_sc, so the folded sidebands land in the video band.
fn low_band() -> DirectFmFormat {
    let mut f = reference(525).unwrap();
    f.sync_tip_hz = 4.28e6;
    f.white_hz = 6.8e6;
    f.demod_half_band_hz = 4.6e6;
    f.eq_top_hz = f.centre_hz() + f.demod_half_band_hz;
    f
}

/// PAL on the reference set (its carrier, 7.16–8.9 MHz, sits under 2·f_sc), and NTSC on a low
/// band, show a beat at |2·f_c − 3·f_sc| on a saturated field. It falls by about the cube of
/// the saturation (the third-order sideband), leaves the video band when the carrier goes up
/// (PAL: 1.5 MHz up; NTSC: the 1-inch high band, 7.06–10 MHz), and isn't there on grey.
#[test]
fn moire_comes_from_the_fm() {
    let mut pal_up = reference(625).unwrap();
    pal_up.sync_tip_hz += 1.5e6;
    pal_up.white_hz += 1.5e6;
    pal_up.eq_top_hz += 1.5e6;
    for (source, format, up) in [
        (PAL, reference(625).unwrap(), pal_up),
        (NTSC, low_band(), reference(525).unwrap()),
    ] {
        let grey = moire(source, &format, 0.0, 0.0);
        let full = moire(source, &format, 0.3, 0.35);
        let half = moire(source, &format, 0.15, 0.175);
        let higher = moire(source, &up, 0.3, 0.35);
        for (name, m) in [
            ("grey", &grey),
            ("full", &full),
            ("half", &half),
            ("higher", &higher),
        ] {
            println!(
                "{} {name}: fc {:.2} MHz, |2fc-3fsc| {:.2} MHz, beat {:.3} mV at {:.2} MHz",
                source.0,
                m.fc,
                m.folded_third(),
                m.peak_v * 1e3,
                m.peak_mhz
            );
        }
        assert!(grey.peak_v < 1e-4, "{}", grey.peak_v);
        assert!(full.peak_v > 5e-4, "{}", full.peak_v);
        assert!(
            (full.peak_mhz - full.folded_third()).abs() < 0.1,
            "{} {}",
            full.peak_mhz,
            full.folded_third()
        );
        assert!(half.peak_v < full.peak_v / 4.0, "{}", half.peak_v);
        assert!(higher.peak_v < full.peak_v / 4.0, "{}", higher.peak_v);
    }
}

#[test]
fn refusals() {
    let format = reference(525).unwrap();
    let ok = AnalogFormat::composite(ColorSystem::NtscM, 2);
    assert!(DirectFm::new(ok, &format, &quiet(), 0).is_ok());
    let svideo = AnalogFormat {
        form: SignalForm::SVideo,
        ..ok
    };
    let rf = AnalogFormat {
        form: SignalForm::Rf,
        ..ok
    };
    let hd = AnalogFormat {
        line_standard: LineStandard::Hd1080 {
            rate: HdRate::R25,
            scan: HdScan::Interlaced,
        },
        ..ok
    };
    let pal = AnalogFormat::composite(ColorSystem::Pal, 2);
    for bad in [svideo, rf, hd, pal] {
        assert!(DirectFm::new(bad, &format, &quiet(), 0).is_err(), "{bad:?}");
    }
    // SECAM and B/W are baseband to the FM too.
    let pal_set = reference(625).unwrap();
    for system in [ColorSystem::Secam, ColorSystem::Pal] {
        let f = AnalogFormat::composite(system, 2);
        assert!(
            DirectFm::new(f, &pal_set, &quiet(), 0).is_ok(),
            "{system:?}"
        );
    }
}

/// Noise, crosstalk, dropouts and time-base errors on, the same with 1 and 7 threads.
#[test]
fn deterministic_checksum() {
    let settings = DirectFmSettings {
        crosstalk: 1.0,
        condition: Condition {
            dropouts_per_s: 300.0,
            dropout_us: 10.0,
            jitter_ns: 20.0,
            wow_us: 0.5,
            tracking: 0.2,
            head_wear: 0.3,
            ..Condition::default()
        },
        ..DirectFmSettings::default()
    };
    let run = |threads| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap()
            .install(|| {
                let format = reference(525).unwrap();
                let (_, out) =
                    through(NTSC, &[("pattern", e("smpte_bars"))], 3, &format, &settings);
                assert!(out.iter().any(|f| !f.dropouts().is_empty()));
                checksum(&out)
            })
    };
    let (a, b) = (run(1), run(7));
    println!("checksum {a:#018x}");
    assert_eq!(a, b);
    // Locked once the engine is final; see docs/DEVELOPMENT.md.
    assert_eq!(a, CHECKSUM);
}

const CHECKSUM: u64 = 0x7d63_a139_7eb9_859e;
