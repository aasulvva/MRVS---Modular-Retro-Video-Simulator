//! Loudness after ITU-R BS.1770 and EBU R128: K-weighting, momentary (400 ms), short-term (3 s)
//! and gated integrated loudness, in LUFS.
//!
//! The K-weighting pre-filter is a high shelf (+4 dB above ~1.7 kHz, the head's effect) followed by
//! a high-pass at ~38 Hz (the "revised low-frequency B" curve). Its coefficients come from the
//! analog prototype by the bilinear transform at any sample rate, as libebur128 does; at 48 kHz
//! they are BS.1770's table.
//!
//! Mean squares are taken over 100 ms steps. A 400 ms block is four steps, so blocks overlap by
//! 75 %. Integrated loudness gates the blocks twice: at −70 LUFS, then 10 LU under the loudness of
//! what passed the first gate.

use std::collections::VecDeque;
use std::f64::consts::PI;

use crate::iir::{Biquad, BiquadState};

/// The absolute gate of integrated loudness, in LUFS.
pub const ABSOLUTE_GATE_LUFS: f64 = -70.0;
/// The relative gate, in LU under the loudness of the blocks above the absolute gate.
pub const RELATIVE_GATE_LU: f64 = -10.0;

const STEPS_PER_BLOCK: usize = 4;
const STEPS_SHORT_TERM: usize = 30;

/// The loudness of a weighted mean square.
pub fn lufs(mean_square: f64) -> f64 {
    -0.691 + 10.0 * libm::log10(mean_square)
}

/// The BS.1770 K-weighting pre-filter at one sample rate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KWeighting {
    pub shelf: Biquad,
    pub highpass: Biquad,
}

impl KWeighting {
    pub fn new(fs: f64) -> Self {
        // Stage 1: the high shelf.
        let f0 = 1_681.974_450_955_533;
        let gain_db = 3.999_843_853_973_347;
        let q = 0.707_175_236_955_419_6;
        let k = libm::tan(PI * f0 / fs);
        let vh = libm::pow(10.0, gain_db / 20.0);
        let vb = libm::pow(vh, 0.499_666_774_154_541_6);
        let shelf = Biquad::new(
            [
                vh + vb * k / q + k * k,
                2.0 * (k * k - vh),
                vh - vb * k / q + k * k,
            ],
            [
                1.0 + k / q + k * k,
                2.0 * (k * k - 1.0),
                1.0 - k / q + k * k,
            ],
        );
        // Stage 2: the high-pass, with numerator 1, −2, 1 as BS.1770 tabulates it.
        let f0 = 38.135_470_876_024_44;
        let q = 0.500_327_037_323_877_3;
        let k = libm::tan(PI * f0 / fs);
        let a0 = 1.0 + k / q + k * k;
        let highpass = Biquad {
            b0: 1.0,
            b1: -2.0,
            b2: 1.0,
            a1: 2.0 * (k * k - 1.0) / a0,
            a2: (1.0 - k / q + k * k) / a0,
        };
        KWeighting { shelf, highpass }
    }

    #[inline]
    fn tick(&self, state: &mut [BiquadState; 2], x: f64) -> f64 {
        let y = self.shelf.tick(&mut state[0], x);
        self.highpass.tick(&mut state[1], y)
    }
}

/// A running loudness measurement of one stream. Feed it blocks of any length in order.
#[derive(Debug, Clone)]
pub struct Loudness {
    filter: KWeighting,
    states: Vec<[BiquadState; 2]>,
    weights: Vec<f64>,
    step_len: usize,
    /// Per channel, the sum of squared K-weighted samples in the step being filled.
    acc: Vec<f64>,
    filled: usize,
    /// The weighted mean squares of the last complete steps, newest last.
    steps: VecDeque<f64>,
    /// The weighted mean square of every complete 400 ms block.
    blocks: Vec<f64>,
    max_momentary: Option<f64>,
    max_short_term: Option<f64>,
}

impl Loudness {
    /// A measurement at `fs` Hz over `channels` channels, each weighted 1.0 (mono and stereo).
    pub fn new(fs: f64, channels: usize) -> Self {
        Loudness {
            filter: KWeighting::new(fs),
            states: vec![[BiquadState::default(); 2]; channels],
            weights: vec![1.0; channels],
            step_len: (fs / 10.0).round().max(1.0) as usize,
            acc: vec![0.0; channels],
            filled: 0,
            steps: VecDeque::with_capacity(STEPS_SHORT_TERM),
            blocks: Vec::new(),
            max_momentary: None,
            max_short_term: None,
        }
    }

    pub fn channels(&self) -> usize {
        self.states.len()
    }

    /// Feeds one block: one slice per channel, all the same length.
    pub fn push<C: AsRef<[f32]>>(&mut self, channels: &[C]) {
        assert_eq!(channels.len(), self.channels(), "channel count");
        let len = channels.first().map_or(0, |c| c.as_ref().len());
        let mut at = 0;
        while at < len {
            let n = (self.step_len - self.filled).min(len - at);
            for (c, samples) in channels.iter().enumerate() {
                let samples = &samples.as_ref()[at..at + n];
                let state = &mut self.states[c];
                let mut sum = 0.0;
                for &x in samples {
                    let y = self.filter.tick(state, f64::from(x));
                    sum += y * y;
                }
                self.acc[c] += sum;
            }
            at += n;
            self.filled += n;
            if self.filled == self.step_len {
                self.end_step();
            }
        }
    }

    fn end_step(&mut self) {
        let z: f64 = self
            .acc
            .iter()
            .zip(&self.weights)
            .map(|(s, g)| g * s)
            .sum::<f64>()
            / self.step_len as f64;
        self.acc.iter_mut().for_each(|s| *s = 0.0);
        self.filled = 0;
        if self.steps.len() == STEPS_SHORT_TERM {
            self.steps.pop_front();
        }
        self.steps.push_back(z);
        if let Some(m) = self.momentary() {
            self.max_momentary = Some(self.max_momentary.map_or(m, |x| x.max(m)));
            self.blocks.push(self.mean_of_last(STEPS_PER_BLOCK));
        }
        if let Some(s) = self.short_term() {
            self.max_short_term = Some(self.max_short_term.map_or(s, |x| x.max(s)));
        }
    }

    fn mean_of_last(&self, n: usize) -> f64 {
        self.steps.iter().rev().take(n).sum::<f64>() / n as f64
    }

    /// The loudness of the last 400 ms, once that much has been measured (−∞ for silence).
    pub fn momentary(&self) -> Option<f64> {
        (self.steps.len() >= STEPS_PER_BLOCK).then(|| lufs(self.mean_of_last(STEPS_PER_BLOCK)))
    }

    /// The loudness of the last 3 s, once that much has been measured.
    pub fn short_term(&self) -> Option<f64> {
        (self.steps.len() >= STEPS_SHORT_TERM).then(|| lufs(self.mean_of_last(STEPS_SHORT_TERM)))
    }

    /// The highest momentary loudness so far.
    pub fn max_momentary(&self) -> Option<f64> {
        self.max_momentary
    }

    /// The highest short-term loudness so far.
    pub fn max_short_term(&self) -> Option<f64> {
        self.max_short_term
    }

    /// The gated loudness of everything so far; `None` while no 400 ms block is above the
    /// absolute gate.
    pub fn integrated(&self) -> Option<f64> {
        let absolute = libm::pow(10.0, (ABSOLUTE_GATE_LUFS + 0.691) / 10.0);
        let gated_mean = |gate: f64| {
            let (sum, n) = self
                .blocks
                .iter()
                .filter(|&&z| z > gate)
                .fold((0.0, 0usize), |(s, n), z| (s + z, n + 1));
            (n > 0).then_some(sum / n as f64)
        };
        let first = gated_mean(absolute)?;
        let relative = first * libm::pow(10.0, RELATIVE_GATE_LU / 10.0);
        gated_mean(absolute.max(relative)).map(lufs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FS: f64 = 48_000.0;

    fn tone(fs: f64, dbfs: f64, seconds: f64, freq: f64) -> Vec<f32> {
        let amp = libm::pow(10.0, dbfs / 20.0);
        (0..(fs * seconds) as usize)
            .map(|n| (amp * libm::sin(2.0 * PI * freq * n as f64 / fs)) as f32)
            .collect()
    }

    fn stereo(meter: &mut Loudness, samples: &[f32]) {
        // Uneven chunks, so steps straddle calls.
        for chunk in samples.chunks(1001) {
            meter.push(&[chunk, chunk]);
        }
    }

    #[test]
    fn coefficients_at_48k_match_the_table() {
        let k = KWeighting::new(FS);
        let close = |a: f64, b: f64| assert!((a - b).abs() < 1e-8, "{a} vs {b}");
        close(k.shelf.b0, 1.535_124_859_586_97);
        close(k.shelf.b1, -2.691_696_189_406_38);
        close(k.shelf.b2, 1.198_392_810_852_85);
        close(k.shelf.a1, -1.690_659_293_182_41);
        close(k.shelf.a2, 0.732_480_774_215_85);
        close(k.highpass.a1, -1.990_047_454_833_98);
        close(k.highpass.a2, 0.990_072_250_366_21);
    }

    #[test]
    fn tech_3341_cases_1_and_2() {
        for level in [-23.0, -33.0] {
            let mut m = Loudness::new(FS, 2);
            stereo(&mut m, &tone(FS, level, 20.0, 1000.0));
            let i = m.integrated().unwrap();
            assert!((i - level).abs() < 0.1, "{level}: {i}");
            let mom = m.momentary().unwrap();
            assert!((mom - level).abs() < 0.1, "{level}: momentary {mom}");
            let st = m.short_term().unwrap();
            assert!((st - level).abs() < 0.1, "{level}: short-term {st}");
        }
    }

    #[test]
    fn tech_3341_case_4_gates() {
        // −72, −36, −23, −36, −72 dBFS for 20, 10, 60, 10, 20 s: −23 LUFS integrated.
        let mut m = Loudness::new(FS, 2);
        for (level, secs) in [
            (-72.0, 20.0),
            (-36.0, 10.0),
            (-23.0, 60.0),
            (-36.0, 10.0),
            (-72.0, 20.0),
        ] {
            stereo(&mut m, &tone(FS, level, secs, 1000.0));
        }
        let i = m.integrated().unwrap();
        assert!((i + 23.0).abs() < 0.1, "{i}");
        let max = m.max_momentary().unwrap();
        assert!((max + 23.0).abs() < 0.1, "{max}");
    }

    #[test]
    fn mono_reads_3_db_under_the_same_tone_in_stereo() {
        let mut m = Loudness::new(FS, 1);
        m.push(&[tone(FS, -23.0, 5.0, 1000.0)]);
        let i = m.integrated().unwrap();
        assert!((i + 26.0).abs() < 0.1, "{i}");
    }

    #[test]
    fn rate_does_not_change_the_reading() {
        let read = |fs: f64| {
            let mut m = Loudness::new(fs, 2);
            stereo(&mut m, &tone(fs, -20.0, 5.0, 3000.0));
            m.integrated().unwrap()
        };
        let (a, b) = (read(48_000.0), read(44_100.0));
        assert!((a - b).abs() < 0.05, "{a} vs {b}");
    }

    #[test]
    fn silence_has_no_integrated_loudness() {
        let mut m = Loudness::new(FS, 2);
        stereo(&mut m, &vec![0.0; 48_000]);
        assert_eq!(m.integrated(), None);
        assert_eq!(m.momentary(), Some(f64::NEG_INFINITY));
        let short = Loudness::new(FS, 2);
        assert_eq!(short.momentary(), None);
    }
}
