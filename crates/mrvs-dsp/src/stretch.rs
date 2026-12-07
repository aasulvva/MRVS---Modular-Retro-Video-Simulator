//! Changing audio's speed without changing its pitch: WSOLA (waveform-similarity overlap-add,
//! Verhelst and Roelands 1993), streaming and deterministic, for the audio conform (#95).
//!
//! The output is built from Hann-windowed segments of the input, two segments per window
//! length, overlapping by half. Output segment `j` starts at output sample `j·H` and is taken
//! from near input sample `j·H · from / to` (the nominal position, exact in integers, so the
//! output can't drift); within ±H/2 of it, the segment chosen is the one most like the natural
//! continuation of the segment before it (normalised cross-correlation over the overlap, of the
//! channels' sum, so every channel moves together and the stereo image holds). Segments are 20 ms
//! (H = 10 ms): long enough for a voice's lowest pitch, short enough not to echo.

use crate::fir::dot;

/// A streaming time-stretcher over any number of channels. Output sample `n` holds what was
/// near input sample `n · from / to`: `from / to` above 1 speeds the audio up.
#[derive(Debug, Clone)]
pub struct Stretcher {
    from: u64,
    to: u64,
    /// The output hop H: half the window.
    hop: usize,
    /// How far a segment may move from its nominal position, either way.
    tolerance: usize,
    /// Periodic Hann, 2H long: overlapping halves sum to one.
    window: Vec<f32>,
    /// Input history per channel, `input[c][0]` being input sample `base`.
    input: Vec<Vec<f32>>,
    /// The channels' sum, indexed as `input`.
    mix: Vec<f32>,
    base: i64,
    /// The end of the input so far (absolute).
    end: i64,
    /// The overlap-add accumulator per channel, `acc[c][0]` being output sample `acc_base`.
    acc: Vec<Vec<f32>>,
    acc_base: i64,
    /// The next segment.
    frame: i64,
    /// Where the previous segment started in the input.
    prev: Option<i64>,
    /// The first output sample not yet given out.
    next_out: i64,
    /// Scratch: candidate energies.
    energy: Vec<f64>,
}

impl Stretcher {
    /// `channels` channels at `sample_rate`, output sample `n` from near input `n · from / to`
    /// (both above 0). The first input sample given is `first_input`, the first output wanted
    /// `first_output` (0 and 0 from the start of a stream); input before it reads as silence.
    pub fn new(
        channels: usize,
        sample_rate: u32,
        from: u64,
        to: u64,
        first_input: u64,
        first_output: u64,
    ) -> Self {
        assert!(from > 0 && to > 0, "rates must be above 0");
        assert!(channels > 0, "no channels");
        let hop = ((sample_rate as usize + 50) / 100).max(16);
        let window = (0..2 * hop)
            .map(|i| {
                let x = core::f64::consts::PI * i as f64 / hop as f64;
                (0.5 - 0.5 * libm::cos(x)) as f32
            })
            .collect();
        let frame = (first_output as i64).div_euclid(hop as i64) - 1;
        Stretcher {
            from,
            to,
            hop,
            tolerance: hop / 2,
            window,
            input: vec![Vec::new(); channels],
            mix: Vec::new(),
            base: first_input as i64,
            end: first_input as i64,
            acc: vec![Vec::new(); channels],
            acc_base: frame * hop as i64,
            frame,
            prev: None,
            next_out: first_output as i64,
            energy: Vec::new(),
        }
    }

    /// How much input after an output sample its value can depend on, in samples: feed this
    /// much silence after the end to get every output sample of the input.
    pub fn lookahead(&self) -> usize {
        let speed = self.from.div_ceil(self.to) as usize;
        (3 + speed) * self.hop + self.tolerance
    }

    /// Takes the next input samples (one slice per channel, all the same length) and appends
    /// every output sample they complete to `output` (one vector per channel).
    pub fn process(&mut self, input: &[&[f32]], output: &mut [Vec<f32>]) {
        let len = input[0].len();
        assert!(
            input.len() == self.input.len() && input.iter().all(|c| c.len() == len),
            "one slice per channel, all the same length"
        );
        let start = self.mix.len();
        self.mix.resize(start + len, 0.0);
        for (buf, samples) in self.input.iter_mut().zip(input) {
            buf.extend_from_slice(samples);
            for (m, v) in self.mix[start..].iter_mut().zip(*samples) {
                *m += v;
            }
        }
        self.end += len as i64;
        while self.step(output) {}
    }

    /// Input position of output sample `n`, rounded down.
    fn nominal(&self, n: i64) -> i64 {
        (i128::from(n) * i128::from(self.from)).div_euclid(i128::from(self.to)) as i64
    }

    /// `len` samples of `data` (indexed as the input) from `start`, silence outside what's held.
    fn read(&self, data: &[f32], start: i64, out: &mut [f32]) {
        for (i, o) in out.iter_mut().enumerate() {
            let k = start + i as i64 - self.base;
            *o = if k >= 0 && (k as usize) < data.len() {
                data[k as usize]
            } else {
                0.0
            };
        }
    }

    /// Adds the next segment if the input reaches far enough, and gives out what it completes.
    fn step(&mut self, output: &mut [Vec<f32>]) -> bool {
        let (h, d) = (self.hop as i64, self.tolerance as i64);
        let o = self.frame * h;
        let a = self.nominal(o);
        if self.end < a + d + 2 * h {
            return false;
        }
        let s = match self.prev {
            None => a,
            Some(prev) => self.best(prev + h, a),
        };
        let mut seg = vec![0.0f32; 2 * self.hop];
        let at = (o - self.acc_base) as usize;
        for c in 0..self.input.len() {
            self.read(&self.input[c], s, &mut seg);
            let acc = &mut self.acc[c];
            if acc.len() < at + seg.len() {
                acc.resize(at + seg.len(), 0.0);
            }
            for ((v, x), w) in acc[at..].iter_mut().zip(&seg).zip(&self.window) {
                *v += w * x;
            }
        }
        self.prev = Some(s);
        self.frame += 1;
        // Samples before o + H have both their segments now.
        let done = o + h;
        if done > self.next_out {
            let from = (self.next_out - self.acc_base) as usize;
            let to = (done - self.acc_base) as usize;
            for (out, acc) in output.iter_mut().zip(&self.acc) {
                out.extend_from_slice(&acc[from..to]);
            }
            self.next_out = done;
        }
        let drop = (done - self.acc_base) as usize;
        for acc in &mut self.acc {
            acc.drain(..drop);
        }
        self.acc_base = done;
        // Input no later segment reads: before the next template and the next search.
        let keep = (s + h).min(self.nominal(self.frame * h) - d) - 1;
        if keep - self.base > 8192 {
            let n = (keep - self.base) as usize;
            for buf in &mut self.input {
                buf.drain(..n);
            }
            self.mix.drain(..n);
            self.base = keep;
        }
        true
    }

    /// The start within `nominal ± tolerance` whose first H samples are most like those from
    /// `template` on (the channels' sum, normalised cross-correlation). Ties go to the start
    /// nearest the nominal one, then the earlier.
    fn best(&mut self, template: i64, nominal: i64) -> i64 {
        let (h, d) = (self.hop, self.tolerance);
        let mut t = vec![0.0f32; h];
        self.read(&self.mix, template, &mut t);
        let mut region = vec![0.0f32; 2 * d + h];
        self.read(&self.mix, nominal - d as i64, &mut region);
        // Energy of each candidate, sliding.
        self.energy.clear();
        let mut e: f64 = region[..h].iter().map(|v| f64::from(*v).powi(2)).sum();
        self.energy.push(e);
        for i in 1..=2 * d {
            e += f64::from(region[i + h - 1]).powi(2) - f64::from(region[i - 1]).powi(2);
            self.energy.push(e.max(0.0));
        }
        let score = |i: usize| -> f64 {
            let en = self.energy[i];
            if en <= 1e-12 {
                0.0
            } else {
                f64::from(dot(&t, &region[i..i + h])) / libm::sqrt(en)
            }
        };
        let (mut best, mut best_score) = (d, score(d));
        for k in 1..=d {
            for i in [d - k, d + k] {
                let sc = score(i);
                if sc > best_score {
                    (best, best_score) = (i, sc);
                }
            }
        }
        nominal - d as i64 + best as i64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    fn tone(len: usize, f: f64, rate: f64) -> Vec<f32> {
        (0..len)
            .map(|n| (0.5 * libm::sin(TAU * f * n as f64 / rate)) as f32)
            .collect()
    }

    /// The frequency of a tone from its rising zero crossings (interpolated) over `span`.
    fn frequency(x: &[f32], rate: f64, span: core::ops::Range<usize>) -> f64 {
        let crossings: Vec<f64> = (span.start + 1..span.end)
            .filter(|&n| x[n - 1] < 0.0 && x[n] >= 0.0)
            .map(|n| {
                let (a, b) = (f64::from(x[n - 1]), f64::from(x[n]));
                (n - 1) as f64 + a / (a - b)
            })
            .collect();
        let periods = (crossings.len() - 1) as f64;
        periods * rate / (crossings[crossings.len() - 1] - crossings[0])
    }

    fn run(s: &mut Stretcher, input: &[Vec<f32>], chunk: usize, want: usize) -> Vec<Vec<f32>> {
        let mut out = vec![Vec::new(); input.len()];
        let len = input[0].len();
        let mut i = 0;
        while i < len {
            let n = chunk.min(len - i);
            let parts: Vec<&[f32]> = input.iter().map(|c| &c[i..i + n]).collect();
            s.process(&parts, &mut out);
            i += n;
        }
        let silence = vec![0.0f32; s.lookahead()];
        let parts: Vec<&[f32]> = input.iter().map(|_| &silence[..]).collect();
        s.process(&parts, &mut out);
        assert!(out[0].len() >= want, "{} < {want}", out[0].len());
        for c in &mut out {
            c.truncate(want);
        }
        out
    }

    /// 24 → 25 frames/s: a 1 kHz tone stays at 1 kHz, the output is 24/25 as long, and the
    /// stream doesn't depend on how the input is cut up.
    #[test]
    fn speed_up_keeps_pitch() {
        let input = vec![tone(48_000, 1000.0, 48_000.0)];
        let want = 46_080;
        let mut s = Stretcher::new(1, 48_000, 25, 24, 0, 0);
        let whole = run(&mut s, &input, 48_000, want);
        let f = frequency(&whole[0], 48_000.0, 2000..44_000);
        assert!((f - 1000.0).abs() < 0.5, "{f}");
        let mut s = Stretcher::new(1, 48_000, 25, 24, 0, 0);
        assert_eq!(run(&mut s, &input, 1920, want), whole);
        // The level holds (no comb from badly matched segments).
        let peak = whole[0][2000..44_000]
            .iter()
            .fold(0.0f32, |m, v| m.max(v.abs()));
        assert!((0.47..0.53).contains(&peak), "{peak}");
    }

    /// 25 → 24: slowing down, the same.
    #[test]
    fn slow_down_keeps_pitch() {
        let input = vec![tone(48_000, 1000.0, 48_000.0)];
        let mut s = Stretcher::new(1, 48_000, 24, 25, 0, 0);
        let out = run(&mut s, &input, 960, 50_000);
        let f = frequency(&out[0], 48_000.0, 2000..48_000);
        assert!((f - 1000.0).abs() < 0.5, "{f}");
    }

    /// A click comes out where its nominal position puts it, within 10 ms (a segment's
    /// tolerance and the stretch within it), whether the stream starts at the beginning or
    /// part-way; both channels move together.
    #[test]
    fn clicks_stay_in_place() {
        let rate = 48_000.0;
        let mut left = tone(96_000, 220.0, rate);
        for v in &mut left {
            *v *= 0.1;
        }
        let at = 60_000;
        left[at] = 1.0;
        let right: Vec<f32> = left.iter().map(|v| 0.5 * v).collect();
        let (from, to) = (30_000, 25_025); // 25 → 29.97
        let want = (at as u64 * to / from) as i64;
        for (first_in, first_out) in [(0u64, 0u64), (24_000, 20_020)] {
            let input = vec![
                left[first_in as usize..].to_vec(),
                right[first_in as usize..].to_vec(),
            ];
            let mut s = Stretcher::new(2, 48_000, from, to, first_in, first_out);
            let out = run(&mut s, &input, 1601, 60_000);
            let peak = (0..out[0].len())
                .max_by(|&a, &b| out[0][a].abs().total_cmp(&out[0][b].abs()))
                .unwrap() as i64
                + first_out as i64;
            assert!((peak - want).abs() <= 480, "{peak} vs {want}");
            assert!(out[0].iter().zip(&out[1]).all(|(l, r)| 0.5 * l == *r));
        }
    }

    /// Silence stays silent and the same input gives the same output.
    #[test]
    fn silence_and_determinism() {
        let input = vec![vec![0.0f32; 10_000]];
        let mut s = Stretcher::new(1, 32_000, 25, 24, 0, 0);
        let out = run(&mut s, &input, 999, 9_000);
        assert!(out[0].iter().all(|v| *v == 0.0));
        let input = vec![tone(20_000, 333.0, 32_000.0)];
        let a = run(
            &mut Stretcher::new(1, 32_000, 24, 25, 0, 0),
            &input,
            512,
            20_000,
        );
        let b = run(
            &mut Stretcher::new(1, 32_000, 24, 25, 0, 0),
            &input,
            777,
            20_000,
        );
        assert_eq!(a, b);
    }
}
