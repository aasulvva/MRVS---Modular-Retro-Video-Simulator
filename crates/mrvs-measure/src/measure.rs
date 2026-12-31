//! Video measurements on the test patterns of [`mrvs_video::pattern`].
//!
//! Each measurement takes the pattern's [`Geometry`] (which gives its layout) and the lines to
//! measure, and averages over the lines. Levels are in the normalised units of [`Line`] (black 0,
//! white 1), times in µs on the pattern time axis.
//!
//! Composite subcarrier measurements demodulate against the exact subcarrier phase of each line
//! ([`ColorSystem::subcarrier_phase_at`]), as a burst-locked vectorscope does: a time-base error
//! carried in the field's timing offsets moves the line but does not rotate its colours.

use std::f64::consts::TAU;

use mrvs_core::signal::{AnalogField, SignalForm};
use mrvs_core::standards::ColorSystem;
use mrvs_dsp::fir::Fir;
use mrvs_video::colour::pbpr_to_uv;
use mrvs_video::encode::{burst_angle_deg, v_switch};
use mrvs_video::pattern::{Channel, Geometry, Pattern};
use mrvs_video::raster::Raster;
use realfft::RealFftPlanner;

use crate::waveform::Line;

// --- Fitting ---------------------------------------------------------------------------------

/// A sinusoid fitted by least squares: `dc + amplitude · sin(2π(φ(t) + phase_turns))`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fit {
    pub dc: f64,
    pub amplitude: f64,
    pub phase_turns: f64,
}

/// Least-squares fit of `x ≈ a + b·sin(2πφ) + c·cos(2πφ)` over `(φ, x)` pairs. Returns
/// `[a, b, c]`.
pub fn fit_quadrature(points: impl Iterator<Item = (f64, f64)>) -> [f64; 3] {
    least_squares(points.map(|(phi, x)| {
        let (s, c) = libm::sincos(TAU * phi);
        ([1.0, s, c], x)
    }))
}

/// Linear least squares: the coefficients of the `N` basis functions that best fit the
/// `(basis values, x)` rows. NaN if the basis is degenerate.
pub fn least_squares<const N: usize>(rows: impl Iterator<Item = ([f64; N], f64)>) -> [f64; N] {
    let mut m = [[0.0f64; N]; N];
    let mut r = [0.0f64; N];
    for (basis, x) in rows {
        for j in 0..N {
            r[j] += basis[j] * x;
            for k in 0..N {
                m[j][k] += basis[j] * basis[k];
            }
        }
    }
    solve(m, r)
}

impl Fit {
    fn from_coefficients([a, b, c]: [f64; 3]) -> Fit {
        Fit {
            dc: a,
            amplitude: libm::hypot(b, c),
            phase_turns: libm::atan2(c, b) / TAU,
        }
    }
}

/// Fits a tone of `freq_mhz` over `[from_us, to_us)` of `line`.
pub fn fit_tone(line: &Line, from_us: f64, to_us: f64, freq_mhz: f64) -> Fit {
    Fit::from_coefficients(fit_quadrature(
        line.points(from_us, to_us).map(|(t, x)| (freq_mhz * t, x)),
    ))
}

/// Gauss-Jordan elimination with partial pivoting.
fn solve<const N: usize>(mut m: [[f64; N]; N], mut r: [f64; N]) -> [f64; N] {
    for col in 0..N {
        let pivot = (col..N)
            .max_by(|a, b| m[*a][col].abs().total_cmp(&m[*b][col].abs()))
            .expect("at least one row");
        m.swap(col, pivot);
        r.swap(col, pivot);
        if m[col][col] == 0.0 {
            return [f64::NAN; N];
        }
        for row in 0..N {
            if row != col {
                let f = m[row][col] / m[col][col];
                for k in 0..N {
                    m[row][k] -= f * m[col][k];
                }
                r[row] -= f * r[col];
            }
        }
    }
    std::array::from_fn(|i| r[i] / m[i][i])
}

/// The peak of a pulse in `[from_us, to_us)`: a parabola fitted by least squares to the samples
/// above 90% of the highest one. Returns `(time, value)`; levels are relative to `baseline`.
pub fn pulse_peak(line: &Line, from_us: f64, to_us: f64, baseline: f64) -> (f64, f64) {
    let points: Vec<(f64, f64)> = line
        .points(from_us, to_us)
        .map(|(t, x)| (t, x - baseline))
        .collect();
    let (t_max, x_max) = points
        .iter()
        .copied()
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .expect("the pulse window has samples");
    let top: Vec<(f64, f64)> = points
        .iter()
        .map(|&(t, x)| (t - t_max, x))
        .filter(|&(_, x)| x >= 0.9 * x_max)
        .collect();
    if top.len() < 3 {
        return (t_max, x_max);
    }
    // x ≈ a + b·u + c·u².
    let [a, b, c] = least_squares(top.iter().map(|&(u, x)| ([1.0, u, u * u], x)));
    if c >= 0.0 {
        return (t_max, x_max);
    }
    let u = -b / (2.0 * c);
    (t_max + u, a + b * u + c * u * u)
}

/// The time at which `line` crosses `level` between `from_us` and `to_us`, linearly
/// interpolated, searching forward (`rising`: upwards).
fn crossing(line: &Line, from_us: f64, to_us: f64, level: f64, rising: bool) -> Option<f64> {
    let r = line.range(from_us, to_us);
    let x = |i: usize| f64::from(line.samples[i]);
    (r.start..r.end.saturating_sub(1)).find_map(|i| {
        let (a, b) = (x(i), x(i + 1));
        let crosses = if rising {
            a < level && b >= level
        } else {
            a > level && b <= level
        };
        crosses.then(|| line.time_us(i) + (level - a) / (b - a) / line.fs_mhz)
    })
}

fn db(ratio: f64) -> f64 {
    20.0 * libm::log10(ratio)
}

fn mean(values: impl Iterator<Item = f64>) -> f64 {
    let (sum, n) = values.fold((0.0, 0usize), |(s, n), v| (s + v, n + 1));
    sum / n.max(1) as f64
}

// --- Frequency response ----------------------------------------------------------------------

/// The multiburst response: each packet's amplitude, fitted at its known frequency over its flat
/// middle, in dB. Luma packets are relative to the white/black flag on the same line (so a gain
/// error doesn't show); chroma packets are relative to their nominal amplitude.
pub fn multiburst_response(g: &Geometry, channel: Channel, lines: &[Line]) -> Vec<(f64, f64)> {
    let l = Pattern::multiburst_layout(g, channel);
    let edge = g.family.edge_rise_us();
    let mut gains = vec![0.0; l.packets.len()];
    for line in lines {
        let reference = match channel {
            Channel::Luma => {
                line.mean(l.white.0 + edge, l.white.1 - edge)
                    - line.mean(l.black.0 + edge, l.black.1 - edge)
            }
            Channel::Chroma => 1.0,
        };
        for (gain, p) in gains.iter_mut().zip(&l.packets) {
            let fit = fit_tone(
                line,
                p.start_us + l.rise_us,
                p.end_us - l.rise_us,
                p.freq_mhz,
            );
            *gain += fit.amplitude / (p.amplitude * reference);
        }
    }
    l.packets
        .iter()
        .zip(gains)
        .map(|(p, gain)| (p.freq_mhz, db(gain / lines.len() as f64)))
        .collect()
}

/// The sweep response at `freqs_mhz`, in dB relative to the sweep's nominal amplitude. Each point
/// is a fit over a short window around the time the sweep passes that frequency, against the
/// exact sweep phase (after finding the system's bulk delay by cross-correlation), with an
/// amplitude that may change linearly across the window, read at its centre.
///
/// The sweep crosses its band in one line, so it reads a response accurately (±0.1 dB) where
/// that changes by up to about 20 dB/MHz; steeper features (sharp cut-offs, chroma traps) need
/// [`multiburst_response`], whose packets have fixed frequencies.
pub fn sweep_response(
    g: &Geometry,
    channel: Channel,
    max_mhz: f64,
    lines: &[Line],
    freqs_mhz: &[f64],
) -> Vec<(f64, f64)> {
    let l = Pattern::sweep_layout(g, channel, max_mhz);
    let (lo, hi) = (l.start_us + l.rise_us, l.end_us - l.rise_us);
    let mut gains = vec![0.0; freqs_mhz.len()];
    for line in lines {
        let delay = sweep_delay(line, &l, lo, hi);
        for (gain, &f) in gains.iter_mut().zip(freqs_mhz) {
            assert!(
                (l.f0_mhz..=l.f1_mhz).contains(&f),
                "{f} MHz is outside the sweep ({} to {} MHz)",
                l.f0_mhz,
                l.f1_mhz
            );
            let half = (1.5 / f).clamp(0.5, 2.0);
            let centre = l.time_of(f).clamp(lo + half, hi - half);
            // x ≈ a + (b + d·u)·sin + (c + e·u)·cos, u the time from the window's centre.
            let rows = line
                .points(centre - half + delay, centre + half + delay)
                .map(|(t, x)| {
                    let (s, c) = libm::sincos(TAU * l.phase_at(t - delay));
                    let u = t - delay - centre;
                    ([1.0, s, c, u * s, u * c], x)
                });
            let [_, b, c, _, _] = least_squares(rows);
            *gain += libm::hypot(b, c) / l.amplitude;
        }
    }
    freqs_mhz
        .iter()
        .zip(gains)
        .map(|(&f, gain)| (f, db(gain / lines.len() as f64)))
        .collect()
}

/// The delay of a sweep through a system, in µs: the lag (within ±2 µs) that best correlates
/// the line with the ideal sweep, refined by a parabola.
fn sweep_delay(line: &Line, l: &mrvs_video::pattern::SweepLayout, lo: f64, hi: f64) -> f64 {
    let max_lag = (2.0 * line.fs_mhz).round() as i64;
    let r = line.range(lo + 2.0, hi - 2.0);
    let reference: Vec<f64> = r
        .clone()
        .map(|i| libm::sin(TAU * l.phase_at(line.time_us(i))))
        .collect();
    let dc = mean(r.clone().map(|i| f64::from(line.samples[i])));
    let corr = |lag: i64| -> f64 {
        r.clone()
            .zip(&reference)
            .map(|(i, s)| {
                let j = (i as i64 + lag).clamp(0, line.len() as i64 - 1) as usize;
                (f64::from(line.samples[j]) - dc) * s
            })
            .sum()
    };
    let values: Vec<f64> = (-max_lag..=max_lag).map(corr).collect();
    let best = (0..values.len())
        .max_by(|a, b| values[*a].total_cmp(&values[*b]))
        .expect("lags");
    let mut lag = best as f64 - max_lag as f64;
    if best > 0 && best + 1 < values.len() {
        let (a, b, c) = (values[best - 1], values[best], values[best + 1]);
        let d = a - 2.0 * b + c;
        if d < 0.0 {
            lag += 0.5 * (a - c) / d;
        }
    }
    lag / line.fs_mhz
}

/// The frequency at which a response first falls 3 dB below its first point, interpolated
/// linearly; `None` if it never does. The first point is the reference, so it must be on the flat
/// part of the response: one already on the roll-off puts the −3 dB point just past it.
pub fn minus_3db(response: &[(f64, f64)]) -> Option<f64> {
    let target = response.first()?.1 - 3.0;
    response.windows(2).find_map(|w| {
        let ((f0, d0), (f1, d1)) = (w[0], w[1]);
        (d0 >= target && d1 < target).then_some(f0 + (f1 - f0) * (d0 - target) / (d0 - d1))
    })
}

// --- Noise -----------------------------------------------------------------------------------

/// Insertion loss in dB of the unified weighting network for random noise (ITU-T J.61, CCIR
/// Rec. 567): `10·log[(1 + ((1 + 1/a)ωτ)²) / (1 + (ωτ/a)²)]`, τ = 245 ns, a = 4.5.
pub fn unified_weighting_db(f_mhz: f64) -> f64 {
    const TAU_US: f64 = 0.245;
    const A: f64 = 4.5;
    let w = TAU * f_mhz * TAU_US;
    let num = 1.0 + ((1.0 + 1.0 / A) * w).powi(2);
    let den = 1.0 + (w / A).powi(2);
    10.0 * libm::log10(num / den)
}

/// Signal-to-noise ratios in dB: nominal luma amplitude (black to white) over r.m.s. noise.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Snr {
    /// Noise in the video bandwidth.
    pub unweighted_db: f64,
    /// Noise through the unified weighting network, in the same bandwidth.
    pub weighted_db: f64,
}

/// The SNR of a flat field over `[from_us, to_us)` of each line, with the noise band-limited to
/// `bandwidth_mhz` (the standard's video bandwidth: 4.2 MHz for 525 lines, 5.0 for 625). Each
/// line's straight-line trend is removed first, so level and tilt don't count as noise.
pub fn snr(lines: &[Line], from_us: f64, to_us: f64, bandwidth_mhz: f64) -> Snr {
    let mut planner = RealFftPlanner::<f64>::new();
    let (mut flat, mut weighted, mut count) = (0.0, 0.0, 0usize);
    for line in lines {
        let r = line.range(from_us, to_us);
        let n = r.len();
        assert!(n >= 16, "the SNR window has too few samples");
        let mut x: Vec<f64> = line.samples[r].iter().map(|v| f64::from(*v)).collect();
        detrend(&mut x);
        let fft = planner.plan_fft_forward(n);
        let mut spectrum = fft.make_output_vec();
        fft.process(&mut x, &mut spectrum)
            .expect("buffers come from the plan");
        let norm = 2.0 / (n as f64 * n as f64);
        for (k, bin) in spectrum.iter().enumerate().skip(1) {
            let f = k as f64 * line.fs_mhz / n as f64;
            if f > bandwidth_mhz {
                break;
            }
            let p = bin.norm_sqr() * norm;
            flat += p;
            weighted += p * libm::pow(10.0, -unified_weighting_db(f) / 10.0);
        }
        count += 1;
    }
    let per_line = |p: f64| -10.0 * libm::log10(p / count as f64);
    Snr {
        unweighted_db: per_line(flat),
        weighted_db: per_line(weighted),
    }
}

/// Removes the least-squares straight line.
fn detrend(x: &mut [f64]) {
    let n = x.len() as f64;
    let mid = (n - 1.0) / 2.0;
    let mean = x.iter().sum::<f64>() / n;
    let (mut sxy, mut sxx) = (0.0, 0.0);
    for (i, v) in x.iter().enumerate() {
        let u = i as f64 - mid;
        sxy += u * (v - mean);
        sxx += u * u;
    }
    let slope = sxy / sxx;
    for (i, v) in x.iter_mut().enumerate() {
        *v -= mean + slope * (i as f64 - mid);
    }
}

// --- Subcarrier ------------------------------------------------------------------------------

/// A composite signal demodulated against the line's exact subcarrier: its level and its U and
/// V components (V un-switched on PAL's −V lines), in luma units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Vector {
    pub luma: f64,
    pub u: f64,
    pub v: f64,
}

impl Vector {
    pub fn amplitude(&self) -> f64 {
        libm::hypot(self.u, self.v)
    }

    /// The angle from +U towards +V, in degrees in (−180, 180].
    pub fn angle_deg(&self) -> f64 {
        libm::atan2(self.v, self.u).to_degrees()
    }
}

/// Demodulates `[from_us, to_us)` of line `n` of channel `ch` (composite or S-Video C).
pub fn demodulate(field: &AnalogField, ch: usize, n: u32, from_us: f64, to_us: f64) -> Vector {
    let system = field
        .format()
        .color_system
        .expect("a colour-encoded signal");
    let line = Line::from_field(field, ch, n);
    demodulate_line(field, system, &line, n, from_us, to_us)
}

fn demodulate_line(
    field: &AnalogField,
    system: ColorSystem,
    line: &Line,
    n: u32,
    from_us: f64,
    to_us: f64,
) -> Vector {
    let abs = field.absolute_line(n);
    let spl = field.samples_per_line();
    let phase = |i: usize| {
        system
            .subcarrier_phase_at(abs, i as u32, spl)
            .expect("not SECAM")
    };
    let [dc, u, v] = fit_quadrature(
        line.range(from_us, to_us)
            .map(|i| (phase(i), f64::from(line.samples[i]))),
    );
    Vector {
        luma: dc,
        u,
        v: v * v_switch(system, abs),
    }
}

/// SC/H: the phase, in degrees in (−180, 180], of the +U reference subcarrier (the burst turned
/// back by its nominal angle: 180°, or PAL's ±135°) at 0H of line `n`. Both come from the
/// waveform: 0H is the line's measured sync edge (as [`zero_h`]) and the burst is fitted at fsc
/// on a time axis starting there, so the subcarrier phase table isn't used. `None` if the line
/// has no burst or no sync edge.
///
/// SMPTE 170M's zero SC/H puts a zero crossing of the burst-locked sine wave at 0H: this is 0°
/// or 180°, alternating line by line, and 180° on line 10 of colour field I. EBU D 23 puts the
/// +U reference at 0° on line 1 of PAL field 1 (extrapolate with the cycles per line).
pub fn sch_phase(field: &AnalogField, n: u32) -> Option<f64> {
    let system = field.format().color_system?;
    let spec = system.burst()?;
    let raster = Raster::new(*field.format()).expect("a field's format is valid");
    let fim = field.field_in_frame();
    if !raster.has_hsync(raster.frame_line(fim, n)) {
        return None;
    }
    let (_, edge) = zero_h(field).into_iter().find(|(m, _)| *m == n)?;
    // zero_h reports true time (with the line's timing offset); the samples are on the grid.
    let edge = edge - f64::from(field.timing_offsets()[n as usize]);
    let ch = usize::from(field.format().form == SignalForm::SVideo);
    let fs = raster.fs_mhz();
    let fsc = system.fsc()?.to_f64() / 1e6;
    let line = field.line(ch, n);
    // The flat part of the burst.
    let from = ((spec.start_us + 0.4) * fs) as usize;
    let to = ((spec.start_us + spec.cycles / fsc - 0.4) * fs) as usize;
    let [_, b, c] =
        fit_quadrature((from..to).map(|i| (fsc * (i as f64 - edge) / fs, f64::from(line[i]))));
    let angle = burst_angle_deg(system, field.absolute_line(n))?;
    let deg = (libm::atan2(c, b).to_degrees() - angle).rem_euclid(360.0);
    Some(if deg > 180.0 { deg - 360.0 } else { deg })
}

/// The vectors of the seven SMPTE (or the first seven EBU) bars on line `n`, each over the
/// middle 60% of the bar.
pub fn bar_vectors(g: &Geometry, field: &AnalogField, n: u32, bars: usize) -> Vec<Vector> {
    let width = g.width_us / bars as f64;
    (0..bars.min(7))
        .map(|k| {
            let centre = (k as f64 + 0.5) * width;
            demodulate(field, 0, n, centre - 0.3 * width, centre + 0.3 * width)
        })
        .collect()
}

/// The vectors of the seven SMPTE (or the first seven EBU) bars on line `n` of a component
/// (YPbPr) field, such as a decoder's output: the mean Y, Pb and Pr over the middle 60% of each
/// bar, with Pb/Pr turned into U/V, so they compare with [`bar_vectors`] on the encoded signal.
pub fn component_vectors(g: &Geometry, field: &AnalogField, n: u32, bars: usize) -> Vec<Vector> {
    let raster = Raster::new(*field.format()).expect("a field's format is valid");
    let [y, pb, pr] = [0, 1, 2].map(|ch| Line::from_field_with(&raster, field, ch, n));
    let width = g.width_us / bars as f64;
    (0..bars.min(7))
        .map(|k| {
            let centre = (k as f64 + 0.5) * width;
            let (a, b) = (centre - 0.3 * width, centre + 0.3 * width);
            let (u, v) = pbpr_to_uv(pb.mean(a, b), pr.mean(a, b));
            Vector {
                luma: y.mean(a, b),
                u,
                v,
            }
        })
        .collect()
}

/// PSNR of channel `ch` of `field` against `reference`, in dB, over `lines` between `from_us`
/// and `to_us` of the active line, with black-to-white (or a colour-difference channel's full
/// range) as the peak.
pub fn psnr_db(
    reference: &AnalogField,
    field: &AnalogField,
    ch: usize,
    lines: &[u32],
    from_us: f64,
    to_us: f64,
) -> f64 {
    let raster = Raster::new(*field.format()).expect("a field's format is valid");
    let reference_raster = Raster::new(*reference.format()).expect("a field's format is valid");
    let (mut sum, mut count) = (0.0, 0usize);
    for &n in lines {
        let a = Line::from_field_with(&reference_raster, reference, ch, n);
        let b = Line::from_field_with(&raster, field, ch, n);
        for i in a.range(from_us, to_us) {
            let d = f64::from(a.samples[i]) - f64::from(b.samples[i]);
            sum += d * d;
            count += 1;
        }
    }
    let mse = sum / count.max(1) as f64;
    if mse == 0.0 {
        f64::INFINITY
    } else {
        -10.0 * libm::log10(mse)
    }
}

/// Differential gain and phase.
#[derive(Debug, Clone, PartialEq)]
pub struct DgDp {
    /// Peak-to-peak subcarrier amplitude variation, % of its amplitude on the blanking-level
    /// (first) tread.
    pub dg_percent: f64,
    /// Peak-to-peak subcarrier phase variation, degrees.
    pub dp_deg: f64,
    /// Each tread's amplitude (relative to the first) and phase (degrees, relative to the first).
    pub treads: Vec<(f64, f64)>,
}

/// Differential gain and phase from a modulated staircase of `steps` steps, averaged over
/// `lines` of each field. The phase is the raw subcarrier phase (on PAL, before the V-switch):
/// a PAL decoder's line averaging would turn differential phase into a saturation error instead.
pub fn dg_dp(g: &Geometry, fields: &[&AnalogField], lines: &[u32], steps: u32) -> DgDp {
    let l = Pattern::staircase_layout(g, steps, true);
    assert!(
        l.subcarrier > 0.0,
        "differential gain needs a composite signal"
    );
    let edge = l.rise_us + g.family.envelope_rise_us();
    let mut sums = vec![(0.0, 0.0); l.treads.len()];
    for field in fields {
        let system = field
            .format()
            .color_system
            .expect("a colour-encoded signal");
        for &n in lines {
            let line = Line::from_field(field, 0, n);
            for (sum, &(a, b, _)) in sums.iter_mut().zip(&l.treads) {
                let v = demodulate_line(field, system, &line, n, a + edge, b - edge);
                sum.0 += v.u;
                sum.1 += v.v * v_switch(system, field.absolute_line(n));
            }
        }
    }
    let (u0, v0) = sums[0];
    let (a0, p0) = (libm::hypot(u0, v0), libm::atan2(v0, u0));
    let treads: Vec<(f64, f64)> = sums
        .iter()
        .map(|&(u, v)| {
            let d = (libm::atan2(v, u) - p0).to_degrees();
            (
                libm::hypot(u, v) / a0,
                (d + 180.0).rem_euclid(360.0) - 180.0,
            )
        })
        .collect();
    let spread = |f: fn(&(f64, f64)) -> f64| {
        let (lo, hi) = treads
            .iter()
            .map(f)
            .fold((f64::MAX, f64::MIN), |(lo, hi), v| (lo.min(v), hi.max(v)));
        hi - lo
    };
    DgDp {
        dg_percent: 100.0 * spread(|t| t.0),
        dp_deg: spread(|t| t.1),
        treads,
    }
}

/// Chroma/luma inequalities.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChromaLuma {
    /// Chroma later than luma, ns.
    pub delay_ns: f64,
    /// Chroma gain relative to luma gain (1: equal).
    pub gain: f64,
}

/// Chroma/luma delay and gain from the modulated pulse on component (or digital) signals: the
/// peak of the Pb (or Pr) pulse against the peak of the Y pulse.
pub fn chroma_luma_component(g: &Geometry, y: &Line, c: &Line) -> ChromaLuma {
    let l = Pattern::pulse_bar_layout(g);
    let (from, to) = (
        l.modulated_centre_us - l.modulated_had_us,
        l.modulated_centre_us + l.modulated_had_us,
    );
    let base = y.mean(
        l.modulated_centre_us - 2.0 * l.modulated_had_us,
        l.modulated_centre_us - 1.2 * l.modulated_had_us,
    );
    let (ty, py) = pulse_peak(y, from, to, base);
    let (tc, pc) = pulse_peak(c, from, to, 0.0);
    ChromaLuma {
        delay_ns: 1000.0 * (tc - ty),
        gain: (pc / l.modulated_chroma) / (py / l.modulated_luma),
    }
}

/// Chroma/luma delay and gain from the modulated pulse on line `n` of a composite field: the
/// luma pulse through a 1.5 MHz low-pass against the chroma envelope, demodulated against the
/// exact subcarrier and low-passed the same way.
pub fn chroma_luma_composite(g: &Geometry, field: &AnalogField, n: u32) -> ChromaLuma {
    let system = field
        .format()
        .color_system
        .expect("a colour-encoded signal");
    let line = Line::from_field(field, 0, n);
    let fs_hz = line.fs_mhz * 1e6;
    let lowpass = Fir::lowpass(fs_hz, 1.5e6, 1.0e6, 60.0);
    let abs = field.absolute_line(n);
    let spl = field.samples_per_line();
    let (mut i_mix, mut q_mix) = (vec![0.0f32; line.len()], vec![0.0f32; line.len()]);
    for (k, x) in line.samples.iter().enumerate() {
        let phi = system
            .subcarrier_phase_at(abs, k as u32, spl)
            .expect("not SECAM");
        let (s, c) = libm::sincos(TAU * phi);
        i_mix[k] = (2.0 * f64::from(*x) * s) as f32;
        q_mix[k] = (2.0 * f64::from(*x) * c) as f32;
    }
    let luma = Line::new(lowpass.apply_vec(&line.samples), line.fs_mhz, line.t0_us);
    let (i, q) = (lowpass.apply_vec(&i_mix), lowpass.apply_vec(&q_mix));
    let envelope: Vec<f32> = i
        .iter()
        .zip(&q)
        .map(|(a, b)| libm::hypotf(*a, *b))
        .collect();
    let chroma = Line::new(envelope, line.fs_mhz, line.t0_us);
    chroma_luma_component(g, &luma, &chroma)
}

// --- Pulse and bar ---------------------------------------------------------------------------

/// Linear-distortion figures from the 2T pulse and bar.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PulseBar {
    /// 2T pulse amplitude over bar amplitude.
    pub pulse_bar_ratio: f64,
    /// The pulse-to-bar K rating, %: ¼·|1 − P/B|·100.
    pub k_pb_percent: f64,
    /// Half-amplitude duration of the 2T pulse, ns.
    pub had_ns: f64,
    /// Bar tilt, % of the bar amplitude: the level 1 µs into the bar minus the level 1 µs before
    /// its end.
    pub tilt_percent: f64,
}

/// Measures the 2T pulse and bar on a luma (or composite) line.
pub fn pulse_bar(g: &Geometry, y: &Line) -> PulseBar {
    let l = Pattern::pulse_bar_layout(g);
    let had = l.pulse_had_us;
    let base = y.mean(0.06 * g.width_us, l.pulse_centre_us - 3.0 * had);
    let (bar0, bar1) = (l.bar.0 + l.rise_us, l.bar.1 - l.rise_us);
    let bar = y.mean(bar0 + 1.0, bar1 - 1.0) - base;
    let (tp, pulse) = pulse_peak(y, l.pulse_centre_us - had, l.pulse_centre_us + had, base);
    let half = base + pulse / 2.0;
    let left = crossing(y, tp - 2.0 * had, tp, half, true);
    let right = crossing(y, tp, tp + 2.0 * had, half, false);
    let had_ns = match (left, right) {
        (Some(a), Some(b)) => 1000.0 * (b - a),
        _ => f64::NAN,
    };
    let start = y.mean(bar0 + 1.0, bar0 + 1.5) - base;
    let end = y.mean(bar1 - 1.5, bar1 - 1.0) - base;
    let ratio = pulse / bar;
    PulseBar {
        pulse_bar_ratio: ratio,
        k_pb_percent: 25.0 * (1.0 - ratio).abs(),
        had_ns,
        tilt_percent: 100.0 * (start - end) / bar,
    }
}

// --- Timing ----------------------------------------------------------------------------------

/// Timing jitter of the horizontal sync, from the 0H points of the lines with normal sync.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Jitter {
    /// R.m.s. difference between consecutive lines' 0H, ns.
    pub line_to_line_ns: f64,
    /// R.m.s. deviation of 0H from its mean, ns.
    pub rms_ns: f64,
    /// Largest minus smallest 0H, ns.
    pub peak_to_peak_ns: f64,
    /// Lines measured.
    pub lines: usize,
}

/// The 0H point of each line of `field` with normal sync: the interpolated 50% point of the sync
/// leading edge, plus the line's timing offset, in samples from the line's nominal start.
/// Returns `(line, 0H)`; the field's first line is left out (its edge starts in the previous
/// field).
pub fn zero_h(field: &AnalogField) -> Vec<(u32, f64)> {
    let raster = Raster::new(*field.format()).expect("a field's format is valid");
    let ch = raster.sync_channels()[0];
    let x = field.channel(ch);
    let spl = field.samples_per_line() as usize;
    let level = field.format().levels.sync_tip_v / 2.0;
    let reach = (2.0 * raster.fs_mhz()) as usize;
    let fim = field.field_in_frame();
    (1..field.line_count())
        .filter(|&n| raster.has_hsync(raster.frame_line(fim, n)))
        .filter_map(|n| {
            let s = n as usize * spl;
            (s - reach..(s + reach).min(x.len() - 1)).find_map(|k| {
                let (a, b) = (f64::from(x[k]), f64::from(x[k + 1]));
                (a > level && b <= level).then(|| {
                    let pos = k as f64 + (a - level) / (a - b) - s as f64;
                    (n, pos + f64::from(field.timing_offsets()[n as usize]))
                })
            })
        })
        .collect()
}

/// Timing jitter over `fields`.
pub fn jitter(fields: &[&AnalogField]) -> Jitter {
    let (mut all, mut diffs) = (Vec::new(), Vec::new());
    let mut fs = 1.0;
    for field in fields {
        fs = field.format().sample_rate.hz().to_f64() / 1e9; // samples per ns
        let points = zero_h(field);
        for w in points.windows(2) {
            if w[1].0 == w[0].0 + 1 {
                diffs.push(w[1].1 - w[0].1);
            }
        }
        all.extend(points.iter().map(|p| p.1));
    }
    let m = mean(all.iter().copied());
    let rms =
        |v: &[f64], centre: f64| libm::sqrt(mean(v.iter().map(|x| (x - centre) * (x - centre))));
    let (lo, hi) = all
        .iter()
        .fold((f64::MAX, f64::MIN), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
    Jitter {
        line_to_line_ns: rms(&diffs, 0.0) / fs,
        rms_ns: rms(&all, m) / fs,
        peak_to_peak_ns: (hi - lo) / fs,
        lines: all.len(),
    }
}
