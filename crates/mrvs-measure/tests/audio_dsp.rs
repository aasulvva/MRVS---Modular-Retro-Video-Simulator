//! Acceptance for #96: wow and flutter set on a transport read back through the IEC 60386
//! weighted meter.

use std::f64::consts::TAU;

use mrvs_dsp::transport::{Transport, WowFlutter};
use mrvs_measure::audio::{FLUTTER_TONE_HZ, wow_flutter};

const FS: f64 = 48_000.0;

/// A transport's components (Hz, share) and their phases.
type Mix<'a> = (&'a [(f64, f64)], &'a [f64]);

/// The flutter tone played through `transport`, `secs` long (after the delay has filled).
fn played(transport: Transport, secs: f64) -> Vec<f32> {
    let mut w = WowFlutter::new(FS, transport);
    let lead = w.latency();
    let n = (secs * FS) as usize + lead;
    let tone: Vec<f32> = (0..n)
        .map(|i| (0.5 * libm::sin(TAU * FLUTTER_TONE_HZ * i as f64 / FS)) as f32)
        .collect();
    let mut out = vec![0.0; n];
    w.process(&tone, &mut out);
    out.split_off(lead)
}

#[test]
fn weighted_wow_and_flutter_reads_the_setting() {
    let mixes: [Mix; 5] = [
        (&[(4.0, 1.0)], &[0.0]),
        (&[(1.5, 1.0)], &[0.3]),
        (&[(12.0, 1.0)], &[0.7]),
        // A capstan and a reel component, and the colour-under decks' mix.
        (&[(6.0, 0.8), (0.9, 0.2)], &[0.1, 0.6]),
        (&[(0.7, 0.6), (3.1, 0.3), (11.3, 0.1)], &[0.2, 0.5, 0.8]),
    ];
    for (components, phases) in mixes {
        for depth in [0.0005, 0.003] {
            let t = Transport::new(components, phases).with_weighted_flutter(depth);
            let w = wow_flutter(&played(t, 8.0), FS, FLUTTER_TONE_HZ);
            let err = w.weighted_peak / depth - 1.0;
            println!("{components:?} {depth}: {w:?} ({:+.1}%)", 100.0 * err);
            assert!(err.abs() < 0.1, "{components:?} {depth}: {w:?}");
            // No mean speed error (but for a partial cycle of slow wow in the window).
            assert!(w.drift.abs() < 0.05 * w.unweighted_peak, "{w:?}");
        }
    }
}
