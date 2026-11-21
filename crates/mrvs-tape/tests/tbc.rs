//! A VHS deck's playback through the TBC module (#146): its colour is on a crystal-stable
//! subcarrier, so a full TBC has to time its lines from sync.

mod common;

use common::{A2A, NTSC_Y_C, PAL_Y_C, VHS, chain, e, registry};
use mrvs_core::module::ParamValue;
use mrvs_core::signal::AnalogField;
use mrvs_measure::Line;
use mrvs_video::raster::Raster;

const TBC: &str = "utility.tbc";

/// The line-to-line change of the picture lines' timing offsets, ns r.m.s. (the field's first
/// and last lines skipped; the first field skipped while the loops settle).
fn line_to_line_ns(fields: &[AnalogField]) -> f64 {
    let (mut sum, mut n) = (0.0, 0usize);
    for f in fields.iter().skip(1) {
        let raster = Raster::new(*f.format()).unwrap();
        let fs = raster.fs_mhz();
        let fim = f.field_in_frame();
        let lines: Vec<u32> = (0..f.line_count())
            .filter(|&k| raster.active(raster.frame_line(fim, k)).is_some())
            .collect();
        for w in lines[10..lines.len() - 10].windows(2) {
            let d =
                f64::from(f.timing_offsets()[w[1] as usize] - f.timing_offsets()[w[0] as usize])
                    / fs
                    * 1000.0;
            sum += d * d;
            n += 1;
        }
    }
    libm::sqrt(sum / n as f64)
}

#[test]
fn a_full_tbc_times_a_vhs_decks_lines_from_sync() {
    let r = registry();
    let deck = [
        ("output", e("composite")),
        ("tbc", e("none")),
        ("jitter", ParamValue::Float(30.0)),
        ("wow", ParamValue::Float(1.0)),
        ("dropouts", ParamValue::Float(0.0)),
    ];
    for source in [PAL_Y_C, NTSC_Y_C] {
        let bars = [("pattern", e("smpte_bars"))];
        let played = chain(&r, source, &bars, 6, &[(VHS, &deck)]);
        let through = |burst: &str| {
            let tbc = [("mode", e("full")), ("burst", e(burst))];
            line_to_line_ns(&chain(&r, source, &bars, 6, &[(VHS, &deck), (TBC, &tbc)]))
        };
        let before = line_to_line_ns(&played);
        let (auto, heterodyne, direct) =
            (through("auto"), through("heterodyne"), through("direct"));
        assert_eq!(
            auto, heterodyne,
            "{source:?}: Auto takes the deck for heterodyne"
        );
        assert!(
            heterodyne < 0.5 * before && direct > 2.0 * heterodyne,
            "{source:?}: line to line {before:.1} ns from the deck, {heterodyne:.1} ns through \
             the TBC from sync, {direct:.1} ns from the burst"
        );
        // The colour corrector keeps the deck's colour: decoded, the bars are as saturated as
        // without the TBC, and their hue as steady.
        let ypbpr = [("form", e("ypbpr"))];
        let tbc = [("mode", e("full"))];
        let with = colour(&chain(
            &r,
            source,
            &bars,
            6,
            &[(VHS, &deck), (TBC, &tbc), (A2A, &ypbpr)],
        ));
        let without = colour(&chain(&r, source, &bars, 6, &[(VHS, &deck), (A2A, &ypbpr)]));
        assert!(
            with.0 > 0.9 * without.0 && with.1 < 1.5 * without.1 + 1.0,
            "{source:?}: saturation {:.3} V and hue {:.1}° r.m.s. through the TBC, {:.3} V and \
             {:.1}° without",
            with.0,
            with.1,
            without.0,
            without.1
        );
    }
}

/// The cyan bar's mean saturation (V) and its hue's line-to-line change (degrees r.m.s.), over
/// the picture lines of the last fields of a YPbPr signal.
fn colour(fields: &[AnalogField]) -> (f64, f64) {
    let (mut sat, mut hue_d, mut n, mut m) = (0.0, 0.0, 0usize, 0usize);
    for f in fields.iter().skip(2) {
        let raster = Raster::new(*f.format()).unwrap();
        let fim = f.field_in_frame();
        let w = raster.active_width_us();
        // The third of the seven bars, its middle half.
        let (from, to) = (w * (2.0 + 0.25) / 7.0, w * (2.0 + 0.75) / 7.0);
        let lines: Vec<u32> = (0..f.line_count())
            .filter(|&k| raster.active(raster.frame_line(fim, k)).is_some())
            .collect();
        let mut last: Option<f64> = None;
        for &k in &lines[20..lines.len() * 6 / 10] {
            let pb = Line::from_field(f, 1, k).mean(from, to);
            let pr = Line::from_field(f, 2, k).mean(from, to);
            sat += libm::hypot(pb, pr);
            n += 1;
            let h = libm::atan2(pr, pb).to_degrees();
            if let Some(l) = last {
                let d = (h - l + 540.0).rem_euclid(360.0) - 180.0;
                hue_d += d * d;
                m += 1;
            }
            last = Some(h);
        }
    }
    (sat / n as f64, libm::sqrt(hue_d / m as f64))
}
