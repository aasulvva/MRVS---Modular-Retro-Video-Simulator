//! Burst lock: the burst measured on each line, the subcarrier PLL, PAL ident, ACC and the
//! colour killer.
//!
//! The samples' bursts sit at their exact phase; a line's real burst arrives late by its timing
//! offset τ, so its phase is behind by fsc·τ. The PLL follows that with its loop bandwidth, and
//! the decoded chroma is turned by what it doesn't follow: −fsc·τ − (the PLL's estimate). A wide
//! loop follows time-base errors line by line; a narrow one gives hue errors on unstable
//! sources.

use std::collections::VecDeque;

use mrvs_core::signal::{AnalogField, SignalForm};
use mrvs_core::standards::{BurstPhase, BurstSpec, ColorSystem};
use mrvs_dsp::pll::TrackingLoop;

use crate::encode::v_switch;
use crate::raster::Raster;

/// Lines over which ACC smooths the burst amplitude.
const ACC_LINES: f64 = 50.0;
/// ACC's gain limits.
const ACC_RANGE: (f64, f64) = (0.25, 4.0);
/// Below this fraction of the nominal amplitude, a line has no usable burst.
const NO_BURST: f64 = 0.1;
/// PAL ident looks at this many lines and flips when this many of them disagree.
const IDENT_LINES: usize = 16;
const IDENT_FLIP: usize = 12;

/// How the decoder treats one line's chroma.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct LineChroma {
    /// Turn the chroma by this much, in degrees, in the physical U/±V plane.
    pub rotate_deg: f64,
    /// ACC gain, or 0 where the colour killer is on.
    pub gain: f64,
    /// The decoder's V switch is the opposite of the signal's (wrong PAL ident).
    pub flip_v: bool,
}

/// The burst PLL, ACC, killer and ident state, run over the fields in order.
#[derive(Debug, Clone)]
pub(super) struct BurstLock {
    system: ColorSystem,
    spec: BurstSpec,
    raster: Raster,
    channel: usize,
    /// The flat part of the burst, in samples.
    window: std::ops::Range<usize>,
    fsc_per_sample: f64,
    pll: TrackingLoop,
    acc: bool,
    amplitude: Option<f64>,
    killer: f64,
    killed: bool,
    /// +1 while the decoder's V switch matches the signal's.
    ident: f64,
    disagreements: VecDeque<bool>,
}

impl BurstLock {
    pub fn new(raster: Raster, pll_hz: f64, acc: bool, killer_fraction: f64) -> BurstLock {
        let format = *raster.format();
        let system = format.color_system.expect("an encoded input");
        let spec = system.burst().expect("a QAM system");
        let fs = raster.fs_mhz();
        let fsc = system.fsc().expect("a QAM system").to_f64() / 1e6;
        let window = burst_window(&raster);
        let line_hz = 1e6 / raster.line_us();
        BurstLock {
            system,
            spec,
            channel: usize::from(format.form == SignalForm::SVideo),
            window,
            fsc_per_sample: fsc / fs,
            pll: TrackingLoop::with_bandwidth(pll_hz, line_hz).wrapping(),
            acc,
            amplitude: None,
            killer: killer_fraction,
            killed: false,
            ident: 1.0,
            disagreements: VecDeque::with_capacity(IDENT_LINES),
            raster,
        }
    }

    /// The nominal burst amplitude (peak), V.
    fn nominal(&self) -> f64 {
        self.spec.amplitude_pp_v / 2.0
    }

    /// The burst angle the decoder expects with V switch `switch`.
    fn angle(&self, switch: f64) -> f64 {
        match self.spec.phase {
            BurstPhase::Fixed(a) => a,
            BurstPhase::Swinging { base, swing } => base - switch * swing,
        }
    }

    /// The burst of line `n`: amplitude (peak, V) and angle (degrees, from +U towards +V).
    fn measure(&self, field: &AnalogField, n: u32) -> (f64, f64) {
        fit_burst(field, self.channel, n, self.system, &self.window)
    }

    /// Runs burst lock over the next field.
    pub fn process(&mut self, field: &AnalogField) -> Vec<LineChroma> {
        let fim = field.field_in_frame();
        let nominal = self.nominal();
        (0..field.line_count())
            .map(|n| {
                let tau = f64::from(field.timing_offsets()[n as usize]);
                let abs = field.absolute_line(n);
                let line = self.raster.frame_line(fim, n);
                let estimate = if self.raster.has_hsync(line) {
                    let (amplitude, angle) = self.measure(field, n);
                    if amplitude > NO_BURST * nominal {
                        let switch = self.ident * v_switch(self.system, abs);
                        if self.system.is_pal() {
                            self.ident_check(angle, switch);
                        }
                        let switch = self.ident * v_switch(self.system, abs);
                        let deviation = wrap_turns((angle - self.angle(switch)) / 360.0);
                        let error = wrap_turns(deviation - self.fsc_per_sample * tau);
                        self.smooth(amplitude);
                        self.pll.update(error)
                    } else {
                        self.smooth(amplitude);
                        self.pll.hold()
                    }
                } else {
                    self.pll.estimate()
                };
                let amplitude = self.amplitude.unwrap_or(0.0);
                if self.killer > 0.0 {
                    if amplitude < self.killer * nominal {
                        self.killed = true;
                    } else if amplitude > 1.25 * self.killer * nominal {
                        self.killed = false;
                    }
                }
                let gain = if self.killed {
                    0.0
                } else if self.acc && amplitude > 0.0 {
                    (nominal / amplitude).clamp(ACC_RANGE.0, ACC_RANGE.1)
                } else {
                    1.0
                };
                LineChroma {
                    rotate_deg: 360.0 * wrap_turns(-self.fsc_per_sample * tau - estimate),
                    gain,
                    flip_v: self.ident < 0.0,
                }
            })
            .collect()
    }

    fn smooth(&mut self, amplitude: f64) {
        self.amplitude = Some(match self.amplitude {
            Some(a) => a + (amplitude - a) / ACC_LINES,
            None => amplitude,
        });
    }

    /// PAL ident: compares the measured swing with the decoder's V switch, and flips the switch
    /// when most recent lines disagree.
    fn ident_check(&mut self, angle: f64, switch: f64) {
        let distance = |a: f64| (wrap_turns((angle - a) / 360.0)).abs();
        let measured = if distance(self.angle(1.0)) <= distance(self.angle(-1.0)) {
            1.0
        } else {
            -1.0
        };
        if self.disagreements.len() == IDENT_LINES {
            self.disagreements.pop_front();
        }
        self.disagreements.push_back(measured != switch);
        if self.disagreements.iter().filter(|d| **d).count() >= IDENT_FLIP {
            self.ident = -self.ident;
            self.disagreements.clear();
        }
    }
}

/// The flat part of the burst, in samples from 0H (0.4 µs in from each end of its envelope).
///
/// # Panics
/// If the raster's colour system has no burst.
pub(crate) fn burst_window(raster: &Raster) -> std::ops::Range<usize> {
    let system = raster.format().color_system.expect("an encoded signal");
    let spec = system.burst().expect("a QAM system");
    let fs = raster.fs_mhz();
    let fsc = system.fsc().expect("a QAM system").to_f64() / 1e6;
    (libm::ceil((spec.start_us + 0.4) * fs) as usize)
        ..(libm::floor((spec.start_us + spec.cycles / fsc - 0.4) * fs) as usize)
}

/// Fits line `n`'s burst on `channel` over `window` at the exact subcarrier phase: its amplitude
/// (peak, V) and angle (degrees, from +U towards +V).
pub(crate) fn fit_burst(
    field: &AnalogField,
    channel: usize,
    n: u32,
    system: ColorSystem,
    window: &std::ops::Range<usize>,
) -> (f64, f64) {
    let x = field.line(channel, n);
    let abs = field.absolute_line(n);
    let spl = field.samples_per_line();
    // Least squares of x = a·sin φ + b·cos φ + c.
    let mut m = [[0.0f64; 3]; 3];
    let mut r = [0.0f64; 3];
    let end = window.end.min(x.len());
    for (i, sample) in x.iter().enumerate().take(end).skip(window.start) {
        let turns = system
            .subcarrier_phase_at(abs, i as u32, spl)
            .expect("a QAM system");
        let (s, c) = libm::sincos(std::f64::consts::TAU * turns);
        let row = [s, c, 1.0];
        for j in 0..3 {
            for k in 0..3 {
                m[j][k] += row[j] * row[k];
            }
            r[j] += row[j] * f64::from(*sample);
        }
    }
    let [a, b, _] = solve3(m, r);
    // x = A·sin(φ + θ) = A cos θ · sin φ + A sin θ · cos φ.
    (libm::hypot(a, b), libm::atan2(b, a).to_degrees())
}

/// `x` in turns wrapped to −½…½.
pub(crate) fn wrap_turns(x: f64) -> f64 {
    x - libm::floor(x + 0.5)
}

/// Solves the 3×3 system `m·x = r` (Cramer's rule; the normal equations are well conditioned
/// over several burst cycles).
fn solve3(m: [[f64; 3]; 3], r: [f64; 3]) -> [f64; 3] {
    let det = |m: &[[f64; 3]; 3]| {
        m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
            - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
    };
    let d = det(&m);
    if d.abs() < 1e-12 {
        return [0.0; 3];
    }
    let mut out = [0.0; 3];
    for (j, o) in out.iter_mut().enumerate() {
        let mut mj = m;
        for (row, value) in mj.iter_mut().zip(r) {
            row[j] = value;
        }
        *o = det(&mj) / d;
    }
    out
}
