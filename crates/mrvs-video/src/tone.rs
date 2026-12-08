//! Audio test signals for the pattern sources' `audio` output ("bars and tone").
//!
//! Every tone is a pure function of the sample's index from the start of the stream (and, for
//! noise, a seed), so a ranged render carries the same samples as the whole run, and blocks can
//! be made in any order. Levels are in full-scale units (a sine of peak 1.0 is 0 dBFS, as
//! [`mrvs_core::signal::audio`] has it); noise and the multitone have the r.m.s. of a sine at the
//! level set.
//!
//! The sync beep goes with the flash pattern: [`Flash`] picks the units that flash, and the beep
//! fills exactly those units' blocks, so the beep's first sample and the flash's unit start
//! together.

use core::f64::consts::{PI, SQRT_2, TAU};

/// Which units of a stream at `rate` units/s flash (and beep): the first unit starting at or
/// after each multiple of `period_s`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Flash {
    pub period_s: f64,
}

impl Flash {
    /// The unit of the `m`-th flash.
    pub fn unit(&self, m: u64, rate: f64) -> u64 {
        (m as f64 * self.period_s * rate - 1e-6).ceil().max(0.0) as u64
    }

    /// Whether unit `k` flashes.
    pub fn is_flash(&self, k: u64, rate: f64) -> bool {
        let per = self.period_s * rate;
        if per < 1.0 {
            return true;
        }
        let m = (k as f64 / per + 1e-9).floor() as u64;
        self.unit(m, rate) == k
    }
}

/// The octave-band centres of the multitone (ISO 266), those below 0.45 of the sample rate kept.
pub const MULTITONE_HZ: [f64; 10] = [
    31.5, 63.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];

/// The multitone's frequencies at `sample_rate`.
pub fn multitone_hz(sample_rate: f64) -> Vec<f64> {
    MULTITONE_HZ
        .into_iter()
        .filter(|&f| f < 0.45 * sample_rate)
        .collect()
}

/// Octave terms of the pink-noise generator: the slowest is held for 2048 samples, so the noise
/// is pink from about 10 Hz at 48 kHz.
const PINK_OCTAVES: u32 = 12;

/// An audio test signal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Tone {
    /// A steady sine on every channel.
    LineUp { hz: f64 },
    /// EBU Tech 3304 stereo ident: the sine on both channels, the left one off for 250 ms every
    /// 3 s.
    EbuIdent { hz: f64 },
    /// BBC GLITS: the sine on both channels in a 4 s cycle, the left off for 0–250 ms, the right
    /// for 500–750 ms and 1000–1250 ms.
    Glits { hz: f64 },
    /// A logarithmic sweep from `start_hz` to `end_hz` over `period_s`, then again.
    Sweep {
        start_hz: f64,
        end_hz: f64,
        period_s: f64,
    },
    /// The octave-band centres ([`multitone_hz`]) at once, each on a whole number of cycles in 2 s,
    /// their phases spread by Schroeder's formula (a crest factor of about 3.5, against 4.5 in
    /// phase).
    Multitone,
    /// White Gaussian noise.
    White,
    /// Pink noise (−3 dB per octave), by Voss and McCartney's sum of held random values.
    Pink,
    /// The sine for the whole of each flashing unit ([`Flash`]), starting at zero phase with the
    /// unit; silence otherwise. A period of 1 s gives countdown beeps.
    Beep { hz: f64 },
}

/// Which samples [`Tone::fill`] makes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Span {
    /// 0 left, 1 right.
    pub channel: usize,
    /// The first sample's index from the start of the stream.
    pub first: u64,
    /// The channel's noise seed.
    pub seed: u64,
    /// Whether the block is a flashing unit's (for the beep).
    pub on: bool,
}

impl Tone {
    /// Fills `out` with the samples of `span` at `level` (a sine's peak, full scale 1.0) and `fs`
    /// samples/s.
    pub fn fill(&self, span: Span, fs: f64, level: f64, out: &mut [f32]) {
        let Span {
            channel,
            first,
            seed,
            on,
        } = span;
        let n = |i: usize| first + i as u64;
        match *self {
            Tone::LineUp { hz } => {
                for (i, o) in out.iter_mut().enumerate() {
                    *o = (level * sine(n(i), hz, fs)) as f32;
                }
            }
            Tone::EbuIdent { hz } | Tone::Glits { hz } => {
                let (cycle, gaps): (f64, &[(f64, f64)]) = match (self, channel) {
                    (Tone::EbuIdent { .. }, 0) => (3.0, &[(0.0, 0.25)]),
                    (Tone::EbuIdent { .. }, _) => (3.0, &[]),
                    (_, 0) => (4.0, &[(0.0, 0.25)]),
                    _ => (4.0, &[(0.5, 0.75), (1.0, 1.25)]),
                };
                let period = (cycle * fs).round() as u64;
                for (i, o) in out.iter_mut().enumerate() {
                    let t = (n(i) % period) as f64 / fs;
                    let gap = gaps.iter().any(|&(a, b)| t >= a && t < b);
                    *o = if gap {
                        0.0
                    } else {
                        (level * sine(n(i), hz, fs)) as f32
                    };
                }
            }
            Tone::Sweep {
                start_hz,
                end_hz,
                period_s,
            } => {
                let period = (period_s * fs).round().max(1.0) as u64;
                let ratio = end_hz / start_hz;
                let k = libm::log(ratio);
                for (i, o) in out.iter_mut().enumerate() {
                    let t = (n(i) % period) as f64 / fs;
                    let phase = if k.abs() < 1e-12 {
                        start_hz * t
                    } else {
                        start_hz * period_s / k * (libm::exp(k * t / period_s) - 1.0)
                    };
                    *o = (level * libm::sin(TAU * phase.fract())) as f32;
                }
            }
            Tone::Multitone => {
                let freqs = multitone_hz(fs);
                let count = freqs.len() as f64;
                let each = level / libm::sqrt(count);
                let phases: Vec<f64> = (0..freqs.len())
                    .map(|j| -PI * (j * (j + 1)) as f64 / count)
                    .collect();
                for (i, o) in out.iter_mut().enumerate() {
                    let t = n(i) as f64 / fs;
                    let v: f64 = freqs
                        .iter()
                        .zip(&phases)
                        .map(|(&f, &p)| libm::cos(TAU * (f * t).fract() + p))
                        .sum();
                    *o = (each * v) as f32;
                }
            }
            Tone::White => {
                let sigma = level / SQRT_2;
                for (i, o) in out.iter_mut().enumerate() {
                    let h = mix(seed ^ n(i));
                    let u1 = ((h >> 11) + 1) as f64 / 9_007_199_254_740_992.0;
                    let u2 = (mix(h) >> 11) as f64 / 9_007_199_254_740_992.0;
                    let g = libm::sqrt(-2.0 * libm::log(u1)) * libm::cos(TAU * u2);
                    *o = (sigma * g) as f32;
                }
            }
            Tone::Pink => {
                // Each octave term is uniform in [−1, 1) (variance 1/3), held for 2^k samples,
                // the terms' changes staggered so no two octaves change at the same sample.
                let scale = level / SQRT_2 / libm::sqrt(f64::from(PINK_OCTAVES) / 3.0);
                for (i, o) in out.iter_mut().enumerate() {
                    let v: f64 = (0..PINK_OCTAVES)
                        .map(|k| {
                            let offset = if k == 0 { 0 } else { 1u64 << (k - 1) };
                            let held = (n(i) + offset) >> k;
                            let h = mix(mix(seed ^ u64::from(k)) ^ held);
                            (h >> 11) as f64 / 4_503_599_627_370_496.0 - 1.0
                        })
                        .sum();
                    *o = (scale * v) as f32;
                }
            }
            Tone::Beep { hz } => {
                for (i, o) in out.iter_mut().enumerate() {
                    *o = if on {
                        (level * sine(i as u64, hz, fs)) as f32
                    } else {
                        0.0
                    };
                }
            }
        }
    }
}

/// `sin(2π · hz · n / fs)`, the phase reduced in `f64` first.
fn sine(n: u64, hz: f64, fs: f64) -> f64 {
    libm::sin(TAU * (n as f64 * hz / fs).fract())
}

/// The SplitMix64 finaliser: a fixed, well-mixed 64-bit hash step.
fn mix(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FS: f64 = 48_000.0;

    fn render(tone: Tone, channel: usize, first: u64, len: usize) -> Vec<f32> {
        let mut out = vec![0.0; len];
        let span = Span {
            channel,
            first,
            seed: 7,
            on: true,
        };
        tone.fill(span, FS, 0.125, &mut out);
        out
    }

    fn rms(x: &[f32]) -> f64 {
        libm::sqrt(x.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>() / x.len() as f64)
    }

    #[test]
    fn blocks_match_the_whole_run() {
        for tone in [
            Tone::LineUp { hz: 1000.0 },
            Tone::Glits { hz: 1000.0 },
            Tone::Sweep {
                start_hz: 20.0,
                end_hz: 20_000.0,
                period_s: 1.0,
            },
            Tone::Multitone,
            Tone::White,
            Tone::Pink,
        ] {
            let whole = render(tone, 1, 0, 9000);
            let part = render(tone, 1, 4321, 4679);
            assert_eq!(&whole[4321..], &part[..], "{tone:?}");
        }
    }

    #[test]
    fn levels() {
        let sine_rms = 0.125 / SQRT_2;
        for (tone, tol) in [
            (Tone::LineUp { hz: 1000.0 }, 1e-4),
            (Tone::Multitone, 1e-3),
            (Tone::White, 0.01),
            (Tone::Pink, 0.05),
        ] {
            let x = render(tone, 0, 0, 2 * 48_000);
            let r = rms(&x) / sine_rms;
            assert!((r - 1.0).abs() < tol, "{tone:?}: {r}");
        }
    }

    #[test]
    fn multitone_crest_factor_is_low() {
        let x = render(Tone::Multitone, 0, 0, 2 * 48_000);
        let peak = x.iter().fold(0.0f64, |m, &v| m.max(f64::from(v).abs()));
        // In phase, ten tones would peak at √20 ≈ 4.47 times the r.m.s.
        assert!(peak / rms(&x) < 3.6, "{}", peak / rms(&x));
    }

    #[test]
    fn noise_colours() {
        let lag1 = |x: &[f32]| {
            let num: f64 = x.windows(2).map(|w| f64::from(w[0] * w[1])).sum();
            num / x.iter().map(|&v| f64::from(v * v)).sum::<f64>()
        };
        let white = render(Tone::White, 0, 0, 48_000);
        let pink = render(Tone::Pink, 0, 0, 48_000);
        assert!(lag1(&white).abs() < 0.02, "{}", lag1(&white));
        assert!(lag1(&pink) > 0.8, "{}", lag1(&pink));
        // Channels are independent.
        let mut other = vec![0.0; 48_000];
        let span = Span {
            channel: 1,
            first: 0,
            seed: 8,
            on: true,
        };
        Tone::White.fill(span, FS, 0.125, &mut other);
        assert_ne!(white, other);
    }

    #[test]
    fn idents_gap_where_they_should() {
        let at = |tone: Tone, channel: usize, t: f64| {
            let x = render(tone, channel, (t * FS) as u64, 480);
            rms(&x) > 0.01
        };
        let ebu = Tone::EbuIdent { hz: 1000.0 };
        assert!(!at(ebu, 0, 0.1) && at(ebu, 0, 0.5) && !at(ebu, 0, 3.1));
        assert!(at(ebu, 1, 0.1) && at(ebu, 1, 3.1));
        let glits = Tone::Glits { hz: 1000.0 };
        assert!(!at(glits, 0, 0.1) && at(glits, 0, 0.6) && !at(glits, 0, 4.1));
        assert!(at(glits, 1, 0.1) && !at(glits, 1, 0.6) && at(glits, 1, 0.85));
        assert!(!at(glits, 1, 1.1) && at(glits, 1, 1.5));
    }

    #[test]
    fn sweep_reaches_its_ends() {
        let tone = Tone::Sweep {
            start_hz: 100.0,
            end_hz: 10_000.0,
            period_s: 2.0,
        };
        let x = render(tone, 0, 0, 96_000);
        // Zero crossings per 10 ms at the start (≈ 2 · 100 Hz · 0.01 s) and end.
        let crossings = |s: &[f32]| {
            s.windows(2)
                .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
                .count()
        };
        assert!((1..=3).contains(&crossings(&x[..480])));
        let end = crossings(&x[96_000 - 480..]);
        assert!((190..=200).contains(&end), "{end}");
    }

    #[test]
    fn flash_units() {
        let flash = Flash { period_s: 1.0 };
        let rate = 30_000.0 / 1001.0;
        let units: Vec<u64> = (0..200).filter(|&k| flash.is_flash(k, rate)).collect();
        assert_eq!(units, [0, 30, 60, 90, 120, 150, 180]);
        assert!(Flash { period_s: 1.0 }.is_flash(50, 50.0));
        assert!(!Flash { period_s: 1.0 }.is_flash(51, 50.0));
    }
}
