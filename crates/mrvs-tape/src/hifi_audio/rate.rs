//! Integer-factor rate changes between the audio rate and the carriers' complex baseband,
//! streaming, with delays that are whole audio samples.

use mrvs_dsp::math::sinc;
use mrvs_dsp::window::{kaiser, kaiser_beta, kaiser_len};

/// A Kaiser-windowed sinc low-pass of `len` taps, cut off at `cutoff_hz`, unity gain at DC.
pub(super) fn lowpass(fs: f64, cutoff_hz: f64, len: usize, atten_db: f64) -> Vec<f32> {
    let w = kaiser(len, kaiser_beta(atten_db));
    let fc = 2.0 * cutoff_hz / fs;
    let mid = (len - 1) as f64 / 2.0;
    let taps: Vec<f64> = (0..len)
        .map(|n| fc * sinc(fc * (n as f64 - mid)) * w[n])
        .collect();
    let sum: f64 = taps.iter().sum();
    taps.iter().map(|t| (t / sum) as f32).collect()
}

/// The smallest `k` for which `2·m·k + extra` taps reach a Kaiser design's length.
pub(super) fn half_spans(
    m: usize,
    extra: isize,
    atten_db: f64,
    transition_hz: f64,
    fs: f64,
) -> usize {
    let need = kaiser_len(atten_db, transition_hz, fs) as isize;
    let k = (need - extra).max(1) as usize;
    k.div_ceil(2 * m).max(1)
}

/// Raises a signal's rate `m` times (zeros between the samples, then a low-pass of
/// `2·m·k + 1` taps): the output is `k` input samples late.
#[derive(Debug, Clone)]
pub(super) struct Upsampler {
    m: usize,
    /// The taps of each output phase, times `m`.
    phases: Vec<Vec<f32>>,
    /// The last inputs, oldest first.
    hist: Vec<f32>,
    buf: Vec<f32>,
}

impl Upsampler {
    pub fn new(m: usize, taps: &[f32]) -> Upsampler {
        let phases: Vec<Vec<f32>> = (0..m)
            .map(|p| {
                taps.iter()
                    .skip(p)
                    .step_by(m)
                    .map(|t| t * m as f32)
                    .collect()
            })
            .collect();
        let span = phases.iter().map(Vec::len).max().unwrap_or(1);
        Upsampler {
            m,
            phases,
            hist: vec![0.0; span - 1],
            buf: Vec::new(),
        }
    }

    pub fn process(&mut self, input: &[f32], output: &mut [f32]) {
        assert_eq!(output.len(), input.len() * self.m, "m outputs per input");
        let h = self.hist.len();
        self.buf.clear();
        self.buf.extend_from_slice(&self.hist);
        self.buf.extend_from_slice(input);
        for n in 0..input.len() {
            let newest = h + n;
            for (p, taps) in self.phases.iter().enumerate() {
                let mut acc = 0.0f32;
                for (j, t) in taps.iter().enumerate() {
                    acc += t * self.buf[newest - j];
                }
                output[n * self.m + p] = acc;
            }
        }
        let end = self.buf.len();
        self.hist.copy_from_slice(&self.buf[end - h..]);
    }
}

/// Lowers a signal's rate `m` times through a low-pass of `2·m·k + 1` taps: output `n` is the
/// filter at input `n·m`, `k` output samples late.
#[derive(Debug, Clone)]
pub(super) struct Decimator {
    m: usize,
    taps: Vec<f32>,
    hist: Vec<f32>,
    buf: Vec<f32>,
}

impl Decimator {
    pub fn new(m: usize, taps: &[f32]) -> Decimator {
        Decimator {
            m,
            taps: taps.to_vec(),
            hist: vec![0.0; taps.len() - 1],
            buf: Vec::new(),
        }
    }

    pub fn process(&mut self, input: &[f32], output: &mut [f32]) {
        assert_eq!(input.len(), output.len() * self.m, "m inputs per output");
        let h = self.hist.len();
        self.buf.clear();
        self.buf.extend_from_slice(&self.hist);
        self.buf.extend_from_slice(input);
        for (r, o) in output.iter_mut().enumerate() {
            let newest = h + r * self.m;
            let mut acc = 0.0f32;
            for (i, t) in self.taps.iter().enumerate() {
                acc += t * self.buf[newest - i];
            }
            *o = acc;
        }
        let end = self.buf.len();
        self.hist.copy_from_slice(&self.buf[end - h..]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn up_then_down_returns_the_signal_late() {
        let (m, fs) = (8, 48_000.0);
        let up_taps = lowpass(fs * m as f64, 22_000.0, 2 * m * 6 + 1, 70.0);
        let down_taps = lowpass(fs * m as f64, 22_000.0, 2 * m * 6 + 1, 70.0);
        let mut up = Upsampler::new(m, &up_taps);
        let mut down = Decimator::new(m, &down_taps);
        let x: Vec<f32> = (0..2000)
            .map(|n| libm::sinf(2.0 * core::f32::consts::PI * 1000.0 * n as f32 / 48_000.0))
            .collect();
        let mut y = Vec::new();
        for chunk in x.chunks(173) {
            let mut bb = vec![0.0; chunk.len() * m];
            up.process(chunk, &mut bb);
            let mut out = vec![0.0; chunk.len()];
            down.process(&bb, &mut out);
            y.extend(out);
        }
        for n in 100..2000 {
            assert!(
                (y[n] - x[n - 12]).abs() < 2e-3,
                "{n}: {} {}",
                y[n],
                x[n - 12]
            );
        }
    }
}
