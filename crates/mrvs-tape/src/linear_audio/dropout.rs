//! The tape's flaws as the linear audio head meets them (#245): how far they lift the tape off
//! the head, sample by sample, and the rare loss at every frequency where the oxide is gone.
//!
//! A dropout on a linear track is mostly spacing: a crease, curl or speck of debris lifts the
//! tape, and the spacing loss (54.6·d/λ dB) takes the treble and leaves the bass. The flaws are
//! lengths of tape, so the speed sets both how often they pass and how long each lasts: at EP a
//! third as many a second as at SP, each three times as long. Edge damage (a creased or stretched
//! edge) is a slow, uneven lift lasting seconds, not more short dropouts.

use mrvs_core::module::Rng;
use mrvs_dsp::noise::{gaussian_pair, uniform, uniform_open};

/// A flaw's ramps and its hold's mean, mm of tape (2 ms and 12 ms at NTSC VHS SP, three times
/// as long at EP).
const FLAW_RAMP_MM: f64 = 0.07;
const FLAW_HOLD_MM: f64 = 0.4;
/// The range a flaw lifts the tape over, µm (drawn log-uniform).
const FLAW_LIFT_UM: (f64, f64) = (0.3, 3.0);
/// The share of flaws where oxide is missing, and their loss at every frequency, dB.
const OXIDE_SHARE: f32 = 0.1;
const OXIDE_DB: (f64, f64) = (4.0, 20.0);
/// Edge damage: the mean lift per unit of damage, µm; the spread of its (log-normal) wander;
/// each of its two smoothing poles' length of tape, mm; and the level it takes with it, dB per
/// µm (the track pulled partly off the head).
const EDGE_UM: f64 = 0.04;
const EDGE_SIGMA: f64 = 0.6;
const EDGE_CORR_MM: f64 = 15.0;
const EDGE_LEVEL_DB_PER_UM: f64 = 1.5;

/// The lift the tape's flaws and edge damage give one deck's linear track.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct EdgeLift {
    fs: f64,
    /// Flaws a second at this speed.
    flaw_rate_hz: f64,
    /// A flaw's ramp and mean hold, samples.
    ramp: f64,
    hold: f64,
    /// The edge's mean lift, µm, and its wander's poles' coefficients.
    edge_um: f64,
    edge_a: f64,
    edge_b: f64,
}

/// Where the lift is: the flaw under way or the gap to it, and the edge's wander.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct LiftState {
    flaw: Flaw,
    /// The wander: white noise through two poles, the second's output (variance ½).
    edge: [f64; 2],
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Flaw {
    /// Samples to the next flaw.
    Gap(f64),
    /// Position and length, samples; peak lift, µm; the oxide's loss (1 − gain).
    In {
        at: f64,
        len: f64,
        lift: f64,
        loss: f64,
    },
}

fn from_db(db: f64) -> f64 {
    libm::pow(10.0, db / 20.0)
}

impl EdgeLift {
    /// `flaws_per_m` flaws a metre and `edge_damage` (the module's multiple) on tape moving at
    /// `tape_mm_s`.
    pub fn new(fs: f64, tape_mm_s: f64, flaws_per_m: f64, edge_damage: f64) -> EdgeLift {
        let samples = |mm: f64| mm / tape_mm_s * fs;
        let edge_a = libm::exp(-1.0 / samples(EDGE_CORR_MM));
        EdgeLift {
            fs,
            flaw_rate_hz: flaws_per_m.max(0.0) * tape_mm_s / 1e3,
            ramp: samples(FLAW_RAMP_MM).max(1.0),
            hold: samples(FLAW_HOLD_MM),
            edge_um: edge_damage.max(0.0) * EDGE_UM,
            edge_a,
            edge_b: libm::sqrt(1.0 - edge_a * edge_a),
        }
    }

    /// Whether the tape lifts at all.
    pub fn active(&self) -> bool {
        self.flaw_rate_hz > 0.0 || self.edge_um > 0.0
    }

    /// A lift the tape rarely passes, µm (a flaw's highest on the edge's wander 3σ up).
    pub fn max_um(&self) -> f64 {
        let flaw = if self.flaw_rate_hz > 0.0 {
            FLAW_LIFT_UM.1
        } else {
            0.0
        };
        flaw + self.edge_um * libm::exp(3.0 * EDGE_SIGMA - EDGE_SIGMA * EDGE_SIGMA / 2.0)
    }

    /// The state at the start of the stream: the first gap, the wander drawn from its spread.
    pub fn start(&self, rng: &mut Rng) -> LiftState {
        LiftState {
            flaw: Flaw::Gap(self.gap(rng)),
            edge: {
                let z = f64::from(gaussian_pair(rng).0);
                [z, z * std::f64::consts::FRAC_1_SQRT_2]
            },
        }
    }

    fn gap(&self, rng: &mut Rng) -> f64 {
        if self.flaw_rate_hz > 0.0 {
            -libm::log(uniform_open(rng)) * self.fs / self.flaw_rate_hz
        } else {
            f64::INFINITY
        }
    }

    /// Writes the next samples' lift (µm) into `lift` and their gain at every frequency into
    /// `gain`.
    pub fn fill(&self, rng: &mut Rng, state: &mut LiftState, lift: &mut [f32], gain: &mut [f32]) {
        assert_eq!(lift.len(), gain.len(), "a gain for each lift");
        for (l, g) in lift.iter_mut().zip(gain.iter_mut()) {
            let (mut d, mut k) = (0.0, 1.0);
            if self.edge_um > 0.0 {
                let z = f64::from(gaussian_pair(rng).0);
                let [x1, x2] = &mut state.edge;
                *x1 = self.edge_a * *x1 + self.edge_b * z;
                *x2 = self.edge_a * *x2 + (1.0 - self.edge_a) * *x1;
                let unit = std::f64::consts::SQRT_2 * *x2;
                let e = self.edge_um * libm::exp(EDGE_SIGMA * unit - EDGE_SIGMA * EDGE_SIGMA / 2.0);
                d += e;
                k *= from_db(-EDGE_LEVEL_DB_PER_UM * e);
            }
            match &mut state.flaw {
                Flaw::Gap(left) => {
                    *left -= 1.0;
                    if *left <= 0.0 {
                        let (lo, hi) = FLAW_LIFT_UM;
                        let lift = lo * libm::pow(hi / lo, f64::from(uniform(rng)));
                        let loss = if uniform(rng) < OXIDE_SHARE {
                            let (lo, hi) = OXIDE_DB;
                            1.0 - from_db(-(lo + f64::from(uniform(rng)) * (hi - lo)))
                        } else {
                            0.0
                        };
                        let hold = -libm::log(uniform_open(rng)) * self.hold;
                        state.flaw = Flaw::In {
                            at: 0.0,
                            len: 2.0 * self.ramp + hold,
                            lift,
                            loss,
                        };
                    }
                }
                Flaw::In {
                    at,
                    len,
                    lift,
                    loss,
                } => {
                    let edge = (*at).min(*len - *at) / self.ramp;
                    let w = if edge >= 1.0 {
                        1.0
                    } else {
                        let s = libm::sin(std::f64::consts::FRAC_PI_2 * edge.max(0.0));
                        s * s
                    };
                    d += w * *lift;
                    k *= 1.0 - w * *loss;
                    *at += 1.0;
                    if *at >= *len {
                        state.flaw = Flaw::Gap(self.gap(rng));
                    }
                }
            }
            *l = d as f32;
            *g = k as f32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::graph::NodeId;
    use mrvs_core::module::Seeder;

    const FS: f64 = 48_000.0;
    /// NTSC VHS SP and EP, mm/s.
    const SP: f64 = 33.35;
    const EP: f64 = 11.12;

    /// `secs` of lift and gain.
    fn run(e: &EdgeLift, secs: f64, seed: u8) -> (Vec<f32>, Vec<f32>) {
        let mut rng = Seeder::new(u64::from(seed), NodeId(1)).rng(0, 0);
        let n = (secs * FS) as usize;
        let (mut lift, mut gain) = (vec![0.0; n], vec![0.0; n]);
        let mut st = e.start(&mut rng);
        for (l, g) in lift.chunks_mut(960).zip(gain.chunks_mut(960)) {
            e.fill(&mut rng, &mut st, l, g);
        }
        (lift, gain)
    }

    /// How many flaws start in `lift`, and their mean length, s.
    fn flaws(lift: &[f32]) -> (usize, f64) {
        let starts = lift
            .windows(2)
            .filter(|w| w[0] == 0.0 && w[1] > 0.0)
            .count();
        let lifted = lift.iter().filter(|l| **l > 0.0).count();
        (starts, lifted as f64 / starts.max(1) as f64 / FS)
    }

    #[test]
    fn flaws_follow_the_tape_speed() {
        // 150 flaws a metre: 5 a second at SP.
        let (sp, _) = run(&EdgeLift::new(FS, SP, 150.0, 0.0), 60.0, 1);
        let (ep, _) = run(&EdgeLift::new(FS, EP, 150.0, 0.0), 60.0, 2);
        let ((n_sp, len_sp), (n_ep, len_ep)) = (flaws(&sp), flaws(&ep));
        println!("SP {n_sp} flaws of {len_sp:.4} s, EP {n_ep} of {len_ep:.4} s");
        assert!((250..350).contains(&n_sp), "{n_sp}");
        let rate = n_sp as f64 / n_ep as f64;
        assert!((2.4..3.8).contains(&rate), "{rate}");
        let length = len_ep / len_sp;
        assert!((2.4..3.8).contains(&length), "{length}");
        // About 16 ms at SP: the ramps and the hold.
        assert!((0.013..0.020).contains(&len_sp), "{len_sp}");
        assert!(sp.iter().all(|l| f64::from(*l) <= FLAW_LIFT_UM.1 + 1e-6));
    }

    #[test]
    fn oxide_is_rarely_missing() {
        let (lift, gain) = run(&EdgeLift::new(FS, SP, 600.0, 0.0), 60.0, 3);
        let (n, _) = flaws(&lift);
        let dips = gain
            .windows(2)
            .filter(|w| w[0] == 1.0 && w[1] < 1.0)
            .count();
        let share = dips as f64 / n as f64;
        println!("{dips} of {n} flaws lose oxide");
        assert!((0.06..0.14).contains(&share), "{share}");
        assert!(gain.iter().all(|g| *g > 0.09 && *g <= 1.0));
    }

    #[test]
    fn edge_damage_is_a_slow_lift() {
        let e = EdgeLift::new(FS, SP, 0.0, 8.0);
        let (lift, gain) = run(&e, 120.0, 4);
        let mean = lift.iter().map(|l| f64::from(*l)).sum::<f64>() / lift.len() as f64;
        assert!((mean / (8.0 * EDGE_UM) - 1.0).abs() < 0.3, "{mean}");
        assert!(lift.iter().all(|l| *l > 0.0));
        // Slow: the lift hardly moves in a millisecond, but wanders over seconds.
        let step = lift
            .windows(48)
            .map(|w| (w[47] - w[0]).abs())
            .fold(0.0f32, f32::max);
        let (lo, hi) = lift
            .iter()
            .fold((f32::MAX, 0.0f32), |(lo, hi), l| (lo.min(*l), hi.max(*l)));
        println!("edge lift {lo:.3}–{hi:.3} µm, mean {mean:.3}, largest 1 ms step {step:.4}");
        assert!(step < 0.05 * (hi - lo), "{step}");
        assert!(hi > 2.0 * lo);
        // A little level goes with it, never much.
        assert!(gain.iter().all(|g| *g > 0.7 && *g < 1.0));
        assert!(f64::from(hi) < e.max_um() * 1.5);
    }

    #[test]
    fn a_clean_tape_never_lifts() {
        let e = EdgeLift::new(FS, SP, 0.0, 0.0);
        assert!(!e.active());
        let (lift, gain) = run(&e, 1.0, 5);
        assert!(lift.iter().all(|l| *l == 0.0) && gain.iter().all(|g| *g == 1.0));
    }
}
