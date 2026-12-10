//! What the helical-scan engines share: the tape and its heads ([`HeadModel`], [`Speed`]), what a
//! head reads off its track (`channel`: the head's losses, the neighbouring track's crosstalk,
//! RF noise), the tape's condition and the deck's mechanics ([`Condition`], `impair`), and the
//! record side's sync-depth AGC.

pub(crate) mod channel;
pub(crate) mod head;
pub(crate) mod impair;

pub use head::{HeadModel, Speed};
pub use impair::Condition;

use mrvs_core::error::CoreError;
use mrvs_core::signal::AnalogField;
use mrvs_dsp::resample::Interpolator;
use mrvs_video::raster::Raster;

/// How far the record side's AGC (and the colour-under ACC) may change the level, either way.
pub(crate) const MAX_GAIN: f64 = 4.0;

/// What a field's lines need from the field: where they are in the stream and which head.
pub(crate) struct Lines<'a> {
    pub field: &'a AnalogField,
    /// Samples per line at the RF rate.
    pub spl: usize,
    pub head: u8,
}

impl Lines<'_> {
    pub fn count(&self) -> usize {
        self.field.line_count() as usize
    }

    pub fn abs(&self, n: usize) -> u64 {
        self.field.absolute_line(n as u32)
    }
}

/// A carrier's phase in turns at sample `i` of absolute line `abs`, exactly, for (p/q) cycles
/// a line: (p/q)·(abs + i/spl) cycles, modulo 1.
pub(crate) fn under_turns((p, q): (u64, u64), abs: u64, i: usize, spl: usize) -> f64 {
    let den = u128::from(q) * spl as u128;
    let num = u128::from(p) * (u128::from(abs) * spl as u128 + i as u128);
    (num % den) as f64 / den as f64
}

/// What a generation's seeder streams are or'ed with (generation 0: nothing, so its streams are
/// the plain tags).
pub(crate) fn generation_tag(generation: u32) -> u32 {
    generation << 16
}

/// The AGC's gain: the sync's mean depth below blanking in `y` (a whole field at the raster's
/// rate) against nominal (`tip_v` below blanking), over the field's H-sync lines, within
/// [`MAX_GAIN`] either way (1 with no sync to speak of).
pub(crate) fn agc_gain(raster: &Raster, lines: &Lines, y: &[f32], tip_v: f64) -> f64 {
    let t = raster.timing();
    let fs_mhz = raster.fs_mhz();
    let at = |us: f64| (us * fs_mhz) as usize;
    let tip = at(1.0)..at(t.sync_us - 0.8);
    let porch = at(t.sync_us + 0.3)..at(t.sync_us + 0.3 + (t.back_porch_us - 0.6).min(1.0));
    let (mut depth, mut count) = (0.0, 0usize);
    for n in 0..lines.count() {
        let frame_line = raster.frame_line(lines.field.field_in_frame(), n as u32);
        if !raster.has_hsync(frame_line) {
            continue;
        }
        let line = &y[n * lines.spl..(n + 1) * lines.spl];
        let mean = |r: std::ops::Range<usize>| {
            let len = r.len().max(1);
            line[r].iter().map(|v| f64::from(*v)).sum::<f64>() / len as f64
        };
        depth += mean(porch.clone()) - mean(tip.clone());
        count += 1;
    }
    let nominal = -tip_v;
    if count == 0 || depth / (count as f64) < nominal / MAX_GAIN / 4.0 {
        return 1.0;
    }
    (nominal / (depth / count as f64)).clamp(1.0 / MAX_GAIN, MAX_GAIN)
}

/// A whole field's channel `x` from `from` samples per line to `to`.
pub(crate) fn resample_field(interp: &Interpolator, x: &[f32], from: usize, to: usize) -> Vec<f32> {
    if from == to {
        return x.to_vec();
    }
    let mut out = vec![0.0; x.len() / from * to];
    interp.resample(x, to as f64 / from as f64, 0.0, &mut out);
    out
}

/// The deck's dropout detector: flags `spans` (RF samples over the field, `spl_rf` a line) in
/// `out`'s dropout map, at its rate (`spl_in` a line), line by line.
pub(crate) fn flag_dropouts(
    out: &mut AnalogField,
    spans: &[std::ops::Range<usize>],
    spl_rf: usize,
    spl_in: usize,
) -> Result<(), CoreError> {
    for span in spans {
        let mut at = span.start;
        while at < span.end {
            let line = at / spl_rf;
            let end = span.end.min((line + 1) * spl_rf);
            let to_in = |s: usize| ((s - line * spl_rf) * spl_in / spl_rf) as u32;
            let (a, b) = (to_in(at), to_in(end - 1) + 1);
            out.add_dropout(line as u32, a..b.min(spl_in as u32))?;
            at = end;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn carrier_phase_is_exact() {
        // VHS PAL: 40⅛ cycles a line, so each line starts 45° on from the one before.
        let spl = 3456;
        for abs in [0u64, 1, 7, 1_000_003] {
            let t = under_turns((321, 8), abs, 0, spl);
            let want = (abs % 8) as f64 * 0.125;
            assert!((t - want).abs() < 1e-12, "{abs}: {t}");
        }
        // Halfway along a line: 20 1/16 cycles on.
        let t = under_turns((321, 8), 0, spl / 2, spl);
        assert!((t - 0.0625).abs() < 1e-12, "{t}");
        // NTSC: 40 whole cycles a line, so every line starts at 0.
        assert_eq!(under_turns((40, 1), 12345, 0, 3432), 0.0);
    }
}
