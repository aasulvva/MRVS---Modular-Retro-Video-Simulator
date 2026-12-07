//! Test patterns, defined in continuous time so that the `[DIGITAL-VIDEO]` and `[ANALOG-VIDEO]` generators
//! (and the measurements) share one definition.
//!
//! A pattern is evaluated on one picture row at a time, at sample times in µs from the start of
//! active video. It produces Y'PbPr (signal-normalised: Y' 0–1, Pb/Pr ±0.5) and, for composite
//! targets, an extra subcarrier term given as U/V amplitudes in the same units (for the
//! modulated staircase and the modulated pulse, which have no component equivalent).
//!
//! Horizontal positions are fractions of the active line, so a pattern fills the 720 digital
//! samples (53.3 µs) and the analog active line (52.7 µs at 525, 52.0 µs at 625) alike, while
//! frequencies are absolute: a 2 MHz packet is 2 MHz in both. Edges are sin² steps with stated
//! rise times, so nothing aliases at 13.5 MHz.

use mrvs_core::standards::LineStandard;

use crate::colour::{Matrix, uv_vector_rgb};
use crate::shapes::{bar, cos_turns, pulse, segments, sin_turns, step};

/// The standard family a pattern is drawn for: it sets T, the multiburst frequencies and the
/// test-signal amplitudes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Family {
    /// 525/59.94 (and 240p).
    Sd525,
    /// 625/50 (and 288p).
    Sd625,
    /// 720p and 1080i/p.
    Hd,
}

impl Family {
    pub fn of(standard: LineStandard) -> Family {
        match standard {
            LineStandard::Sd525 | LineStandard::P240 { .. } => Family::Sd525,
            LineStandard::Sd625 | LineStandard::P288 { .. } => Family::Sd625,
            LineStandard::Hd720 { .. } | LineStandard::Hd1080 { .. } => Family::Hd,
        }
    }

    /// The "T" of pulse-and-bar testing, 1 / (2 × nominal bandwidth): 125 ns (4 MHz), 100 ns
    /// (5 MHz), 16.7 ns (30 MHz).
    pub fn t_us(self) -> f64 {
        match self {
            Family::Sd525 => 0.125,
            Family::Sd625 => 0.1,
            Family::Hd => 1.0 / 60.0,
        }
    }

    /// Nominal luma bandwidth, used to band-limit noise measurements: 4.2 MHz (System M),
    /// 5.0 MHz (System B/G), 30 MHz (HD).
    pub fn video_bandwidth_mhz(self) -> f64 {
        match self {
            Family::Sd525 => 4.2,
            Family::Sd625 => 5.0,
            Family::Hd => 30.0,
        }
    }

    /// Luma multiburst packets: NTC-7 for 525; 0.5–4.8 MHz for 625; 1–30 MHz for HD.
    pub fn multiburst_mhz(self) -> [f64; 6] {
        match self {
            Family::Sd525 => [0.5, 1.25, 2.0, 3.0, 3.58, 4.2],
            Family::Sd625 => [0.5, 1.0, 2.0, 3.0, 4.0, 4.8],
            Family::Hd => [1.0, 5.0, 10.0, 15.0, 20.0, 30.0],
        }
    }

    /// Chroma (Pb/Pr) multiburst packets.
    pub fn chroma_multiburst_mhz(self) -> [f64; 6] {
        match self {
            Family::Sd525 | Family::Sd625 => [0.5, 0.75, 1.0, 1.25, 1.5, 2.0],
            Family::Hd => [1.0, 3.0, 5.0, 7.5, 10.0, 15.0],
        }
    }

    /// The modulated pulse's half-amplitude duration in T: 12.5T (525), 20T (625).
    pub fn modulated_pulse_t(self) -> f64 {
        match self {
            Family::Sd525 => 12.5,
            Family::Sd625 | Family::Hd => 20.0,
        }
    }

    /// Peak subcarrier amplitude of the modulated staircase and of −I/+Q, in units of
    /// white − black: 20 IRE of NTSC's 92.5 (40 IRE p-p), or 140 mV of 700 (280 mV p-p).
    pub fn chroma_test_amplitude(self) -> f64 {
        match self {
            Family::Sd525 => 20.0 / 92.5,
            Family::Sd625 | Family::Hd => 0.2,
        }
    }

    /// PLUGE steps either side of black: ±4 IRE (525, as in SMPTE EG 1) or ±2% (BT.814).
    pub fn pluge_step(self) -> f64 {
        match self {
            Family::Sd525 => 4.0 / 92.5,
            Family::Sd625 | Family::Hd => 0.02,
        }
    }

    /// Default top frequency of the sweep.
    pub fn sweep_max_mhz(self) -> f64 {
        match self {
            Family::Sd525 | Family::Sd625 => 6.0,
            Family::Hd => 30.0,
        }
    }

    fn sweep_start_mhz(self) -> f64 {
        match self {
            Family::Sd525 | Family::Sd625 => 0.1,
            Family::Hd => 0.5,
        }
    }

    /// Rise time of bar and pattern edges: 2T.
    pub fn edge_rise_us(self) -> f64 {
        2.0 * self.t_us()
    }

    /// Rise of packet and sweep envelopes: 4T.
    pub fn envelope_rise_us(self) -> f64 {
        4.0 * self.t_us()
    }
}

/// What a pattern is drawn on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Geometry {
    pub family: Family,
    /// The active line, in µs.
    pub width_us: f64,
    /// Picture rows per frame.
    pub rows: u32,
    /// The Y'PbPr matrix: BT.601 for SD and every composite target, BT.709 for HD.
    pub matrix: Matrix,
    /// Whether the target is composite or S-Video, which can carry the subcarrier test signals.
    pub composite: bool,
}

/// Where on the picture a row is, and when.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    /// The row's centre, from 0 (top) to 1 (bottom).
    pub v: f64,
    /// Fields since the start (frames, for progressive material).
    pub time: f64,
}

/// One row of pattern output.
#[derive(Debug, Clone, Default)]
pub struct LineBuf {
    pub y: Vec<f32>,
    pub pb: Vec<f32>,
    pub pr: Vec<f32>,
    /// The composite-only subcarrier term, as U and V (all zero unless [`LineBuf::has_sc`]).
    pub sc_u: Vec<f32>,
    pub sc_v: Vec<f32>,
    pub has_sc: bool,
}

impl LineBuf {
    pub fn resize(&mut self, n: usize) {
        for v in [
            &mut self.y,
            &mut self.pb,
            &mut self.pr,
            &mut self.sc_u,
            &mut self.sc_v,
        ] {
            v.clear();
            v.resize(n, 0.0);
        }
        self.has_sc = false;
    }

    pub fn len(&self) -> usize {
        self.y.len()
    }

    pub fn is_empty(&self) -> bool {
        self.y.is_empty()
    }
}

/// Which signal a multiburst or sweep is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Channel {
    /// On Y', over a mid-grey pedestal.
    Luma,
    /// On Pb and Pr (identical), over a mid-grey luma pedestal.
    Chroma,
}

/// A test pattern.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Pattern {
    /// SMPTE EG 1 colour bars: 75% bars, reverse-blue castellations, −I / white / +Q and PLUGE.
    SmpteBars,
    /// EBU 100/0/75/0 bars.
    EbuBars,
    /// Six packets of fixed frequency after a white/black reference flag.
    Multiburst(Channel),
    /// A linear frequency sweep from 0.1 MHz (0.5 MHz HD) to `max_mhz` across the line.
    Sweep { channel: Channel, max_mhz: f64 },
    /// A 2T pulse, a modulated pulse (12.5T at 525, 20T at 625) and a 2T bar.
    PulseBar,
    /// `steps` equal steps from black to white; `modulated` adds subcarrier on composite
    /// targets (for differential gain and phase).
    Staircase { steps: u32, modulated: bool },
    /// A linear ramp from black to white.
    Ramp,
    /// A circular zone plate reaching `h_mhz` at the left and right edges and `v_cph` cycles per
    /// picture height at the top and bottom, moving `speed` cycles per field.
    ZonePlate { h_mhz: f64, v_cph: f64, speed: f64 },
    /// A flat field.
    Flat { y: f64, pb: f64, pr: f64 },
    /// Coloured vertical (left half) and diagonal (right half) edges moving `speed_us` per
    /// field, for comb-filter tests.
    MovingEdges { speed_us: f64 },
}

/// A multiburst packet.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Packet {
    /// 50% points of the envelope, µs from the start of active video.
    pub start_us: f64,
    pub end_us: f64,
    pub freq_mhz: f64,
    /// Peak amplitude.
    pub amplitude: f64,
}

/// Where the parts of a multiburst are.
#[derive(Debug, Clone, PartialEq)]
pub struct MultiburstLayout {
    pub channel: Channel,
    /// The white and black reference flag.
    pub white: (f64, f64),
    pub black: (f64, f64),
    /// The mid-grey pedestal under the packets, and its level.
    pub pedestal: (f64, f64),
    pub pedestal_level: f64,
    pub packets: Vec<Packet>,
    pub rise_us: f64,
}

/// Where the sweep is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SweepLayout {
    pub channel: Channel,
    pub pedestal: (f64, f64),
    pub pedestal_level: f64,
    /// 50% points of the envelope.
    pub start_us: f64,
    pub end_us: f64,
    pub f0_mhz: f64,
    pub f1_mhz: f64,
    pub amplitude: f64,
    pub rise_us: f64,
}

impl SweepLayout {
    /// Instantaneous frequency at `t_us`.
    pub fn freq_at(&self, t_us: f64) -> f64 {
        let u = (t_us - self.start_us) / (self.end_us - self.start_us);
        self.f0_mhz + (self.f1_mhz - self.f0_mhz) * u
    }

    /// Phase in turns at `t_us` (zero at the start).
    pub fn phase_at(&self, t_us: f64) -> f64 {
        let u = t_us - self.start_us;
        let k = (self.f1_mhz - self.f0_mhz) / (self.end_us - self.start_us);
        self.f0_mhz * u + 0.5 * k * u * u
    }

    /// The time at which the sweep reaches `freq_mhz`.
    pub fn time_of(&self, freq_mhz: f64) -> f64 {
        self.start_us
            + (freq_mhz - self.f0_mhz) / (self.f1_mhz - self.f0_mhz) * (self.end_us - self.start_us)
    }
}

/// Where the pulses and bar are.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PulseBarLayout {
    pub pulse_centre_us: f64,
    /// 2T.
    pub pulse_had_us: f64,
    pub modulated_centre_us: f64,
    /// 12.5T or 20T.
    pub modulated_had_us: f64,
    /// Peak luma of the modulated pulse, and of its chroma (subcarrier amplitude on composite
    /// targets; Pb and Pr on component ones).
    pub modulated_luma: f64,
    pub modulated_chroma: f64,
    /// 50% points of the bar.
    pub bar: (f64, f64),
    pub rise_us: f64,
}

/// Where the staircase treads are.
#[derive(Debug, Clone, PartialEq)]
pub struct StaircaseLayout {
    /// `(start, end, level)` of each tread, from black up.
    pub treads: Vec<(f64, f64, f64)>,
    pub rise_us: f64,
    /// Subcarrier amplitude on the staircase (0 if unmodulated or not composite), and where it
    /// is (50% points).
    pub subcarrier: f64,
    pub subcarrier_span: (f64, f64),
}

impl Pattern {
    /// The multiburst's layout.
    pub fn multiburst_layout(g: &Geometry, channel: Channel) -> MultiburstLayout {
        let w = g.width_us;
        let freqs = match channel {
            Channel::Luma => g.family.multiburst_mhz(),
            Channel::Chroma => g.family.chroma_multiburst_mhz(),
        };
        let (first, last) = (0.15 * w, 0.96 * w);
        let slot = (last - first) / freqs.len() as f64;
        let gap = 0.012 * w;
        MultiburstLayout {
            channel,
            white: (0.03 * w, 0.09 * w),
            black: (0.09 * w, 0.13 * w),
            pedestal: (0.13 * w, 0.975 * w),
            pedestal_level: 0.5,
            packets: freqs
                .iter()
                .enumerate()
                .map(|(k, &f)| Packet {
                    start_us: first + k as f64 * slot + gap,
                    end_us: first + (k + 1) as f64 * slot - gap,
                    freq_mhz: f,
                    amplitude: 0.3,
                })
                .collect(),
            rise_us: g.family.envelope_rise_us(),
        }
    }

    /// The sweep's layout.
    pub fn sweep_layout(g: &Geometry, channel: Channel, max_mhz: f64) -> SweepLayout {
        let w = g.width_us;
        SweepLayout {
            channel,
            pedestal: (0.03 * w, 0.975 * w),
            pedestal_level: 0.5,
            start_us: 0.06 * w,
            end_us: 0.955 * w,
            f0_mhz: g.family.sweep_start_mhz(),
            f1_mhz: max_mhz,
            amplitude: 0.3,
            rise_us: g.family.envelope_rise_us(),
        }
    }

    /// The pulse-and-bar layout.
    pub fn pulse_bar_layout(g: &Geometry) -> PulseBarLayout {
        let w = g.width_us;
        let t = g.family.t_us();
        PulseBarLayout {
            pulse_centre_us: 0.18 * w,
            pulse_had_us: 2.0 * t,
            modulated_centre_us: 0.34 * w,
            modulated_had_us: g.family.modulated_pulse_t() * t,
            modulated_luma: 0.5,
            modulated_chroma: if g.composite { 0.5 } else { 0.4 },
            bar: (0.48 * w, 0.86 * w),
            rise_us: 2.0 * t,
        }
    }

    /// The staircase layout.
    pub fn staircase_layout(g: &Geometry, steps: u32, modulated: bool) -> StaircaseLayout {
        let w = g.width_us;
        let steps = steps.max(1);
        let (a, b) = (0.10 * w, 0.92 * w);
        let tread = (b - a) / f64::from(steps + 1);
        StaircaseLayout {
            treads: (0..=steps)
                .map(|k| {
                    (
                        a + f64::from(k) * tread,
                        a + f64::from(k + 1) * tread,
                        f64::from(k) / f64::from(steps),
                    )
                })
                .collect(),
            rise_us: g.family.edge_rise_us(),
            subcarrier: if modulated && g.composite {
                g.family.chroma_test_amplitude()
            } else {
                0.0
            },
            subcarrier_span: (a, b),
        }
    }

    /// Renders one row at `n = out.len()` sample times `t0_us + i·dt_us` (µs from the start of
    /// active video).
    pub fn render(&self, g: &Geometry, p: &Point, t0_us: f64, dt_us: f64, out: &mut LineBuf) {
        let n = out.len();
        let time = |i: usize| t0_us + i as f64 * dt_us;
        let w = g.width_us;
        let rise = g.family.edge_rise_us();
        let put = |out: &mut LineBuf, i: usize, [y, pb, pr]: [f64; 3]| {
            out.y[i] = y as f32;
            out.pb[i] = pb as f32;
            out.pr[i] = pr as f32;
        };
        match *self {
            Pattern::SmpteBars => {
                let (edges, levels) = smpte_row(g, p.v);
                for i in 0..n {
                    put(out, i, segments(time(i), &edges, &levels, rise));
                }
            }
            Pattern::EbuBars => {
                let colours = [
                    [1.0, 1.0, 1.0],
                    [0.75, 0.75, 0.0],
                    [0.0, 0.75, 0.75],
                    [0.0, 0.75, 0.0],
                    [0.75, 0.0, 0.75],
                    [0.75, 0.0, 0.0],
                    [0.0, 0.0, 0.75],
                    [0.0, 0.0, 0.0],
                ];
                let levels: Vec<[f64; 3]> = colours.iter().map(|c| g.matrix.to_ypbpr(*c)).collect();
                let edges: Vec<f64> = (1..8).map(|k| f64::from(k) * w / 8.0).collect();
                for i in 0..n {
                    put(out, i, segments(time(i), &edges, &levels, rise));
                }
            }
            Pattern::Multiburst(channel) => {
                let l = Self::multiburst_layout(g, channel);
                for i in 0..n {
                    let t = time(i);
                    let mut y = bar(t, l.white.0, l.white.1, rise)
                        + l.pedestal_level * bar(t, l.pedestal.0, l.pedestal.1, rise);
                    let mut c = 0.0;
                    for k in &l.packets {
                        let env = bar(t, k.start_us, k.end_us, l.rise_us);
                        if env > 0.0 {
                            c += k.amplitude * env * sin_turns(k.freq_mhz * (t - k.start_us));
                        }
                    }
                    match channel {
                        Channel::Luma => {
                            y += c;
                            c = 0.0;
                        }
                        Channel::Chroma => {}
                    }
                    put(out, i, [y, c, c]);
                }
            }
            Pattern::Sweep { channel, max_mhz } => {
                let l = Self::sweep_layout(g, channel, max_mhz);
                for i in 0..n {
                    let t = time(i);
                    let ped = l.pedestal_level * bar(t, l.pedestal.0, l.pedestal.1, rise);
                    let env = bar(t, l.start_us, l.end_us, l.rise_us);
                    let s = if env > 0.0 {
                        l.amplitude * env * sin_turns(l.phase_at(t))
                    } else {
                        0.0
                    };
                    put(
                        out,
                        i,
                        match channel {
                            Channel::Luma => [ped + s, 0.0, 0.0],
                            Channel::Chroma => [ped, s, s],
                        },
                    );
                }
            }
            Pattern::PulseBar => {
                let l = Self::pulse_bar_layout(g);
                for i in 0..n {
                    let t = time(i);
                    let m = pulse(t, l.modulated_centre_us, l.modulated_had_us);
                    let y = pulse(t, l.pulse_centre_us, l.pulse_had_us)
                        + bar(t, l.bar.0, l.bar.1, l.rise_us)
                        + l.modulated_luma * m;
                    if g.composite {
                        put(out, i, [y, 0.0, 0.0]);
                        out.sc_u[i] = (l.modulated_chroma * m) as f32;
                    } else {
                        let c = l.modulated_chroma * m;
                        put(out, i, [y, c, c]);
                    }
                }
                out.has_sc = g.composite;
            }
            Pattern::Staircase { steps, modulated } => {
                let l = Self::staircase_layout(g, steps, modulated);
                let edges: Vec<f64> = l.treads[1..]
                    .iter()
                    .map(|t| t.0)
                    .chain([l.treads.last().expect("at least two treads").1])
                    .collect();
                let levels: Vec<[f64; 1]> = l.treads.iter().map(|t| [t.2]).chain([[0.0]]).collect();
                for i in 0..n {
                    let t = time(i);
                    let [y] = segments(t, &edges, &levels, l.rise_us);
                    put(out, i, [y, 0.0, 0.0]);
                    if l.subcarrier > 0.0 {
                        out.sc_u[i] = (l.subcarrier
                            * bar(
                                t,
                                l.subcarrier_span.0,
                                l.subcarrier_span.1,
                                g.family.envelope_rise_us(),
                            )) as f32;
                    }
                }
                out.has_sc = l.subcarrier > 0.0;
            }
            Pattern::Ramp => {
                let (a, b) = (0.1 * w, 0.9 * w);
                for i in 0..n {
                    let t = time(i);
                    let y = ((t - a) / (b - a)).clamp(0.0, 1.0);
                    put(out, i, [y, 0.0, 0.0]);
                }
            }
            Pattern::ZonePlate {
                h_mhz,
                v_cph,
                speed,
            } => {
                let dv = p.v - 0.5;
                let base = v_cph * dv * dv + speed * p.time;
                for i in 0..n {
                    let u = time(i) - 0.5 * w;
                    let y = 0.5 + 0.4 * cos_turns(h_mhz / w * u * u + base);
                    put(out, i, [y, 0.0, 0.0]);
                }
            }
            Pattern::Flat { y, pb, pr } => {
                for i in 0..n {
                    put(out, i, [y, pb, pr]);
                }
            }
            Pattern::MovingEdges { speed_us } => {
                let m = g.matrix;
                let pairs = [
                    (m.to_ypbpr([0.75, 0.75, 0.0]), m.to_ypbpr([0.0, 0.0, 0.75])),
                    (m.to_ypbpr([0.75, 0.0, 0.75]), m.to_ypbpr([0.0, 0.75, 0.0])),
                ];
                let period = w / 7.0;
                let shift = speed_us * p.time;
                let diagonal = p.v * 0.5 * w;
                for i in 0..n {
                    let t = time(i);
                    let left = stripes(t - shift, period, rise, pairs[0]);
                    let right = stripes(t - shift + diagonal, period, rise, pairs[1]);
                    let s = step(t, 0.5 * w, rise);
                    let mut c = [0.0; 3];
                    for k in 0..3 {
                        c[k] = left[k] * (1.0 - s) + right[k] * s;
                    }
                    put(out, i, c);
                }
            }
        }
    }
}

/// Alternating `a`/`b` stripes, each half a `period` wide, with sin² edges.
fn stripes(x: f64, period: f64, rise: f64, (a, b): ([f64; 3], [f64; 3])) -> [f64; 3] {
    let y = x.rem_euclid(period);
    // b on [P/2, P), a on [0, P/2), with the edges at 0, P/2 and P all smoothed.
    let f = step(y, 0.5 * period, rise) - step(y, period, rise) + (1.0 - step(y, 0.0, rise));
    let mut out = [0.0; 3];
    for k in 0..3 {
        out[k] = a[k] + (b[k] - a[k]) * f;
    }
    out
}

/// The edges and Y'PbPr levels of one row of SMPTE bars at height `v`.
fn smpte_row(g: &Geometry, v: f64) -> (Vec<f64>, Vec<[f64; 3]>) {
    let w = g.width_us;
    let bw = w / 7.0;
    let m = g.matrix;
    let grey = [0.75, 0.75, 0.75];
    let yellow = [0.75, 0.75, 0.0];
    let cyan = [0.0, 0.75, 0.75];
    let green = [0.0, 0.75, 0.0];
    let magenta = [0.75, 0.0, 0.75];
    let red = [0.75, 0.0, 0.0];
    let blue = [0.0, 0.0, 0.75];
    let black = [0.0, 0.0, 0.0];
    let even: Vec<f64> = (1..7).map(|k| f64::from(k) * bw).collect();
    let (edges, colours): (Vec<f64>, Vec<[f64; 3]>) = if v < 2.0 / 3.0 {
        (even, vec![grey, yellow, cyan, green, magenta, red, blue])
    } else if v < 0.75 {
        (even, vec![blue, black, magenta, black, cyan, black, grey])
    } else {
        // −I, 100% white and +Q, each 5/4 of a bar wide; then black; PLUGE under the fifth bar
        // (below black, black, above black, a third of a bar each); black under the last.
        let a = g.family.chroma_test_amplitude();
        let minus_i = uv_vector_rgb(0.0, a, 303.0);
        let plus_q = uv_vector_rgb(0.0, a, 33.0);
        let pluge = g.family.pluge_step();
        let below = [-pluge; 3];
        let above = [pluge; 3];
        (
            vec![
                1.25 * bw,
                2.5 * bw,
                3.75 * bw,
                5.0 * bw,
                5.0 * bw + bw / 3.0,
                5.0 * bw + 2.0 * bw / 3.0,
                6.0 * bw,
            ],
            vec![
                // −I and +Q are defined on the BT.601 U/V plane (as R'G'B', so HD converts them).
                minus_i,
                [1.0, 1.0, 1.0],
                plus_q,
                black,
                below,
                black,
                above,
                black,
            ],
        )
    };
    (edges, colours.iter().map(|c| m.to_ypbpr(*c)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::colour::pbpr_to_uv;

    fn geometry(family: Family, composite: bool) -> Geometry {
        Geometry {
            family,
            width_us: 52.6556,
            rows: 486,
            matrix: Matrix::BT601,
            composite,
        }
    }

    /// Renders a row at 54 MHz.
    fn row(pattern: Pattern, g: &Geometry, v: f64) -> (LineBuf, f64) {
        let dt = 1.0 / 54.0;
        let mut buf = LineBuf::default();
        buf.resize((g.width_us / dt) as usize);
        pattern.render(g, &Point { v, time: 0.0 }, 0.0, dt, &mut buf);
        (buf, dt)
    }

    fn at(buf: &[f32], dt: f64, t: f64) -> f64 {
        f64::from(buf[(t / dt).round() as usize])
    }

    #[test]
    fn smpte_bar_levels() {
        let g = geometry(Family::Sd525, true);
        let (b, dt) = row(Pattern::SmpteBars, &g, 0.3);
        let bw = g.width_us / 7.0;
        // Y' of the 75% bars (BT.601).
        let expected = [0.75, 0.6645, 0.52575, 0.44025, 0.30975, 0.22425, 0.0855];
        for (k, y) in expected.iter().enumerate() {
            assert!(
                (at(&b.y, dt, (k as f64 + 0.5) * bw) - y).abs() < 1e-3,
                "bar {k}"
            );
        }
        // Yellow's chroma: 0.3355 of white − black at 167.1°.
        let t = 1.5 * bw;
        let (u, v) = pbpr_to_uv(at(&b.pb, dt, t), at(&b.pr, dt, t));
        assert!(((u * u + v * v).sqrt() - 0.3355).abs() < 1e-3);
        // Bottom row: −I has no luma and sits at 303°; PLUGE is ±4 IRE.
        let (b, dt) = row(Pattern::SmpteBars, &g, 0.9);
        let (u, v) = pbpr_to_uv(at(&b.pb, dt, 0.5 * bw), at(&b.pr, dt, 0.5 * bw));
        assert!(at(&b.y, dt, 0.5 * bw).abs() < 1e-6);
        assert!((libm::atan2(v, u).to_degrees() + 57.0).abs() < 0.1);
        assert!((at(&b.y, dt, 5.15 * bw) * 92.5 + 4.0).abs() < 0.01);
        assert!((at(&b.y, dt, 5.85 * bw) * 92.5 - 4.0).abs() < 0.01);
        assert!((at(&b.y, dt, 1.8 * bw) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn ebu_bars_are_100_0_75_0() {
        let g = geometry(Family::Sd625, false);
        let (b, dt) = row(Pattern::EbuBars, &g, 0.5);
        let bw = g.width_us / 8.0;
        assert!((at(&b.y, dt, 0.5 * bw) - 1.0).abs() < 1e-9);
        assert!((at(&b.y, dt, 1.5 * bw) - 0.6645).abs() < 1e-3);
        assert!(at(&b.y, dt, 7.5 * bw).abs() < 1e-9);
    }

    #[test]
    fn multiburst_packets_have_their_frequency_and_amplitude() {
        let g = geometry(Family::Sd625, false);
        let (b, dt) = row(Pattern::Multiburst(Channel::Luma), &g, 0.5);
        let l = Pattern::multiburst_layout(&g, Channel::Luma);
        assert_eq!(l.packets.len(), 6);
        for p in &l.packets {
            // Peak-to-peak over the packet's middle.
            let (a, z) = (p.start_us + 1.0, p.end_us - 1.0);
            let (mut lo, mut hi) = (f64::MAX, f64::MIN);
            let mut crossings = 0;
            let mut last = at(&b.y, dt, a) - 0.5;
            let mut t = a;
            while t < z {
                let y = at(&b.y, dt, t);
                lo = lo.min(y);
                hi = hi.max(y);
                if (y - 0.5).signum() != last.signum() {
                    crossings += 1;
                }
                last = y - 0.5;
                t += dt;
            }
            assert!(
                (hi - lo - 0.6).abs() < 0.01,
                "{} MHz: {}",
                p.freq_mhz,
                hi - lo
            );
            let measured = crossings as f64 / 2.0 / (z - a);
            assert!(
                (measured - p.freq_mhz).abs() < 0.2,
                "{} vs {measured}",
                p.freq_mhz
            );
        }
        assert!((at(&b.y, dt, 0.06 * g.width_us) - 1.0).abs() < 1e-9);
        assert!(at(&b.y, dt, 0.11 * g.width_us).abs() < 1e-9);
    }

    #[test]
    fn pulse_bar_and_staircase() {
        let g = geometry(Family::Sd525, true);
        let (b, dt) = row(Pattern::PulseBar, &g, 0.5);
        let l = Pattern::pulse_bar_layout(&g);
        assert!((at(&b.y, dt, l.pulse_centre_us) - 1.0).abs() < 5e-3);
        assert!((at(&b.y, dt, 0.5 * (l.bar.0 + l.bar.1)) - 1.0).abs() < 1e-9);
        assert!((l.modulated_had_us - 1.5625).abs() < 1e-12);
        assert!(b.has_sc && (at(&b.sc_u, dt, l.modulated_centre_us) - 0.5).abs() < 1e-3);

        let (b, dt) = row(
            Pattern::Staircase {
                steps: 5,
                modulated: true,
            },
            &g,
            0.5,
        );
        let l = Pattern::staircase_layout(&g, 5, true);
        assert_eq!(l.treads.len(), 6);
        for (a, z, level) in &l.treads {
            assert!((at(&b.y, dt, 0.5 * (a + z)) - level).abs() < 1e-6);
            assert!((at(&b.sc_u, dt, 0.5 * (a + z)) - 20.0 / 92.5).abs() < 1e-6);
        }
        // Without a composite target the staircase is plain.
        let (b, _) = row(
            Pattern::Staircase {
                steps: 5,
                modulated: true,
            },
            &geometry(Family::Sd525, false),
            0.5,
        );
        assert!(!b.has_sc && b.sc_u.iter().all(|&x| x == 0.0));
    }

    #[test]
    fn zone_plate_is_symmetric() {
        let g = geometry(Family::Sd625, false);
        let zp = Pattern::ZonePlate {
            h_mhz: 4.0,
            v_cph: 200.0,
            speed: 0.0,
        };
        // Sample symmetrically about the centre of the line.
        let dt = 1.0 / 54.0;
        let mut b = LineBuf::default();
        b.resize(2001);
        let t0 = 0.5 * g.width_us - 1000.0 * dt;
        zp.render(&g, &Point { v: 0.5, time: 0.0 }, t0, dt, &mut b);
        assert!((b.y[1000] - 0.9).abs() < 1e-6);
        for i in [10, 200, 900] {
            let (l, r) = (b.y[1000 - i], b.y[1000 + i]);
            assert!((l - r).abs() < 1e-4, "{i}: {l} {r}");
        }
        let (top, _) = row(zp, &g, 0.25);
        let (bottom, _) = row(zp, &g, 0.75);
        assert!(
            top.y
                .iter()
                .zip(&bottom.y)
                .all(|(a, b)| (a - b).abs() < 1e-5)
        );
    }

    #[test]
    fn moving_edges_move() {
        let g = geometry(Family::Sd525, false);
        let p = Pattern::MovingEdges { speed_us: 1.0 };
        let dt = 1.0 / 54.0;
        let mut a = LineBuf::default();
        let mut b = LineBuf::default();
        a.resize(1000);
        b.resize(1000);
        p.render(&g, &Point { v: 0.5, time: 0.0 }, 0.0, dt, &mut a);
        p.render(&g, &Point { v: 0.5, time: 2.0 }, 2.0, dt, &mut b);
        // Two fields later the left half has moved 2 µs right.
        assert!(a.y.iter().zip(&b.y).all(|(x, y)| (x - y).abs() < 1e-6));
    }
}
