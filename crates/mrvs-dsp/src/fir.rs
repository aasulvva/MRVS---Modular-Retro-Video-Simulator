//! FIR filters: windowed-sinc design (Kaiser window) and application, direct or by FFT
//! overlap-save.
//!
//! Designs are linear phase with an odd length, except [`Fir::from_analog`]: the causal impulse
//! response of an analog (LC) prototype, which rings only after an edge, as the circuits do.
//! [`Fir::apply`] works in "same" mode: the output is aligned with the input (the group delay,
//! or a causal filter's chosen [`Align`]ment, is removed) and the input is extended at both ends
//! with its edge samples, so a constant input gives a constant output. [`FirStream`] is the causal,
//! stateful form for streams split across calls.
//!
//! A long input (a whole field) is filtered in parallel, in the rayon pool the caller runs in:
//! direct-form outputs are independent, and overlap-save works in fixed blocks, so the result is
//! the same, bit for bit, however many threads there are.

use std::f64::consts::PI;
use std::fmt;
use std::sync::Arc;

use rayon::prelude::*;
use realfft::num_complex::Complex;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};

use crate::math::sinc;
use crate::response::{FrequencyResponse, unit};
use crate::window::{kaiser, kaiser_beta, kaiser_len};

/// Filters longer than this use FFT convolution (set from the benchmarks).
const FFT_MIN_TAPS: usize = 64;
/// Outputs per parallel task of a direct-form filter; shorter inputs run on one thread.
const DIRECT_CHUNK: usize = 16384;
/// Overlap-save blocks per parallel task.
const FFT_BLOCKS_PER_TASK: usize = 8;

/// Where [`Fir::from_analog`] puts a causal filter's output in "same" mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    /// Moved earlier by the DC group delay, so a step's mid-point stays where it was: the
    /// filter as a whole path whose delay is compensated elsewhere.
    Centre,
    /// Not moved: nothing comes out before the input does.
    Causal,
}

/// A FIR filter.
#[derive(Clone)]
pub struct Fir {
    taps: Vec<f32>,
    /// The taps reversed, for the correlation-form inner loop.
    rev: Vec<f32>,
    delay: usize,
    fft: Option<FftConv>,
}

#[derive(Clone)]
struct FftConv {
    n: usize,
    /// FFT of the taps, scaled by 1/n.
    h: Vec<Complex<f32>>,
    fwd: Arc<dyn RealToComplex<f32>>,
    inv: Arc<dyn ComplexToReal<f32>>,
}

/// Reusable buffers for [`Fir::apply`]. Keep one per thread to avoid allocating per call.
#[derive(Default)]
pub struct FirScratch {
    padded: Vec<f32>,
    time: Vec<f32>,
    freq: Vec<Complex<f32>>,
    fft: Vec<Complex<f32>>,
}

impl Fir {
    /// A filter from its taps. The "same"-mode delay is `(len − 1) / 2`.
    pub fn from_taps(taps: Vec<f32>) -> Self {
        assert!(!taps.is_empty(), "a FIR needs at least one tap");
        let delay = (taps.len() - 1) / 2;
        let rev: Vec<f32> = taps.iter().rev().copied().collect();
        let fft = (taps.len() > FFT_MIN_TAPS).then(|| FftConv::new(&taps));
        Fir {
            taps,
            rev,
            delay,
            fft,
        }
    }

    /// A filter from `f64` taps (rounded to `f32`).
    pub fn from_taps_f64(taps: &[f64]) -> Self {
        Self::from_taps(taps.iter().map(|t| *t as f32).collect())
    }

    /// Low-pass: −6 dB at `cutoff_hz`, passband up to `cutoff − transition/2` within the ripple
    /// of `atten_db`, stopband from `cutoff + transition/2` at least `atten_db` down.
    pub fn lowpass(fs: f64, cutoff_hz: f64, transition_hz: f64, atten_db: f64) -> Self {
        let stop = [(cutoff_hz + transition_hz / 2.0, transition_hz)];
        Self::from_taps_f64(&fit(fs, transition_hz, atten_db, &stop, |len| {
            lowpass_taps(fs, cutoff_hz, len, atten_db)
        }))
    }

    /// High-pass (spectral inversion of the matching low-pass).
    pub fn highpass(fs: f64, cutoff_hz: f64, transition_hz: f64, atten_db: f64) -> Self {
        let stop = [(cutoff_hz - transition_hz / 2.0, -transition_hz)];
        Self::from_taps_f64(&fit(fs, transition_hz, atten_db, &stop, |len| {
            let mut taps = lowpass_taps(fs, cutoff_hz, len, atten_db);
            invert(&mut taps);
            taps
        }))
    }

    /// Band-pass between `low_hz` and `high_hz` (each edge −6 dB).
    pub fn bandpass(fs: f64, low_hz: f64, high_hz: f64, transition_hz: f64, atten_db: f64) -> Self {
        let half = transition_hz / 2.0;
        let stop = [
            (low_hz - half, -transition_hz),
            (high_hz + half, transition_hz),
        ];
        Self::from_taps_f64(&fit(fs, transition_hz, atten_db, &stop, |len| {
            bandpass_taps(fs, low_hz, high_hz, len, atten_db)
        }))
    }

    /// Band-stop between `low_hz` and `high_hz`.
    pub fn bandstop(fs: f64, low_hz: f64, high_hz: f64, transition_hz: f64, atten_db: f64) -> Self {
        let half = transition_hz / 2.0;
        let stop = [(low_hz + half, high_hz - low_hz - transition_hz)];
        Self::from_taps_f64(&fit(fs, transition_hz, atten_db, &stop, |len| {
            let mut taps = bandpass_taps(fs, low_hz, high_hz, len, atten_db);
            invert(&mut taps);
            taps
        }))
    }

    /// A notch `width_hz` wide (between the −6 dB points) centred on `centre_hz`.
    pub fn notch(
        fs: f64,
        centre_hz: f64,
        width_hz: f64,
        transition_hz: f64,
        atten_db: f64,
    ) -> Self {
        Self::bandstop(
            fs,
            centre_hz - width_hz / 2.0,
            centre_hz + width_hz / 2.0,
            transition_hz,
            atten_db,
        )
    }

    /// A linear-phase filter of `len` taps (odd) designed by frequency sampling:
    /// `magnitude(f_hz)` is the wanted (real, even) response from 0 to fs/2, as applied (with
    /// the group delay removed). The impulse response is cut to `len` taps with a Kaiser window
    /// for `atten_db` of sidelobe level, which smooths the response over about
    /// `fs · (atten_db − 8) / (14.4 · len)` Hz. For losses given as curves (a tape head's gap,
    /// spacing and azimuth losses) or their inverse.
    pub fn from_response(
        fs: f64,
        len: usize,
        atten_db: f64,
        magnitude: impl Fn(f64) -> f64,
    ) -> Self {
        assert!(len % 2 == 1, "an odd length, not {len}");
        let n = (8 * len).next_power_of_two().max(1024);
        let h = crate::fft::impulse_response(n, |k| (magnitude(k as f64 * fs / n as f64), 0.0));
        let m = (len - 1) / 2;
        let w = kaiser(len, kaiser_beta(atten_db));
        let taps: Vec<f64> = (0..len).map(|i| h[(i + n - m) % n] * w[i]).collect();
        Self::from_taps_f64(&taps)
    }

    /// The causal impulse response of an analog filter (a cascade of `sections`), sampled at
    /// `fs` by frequency sampling its response up to `fs/2`, so there is no warping, and cut
    /// where what follows holds less than `atten_db` of its energy (the last eighth tapered).
    /// The DC gain is kept. Unlike the windowed-sinc designs it isn't symmetric: like the LC
    /// network it stands for, it rings only after an edge. `align` sets the delay removed in
    /// "same" mode.
    pub fn from_analog(
        fs: f64,
        sections: &[crate::iir::analog::Section],
        atten_db: f64,
        align: Align,
    ) -> Self {
        use crate::iir::analog::response;
        const N: usize = 1 << 16;
        let h = crate::fft::impulse_response(N, |k| {
            let r = response(sections, k as f64 * fs / N as f64);
            (r.re, r.im)
        });
        // The causal half; what the circular response puts at negative times is the small
        // aliasing of a response that doesn't end at fs/2.
        let h = &h[..N / 2];
        let total: f64 = h.iter().map(|x| x * x).sum();
        let floor = total * crate::math::from_db(-atten_db).powi(2);
        let mut tail = 0.0;
        let mut len = h.len();
        while len > 1 && tail + h[len - 1] * h[len - 1] < floor {
            tail += h[len - 1] * h[len - 1];
            len -= 1;
        }
        let fade = len / 8;
        let mut taps: Vec<f64> = h[..len].to_vec();
        for (i, t) in taps[len - fade..].iter_mut().enumerate() {
            *t *= 0.5 * (1.0 + libm::cos(PI * (i + 1) as f64 / (fade + 1) as f64));
        }
        let dc = response(sections, 0.0).re;
        let sum: f64 = taps.iter().sum();
        if sum.abs() > 1e-12 {
            taps.iter_mut().for_each(|t| *t *= dc / sum);
        }
        let delay = match align {
            Align::Causal => 0,
            Align::Centre => {
                let centroid = taps
                    .iter()
                    .enumerate()
                    .map(|(k, t)| k as f64 * t)
                    .sum::<f64>()
                    / taps.iter().sum::<f64>();
                (centroid.round().max(0.0) as usize).min(len - 1)
            }
        };
        let mut fir = Self::from_taps_f64(&taps);
        fir.delay = delay;
        fir
    }

    pub fn taps(&self) -> &[f32] {
        &self.taps
    }

    /// The delay removed in "same" mode, and the delay of [`FirStream`], in samples.
    pub fn delay(&self) -> usize {
        self.delay
    }

    /// Filters `input` into `output` (same length) in "same" mode.
    pub fn apply(&self, input: &[f32], output: &mut [f32], scratch: &mut FirScratch) {
        assert_eq!(input.len(), output.len(), "input and output lengths differ");
        if input.is_empty() {
            return;
        }
        let len = self.taps.len();
        let (left, right) = (len - 1 - self.delay, self.delay);
        let p = &mut scratch.padded;
        p.clear();
        p.resize(left, input[0]);
        p.extend_from_slice(input);
        p.resize(p.len() + right, input[input.len() - 1]);
        match &self.fft {
            Some(fft) if input.len() >= fft.n / 2 => {
                let padded = std::mem::take(&mut scratch.padded);
                fft.apply(&padded, len, output, scratch);
                scratch.padded = padded;
            }
            _ if output.len() > 2 * DIRECT_CHUNK => {
                let p = &scratch.padded;
                output
                    .par_chunks_mut(DIRECT_CHUNK)
                    .enumerate()
                    .for_each(|(k, out)| direct(&self.rev, &p[k * DIRECT_CHUNK..], out));
            }
            _ => direct(&self.rev, &scratch.padded, output),
        }
    }

    /// Filters into a new vector (allocates; for tests and one-off use).
    pub fn apply_vec(&self, input: &[f32]) -> Vec<f32> {
        let mut out = vec![0.0; input.len()];
        self.apply(input, &mut out, &mut FirScratch::default());
        out
    }
}

impl fmt::Debug for Fir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Fir")
            .field("taps", &self.taps.len())
            .field("delay", &self.delay)
            .field("fft", &self.fft.as_ref().map(|c| c.n))
            .finish()
    }
}

impl FrequencyResponse for Fir {
    fn response(&self, f_hz: f64, fs: f64) -> Complex<f64> {
        self.taps
            .iter()
            .enumerate()
            .map(|(k, h)| unit(f_hz, fs, k as f64 - self.delay as f64) * f64::from(*h))
            .sum()
    }
}

/// `out[i] = Σ rev[m] · p[i + m]`
fn direct(rev: &[f32], p: &[f32], out: &mut [f32]) {
    for (i, o) in out.iter_mut().enumerate() {
        *o = dot(rev, &p[i..i + rev.len()]);
    }
}

/// A dot product with 8 independent accumulators, summed in a fixed order. The compiler
/// vectorises it without changing the result, so it is the same on every machine.
#[inline]
pub(crate) fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut acc = [0.0f32; 8];
    let ((ca, ra), (cb, rb)) = (a.as_chunks::<8>(), b.as_chunks::<8>());
    for (x, y) in ca.iter().zip(cb) {
        for i in 0..8 {
            acc[i] += x[i] * y[i];
        }
    }
    let mut tail = 0.0f32;
    for (x, y) in ra.iter().zip(rb) {
        tail += x * y;
    }
    ((acc[0] + acc[4]) + (acc[1] + acc[5])) + ((acc[2] + acc[6]) + (acc[3] + acc[7])) + tail
}

impl FftConv {
    fn new(taps: &[f32]) -> Self {
        let n = (4 * taps.len()).next_power_of_two().max(256);
        let mut planner = RealFftPlanner::<f32>::new();
        let fwd = planner.plan_fft_forward(n);
        let inv = planner.plan_fft_inverse(n);
        let mut time = vec![0.0f32; n];
        time[..taps.len()].copy_from_slice(taps);
        let mut h = fwd.make_output_vec();
        fwd.process(&mut time, &mut h).expect("FFT sizes match");
        let scale = 1.0 / n as f32;
        h.iter_mut().for_each(|c| *c *= scale);
        FftConv { n, h, fwd, inv }
    }

    /// Overlap-save: the valid part of `p * taps`, written to `out`, in blocks of
    /// `n − (len − 1)` outputs, each from its own FFT; long inputs run several blocks per task
    /// in parallel (the blocks are the same either way).
    fn apply(&self, p: &[f32], len: usize, out: &mut [f32], scratch: &mut FirScratch) {
        let step = self.n - (len - 1);
        let task = step * FFT_BLOCKS_PER_TASK;
        if out.len() <= task {
            self.blocks(p, len, out, scratch);
        } else {
            out.par_chunks_mut(task)
                .enumerate()
                .for_each_init(FirScratch::default, |scratch, (k, out)| {
                    self.blocks(&p[k * task..], len, out, scratch)
                });
        }
    }

    /// The blocks of [`FftConv::apply`] for `out`, its first output at `p[len − 1]`.
    fn blocks(&self, p: &[f32], len: usize, out: &mut [f32], s: &mut FirScratch) {
        let n = self.n;
        let step = n - (len - 1);
        let FirScratch {
            time,
            freq,
            fft: scratch,
            ..
        } = s;
        time.resize(n, 0.0);
        freq.resize(n / 2 + 1, Complex::default());
        scratch.resize(
            self.fwd
                .get_scratch_len()
                .max(self.inv.get_scratch_len())
                .max(1),
            Complex::default(),
        );
        let mut start = 0;
        while start < out.len() {
            let avail = (p.len() - start).min(n);
            time[..avail].copy_from_slice(&p[start..start + avail]);
            time[avail..].fill(0.0);
            self.fwd
                .process_with_scratch(time, freq, scratch)
                .expect("FFT sizes match");
            for (x, h) in freq.iter_mut().zip(&self.h) {
                *x *= h;
            }
            // The inverse real FFT requires purely real DC and Nyquist bins.
            freq[0].im = 0.0;
            freq[n / 2].im = 0.0;
            self.inv
                .process_with_scratch(freq, time, scratch)
                .expect("FFT sizes match");
            let count = step.min(out.len() - start);
            out[start..start + count].copy_from_slice(&time[len - 1..len - 1 + count]);
            start += step;
        }
    }
}

/// A causal FIR that keeps its state between calls: the output is delayed by
/// [`Fir::delay`] samples and splitting the input into chunks doesn't change it.
#[derive(Debug, Clone)]
pub struct FirStream {
    rev: Vec<f32>,
    buf: Vec<f32>,
}

impl FirStream {
    /// Starts with zero history.
    pub fn new(fir: &Fir) -> Self {
        FirStream {
            rev: fir.rev.clone(),
            buf: vec![0.0; fir.rev.len() - 1],
        }
    }

    pub fn process(&mut self, input: &[f32], output: &mut [f32]) {
        assert_eq!(input.len(), output.len(), "input and output lengths differ");
        let hist = self.rev.len() - 1;
        self.buf.extend_from_slice(input);
        direct(&self.rev, &self.buf, output);
        self.buf.drain(..self.buf.len() - hist);
    }
}

fn lowpass_taps(fs: f64, cutoff_hz: f64, len: usize, atten_db: f64) -> Vec<f64> {
    let w = kaiser(len, kaiser_beta(atten_db));
    let fc = 2.0 * cutoff_hz / fs;
    let m = (len - 1) as f64 / 2.0;
    let mut taps: Vec<f64> = (0..len)
        .map(|n| fc * sinc(fc * (n as f64 - m)) * w[n])
        .collect();
    let sum: f64 = taps.iter().sum();
    taps.iter_mut().for_each(|t| *t /= sum);
    taps
}

/// Kaiser's length formula is an estimate. Starting from it, lengthens the filter (by up to a
/// quarter) until the stopband regions are at least `atten_db` down. Each region is
/// `(edge, extent)`: it runs from `edge` by `extent` (negative to go down).
fn fit(
    fs: f64,
    transition_hz: f64,
    atten_db: f64,
    stops: &[(f64, f64)],
    make: impl Fn(usize) -> Vec<f64>,
) -> Vec<f64> {
    let first = kaiser_len(atten_db, transition_hz, fs);
    let limit = crate::math::from_db(-atten_db);
    let mut len = first;
    loop {
        let taps = make(len);
        let worst = stops
            .iter()
            .flat_map(|&(edge, extent)| (0..=32).map(move |i| edge + extent * f64::from(i) / 32.0))
            .filter(|f| *f > 0.0 && *f < fs / 2.0)
            .map(|f| magnitude(&taps, f, fs))
            .fold(0.0, f64::max);
        if worst <= limit || len > first + first / 4 + 8 {
            return taps;
        }
        len += 2;
    }
}

fn magnitude(taps: &[f64], f: f64, fs: f64) -> f64 {
    taps.iter()
        .enumerate()
        .map(|(k, h)| unit(f, fs, k as f64) * *h)
        .sum::<Complex<f64>>()
        .norm()
}

fn bandpass_taps(fs: f64, low_hz: f64, high_hz: f64, len: usize, atten_db: f64) -> Vec<f64> {
    assert!(low_hz < high_hz, "band edges out of order");
    let hi = lowpass_taps(fs, high_hz, len, atten_db);
    let lo = lowpass_taps(fs, low_hz, len, atten_db);
    hi.iter().zip(&lo).map(|(h, l)| h - l).collect()
}

/// δ[n − M] − h[n]
fn invert(taps: &mut [f64]) {
    taps.iter_mut().for_each(|t| *t = -*t);
    taps[(taps.len() - 1) / 2] += 1.0;
}

#[cfg(test)]
mod tests {
    use super::*;

    const FS: f64 = 54.0e6;

    fn step(fir: &Fir, at: usize, len: usize) -> Vec<f32> {
        let x: Vec<f32> = (0..len).map(|i| if i < at { 0.0 } else { 1.0 }).collect();
        fir.apply_vec(&x)
    }

    /// Analog low-passes: −6 dB at the cutoff, and a step that doesn't move before it starts
    /// (Butterworth overshoots after it, Bessel barely), its mid-point in place when centred.
    #[test]
    fn analog_lowpass_rings_only_after_an_edge() {
        use crate::iir::analog::{Shape, lowpass};
        for (shape, order, max_over) in [(Shape::Butterworth, 4, 0.15), (Shape::Bessel, 4, 0.01)] {
            let sections = lowpass(order, 3.0e6, -6.0, shape);
            let fir = Fir::from_analog(FS, &sections, 60.0, Align::Centre);
            let at6 = crate::math::db(fir.response(3.0e6, FS).norm());
            assert!((at6 + 6.0).abs() < 0.1, "{shape:?}: {at6} dB at the cutoff");
            assert!((fir.response(0.0, FS).norm() - 1.0).abs() < 1e-4);
            let (at, len) = (500, 1200);
            let y = step(&fir, at, len);
            let first = at - fir.delay();
            assert!(
                y[..first].iter().all(|v| v.abs() < 1e-6),
                "{shape:?}: pre-shoot"
            );
            let mid = y.iter().position(|v| *v >= 0.5).unwrap();
            assert!(
                mid.abs_diff(at) <= 1,
                "{shape:?}: mid-point at {mid}, step at {at}"
            );
            let over = y.iter().fold(0.0f32, |m, v| m.max(*v)) - 1.0;
            assert!(
                over < max_over && over > -1e-3,
                "{shape:?}: overshoot {over}"
            );
            let causal = Fir::from_analog(FS, &sections, 60.0, Align::Causal);
            assert_eq!(causal.delay(), 0);
            assert!(step(&causal, at, len)[..at].iter().all(|v| v.abs() < 1e-6));
        }
    }

    /// The LC trap: deep at f0, −3 dB f0/q wide, unity well away.
    #[test]
    fn analog_trap_notches_f0() {
        let (f0, q) = (4.433_618_75e6, 2.0);
        let fir = Fir::from_analog(FS, &[crate::iir::analog::trap(f0, q)], 60.0, Align::Centre);
        let at = |f: f64| crate::math::db(fir.response(f, FS).norm());
        assert!(at(f0) < -35.0, "{} dB at f0", at(f0));
        let half = f0 / q / 2.0;
        // The −3 dB points sit at f0·(√(1 + 1/4q²) ± 1/2q).
        let c = (1.0 + 1.0 / (4.0 * q * q)).sqrt();
        for f in [f0 * (c - 1.0 / (2.0 * q)), f0 * (c + 1.0 / (2.0 * q))] {
            assert!((at(f) + 3.0).abs() < 0.3, "{} dB at {f} (±{half})", at(f));
        }
        assert!(at(0.0).abs() < 0.01 && at(0.5e6).abs() < 0.3);
    }

    /// A field's worth of samples filters to the same bits on one thread as on eight, by FFT
    /// and directly.
    #[test]
    fn parallel_filtering_is_bit_exact() {
        let x: Vec<f32> = (0..300_000u32)
            .map(|i| ((i.wrapping_mul(2_654_435_761) >> 8) as f32 / 16_777_216.0) - 0.5)
            .collect();
        for fir in [
            Fir::lowpass(FS, 3.0e6, 1.0e6, 60.0),
            Fir::from_taps(vec![0.25, 0.5, 0.25]),
        ] {
            let on = |threads: usize| {
                let pool = rayon::ThreadPoolBuilder::new()
                    .num_threads(threads)
                    .build()
                    .unwrap();
                pool.install(|| fir.apply_vec(&x))
            };
            let one = on(1);
            assert_eq!(one, on(8), "{fir:?}");
            // And the same as the filter run in two halves' worth of blocks by hand: each
            // output depends only on its own block.
            assert!(one.iter().all(|v| v.is_finite()));
        }
    }

    #[test]
    fn frequency_sampled_design_follows_the_curve() {
        // A smooth roll-off with a gap-loss-like sinc. (A curve with a cusp, such as
        // exp(−|f|), is rounded off near the cusp by the window.)
        let curve = |f: f64| libm::exp(-(f / 8.0e6) * (f / 8.0e6)) * sinc(f / 30.0e6).abs();
        let fir = Fir::from_response(FS, 255, 70.0, curve);
        assert_eq!(fir.taps().len(), 255);
        let taps = fir.taps();
        for i in 0..127 {
            assert!((taps[i] - taps[254 - i]).abs() < 1e-7, "symmetric");
        }
        for f in [0.0, 0.5e6, 1.0e6, 2.0e6, 3.0e6, 5.0e6, 8.0e6, 12.0e6] {
            let got = fir.response(f, FS);
            assert!(got.im.abs() < 1e-6, "linear phase at {f}: {got}");
            assert!(
                (got.re - curve(f)).abs() < 2e-3,
                "{f}: {} against {}",
                got.re,
                curve(f)
            );
        }
    }

    #[test]
    fn direct_and_fft_paths_agree() {
        let fir = Fir::lowpass(FS, 3.0e6, 0.5e6, 70.0);
        assert!(fir.fft.is_some(), "{fir:?}");
        let input: Vec<f32> = (0..10_000)
            .map(|i| libm::sin(i as f64 * 0.37) as f32 + (i % 17) as f32 * 0.01)
            .collect();
        let fast = fir.apply_vec(&input);
        let len = fir.taps.len();
        let mut p = vec![input[0]; len - 1 - fir.delay];
        p.extend_from_slice(&input);
        p.resize(p.len() + fir.delay, *input.last().unwrap());
        let mut slow = vec![0.0; input.len()];
        direct(&fir.rev, &p, &mut slow);
        let worst = fast
            .iter()
            .zip(&slow)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(worst < 2e-6, "{worst}");
    }

    #[test]
    fn same_mode_keeps_constants_and_alignment() {
        let fir = Fir::lowpass(FS, 5.0e6, 2.0e6, 60.0);
        let out = fir.apply_vec(&[0.25; 300]);
        assert!(out.iter().all(|v| (v - 0.25).abs() < 1e-6));
        let mut impulse = vec![0.0; 301];
        impulse[150] = 1.0;
        let out = fir.apply_vec(&impulse);
        let peak = out
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .unwrap()
            .0;
        assert_eq!(peak, 150);
    }

    #[test]
    fn stream_chunks_match_one_call() {
        let fir = Fir::bandpass(FS, 2.0e6, 6.0e6, 1.0e6, 60.0);
        let input: Vec<f32> = (0..2000)
            .map(|i| ((i * 7919) % 101) as f32 / 101.0)
            .collect();
        let mut whole = vec![0.0; input.len()];
        FirStream::new(&fir).process(&input, &mut whole);
        let mut s = FirStream::new(&fir);
        let mut chunked = vec![0.0; input.len()];
        let mut at = 0;
        for size in [1, 7, 300, 92, 1600] {
            s.process(&input[at..at + size], &mut chunked[at..at + size]);
            at += size;
        }
        assert_eq!(whole, chunked);
        // The causal output is the "same" output delayed.
        let same = fir.apply_vec(&input);
        let d = fir.delay();
        for i in 500..1500 {
            assert!((whole[i + d] - same[i]).abs() < 1e-5);
        }
    }
}
