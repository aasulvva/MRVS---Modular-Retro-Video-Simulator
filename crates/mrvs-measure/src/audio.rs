//! Audio measurements (#97): levels through the standard weightings and detectors, SNR,
//! THD+N, frequency response, channel crosstalk, wow and flutter, and A/V sync from a flash
//! and beep.
//!
//! Each takes one channel's samples and its sample rate. Levels are in dBFS as
//! [`mrvs_core::signal::audio`] has them: a sine whose peaks touch ±1.0 is 0 dBFS, so a sine of
//! peak `a` reads `20·log10(a)` whatever the detector (AES17). An `[ANALOG-AUDIO]` channel in
//! volts reads in dB re 1 V peak instead; add [`dbfs_to_dbu`] to read it in dBu.
//!
//! Filters are applied in the frequency domain on the whole capture (zero phase, the exact
//! analytic curve up to Nyquist, no bilinear warping), so a measurement wants at least a few
//! hundred milliseconds of signal. Every weighting is band-limited to [`BAND_HZ`], AES17's
//! 22 Hz–22 kHz measurement band.

use std::f64::consts::{SQRT_2, TAU};

use realfft::RealFftPlanner;

use crate::measure::fit_quadrature;

/// The measurement band, in Hz (AES17; capped at Nyquist).
pub const BAND_HZ: (f64, f64) = (22.0, 22_000.0);

/// The test tone for wow and flutter, in Hz (IEC 60386; 3 kHz in Japan).
pub const FLUTTER_TONE_HZ: f64 = 3150.0;

/// The level in dBu of a channel in volts that reads `dbfs` here (dB re 1 V peak).
pub fn dbfs_to_dbu(dbfs: f64) -> f64 {
    // 1 V peak is 1/√2 V r.m.s.
    dbfs + 20.0 * libm::log10(1.0 / (SQRT_2 * mrvs_core::signal::audio::DBU_VOLTS))
}

// --- Weightings -------------------------------------------------------------------------------

/// A noise weighting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Weighting {
    /// Flat across [`BAND_HZ`].
    Unweighted,
    /// IEC 61672-1 A-weighting.
    A,
    /// ITU-R BS.468-4 (0 dB at 1 kHz, +12.2 dB at 6.3 kHz), for the quasi-peak detector.
    Itu468,
    /// Dolby's CCIR/ARM: the 468 curve moved down to 0 dB at 2 kHz, for an r.m.s. detector.
    Arm,
}

impl Weighting {
    /// The curve's gain at `f_hz`, in dB (without the band limit).
    pub fn gain_db(self, f_hz: f64) -> f64 {
        20.0 * libm::log10(self.curve(f_hz))
    }

    /// The linear gain, band limit included.
    pub fn gain(self, f_hz: f64) -> f64 {
        if f_hz < BAND_HZ.0 || f_hz > BAND_HZ.1 {
            0.0
        } else {
            self.curve(f_hz)
        }
    }

    fn curve(self, f: f64) -> f64 {
        match self {
            Weighting::Unweighted => 1.0,
            Weighting::A => a_weighting(f) / a_weighting(1000.0),
            Weighting::Itu468 => itu_468(f) / itu_468(1000.0),
            Weighting::Arm => itu_468(f) / itu_468(2000.0),
        }
    }
}

/// The A-weighting's magnitude, unnormalised (IEC 61672-1 Annex E).
fn a_weighting(f: f64) -> f64 {
    const F1: f64 = 20.598_997;
    const F2: f64 = 107.652_65;
    const F3: f64 = 737.862_23;
    const F4: f64 = 12_194.217;
    let f2 = f * f;
    F4 * F4 * f2 * f2
        / ((f2 + F1 * F1) * libm::sqrt((f2 + F2 * F2) * (f2 + F3 * F3)) * (f2 + F4 * F4))
}

/// The BS.468-4 weighting's magnitude, unnormalised: the response of its passive network
/// (Fig. 1a), as a closed form.
fn itu_468(f: f64) -> f64 {
    let (f2, f3) = (f * f, f * f * f);
    let h1 = -4.737_338_981_378_384e-24 * f3 * f3 + 2.043_828_333_606_125e-15 * f2 * f2
        - 1.363_894_795_463_638e-7 * f2
        + 1.0;
    let h2 = 1.306_612_257_412_824e-19 * f3 * f2 - 2.118_150_887_518_656e-11 * f3
        + 5.559_488_023_498_642e-4 * f;
    1.246_332_637_532_143e-4 * f / libm::sqrt(h1 * h1 + h2 * h2)
}

/// `x` through the zero-phase filter `gain(f_hz)`, applied circularly over the whole capture.
fn filter(x: &[f64], fs: f64, gain: impl Fn(f64) -> f64) -> Vec<f64> {
    let n = x.len();
    if n < 2 {
        return x.to_vec();
    }
    let mut planner = RealFftPlanner::<f64>::new();
    let forward = planner.plan_fft_forward(n);
    let inverse = planner.plan_fft_inverse(n);
    let mut buf = x.to_vec();
    let mut spectrum = forward.make_output_vec();
    forward
        .process(&mut buf, &mut spectrum)
        .expect("lengths match the plan");
    let last = spectrum.len() - 1;
    for (k, c) in spectrum.iter_mut().enumerate() {
        *c *= gain(k as f64 * fs / n as f64) / n as f64;
    }
    spectrum[0].im = 0.0;
    if n.is_multiple_of(2) {
        spectrum[last].im = 0.0;
    }
    let mut out = vec![0.0; n];
    inverse
        .process(&mut spectrum, &mut out)
        .expect("lengths match the plan");
    out
}

/// `x` through `gain`, extended by its mirror image first so the circular filter sees no step
/// where the end wraps to the start.
fn filter_mirrored(x: &[f64], fs: f64, gain: impl Fn(f64) -> f64) -> Vec<f64> {
    let mut ext = x.to_vec();
    ext.extend(x.iter().rev());
    let mut y = filter(&ext, fs, gain);
    y.truncate(x.len());
    y
}

/// `x` through a weighting (band limit included).
pub fn weighted(x: &[f32], fs: f64, weighting: Weighting) -> Vec<f64> {
    let x: Vec<f64> = x.iter().map(|&v| f64::from(v)).collect();
    filter(&x, fs, |f| weighting.gain(f))
}

// --- Detectors and levels -------------------------------------------------------------------

/// A level detector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detector {
    /// Root mean square over the whole capture.
    Rms,
    /// The BS.468-4 quasi-peak meter's highest reading.
    QuasiPeak,
}

/// The two peak rectifiers in tandem that BS.468-4 §2 suggests, as (attack, release) time
/// constants in seconds. Fitted to the standard's tone-burst tables (Tables 2 and 3): every
/// reading falls within its limits (10 bursts a second reads −2.83 dB, against −2.3 nominal and a
/// −2.9 lower limit, the furthest from nominal).
const QP_STAGES: [(f64, f64); 2] = [(1.45e-3, 0.267), (0.134, 0.74)];

/// The quasi-peak detector's highest second-stage value over `y`, uncalibrated.
fn quasi_peak_raw(y: impl Iterator<Item = f64>, fs: f64) -> f64 {
    let k = QP_STAGES.map(|(attack, release)| {
        (
            1.0 - libm::exp(-1.0 / (attack * fs)),
            libm::exp(-1.0 / (release * fs)),
        )
    });
    let (mut y1, mut y2, mut reading) = (0.0f64, 0.0f64, 0.0f64);
    for v in y {
        let v = v.abs();
        if v > y1 {
            y1 += (v - y1) * k[0].0;
        } else {
            y1 *= k[0].1;
        }
        if y1 > y2 {
            y2 += (y1 - y2) * k[1].0;
        } else {
            y2 *= k[1].1;
        }
        reading = reading.max(y2);
    }
    reading
}

/// The BS.468-4 quasi-peak reading of `y` (already weighted), calibrated at 1 kHz (§2.6): a
/// steady 1 kHz sine reads its peak, as [`Detector`]s all do.
pub fn quasi_peak(y: &[f64], fs: f64) -> f64 {
    let tone = (0..(1.5 * fs) as usize).map(|i| libm::sin(TAU * 1000.0 * i as f64 / fs));
    quasi_peak_raw(y.iter().copied(), fs) / quasi_peak_raw(tone, fs)
}

fn rms(y: &[f64]) -> f64 {
    if y.is_empty() {
        return 0.0;
    }
    libm::sqrt(y.iter().map(|v| v * v).sum::<f64>() / y.len() as f64)
}

fn db(ratio: f64) -> f64 {
    20.0 * libm::log10(ratio)
}

/// The level of `x` in dBFS through a weighting and a detector.
pub fn level_dbfs(x: &[f32], fs: f64, weighting: Weighting, detector: Detector) -> f64 {
    let y = weighted(x, fs, weighting);
    db(match detector {
        Detector::Rms => SQRT_2 * rms(&y),
        Detector::QuasiPeak => quasi_peak(&y, fs),
    })
}

/// The signal-to-noise ratio in dB of a signal at `signal_dbfs` over the `noise` (the channel
/// with no signal), read through a weighting and a detector.
pub fn snr_db(
    signal_dbfs: f64,
    noise: &[f32],
    fs: f64,
    weighting: Weighting,
    detector: Detector,
) -> f64 {
    signal_dbfs - level_dbfs(noise, fs, weighting, detector)
}

// --- Tones ------------------------------------------------------------------------------------

/// The peak amplitude of the component of `x` at `f_hz`, by a least-squares fit (selective:
/// other tones drop out when `x` holds a whole number of cycles of each).
pub fn tone_amplitude(x: &[f32], fs: f64, f_hz: f64) -> f64 {
    let [_, b, c] = fit_quadrature(
        x.iter()
            .enumerate()
            .map(|(i, &v)| (f_hz * i as f64 / fs, f64::from(v))),
    );
    b.hypot(c)
}

/// The level in dB of the tone at each of `freqs` in `measured` relative to the same tone in
/// `reference`, as `(Hz, dB)`: a frequency response from stepped tones or a multitone.
pub fn frequency_response(
    reference: &[f32],
    measured: &[f32],
    fs: f64,
    freqs: &[f64],
) -> Vec<(f64, f64)> {
    freqs
        .iter()
        .map(|&f| {
            (
                f,
                db(tone_amplitude(measured, fs, f) / tone_amplitude(reference, fs, f)),
            )
        })
        .collect()
}

/// The crosstalk in dB of a tone at `f_hz` on the `driven` channel into the `other`.
pub fn crosstalk_db(driven: &[f32], other: &[f32], fs: f64, f_hz: f64) -> f64 {
    db(tone_amplitude(other, fs, f_hz) / tone_amplitude(driven, fs, f_hz))
}

/// A fitted sine `a·sin(2πft) + b·cos(2πft)` (with dc) and its residual energy.
fn fit_at(x: &[f64], fs: f64, f: f64) -> ([f64; 3], f64) {
    let p = fit_quadrature(x.iter().enumerate().map(|(i, &v)| (f * i as f64 / fs, v)));
    let e = x
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            let (s, c) = libm::sincos(TAU * f * i as f64 / fs);
            let r = v - (p[0] + p[1] * s + p[2] * c);
            r * r
        })
        .sum();
    (p, e)
}

/// The fundamental's frequency: the one near `f0_hz` (within one bin, 1/T) whose fit leaves
/// the least residual.
fn refine(x: &[f64], fs: f64, f0_hz: f64) -> f64 {
    let span = fs / x.len() as f64;
    let (mut lo, mut hi) = (f0_hz - span, f0_hz + span);
    let g = (libm::sqrt(5.0) - 1.0) / 2.0;
    for _ in 0..40 {
        let (a, b) = (hi - g * (hi - lo), lo + g * (hi - lo));
        if fit_at(x, fs, a).1 < fit_at(x, fs, b).1 {
            hi = b;
        } else {
            lo = a;
        }
    }
    (lo + hi) / 2.0
}

/// Total harmonic distortion plus noise (AES17).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThdN {
    /// The fundamental's frequency, refined from the one given.
    pub fundamental_hz: f64,
    /// The residual's r.m.s. over the whole signal's, both in [`BAND_HZ`].
    pub ratio: f64,
}

impl ThdN {
    pub fn percent(&self) -> f64 {
        100.0 * self.ratio
    }

    pub fn db(&self) -> f64 {
        db(self.ratio)
    }
}

/// THD+N of a sine near `f0_hz` (within 1/T of it): the fundamental is fitted and removed, and
/// what is left in the band is read against the whole.
pub fn thd_n(x: &[f32], fs: f64, f0_hz: f64) -> ThdN {
    let x: Vec<f64> = x.iter().map(|&v| f64::from(v)).collect();
    let f = refine(&x, fs, f0_hz);
    let (p, _) = fit_at(&x, fs, f);
    let residual: Vec<f64> = x
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            let (s, c) = libm::sincos(TAU * f * i as f64 / fs);
            v - (p[0] + p[1] * s + p[2] * c)
        })
        .collect();
    let band = |f: f64| Weighting::Unweighted.gain(f);
    ThdN {
        fundamental_hz: f,
        ratio: rms(&filter(&residual, fs, band)) / rms(&filter(&x, fs, band)),
    }
}

/// Total harmonic distortion of a sine near `f0_hz`: the harmonics 2 to `harmonics` (those below
/// Nyquist) over the fundamental, by amplitude.
pub fn thd(x: &[f32], fs: f64, f0_hz: f64, harmonics: u32) -> f64 {
    let xf: Vec<f64> = x.iter().map(|&v| f64::from(v)).collect();
    let f = refine(&xf, fs, f0_hz);
    let power: f64 = (2..=harmonics)
        .map(|k| k as f64 * f)
        .take_while(|&fk| fk < fs / 2.0)
        .map(|fk| tone_amplitude(x, fs, fk).powi(2))
        .sum();
    libm::sqrt(power) / tone_amplitude(x, fs, f)
}

// --- Wow and flutter --------------------------------------------------------------------------

/// The flutter weighting's gain at a modulation rate `f_hz`: 0 dB at 4 Hz, where speed
/// fluctuations are most audible, falling either side (a second-order high-pass and a
/// first-order low-pass with its maximum at 4 Hz).
///
/// IEC 60386's table was not to hand: this curve is the standard's shape only, exact at 4 Hz;
/// readings of fluctuations at other rates are approximate.
pub fn flutter_weighting(f_hz: f64) -> f64 {
    // Maximum at 4 Hz: 2/(1 + u⁴) = v²/(1 + v²) with u = 4/F_HP, v = 4/F_LP.
    const F_LP: f64 = 10.0;
    let v2 = (4.0 / F_LP) * (4.0 / F_LP);
    let u4 = 2.0 * (1.0 + v2) / v2 - 1.0;
    let f_hp = 4.0 / libm::sqrt(libm::sqrt(u4));
    let shape = |f: f64| {
        let u = (f / f_hp) * (f / f_hp);
        u / libm::sqrt(1.0 + u * u) / libm::sqrt(1.0 + (f / F_LP) * (f / F_LP))
    };
    shape(f_hz) / shape(4.0)
}

/// The unweighted flutter band's gain: second-order roll-offs at 0.5 Hz and 200 Hz.
fn flutter_band(f_hz: f64) -> f64 {
    if f_hz <= 0.0 {
        return 0.0;
    }
    1.0 / libm::sqrt(1.0 + (0.5 / f_hz).powi(4)) / libm::sqrt(1.0 + (f_hz / 200.0).powi(4))
}

/// Speed fluctuations, as fractions of the speed (0.001 is 0.1%).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WowFlutter {
    /// The mean speed error: the tone's mean frequency over the nominal, less one.
    pub drift: f64,
    /// The peak deviation, 0.5–200 Hz.
    pub unweighted_peak: f64,
    /// The peak deviation through [`flutter_weighting`] (a peak reading, where IEC 60386 has a
    /// quasi-peak meter: the two agree on steady fluctuations).
    pub weighted_peak: f64,
    /// The r.m.s. deviation through [`flutter_weighting`] (as NAB and JIS read it).
    pub weighted_rms: f64,
}

/// Seconds left off each end of the frequency track, where the demodulator settles.
const FLUTTER_TRIM_S: f64 = 0.25;
/// Seconds left off each end of the weighted deviation, where the 0.5 Hz high-pass settles.
const FLUTTER_SETTLE_S: f64 = 1.5;

/// Wow and flutter of a test tone near `tone_hz` ([`FLUTTER_TONE_HZ`]): its instantaneous
/// frequency by complex demodulation, against its mean. Reads the middle, so wants four seconds
/// or more of tone.
pub fn wow_flutter(x: &[f32], fs: f64, tone_hz: f64) -> WowFlutter {
    // Shift the tone to DC and low-pass the I and Q (the sum at 2f goes, the speed
    // sidebands stay).
    let (mut i_ch, mut q_ch) = (Vec::with_capacity(x.len()), Vec::with_capacity(x.len()));
    for (n, &v) in x.iter().enumerate() {
        let (s, c) = libm::sincos(TAU * tone_hz * n as f64 / fs);
        i_ch.push(f64::from(v) * c);
        q_ch.push(-f64::from(v) * s);
    }
    let cutoff = 0.25 * tone_hz;
    let lowpass = |f: f64| if f <= cutoff { 1.0 } else { 0.0 };
    let i_ch = filter_mirrored(&i_ch, fs, lowpass);
    let q_ch = filter_mirrored(&q_ch, fs, lowpass);
    // The frequency between samples: the angle of z[n]·conj(z[n−1]).
    let track: Vec<f64> = (1..x.len())
        .map(|n| {
            let re = i_ch[n] * i_ch[n - 1] + q_ch[n] * q_ch[n - 1];
            let im = q_ch[n] * i_ch[n - 1] - i_ch[n] * q_ch[n - 1];
            tone_hz + libm::atan2(im, re) * fs / TAU
        })
        .collect();
    let trim = ((FLUTTER_TRIM_S * fs) as usize).min(track.len() / 4);
    let track = &track[trim..track.len() - trim];
    let mean = track.iter().sum::<f64>() / track.len() as f64;
    let deviation: Vec<f64> = track.iter().map(|f| f / mean - 1.0).collect();
    let unweighted = filter_mirrored(&deviation, fs, flutter_band);
    let weighted = filter_mirrored(&deviation, fs, |f| {
        flutter_band(f) * flutter_weighting(f) / flutter_band(4.0)
    });
    let trim = ((FLUTTER_SETTLE_S * fs) as usize).min(deviation.len() / 4);
    let mid = |y: &[f64]| y[trim..y.len() - trim].to_vec();
    let peak = |y: &[f64]| y.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    let (unweighted, weighted) = (mid(&unweighted), mid(&weighted));
    WowFlutter {
        drift: mean / tone_hz - 1.0,
        unweighted_peak: peak(&unweighted),
        weighted_peak: peak(&weighted),
        weighted_rms: rms(&weighted),
    }
}

/// How late the sound is against the picture, in seconds (negative: early), from a sync beep: a
/// burst of `beep_hz` `beep_s` long starting at zero phase with each flash, as the pattern
/// sources make it. `flash_s` are the flashes' times from the capture's start; each beep is
/// found within ±`search_s` of its flash by cross-correlation with the burst, to a fraction of
/// a sample. The mean over the flashes whose search fits in the capture, or `None` if none does.
pub fn av_offset(
    x: &[f32],
    fs: f64,
    flash_s: &[f64],
    beep_hz: f64,
    beep_s: f64,
    search_s: f64,
) -> Option<f64> {
    let len = libm::round(beep_s * fs) as usize;
    let template: Vec<f64> = (0..len)
        .map(|i| libm::sin(TAU * beep_hz * i as f64 / fs))
        .collect();
    let reach = libm::ceil(search_s * fs) as i64;
    let correlation = |start: i64| -> f64 {
        let x = &x[start as usize..start as usize + len];
        x.iter()
            .zip(&template)
            .map(|(&a, &b)| f64::from(a) * b)
            .sum()
    };
    let offsets: Vec<f64> = flash_s
        .iter()
        .filter_map(|&t| {
            let centre = libm::round(t * fs) as i64;
            let (low, high) = (centre - reach - 1, centre + reach + 1);
            if low < 0 || high as usize + len > x.len() {
                return None;
            }
            let c: Vec<f64> = (low..=high).map(correlation).collect();
            let best = (1..c.len() - 1).max_by(|&a, &b| c[a].total_cmp(&c[b]))?;
            // A parabola through the peak and its neighbours.
            let (a, b, d) = (c[best - 1], c[best], c[best + 1]);
            let curve = a - 2.0 * b + d;
            let frac = if curve < 0.0 {
                0.5 * (a - d) / curve
            } else {
                0.0
            };
            Some((low + best as i64) as f64 + frac - t * fs)
        })
        .collect();
    (!offsets.is_empty()).then(|| offsets.iter().sum::<f64>() / offsets.len() as f64 / fs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_dsp::iir::Biquad;
    use mrvs_dsp::response::FrequencyResponse;

    const FS: f64 = 48_000.0;

    fn sine(f: f64, amplitude: f64, secs: f64) -> Vec<f32> {
        (0..(secs * FS) as usize)
            .map(|i| (amplitude * libm::sin(TAU * f * i as f64 / FS)) as f32)
            .collect()
    }

    /// Seeded Gaussian noise (an LCG and Box–Muller).
    fn noise(sigma: f64, n: usize, seed: u64) -> Vec<f64> {
        let mut s = seed;
        let mut uniform = || {
            s = s
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((s >> 11) as f64 + 0.5) / (1u64 << 53) as f64
        };
        (0..n)
            .map(|_| {
                let (u, v) = (uniform(), uniform());
                sigma * libm::sqrt(-2.0 * libm::log(u)) * libm::cos(TAU * v)
            })
            .collect()
    }

    fn to_f32(x: &[f64]) -> Vec<f32> {
        x.iter().map(|&v| v as f32).collect()
    }

    #[test]
    fn weightings_match_their_tables() {
        // IEC 61672-1 Table 3, at the exact base-10 frequencies the nominal ones stand for.
        for (band, a) in [
            (-15, -39.4),
            (-12, -26.2),
            (-10, -19.1),
            (0, 0.0),
            (6, 1.0),
            (10, -2.5),
        ] {
            let f = 1000.0 * libm::pow(10.0, f64::from(band) / 10.0);
            let g = Weighting::A.gain_db(f);
            assert!((g - a).abs() < 0.06, "A at {f} Hz: {g:.2} dB, not {a}");
        }
        // BS.468-4 Table 1.
        for (f, r) in [
            (31.5, -29.9),
            (63.0, -23.9),
            (100.0, -19.8),
            (200.0, -13.8),
            (400.0, -7.8),
            (800.0, -1.9),
            (1000.0, 0.0),
            (2000.0, 5.6),
            (3150.0, 9.0),
            (4000.0, 10.5),
            (5000.0, 11.7),
            (6300.0, 12.2),
            (7100.0, 12.0),
            (8000.0, 11.4),
            (9000.0, 10.1),
            (10_000.0, 8.1),
            (12_500.0, 0.0),
            (14_000.0, -5.3),
            (16_000.0, -11.7),
            (20_000.0, -22.2),
            (31_500.0, -42.7),
        ] {
            let g = Weighting::Itu468.gain_db(f);
            assert!((g - r).abs() < 0.06, "468 at {f} Hz: {g:.2} dB, not {r}");
        }
        assert!(Weighting::Arm.gain_db(2000.0).abs() < 1e-12);
        assert!((Weighting::Arm.gain_db(1000.0) + 5.6).abs() < 0.06);
        assert_eq!(Weighting::A.gain(10.0), 0.0);
    }

    #[test]
    fn a_sine_reads_its_level_through_every_weighting_and_detector() {
        let x = sine(1000.0, dbfs(-18.0), 1.0);
        for w in [Weighting::Unweighted, Weighting::A, Weighting::Itu468] {
            for d in [Detector::Rms, Detector::QuasiPeak] {
                let l = level_dbfs(&x, FS, w, d);
                assert!((l + 18.0).abs() < 0.01, "{w:?} {d:?}: {l:.3}");
            }
        }
        let x = sine(2000.0, dbfs(-18.0), 1.0);
        let l = level_dbfs(&x, FS, Weighting::Arm, Detector::Rms);
        assert!((l + 18.0).abs() < 0.01, "ARM: {l:.3}");
    }

    fn dbfs(level: f64) -> f64 {
        libm::pow(10.0, level / 20.0)
    }

    #[test]
    fn white_noise_reads_its_weighted_power() {
        let sigma = 0.01;
        let x = to_f32(&noise(sigma, 4 * FS as usize, 7));
        for w in [Weighting::Unweighted, Weighting::A, Weighting::Arm] {
            // Its power spread evenly to Nyquist, through the curve.
            let df = 1.0;
            let integral: f64 = (0..(FS / 2.0 / df) as usize)
                .map(|k| w.gain((k as f64 + 0.5) * df).powi(2) * df)
                .sum();
            let expected = 10.0 * libm::log10(2.0 * sigma * sigma * integral / (FS / 2.0));
            let l = level_dbfs(&x, FS, w, Detector::Rms);
            assert!(
                (l - expected).abs() < 0.1,
                "{w:?}: {l:.3}, not {expected:.3}"
            );
            let snr = snr_db(-18.0, &x, FS, w, Detector::Rms);
            assert!(
                (snr - (-18.0 - expected)).abs() < 0.1,
                "{w:?}: SNR {snr:.3}"
            );
        }
    }

    /// 5 kHz from a zero crossing for `ms`, then silence for `rest` seconds.
    fn burst(ms: f64, rest: f64) -> Vec<f64> {
        let on = (ms * 1e-3 * FS).round() as usize;
        (0..on + (rest * FS) as usize)
            .map(|i| {
                if i < on {
                    libm::sin(TAU * 5000.0 * i as f64 / FS)
                } else {
                    0.0
                }
            })
            .collect()
    }

    #[test]
    fn the_quasi_peak_meter_meets_the_tone_burst_tables() {
        let steady = quasi_peak(&burst(1500.0, 0.0), FS);
        let read = |y: &[f64]| db(quasi_peak(y, FS) / steady);
        // BS.468-4 Table 2: single bursts (duration, nominal, lower, upper).
        for (ms, nominal, lower, upper) in [
            (1.0, -15.4, -17.4, -13.4),
            (2.0, -11.5, -13.0, -10.0),
            (5.0, -8.0, -9.3, -6.6),
            (10.0, -6.4, -7.7, -5.2),
            (20.0, -5.7, -7.1, -4.4),
            (50.0, -4.6, -6.0, -3.3),
            (100.0, -3.3, -4.7, -2.2),
            (200.0, -1.9, -3.3, -0.7),
        ] {
            let r = read(&burst(ms, 0.5));
            assert!(
                (lower..=upper).contains(&r) && (r - nominal).abs() < 0.5,
                "{ms} ms burst: {r:.2} dB, not {nominal}"
            );
        }
        // Table 3: 5 ms bursts, repeated.
        for (rate, nominal, lower, upper) in [
            (2.0, -6.4, -7.3, -5.5),
            (10.0, -2.3, -2.9, -1.7),
            (100.0, -0.25, -0.5, 0.0),
        ] {
            let one = burst(5.0, 1.0 / rate - 5e-3);
            let y: Vec<f64> = one.iter().copied().cycle().take(4 * FS as usize).collect();
            let r = read(&y);
            assert!(
                (lower..=upper).contains(&r) && (r - nominal).abs() < 0.6,
                "{rate}/s bursts: {r:.2} dB, not {nominal}"
            );
        }
    }

    #[test]
    fn thd_n_reads_harmonics_and_noise() {
        let n = (0.5 * FS) as usize;
        let (a1, a2, a3, sigma) = (0.5, 0.005, 0.0025, 0.001);
        let hiss = noise(sigma, n, 3);
        let x: Vec<f32> = (0..n)
            .map(|i| {
                let t = TAU * 997.0 * i as f64 / FS;
                (a1 * libm::sin(t)
                    + a2 * libm::sin(2.0 * t + 0.3)
                    + a3 * libm::sin(3.0 * t + 1.1)
                    + hiss[i]) as f32
            })
            .collect();
        let band = (BAND_HZ.1 - BAND_HZ.0) / (FS / 2.0);
        let residual = (a2 * a2 + a3 * a3) / 2.0 + sigma * sigma * band;
        let expected = libm::sqrt(residual / (a1 * a1 / 2.0 + residual));
        let r = thd_n(&x, FS, 997.4);
        assert!((r.fundamental_hz - 997.0).abs() < 0.01, "{r:?}");
        assert!(
            (r.ratio / expected - 1.0).abs() < 0.01,
            "{r:?}, not {expected}"
        );
        let t = thd(&x, FS, 997.4, 5);
        let expected = libm::sqrt(a2 * a2 + a3 * a3) / a1;
        assert!((t / expected - 1.0).abs() < 0.01, "THD {t}, not {expected}");
    }

    #[test]
    fn frequency_response_reads_a_filter() {
        let freqs = [100.0, 250.0, 500.0, 1000.0, 2000.0, 5000.0, 10_000.0];
        let n = (1.1 * FS) as usize;
        let reference: Vec<f32> = (0..n)
            .map(|i| {
                freqs
                    .iter()
                    .enumerate()
                    .map(|(k, f)| 0.1 * libm::sin(TAU * f * i as f64 / FS + k as f64))
                    .sum::<f64>() as f32
            })
            .collect();
        let eq = Biquad::peaking(FS, 1000.0, 1.0, 6.0);
        let mut state = eq.steady_state(0.0);
        let measured: Vec<f32> = reference
            .iter()
            .map(|&v| eq.tick(&mut state, f64::from(v)) as f32)
            .collect();
        // Skip the filter's first 0.1 s; 1 s holds whole cycles of every tone.
        let skip = (0.1 * FS) as usize;
        for (f, g) in frequency_response(&reference[skip..], &measured[skip..], FS, &freqs) {
            let expected = eq.magnitude_db(f, FS);
            assert!(
                (g - expected).abs() < 0.1,
                "{f} Hz: {g:.3}, not {expected:.3}"
            );
        }
    }

    #[test]
    fn crosstalk_reads_a_leak() {
        let driven = sine(1000.0, 0.5, 0.5);
        let hiss = noise(1e-5, driven.len(), 9);
        let other: Vec<f32> = (0..driven.len())
            .map(|i| (0.5e-3 * libm::cos(TAU * 1000.0 * i as f64 / FS) + hiss[i]) as f32)
            .collect();
        let c = crosstalk_db(&driven, &other, FS, 1000.0);
        assert!((c + 60.0).abs() < 0.1, "{c:.3}");
    }

    /// The flutter tone, its speed off by `drift` and swinging `depth` (peak) at `rate_hz`.
    fn fluttered(drift: f64, depth: f64, rate_hz: f64, secs: f64) -> Vec<f32> {
        let f = FLUTTER_TONE_HZ * (1.0 + drift);
        (0..(secs * FS) as usize)
            .map(|i| {
                let t = i as f64 / FS;
                let phase = f * (t - depth * libm::cos(TAU * rate_hz * t) / (TAU * rate_hz));
                (0.5 * libm::sin(TAU * phase)) as f32
            })
            .collect()
    }

    #[test]
    fn wow_and_flutter_read_the_set_fluctuation() {
        for depth in [0.001, 0.01] {
            let w = wow_flutter(&fluttered(0.0, depth, 4.0, 6.0), FS, FLUTTER_TONE_HZ);
            assert!(
                (w.weighted_peak / depth - 1.0).abs() < 0.01,
                "{depth}: {w:?}"
            );
            assert!(
                (w.unweighted_peak / depth - 1.0).abs() < 0.01,
                "{depth}: {w:?}"
            );
            assert!(
                (w.weighted_rms * SQRT_2 / depth - 1.0).abs() < 0.01,
                "{depth}: {w:?}"
            );
            assert!(w.drift.abs() < 1e-6, "{w:?}");
        }
        let w = wow_flutter(&fluttered(0.002, 0.005, 20.0, 6.0), FS, FLUTTER_TONE_HZ);
        assert!((w.drift - 0.002).abs() < 1e-5, "{w:?}");
        let expected = 0.005 * flutter_weighting(20.0);
        assert!(
            (w.weighted_peak / expected - 1.0).abs() < 0.01,
            "{w:?}, not {expected}"
        );
        assert!((flutter_weighting(4.0) - 1.0).abs() < 1e-12);
        assert!(flutter_weighting(3.5) < 1.0 && flutter_weighting(4.5) < 1.0);
    }

    /// Beeps of 1 kHz, 20 ms, starting at zero phase `delay_s` after each second.
    fn beeps(delay_s: f64, secs: f64) -> Vec<f32> {
        (0..(secs * FS) as usize)
            .map(|i| {
                let t = i as f64 / FS - delay_s;
                let into = t - libm::floor(t);
                if t >= 0.0 && into < 0.02 {
                    libm::sin(TAU * 1000.0 * into) as f32 * 0.5
                } else {
                    0.0
                }
            })
            .collect()
    }

    #[test]
    fn av_offset_reads_the_beeps_lag() {
        let flashes = [1.0, 2.0, 3.0];
        let read = |x: &[f32]| av_offset(x, FS, &flashes, 1000.0, 0.02, 0.1).unwrap();
        assert!(read(&beeps(0.0, 4.0)).abs() < 1e-7);
        for delay in [0.012_345, -0.033_3, 0.000_01] {
            let d = read(&beeps(delay, 4.0));
            assert!((d - delay).abs() < 1.0 / FS, "{delay}: {d}");
        }
        // A flash whose search leaves the capture is skipped.
        assert_eq!(
            av_offset(&beeps(0.0, 4.0), FS, &[3.95], 1000.0, 0.02, 0.1),
            None
        );
    }
}
