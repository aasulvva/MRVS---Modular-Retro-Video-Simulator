//! Band-limited interpolation: reading a signal at any fractional position (time-base error,
//! fractional delays) and arbitrary-ratio resampling.
//!
//! The kernel is a Kaiser-windowed sinc (40 taps, ~90 dB), tabulated at 512 phases per sample
//! with linear interpolation between phases. Each output is normalised by the sum of its weights,
//! so DC passes exactly. Positions outside the input read the edge samples.
//!
//! [`RateConverter`] streams a signal from one integer rate to another (audio's 44.1 → 48 kHz),
//! with the positions in exact integers so the output never drifts.

use crate::fir::dot;
use crate::math::{bessel_i0, sinc};
use crate::window::kaiser_beta;

/// Half the kernel length: how far the kernel reaches each side of a position, in samples.
pub const HALF: usize = 20;
const PHASES: usize = 512;

/// Taps per kernel.
const TAPS: usize = 2 * HALF;

/// A band-limited interpolator. Cheap to share between threads.
#[derive(Debug, Clone)]
pub struct Interpolator {
    /// The kernel by phase: row `r`, column `c` holds kernel(u) at
    /// u = (c·PHASES + r)/PHASES − HALF, for rows 0 ..= PHASES + 1. The taps for one position
    /// are two contiguous rows, which vectorises.
    rows: Vec<f32>,
    /// The sum of each row (so a position's weight sum is one interpolation, not 40 additions).
    sums: Vec<f32>,
}

fn kernel(i: usize, beta: f64, norm: f64) -> f32 {
    let u = i as f64 / PHASES as f64 - HALF as f64;
    let x = u / HALF as f64;
    if x.abs() >= 1.0 {
        0.0
    } else {
        (sinc(u) * bessel_i0(beta * libm::sqrt(1.0 - x * x)) / norm) as f32
    }
}

impl Default for Interpolator {
    fn default() -> Self {
        Self::new()
    }
}

impl Interpolator {
    pub fn new() -> Self {
        let beta = kaiser_beta(90.0);
        let norm = bessel_i0(beta);
        let rows = (0..PHASES + 2)
            .flat_map(|r| (0..TAPS).map(move |c| kernel(c * PHASES + r, beta, norm)))
            .collect::<Vec<f32>>();
        let sums = rows
            .as_chunks::<TAPS>()
            .0
            .iter()
            .map(|r| r.iter().map(|v| f64::from(*v)).sum::<f64>() as f32)
            .collect();
        Interpolator { rows, sums }
    }

    /// kernel(u) at u = i/PHASES − HALF, for any `i` (0 outside the kernel).
    fn at(&self, i: usize) -> f32 {
        let (c, r) = (i / PHASES, i % PHASES);
        if c < TAPS {
            self.rows[r * TAPS + c]
        } else {
            0.0
        }
    }

    /// The input's value at position `t` (in samples), band-limited to the input's Nyquist
    /// frequency.
    pub fn sample_at(&self, input: &[f32], t: f64) -> f32 {
        let (first, w, sum) = self.weights(t);
        let last = first + 2 * HALF as i64 - 1;
        let value = if first >= 0 && (last as usize) < input.len() {
            dot(&w, &input[first as usize..=last as usize])
        } else {
            let edge = |k: i64| input[k.clamp(0, input.len() as i64 - 1) as usize];
            w.iter()
                .enumerate()
                .map(|(j, wj)| wj * edge(first + j as i64))
                .sum()
        };
        value / sum
    }

    /// The kernel around position `t`: the index of the first tap, the `2·HALF` weights (for
    /// samples `first ..= first + 2·HALF − 1`) and their sum.
    pub fn weights(&self, t: f64) -> (i64, [f32; TAPS], f32) {
        let k0 = libm::floor(t);
        let frac = (t - k0) as f32;
        let g = PHASES as f32 * (1.0 - frac); // in (0, PHASES]
        let ig = (g as usize).min(PHASES);
        let fg = g - ig as f32;
        let lo = &self.rows[ig * TAPS..(ig + 1) * TAPS];
        let hi = &self.rows[(ig + 1) * TAPS..(ig + 2) * TAPS];
        let mut w = [0.0f32; TAPS];
        for ((wj, a), b) in w.iter_mut().zip(lo).zip(hi) {
            *wj = a + fg * (b - a);
        }
        let (sa, sb) = (self.sums[ig], self.sums[ig + 1]);
        let sum = sa + fg * (sb - sa);
        (k0 as i64 - HALF as i64 + 1, w, sum)
    }

    /// The input's value at `t`, band-limited to `bandwidth` × the input's Nyquist frequency
    /// (`bandwidth` in (0, 1]; below 1 for decimation).
    pub fn sample_at_bw(&self, input: &[f32], t: f64, bandwidth: f64) -> f32 {
        if bandwidth >= 1.0 {
            return self.sample_at(input, t);
        }
        let reach = HALF as f64 / bandwidth;
        let first = libm::ceil(t - reach) as i64;
        let last = libm::floor(t + reach) as i64;
        let (mut acc, mut sum) = (0.0f32, 0.0f32);
        for k in first..=last {
            let u = (k as f64 - t) * bandwidth;
            let pos = (u + HALF as f64) * PHASES as f64;
            if pos < 0.0 {
                continue;
            }
            let i = pos as usize;
            let f = (pos - i as f64) as f32;
            let (a, b) = (self.at(i), self.at(i + 1));
            let w = a + f * (b - a);
            acc += w * input[k.clamp(0, input.len() as i64 - 1) as usize];
            sum += w;
        }
        acc / sum
    }

    /// Resamples: `output[j]` is the input at `start + j / ratio`, where `ratio` is the output
    /// rate over the input rate. Decimating (`ratio < 1`) band-limits to the output's Nyquist.
    pub fn resample(&self, input: &[f32], ratio: f64, start: f64, output: &mut [f32]) {
        let bw = ratio.min(1.0);
        for (j, o) in output.iter_mut().enumerate() {
            *o = self.sample_at_bw(input, start + j as f64 / ratio, bw);
        }
    }

    /// `output[i]` is the input at `i − delay` (a positive delay shifts the signal later).
    pub fn fractional_delay(&self, input: &[f32], delay: f64, output: &mut [f32]) {
        for (i, o) in output.iter_mut().enumerate() {
            *o = self.sample_at(input, i as f64 - delay);
        }
    }

    /// `output[i]` is the input at `position(i)` (for time-base error and jitter).
    pub fn warp(&self, input: &[f32], position: impl Fn(usize) -> f64, output: &mut [f32]) {
        for (i, o) in output.iter_mut().enumerate() {
            *o = self.sample_at(input, position(i));
        }
    }
}

/// Streams a signal from one integer sample rate to another, as audio is converted: output
/// sample `n` is the input at `n · from / to`, a position kept in exact integers, so the output
/// has exactly `⌈len · to / from⌉` samples whatever the blocks it comes in, and never drifts.
/// The input is zero before its first sample and after its last (audio, not a held level).
/// Decimating band-limits to the output's Nyquist frequency. Equal rates copy the samples.
#[derive(Debug, Clone)]
pub struct RateConverter {
    interp: Interpolator,
    from: u64,
    to: u64,
    bandwidth: f64,
    /// How far the kernel reaches each side, in input samples.
    reach: i64,
    /// Input history, `buf[0]` being input sample `base` (before the first sample: zeros).
    buf: Vec<f32>,
    base: i64,
    /// The end of the input so far, as an absolute sample index.
    received: u64,
    /// The next output sample.
    next: u64,
}

impl RateConverter {
    /// From `from` Hz to `to` Hz (both above 0).
    pub fn new(from: u32, to: u32) -> Self {
        Self::starting_at(u64::from(from), u64::from(to), 0, 0)
    }

    /// A stream joined part-way (a ranged render): output sample `n` is still the input at
    /// `n · from / to`, counted from the start of the whole stream, but the first input sample
    /// given is `first_input` and the first output wanted is `first_output`. Input before
    /// `first_input` reads as zeros. `from` and `to` are any positive integers in the rates'
    /// ratio (block rates' numerators and denominators, say).
    pub fn starting_at(from: u64, to: u64, first_input: u64, first_output: u64) -> Self {
        assert!(from > 0 && to > 0, "rates must be above 0");
        let g = gcd(from, to);
        let (from, to) = (from / g, to / g);
        let bandwidth = (to as f64 / from as f64).min(1.0);
        let reach = libm::ceil(HALF as f64 / bandwidth) as i64 + 1;
        RateConverter {
            interp: Interpolator::new(),
            from,
            to,
            bandwidth,
            reach,
            buf: vec![0.0; reach as usize],
            base: first_input as i64 - reach,
            received: first_input,
            next: first_output,
        }
    }

    /// Whether the rates are equal (the samples are copied).
    pub fn is_identity(&self) -> bool {
        self.from == self.to
    }

    /// The output length for `len` input samples.
    pub fn output_len(&self, len: u64) -> u64 {
        ((u128::from(len) * u128::from(self.to)).div_ceil(u128::from(self.from))) as u64
    }

    /// Takes the next input samples and appends every output sample they complete.
    pub fn process(&mut self, input: &[f32], output: &mut Vec<f32>) {
        self.received += input.len() as u64;
        if self.is_identity() {
            output.extend_from_slice(input);
            self.next += input.len() as u64;
            return;
        }
        self.buf.extend_from_slice(input);
        self.emit(output, self.received as i64, u64::MAX);
    }

    /// Appends the rest of the output, the input being over.
    pub fn finish(&mut self, output: &mut Vec<f32>) {
        let total = self.output_len(self.received);
        if self.is_identity() {
            return;
        }
        let end = self.received as i64 + self.reach + 1;
        self.buf.resize((end - self.base) as usize, 0.0);
        self.emit(output, end, total);
    }

    /// Input sample position of output `n`: its whole part and fraction.
    fn position(&self, n: u64) -> (i64, f64) {
        let p = u128::from(n) * u128::from(self.from);
        let to = u128::from(self.to);
        ((p / to) as i64, (p % to) as f64 / self.to as f64)
    }

    /// Outputs while their kernels lie before `available` (input samples) and below `limit`,
    /// then drops history no later output needs.
    fn emit(&mut self, output: &mut Vec<f32>, available: i64, limit: u64) {
        while self.next < limit {
            let (q, f) = self.position(self.next);
            if q + self.reach >= available {
                break;
            }
            let t = (q - self.base) as f64 + f;
            output.push(self.interp.sample_at_bw(&self.buf, t, self.bandwidth));
            self.next += 1;
        }
        let (q, _) = self.position(self.next);
        let keep = q - self.reach - 1;
        if keep - self.base > 4096 {
            self.buf.drain(..(keep - self.base) as usize);
            self.base = keep;
        }
    }
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::response::snr_db;
    use std::f64::consts::PI;

    fn tone(len: usize, f: f64, shift: f64) -> Vec<f32> {
        (0..len)
            .map(|n| libm::sin(2.0 * PI * f * (n as f64 - shift) + 0.3) as f32)
            .collect()
    }

    #[test]
    fn fractional_delay_is_accurate_to_0_4_fs() {
        let ip = Interpolator::new();
        for f in [0.01, 0.2, 0.4] {
            for d in [0.37, -2.5, 13.001] {
                let input = tone(4000, f, 0.0);
                let mut out = vec![0.0; 4000];
                ip.fractional_delay(&input, d, &mut out);
                let want = tone(4000, f, d);
                let snr = snr_db(&want, &out, 200..3800);
                assert!(snr > 80.0, "f={f} d={d}: {snr} dB");
            }
        }
    }

    #[test]
    fn delay_then_advance_restores() {
        let ip = Interpolator::new();
        let input = tone(3000, 0.13, 0.0);
        let (mut a, mut b) = (vec![0.0; 3000], vec![0.0; 3000]);
        ip.fractional_delay(&input, 0.731, &mut a);
        ip.fractional_delay(&a, -0.731, &mut b);
        assert!(snr_db(&input, &b, 100..2900) > 80.0);
        // Integer positions read the samples exactly (up to rounding).
        ip.fractional_delay(&input, 3.0, &mut a);
        assert!((a[1000] - input[997]).abs() < 1e-6);
    }

    #[test]
    fn small_ratio_change() {
        let ip = Interpolator::new();
        let ratio = 1.0001;
        let input = tone(20_000, 0.05, 0.0);
        let mut out = vec![0.0; 19_000];
        ip.resample(&input, ratio, 0.0, &mut out);
        let want: Vec<f32> = (0..19_000)
            .map(|j| libm::sin(2.0 * PI * 0.05 * (j as f64 / ratio) + 0.3) as f32)
            .collect();
        assert!(snr_db(&want, &out, 200..18_800) > 80.0);
    }

    #[test]
    fn decimation_suppresses_aliases() {
        let ip = Interpolator::new();
        // 0.375 cycles/sample is above the output Nyquist (0.25) after halving the rate.
        let input = tone(8000, 0.375, 0.0);
        let mut out = vec![0.0; 3900];
        ip.resample(&input, 0.5, 0.0, &mut out);
        let peak = out[100..3800].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak < 1e-3, "{peak}");
        // A tone inside the band survives.
        let input = tone(8000, 0.1, 0.0);
        ip.resample(&input, 0.5, 0.0, &mut out);
        let want: Vec<f32> = (0..3900)
            .map(|j| libm::sin(2.0 * PI * 0.1 * (2 * j) as f64 + 0.3) as f32)
            .collect();
        assert!(snr_db(&want, &out, 100..3800) > 60.0);
    }

    #[test]
    fn edges_extend() {
        let ip = Interpolator::new();
        let v = ip.sample_at(&[0.5; 10], -3.3);
        assert!((v - 0.5).abs() < 1e-6);
    }

    /// 44.1 → 48 kHz: a tone comes through clean, and the length is exact however the input is
    /// cut up.
    #[test]
    fn rate_converter_streams_exactly() {
        let input: Vec<f32> = (0..44_100)
            .map(|n| (0.5 * libm::sin(2.0 * PI * 1000.0 * n as f64 / 44_100.0)) as f32)
            .collect();
        let mut whole = Vec::new();
        let mut c = RateConverter::new(44_100, 48_000);
        c.process(&input, &mut whole);
        c.finish(&mut whole);
        assert_eq!(whole.len(), 48_000);
        let mut parts = Vec::new();
        let mut c = RateConverter::new(44_100, 48_000);
        for chunk in input.chunks(1001) {
            c.process(chunk, &mut parts);
        }
        c.finish(&mut parts);
        assert_eq!(parts, whole);
        let want: Vec<f32> = (0..48_000)
            .map(|n| (0.5 * libm::sin(2.0 * PI * 1000.0 * n as f64 / 48_000.0)) as f32)
            .collect();
        assert!(snr_db(&want, &whole, 100..47_900) > 80.0);
        // A day's worth comes out at exactly a day's length.
        assert_eq!(c.output_len(44_100 * 86_400), 48_000 * 86_400);
        assert_eq!(c.output_len(1), 2);
    }

    /// A stream joined part-way (ratios given as block rates, 25 → 24000/1001) matches the
    /// whole stream once the kernel has passed the join.
    #[test]
    fn rate_converter_joins_part_way() {
        let input: Vec<f32> = (0..20_000)
            .map(|n| libm::sin(0.01 * n as f64) as f32)
            .collect();
        let (from, to) = (24_000, 25_025);
        let mut whole = Vec::new();
        let mut c = RateConverter::starting_at(from, to, 0, 0);
        c.process(&input, &mut whole);
        let (first_in, first_out) = (9_600, 10_010);
        let mut part = Vec::new();
        let mut c = RateConverter::starting_at(from, to, first_in, first_out);
        for chunk in input[first_in as usize..].chunks(333) {
            c.process(chunk, &mut part);
        }
        let skip = 2 * HALF;
        let at = first_out as usize + skip;
        assert_eq!(part[skip..], whole[at..at + part.len() - skip]);
    }

    /// 48 → 32 kHz keeps what fits and suppresses what doesn't; equal rates copy.
    #[test]
    fn rate_converter_decimates_and_copies() {
        let tone = |f: f64| -> Vec<f32> {
            (0..48_000)
                .map(|n| libm::sin(2.0 * PI * f * n as f64 / 48_000.0) as f32)
                .collect()
        };
        let mut out = Vec::new();
        let mut c = RateConverter::new(48_000, 32_000);
        c.process(&tone(20_000.0), &mut out);
        c.finish(&mut out);
        assert_eq!(out.len(), 32_000);
        let peak = out[200..31_800].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak < 1e-3, "{peak}");
        let input = tone(997.0);
        let mut same = Vec::new();
        let mut c = RateConverter::new(48_000, 48_000);
        c.process(&input, &mut same);
        c.finish(&mut same);
        assert_eq!(same, input);
    }
}
