//! Band-limited building blocks for test signals: sin² steps, bars, pulses and packets.
//! Times are in µs.

use mrvs_dsp::math::sin_cos_turns;

/// The 10–90% rise of a sin² step, as a fraction of its total transition time τ:
/// `(2/π)(asin √0.9 − asin √0.1)`.
const RISE_FRACTION: f64 = 0.590_334_470_6;

/// A sin² step from 0 to 1 whose 50% point is at `t0` and whose 10–90% rise time is `rise`.
#[inline]
pub fn step(t: f64, t0: f64, rise: f64) -> f64 {
    let tau = rise / RISE_FRACTION;
    let x = (t - t0) / tau + 0.5;
    if x <= 0.0 {
        0.0
    } else if x >= 1.0 {
        1.0
    } else {
        let (s, _) = sin_cos_turns((x * 0.25) as f32);
        f64::from(s * s)
    }
}

/// How far either side of a step's 50% point it is still changing.
pub fn step_extent(rise: f64) -> f64 {
    0.5 * rise / RISE_FRACTION
}

/// 1 between `a` and `b` (50% points), with sin² edges.
#[inline]
pub fn bar(t: f64, a: f64, b: f64, rise: f64) -> f64 {
    step(t, a, rise) - step(t, b, rise)
}

/// A sin² pulse of height 1 centred at `centre`, with half-amplitude duration `had`:
/// cos²(π(t − centre) / 2·had) for |t − centre| < had.
#[inline]
pub fn pulse(t: f64, centre: f64, had: f64) -> f64 {
    let x = (t - centre) / had;
    if x.abs() >= 1.0 {
        0.0
    } else {
        let (_, c) = sin_cos_turns((x * 0.25) as f32);
        f64::from(c * c)
    }
}

/// sin(2π·turns) with the fraction taken in `f64` first, so large phases stay exact.
#[inline]
pub fn sin_turns(turns: f64) -> f64 {
    let (s, _) = sin_cos_turns((turns - libm::floor(turns)) as f32);
    f64::from(s)
}

/// cos(2π·turns), like [`sin_turns`].
#[inline]
pub fn cos_turns(turns: f64) -> f64 {
    let (_, c) = sin_cos_turns((turns - libm::floor(turns)) as f32);
    f64::from(c)
}

/// A piecewise-constant signal with sin² transitions: `levels[0]` before `edges[0]`,
/// `levels[k]` between `edges[k-1]` and `edges[k]`, and so on (`levels.len() == edges.len() + 1`).
pub fn segments<const N: usize>(t: f64, edges: &[f64], levels: &[[f64; N]], rise: f64) -> [f64; N] {
    let mut out = levels[0];
    for (k, edge) in edges.iter().enumerate() {
        let s = step(t, *edge, rise);
        if s > 0.0 {
            for (o, (a, b)) in out.iter_mut().zip(levels[k].iter().zip(&levels[k + 1])) {
                *o += (b - a) * s;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The time where `f` crosses `level`, by bisection.
    fn crossing(f: impl Fn(f64) -> f64, level: f64, mut lo: f64, mut hi: f64) -> f64 {
        for _ in 0..60 {
            let mid = 0.5 * (lo + hi);
            if f(mid) < level {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        lo
    }

    #[test]
    fn step_rise_time_and_midpoint() {
        let f = |t| step(t, 2.0, 0.14);
        assert!((f(2.0) - 0.5).abs() < 1e-6);
        let rise = crossing(f, 0.9, 1.0, 3.0) - crossing(f, 0.1, 1.0, 3.0);
        assert!((rise - 0.14).abs() < 1e-5, "{rise}");
        assert_eq!(f(2.0 - step_extent(0.14) - 1e-9), 0.0);
        assert_eq!(f(2.0 + step_extent(0.14) + 1e-9), 1.0);
    }

    #[test]
    fn pulse_half_amplitude_duration() {
        let had = 0.25;
        let f = |t| pulse(t, 0.0, had);
        assert!((f(0.0) - 1.0).abs() < 1e-7);
        let width = 2.0 * (crossing(|t| -f(t), -0.5, 0.0, 1.0));
        assert!((width - had).abs() < 1e-5, "{width}");
    }

    #[test]
    fn segments_switch_levels() {
        let levels = [[0.0], [1.0], [0.25]];
        let edges = [1.0, 2.0];
        assert_eq!(segments(0.0, &edges, &levels, 0.1), [0.0]);
        assert!((segments(1.5, &edges, &levels, 0.1)[0] - 1.0).abs() < 1e-12);
        assert!((segments(3.0, &edges, &levels, 0.1)[0] - 0.25).abs() < 1e-12);
        assert!((segments(2.0, &edges, &levels, 0.1)[0] - 0.625).abs() < 1e-6);
    }
}
