//! Delay lines: integer and fractional, with helpers for line (1H/2H) delays and the PAL decoder's
//! glass delay line.

use crate::resample::{HALF, Interpolator};

/// The PAL colour subcarrier, 4 433 618.75 Hz (ITU-R BT.470).
pub const PAL_FSC_HZ: f64 = 4_433_618.75;

/// A delay of `lines` lines of `line_s` seconds, in samples at `fs`.
pub fn line_delay(fs: f64, line_s: f64, lines: u32) -> f64 {
    fs * line_s * f64::from(lines)
}

/// The two delays a PAL decoder's line delay can have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PalDelay {
    /// Exactly one line, 64 µs.
    Exact64us,
    /// 283.5 subcarrier cycles (≈ 63.943 µs), as real glass delay lines are cut: about a quarter
    /// cycle short of a line, so the delayed and direct chroma add in the right phase.
    Cycles283_5,
}

/// The PAL delay in samples at `fs`.
pub fn pal_delay(fs: f64, kind: PalDelay) -> f64 {
    match kind {
        PalDelay::Exact64us => fs * 64e-6,
        PalDelay::Cycles283_5 => fs * 283.5 / PAL_FSC_HZ,
    }
}

/// A streaming integer delay (zeros before the first input).
#[derive(Debug, Clone)]
pub struct DelayLine {
    buf: Vec<f32>,
    pos: usize,
}

impl DelayLine {
    pub fn new(delay: usize) -> Self {
        DelayLine {
            buf: vec![0.0; delay],
            pos: 0,
        }
    }

    pub fn process(&mut self, input: &[f32], output: &mut [f32]) {
        assert_eq!(input.len(), output.len(), "input and output lengths differ");
        if self.buf.is_empty() {
            output.copy_from_slice(input);
            return;
        }
        for (x, o) in input.iter().zip(output.iter_mut()) {
            *o = std::mem::replace(&mut self.buf[self.pos], *x);
            self.pos = (self.pos + 1) % self.buf.len();
        }
    }
}

/// A streaming fractional delay (band-limited interpolation; zeros before the first input).
///
/// The delay must be at least [`FractionalDelayLine::MIN_DELAY`] samples, so the interpolation
/// kernel never needs input that hasn't arrived yet; then splitting the input into chunks doesn't
/// change the output. For shorter delays, use [`Interpolator::fractional_delay`] on whole blocks.
#[derive(Debug, Clone)]
pub struct FractionalDelayLine {
    delay: f64,
    interp: Interpolator,
    /// Past input, long enough to cover the delay plus the interpolation kernel.
    history: Vec<f32>,
    work: Vec<f32>,
}

impl FractionalDelayLine {
    /// The shortest delay a stream supports, in samples.
    pub const MIN_DELAY: f64 = HALF as f64;

    pub fn new(delay: f64) -> Self {
        assert!(
            delay >= Self::MIN_DELAY,
            "a streaming fractional delay must be at least {} samples",
            Self::MIN_DELAY
        );
        let keep = libm::ceil(delay) as usize + 64;
        FractionalDelayLine {
            delay,
            interp: Interpolator::new(),
            history: vec![0.0; keep],
            work: Vec::new(),
        }
    }

    pub fn delay(&self) -> f64 {
        self.delay
    }

    pub fn process(&mut self, input: &[f32], output: &mut [f32]) {
        assert_eq!(input.len(), output.len(), "input and output lengths differ");
        let keep = self.history.len();
        self.work.clear();
        self.work.extend_from_slice(&self.history);
        self.work.extend_from_slice(input);
        // Every position is at least MIN_DELAY behind the newest sample, so the kernel only
        // reads real samples (history covers the past side).
        for (i, o) in output.iter_mut().enumerate() {
            *o = self
                .interp
                .sample_at(&self.work, (keep + i) as f64 - self.delay);
        }
        let start = self.work.len() - keep;
        self.history.copy_from_slice(&self.work[start..]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_delay_streams() {
        let mut d = DelayLine::new(3);
        let mut out = [0.0; 5];
        d.process(&[1.0, 2.0, 3.0, 4.0, 5.0], &mut out);
        assert_eq!(out, [0.0, 0.0, 0.0, 1.0, 2.0]);
        d.process(&[6.0, 7.0, 8.0, 9.0, 10.0], &mut out);
        assert_eq!(out, [3.0, 4.0, 5.0, 6.0, 7.0]);
    }

    #[test]
    fn pal_delays() {
        let fs = 4.0 * PAL_FSC_HZ;
        assert!((pal_delay(fs, PalDelay::Cycles283_5) - 1134.0).abs() < 1e-9);
        assert!((pal_delay(13.5e6, PalDelay::Exact64us) - 864.0).abs() < 1e-9);
        // A quarter cycle (and a little) short of one line.
        let short = (64e-6 - 283.5 / PAL_FSC_HZ) * PAL_FSC_HZ;
        assert!((short - 0.25).abs() < 0.01, "{short}");
        assert!((line_delay(13.5e6, 64e-6, 2) - 1728.0).abs() < 1e-9);
    }

    #[test]
    fn fractional_delay_streams_like_one_block() {
        let input: Vec<f32> = (0..4000)
            .map(|n| libm::sin(n as f64 * 0.21) as f32)
            .collect();
        let mut whole = vec![0.0; 4000];
        FractionalDelayLine::new(20.37).process(&input, &mut whole);
        let mut d = FractionalDelayLine::new(20.37);
        let mut parts = vec![0.0; 4000];
        for (a, b) in [(0, 1000), (1000, 1001), (1001, 4000)] {
            d.process(&input[a..b], &mut parts[a..b]);
        }
        assert_eq!(whole, parts);
        let ip = Interpolator::new();
        for (i, got) in whole.iter().enumerate().take(3900).skip(100) {
            let want = ip.sample_at(&input, i as f64 - 20.37);
            assert!((got - want).abs() < 1e-5, "{i}");
        }
    }

    #[test]
    #[should_panic(expected = "at least")]
    fn short_streaming_delays_are_rejected() {
        FractionalDelayLine::new(3.5);
    }
}
