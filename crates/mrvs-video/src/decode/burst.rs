//! Burst lock: the burst measured on each line, the subcarrier PLL, PAL ident, ACC and the
//! colour killer.
//!
//! The killer's detector is synchronous, as in real decoders: the level is each line's burst in
//! phase with the PLL's reference (unbiased by noise while locked). It kills colour when that
//! level falls below its threshold, or when the burst's SNR does: weak RF keeps its burst level
//! through the receiver's AGC, but drowns it in noise. The noise is the burst amplitude's change
//! from two lines before (half its mean square; two, so PAL's alternate lines compare like with
//! like). Snow moves the amplitude and the phase alike, new on every line; a phase error alone,
//! a VCR's head switch stepping it (#145) or a colour-under deck's hue jitter wobbling it from
//! line to line (#149), leaves the amplitude as it is and isn't noise.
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
/// Lines over which the colour killer's detector smooths the coherent burst level.
const KILLER_LINES: f64 = 100.0;
/// ACC's gain limits.
const ACC_RANGE: (f64, f64) = (0.25, 4.0);
/// Below this fraction of the nominal amplitude, a line has no usable burst.
const NO_BURST: f64 = 0.1;
/// PAL ident looks at this many lines and flips when this many of them disagree.
const IDENT_LINES: usize = 16;
const IDENT_FLIP: usize = 12;

/// The colour killer's settings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Killer {
    /// The burst level below which colour goes, as a fraction of nominal (0: never).
    pub fraction: f64,
    /// The burst SNR below which colour goes, dB (0: never).
    pub noise_db: f64,
    /// Colour comes back at this ratio above the thresholds (1.25: 25% above, about 1.9 dB).
    pub hysteresis: f64,
}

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
    /// The killer detector: the burst's in-phase part against the PLL's reference, smoothed.
    coherent: Option<f64>,
    /// The burst's noise power: half the mean square of its amplitude's change from two lines
    /// before, smoothed.
    noise: Option<f64>,
    /// The last two burst lines' amplitudes, the older first (`None` after a line without
    /// burst).
    last_amplitude: [Option<f64>; 2],
    killer: f64,
    /// The noise killer's threshold: the burst's SNR, dB (0: off).
    noise_db: f64,
    /// The killer turns colour back on above `killer × hysteresis` (and above the noise
    /// threshold by the same ratio).
    hysteresis: f64,
    killed: bool,
    /// +1 while the decoder's V switch matches the signal's.
    ident: f64,
    disagreements: VecDeque<bool>,
}

impl BurstLock {
    pub fn new(raster: Raster, pll_hz: f64, pull_hz: f64, acc: bool, killer: Killer) -> BurstLock {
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
            // The VCXO's pull range, in turns of phase per line.
            pll: TrackingLoop::with_bandwidth(pll_hz, line_hz)
                .wrapping()
                .rate_limit(pull_hz / line_hz),
            acc,
            amplitude: None,
            coherent: None,
            noise: None,
            last_amplitude: [None; 2],
            killer: killer.fraction,
            noise_db: killer.noise_db,
            hysteresis: killer.hysteresis,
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
        let out: Vec<LineChroma> = (0..field.line_count())
            .map(|n| {
                let tau = f64::from(field.timing_offsets()[n as usize]);
                let abs = field.absolute_line(n);
                let line = self.raster.frame_line(fim, n);
                let estimate = if self.raster.has_hsync(line) {
                    let (amplitude, angle) = self.measure(field, n);
                    let locked = amplitude > NO_BURST * nominal;
                    if locked && self.system.is_pal() {
                        // The swing against the reference the PLL holds (the burst's timing
                        // and any phase error it follows taken out), as a decoder's ident
                        // detector sees it after the reference oscillator.
                        let reference = self.fsc_per_sample * tau + self.pll.estimate();
                        let switch = self.ident * v_switch(self.system, abs);
                        self.ident_check(angle - 360.0 * reference, switch);
                    }
                    let switch = self.ident * v_switch(self.system, abs);
                    let deviation = wrap_turns((angle - self.angle(switch)) / 360.0);
                    let error = wrap_turns(deviation - self.fsc_per_sample * tau);
                    // The killer detector: the burst against the reference the PLL holds now.
                    let residual = wrap_turns(error - self.pll.estimate());
                    let in_phase = amplitude * libm::cos(std::f64::consts::TAU * residual);
                    self.coherent = Some(match self.coherent {
                        Some(c) => c + (in_phase - c) / KILLER_LINES,
                        None => in_phase,
                    });
                    if let Some(before) = self.last_amplitude[0] {
                        let n2 = 0.5 * (amplitude - before) * (amplitude - before);
                        self.noise = Some(match self.noise {
                            Some(c) => c + (n2 - c) / KILLER_LINES,
                            None => n2,
                        });
                    }
                    self.last_amplitude = [self.last_amplitude[1], locked.then_some(amplitude)];
                    self.smooth(amplitude);
                    if locked {
                        self.pll.update(error)
                    } else {
                        self.pll.hold()
                    }
                } else {
                    self.pll.estimate()
                };
                let amplitude = self.amplitude.unwrap_or(0.0);
                self.update_killer(nominal);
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
            .collect();
        out
    }

    /// Turns the killer on below either threshold, and off again only when the detector is
    /// above both by the hysteresis.
    fn update_killer(&mut self, nominal: f64) {
        let Some(level) = self.coherent else {
            return;
        };
        let level_on = self.killer > 0.0;
        let noise_on = self.noise_db > 0.0;
        // The burst's SNR: the in-phase level against the amplitude's noise (none measured
        // until two burst lines in a row).
        let snr_db = match self.noise {
            _ if level <= 0.0 => f64::NEG_INFINITY,
            Some(n2) => 10.0 * libm::log10(level * level / n2.max(f64::MIN_POSITIVE)),
            None => f64::INFINITY,
        };
        let below =
            (level_on && level < self.killer * nominal) || (noise_on && snr_db < self.noise_db);
        let hysteresis_db = 20.0 * libm::log10(self.hysteresis);
        let above = (!level_on || level > self.hysteresis * self.killer * nominal)
            && (!noise_on || snr_db > self.noise_db + hysteresis_db);
        if below {
            self.killed = true;
        } else if above {
            self.killed = false;
        }
    }

    fn smooth(&mut self, amplitude: f64) {
        self.amplitude = Some(match self.amplitude {
            Some(a) => a + (amplitude - a) / ACC_LINES,
            None => amplitude,
        });
    }

    /// PAL ident: compares the measured swing with the decoder's V switch, and flips the switch
    /// when most recent lines disagree. A burst near the middle of the swing says nothing.
    fn ident_check(&mut self, angle: f64, switch: f64) {
        let distance = |a: f64| (wrap_turns((angle - a) / 360.0)).abs();
        let (plus, minus) = (distance(self.angle(1.0)), distance(self.angle(-1.0)));
        let swing = match self.spec.phase {
            BurstPhase::Swinging { swing, .. } => swing / 360.0,
            BurstPhase::Fixed(_) => 0.0,
        };
        // A burst that doesn't swing (NTSC-4.43 on a PAL-60 set) sits halfway between: no ident
        // either way, rather than whichever side the PLL's wobble leans to.
        let disagrees = (plus - minus).abs() >= swing / 2.0 && (plus <= minus) != (switch > 0.0);
        if self.disagreements.len() == IDENT_LINES {
            self.disagreements.pop_front();
        }
        self.disagreements.push_back(disagrees);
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
