//! Tracking loops: the second-order loops of a TV's horizontal AFC and colour burst PLL, updated
//! once per measurement (once per line).

/// A second-order (type 2) tracking loop, updated once per measurement: an alpha-beta tracker
/// whose gains place its poles where a continuous loop with natural frequency ωn and damping ζ
/// has them (z = e^{sT}), so it stays stable at any bandwidth. It follows a step with no
/// steady-state error and a ramp (a frequency offset) with none either.
///
/// Values are plain numbers, or phases in turns with [`TrackingLoop::wrapping`] (errors and the
/// estimate wrap to −½…½).
#[derive(Debug, Clone)]
pub struct TrackingLoop {
    alpha: f64,
    beta: f64,
    wrap: bool,
    estimate: f64,
    rate: f64,
    started: bool,
}

/// The damping both MRVS loops use (critically damped would be 1).
pub const DAMPING: f64 = std::f64::consts::FRAC_1_SQRT_2;

impl TrackingLoop {
    /// A loop with natural frequency `wn_per_update` (radians per update) and damping `zeta`.
    pub fn new(wn_per_update: f64, zeta: f64) -> Self {
        assert!(
            wn_per_update > 0.0 && zeta > 0.0,
            "the loop needs ωn > 0 and ζ > 0"
        );
        let decay = libm::exp(-zeta * wn_per_update);
        let ringing = if zeta < 1.0 {
            libm::cos(wn_per_update * libm::sqrt(1.0 - zeta * zeta))
        } else {
            libm::cosh(wn_per_update * libm::sqrt(zeta * zeta - 1.0))
        };
        // The alpha-beta tracker's characteristic polynomial is z² − (2 − α − β)z + (1 − α).
        let alpha = 1.0 - decay * decay;
        let beta = 2.0 - alpha - 2.0 * decay * ringing;
        TrackingLoop {
            alpha,
            beta,
            wrap: false,
            estimate: 0.0,
            rate: 0.0,
            started: false,
        }
    }

    /// A loop whose error decays as e^{−n/τ} (τ = `updates`, ζ = [`DAMPING`]).
    pub fn with_time_constant(updates: f64) -> Self {
        assert!(updates > 0.0, "the time constant must be positive");
        TrackingLoop::new(1.0 / (DAMPING * updates), DAMPING)
    }

    /// A loop with noise bandwidth `bandwidth_hz` (one-sided, B_L = ωn/2·(ζ + 1/4ζ)) updated at
    /// `update_hz` (ζ = [`DAMPING`]).
    pub fn with_bandwidth(bandwidth_hz: f64, update_hz: f64) -> Self {
        assert!(bandwidth_hz > 0.0, "the bandwidth must be positive");
        let wn = 2.0 * bandwidth_hz / (DAMPING + 1.0 / (4.0 * DAMPING));
        TrackingLoop::new(wn / update_hz, DAMPING)
    }

    /// Tracks a phase in turns: errors and the estimate wrap to −½…½.
    pub fn wrapping(mut self) -> Self {
        self.wrap = true;
        self
    }

    /// The gains (α, β).
    pub fn gains(&self) -> (f64, f64) {
        (self.alpha, self.beta)
    }

    /// Starts over, locked at `value` with no rate.
    pub fn reset(&mut self, value: f64) {
        self.estimate = self.wrapped(value);
        self.rate = 0.0;
        self.started = true;
    }

    /// The current estimate.
    pub fn estimate(&self) -> f64 {
        self.estimate
    }

    /// Feeds one measurement and returns the corrected estimate. The first measurement locks
    /// the loop at once (see [`TrackingLoop::reset`]).
    pub fn update(&mut self, measured: f64) -> f64 {
        if !self.started {
            self.reset(measured);
            return self.estimate;
        }
        let predicted = self.estimate + self.rate;
        let error = self.wrapped(measured - predicted);
        self.estimate = self.wrapped(predicted + self.alpha * error);
        self.rate += self.beta * error;
        self.estimate
    }

    /// No measurement this time (flywheeling): the estimate moves on at its rate.
    pub fn hold(&mut self) -> f64 {
        self.estimate = self.wrapped(self.estimate + self.rate);
        self.estimate
    }

    fn wrapped(&self, x: f64) -> f64 {
        if self.wrap {
            x - libm::floor(x + 0.5)
        } else {
            x
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_decays_with_the_time_constant() {
        let tau = 20.0;
        let mut l = TrackingLoop::with_time_constant(tau);
        l.update(0.0);
        let mut errors = Vec::new();
        for _ in 0..400 {
            errors.push(1.0 - l.update(1.0));
        }
        // The envelope after 3τ is about e^{−3} (with the overshoot of ζ = 0.707 around it).
        let late = errors[(3.0 * tau) as usize..]
            .iter()
            .fold(0.0f64, |m, e| m.max(e.abs()));
        assert!(late < 0.1, "{late}");
        assert!(errors[(tau / 4.0) as usize] > 0.4, "{}", errors[5]);
        assert!(errors[399].abs() < 1e-6);
    }

    #[test]
    fn a_ramp_is_followed_without_error() {
        let mut l = TrackingLoop::with_time_constant(10.0);
        let mut last = 0.0;
        for n in 0..500 {
            last = 0.01 * n as f64 - l.update(0.01 * n as f64);
        }
        assert!(last.abs() < 1e-6, "{last}");
    }

    #[test]
    fn it_flywheels_at_its_rate() {
        let mut l = TrackingLoop::with_time_constant(5.0);
        for n in 0..200 {
            l.update(2.0 * n as f64);
        }
        let held = l.hold();
        assert!((held - 400.0).abs() < 1e-6, "{held}");
    }

    #[test]
    fn phases_wrap() {
        let mut l = TrackingLoop::with_bandwidth(500.0, 15_734.0).wrapping();
        l.reset(0.45);
        // A measurement just across the wrap is a small step, not a turn back.
        for _ in 0..1000 {
            l.update(-0.48);
        }
        assert!((l.estimate() + 0.48).abs() < 1e-6, "{}", l.estimate());
        assert!(l.estimate() >= -0.5 && l.estimate() < 0.5);
    }

    #[test]
    fn wide_loops_follow_at_once() {
        // A very wide loop takes each measurement almost as it is.
        let mut l = TrackingLoop::with_bandwidth(1e6, 15_734.0);
        l.update(0.0);
        assert!((l.update(1.0) - 1.0).abs() < 1e-3);
        let (alpha, _) = l.gains();
        assert!(alpha > 0.999);
    }
}
