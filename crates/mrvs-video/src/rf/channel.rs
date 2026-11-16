//! The channel between the transmitter and the receiver's input: multipath (ghosts), another
//! station on the same or a neighbouring channel, impulse noise, and a level change.

use mrvs_core::CoreError;
use mrvs_core::module::Seeder;
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm};
use mrvs_dsp::cfir::{ComplexFir, ComplexFirScratch};
use mrvs_dsp::math::sin_cos_turns;
use mrvs_dsp::noise::{gaussian_pair, uniform};
use mrvs_dsp::pulse::cosine_edge;
use mrvs_dsp::response::Complex;

use super::{RfSystem, dbuv_to_volts, filter_len, system_for};

/// The most echoes a channel has.
pub const MAX_ECHOES: usize = 4;

/// One echo of the wanted signal (multipath): a reflection that arrives `delay_us` later (or,
/// negative, earlier: direct pickup ahead of a cable feed), `level_db` relative to the direct
/// signal, with its own carrier phase.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Echo {
    pub delay_us: f64,
    pub level_db: f64,
    pub phase_deg: f64,
}

/// Where another station sits against the wanted one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterfererKind {
    /// On the same channel, its carrier `offset_hz` away: venetian blinds.
    CoChannel,
    /// One channel up: its vision carrier sits a channel above the wanted one.
    UpperAdjacent,
    /// One channel down: its sound carrier sits just below the wanted vestige.
    LowerAdjacent,
}

/// Another station, received alongside the wanted one (the second RF input).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Interference {
    pub kind: InterfererKind,
    /// The carrier's offset from its nominal place, in Hz.
    pub offset_hz: f64,
    /// How late its fields run against the wanted ones, in lines (wrapped within the field):
    /// an unsynchronised station's sync and blanking cross the picture.
    pub timing_lines: f64,
}

/// What makes the impulses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImpulseSource {
    /// Car ignition: impulses at random times.
    Ignition,
    /// A motor or dimmer: impulses near the mains peaks only, in bands.
    Appliance,
}

/// Impulse noise picked up by the antenna.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Impulses {
    /// Mean impulses per second.
    pub rate_hz: f64,
    /// The impulses' r.m.s. peak at the receiver's input, in dBµV.
    pub peak_dbuv: f64,
    /// Each impulse's width (a raised-cosine bump), in µs.
    pub width_us: f64,
    pub source: ImpulseSource,
}

/// What the channel does.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ChannelSpec {
    /// The system, for the channel spacing; `None` picks the colour system's usual one.
    pub system: Option<RfSystem>,
    pub echoes: Vec<Echo>,
    pub interference: Option<Interference>,
    pub impulses: Option<Impulses>,
    /// Gain (or, negative, loss) after everything: a cable, a splitter, an amplifier.
    pub level_change_db: f64,
}

/// The random stream of the impulses.
const IMPULSE_STREAM: u32 = 0x494D;
/// Appliance impulses come within this much of a mains peak.
const MAINS_WINDOW_S: f64 = 1.0e-3;
/// The interferer's band-limiting edges.
const BAND_EDGE_HZ: f64 = 0.25e6;

/// The channel, applied field by field (each field on its own).
#[derive(Debug, Clone)]
pub struct Channel {
    format: AnalogFormat,
    system: RfSystem,
    /// (shift in samples, gain).
    echoes: Vec<(isize, Complex<f32>)>,
    interferer: Option<Shift>,
    impulses: Option<ImpulseGen>,
    gain: f32,
}

/// How the interferer is moved to its place.
#[derive(Debug, Clone)]
struct Shift {
    /// Keeps what stays inside the sampled band after the shift; `None` when the shift is small.
    filter: Option<ComplexFir>,
    hz: f64,
    per_sample: f64,
    per_line: f64,
    timing: usize,
}

#[derive(Debug, Clone, Copy)]
struct ImpulseGen {
    /// Mean samples between impulses (within the windows, for an appliance).
    gap: f64,
    width: f64,
    peak_v: f64,
    /// The mains frequency, for an appliance.
    mains_hz: Option<f64>,
}

impl Channel {
    pub fn new(format: AnalogFormat, spec: &ChannelSpec) -> Result<Channel, CoreError> {
        format.validate()?;
        if format.form != SignalForm::Rf {
            return Err(CoreError::Incompatible(format!(
                "the RF channel takes RF, not {:?}",
                format.form
            )));
        }
        let system = system_for(&format, spec.system)?;
        if spec.echoes.len() > MAX_ECHOES {
            return Err(CoreError::Incompatible(format!(
                "at most {MAX_ECHOES} echoes, not {}",
                spec.echoes.len()
            )));
        }
        let fs = format.sample_rate.hz().to_f64();
        let spl = format.samples_per_line()? as usize;
        let echoes = spec
            .echoes
            .iter()
            .map(|e| {
                let a = libm::pow(10.0, e.level_db / 20.0);
                let (s, c) = libm::sincos(e.phase_deg.to_radians());
                (
                    libm::round(e.delay_us * 1.0e-6 * fs) as isize,
                    Complex::new((a * c) as f32, (a * s) as f32),
                )
            })
            .collect();
        let interferer = spec.interference.map(|i| {
            let channel = system.params().channel_hz;
            let hz = i.offset_hz
                + match i.kind {
                    InterfererKind::CoChannel => 0.0,
                    InterfererKind::UpperAdjacent => channel,
                    InterfererKind::LowerAdjacent => -channel,
                };
            let filter = (hz.abs() > BAND_EDGE_HZ).then(|| {
                ComplexFir::from_response(fs, filter_len(fs), 60.0, |f| {
                    Complex::new(band_kept(fs, hz, f), 0.0)
                })
            });
            let per_sample = hz / fs;
            Shift {
                filter,
                hz,
                per_sample,
                per_line: (per_sample * spl as f64).rem_euclid(1.0),
                timing: libm::round(i.timing_lines * spl as f64).max(0.0) as usize,
            }
        });
        let impulses = spec.impulses.filter(|i| i.rate_hz > 0.0).map(|i| {
            let mains_hz = (i.source == ImpulseSource::Appliance)
                .then(|| if system.lines() == 525 { 60.0 } else { 50.0 });
            // An appliance's impulses crowd into the windows at the same mean rate.
            let fraction = mains_hz.map_or(1.0, |m| (2.0 * MAINS_WINDOW_S * 2.0 * m).min(1.0));
            ImpulseGen {
                gap: fs * fraction / i.rate_hz,
                width: (i.width_us * 1.0e-6 * fs).max(1.0),
                peak_v: dbuv_to_volts(i.peak_dbuv),
                mains_hz,
            }
        });
        Ok(Channel {
            format,
            system,
            echoes,
            interferer,
            impulses,
            gain: libm::pow(10.0, spec.level_change_db / 20.0) as f32,
        })
    }

    pub fn system(&self) -> RfSystem {
        self.system
    }

    /// Whether the channel leaves the signal as it is.
    pub fn is_neutral(&self) -> bool {
        self.echoes.is_empty()
            && self.interferer.is_none()
            && self.impulses.is_none()
            && self.gain == 1.0
    }

    /// Whether the channel adds another station (and needs its signal).
    pub fn has_interferer(&self) -> bool {
        self.interferer.is_some()
    }

    /// Where the interferer's vision carrier lands against the wanted one, in Hz.
    pub fn interferer_hz(&self) -> Option<f64> {
        self.interferer.as_ref().map(|s| s.hz)
    }

    /// Checks that `interferer` can be received alongside the wanted signal.
    pub fn check_interferer(&self, interferer: &AnalogFormat) -> Result<(), CoreError> {
        if interferer.form != SignalForm::Rf
            || interferer.line_standard != self.format.line_standard
            || interferer.sample_rate != self.format.sample_rate
        {
            return Err(CoreError::Incompatible(format!(
                "the interferer must be RF with the wanted signal's lines and sample rate \
                 ({:?} at {:?}), not {:?} {:?} at {:?}",
                self.format.line_standard,
                self.format.sample_rate,
                interferer.form,
                interferer.line_standard,
                interferer.sample_rate
            )));
        }
        Ok(())
    }

    /// The channel for one field: `interferer` is the other station's field (ignored without
    /// interference; without it, there is none for this field).
    pub fn process(
        &self,
        wanted: &AnalogField,
        interferer: Option<&AnalogField>,
        seeder: &Seeder,
    ) -> Result<AnalogField, CoreError> {
        if *wanted.format() != self.format {
            return Err(CoreError::Incompatible(format!(
                "the RF channel was set up for {:?}, not {:?}",
                self.format,
                wanted.format()
            )));
        }
        let (wi, wq) = (wanted.channel(0), wanted.channel(1));
        let mut i = wi.to_vec();
        let mut q = wq.to_vec();
        let len = i.len() as isize;
        for &(shift, c) in &self.echoes {
            for (k, (x, y)) in i.iter_mut().zip(q.iter_mut()).enumerate() {
                let from = (k as isize - shift).rem_euclid(len) as usize;
                let (a, b) = (wi[from], wq[from]);
                *x += c.re * a - c.im * b;
                *y += c.re * b + c.im * a;
            }
        }
        if let (Some(shift), Some(other)) = (&self.interferer, interferer) {
            self.check_interferer(other.format())?;
            self.add_interferer(shift, wanted, other, &mut i, &mut q);
        }
        if let Some(source) = &self.impulses {
            self.add_impulses(source, wanted, seeder, &mut i, &mut q);
        }
        let mut out = AnalogField::new(self.format, wanted.field_index())?;
        out.timing_offsets_mut()
            .copy_from_slice(wanted.timing_offsets());
        for (o, v) in out.channel_mut(0).iter_mut().zip(&i) {
            *o = v * self.gain;
        }
        for (o, v) in out.channel_mut(1).iter_mut().zip(&q) {
            *o = v * self.gain;
        }
        Ok(out)
    }

    fn add_interferer(
        &self,
        shift: &Shift,
        wanted: &AnalogField,
        other: &AnalogField,
        i: &mut [f32],
        q: &mut [f32],
    ) {
        let (oi, oq) = (other.channel(0), other.channel(1));
        let (bi, bq) = match &shift.filter {
            Some(f) => {
                let (mut bi, mut bq) = (vec![0.0f32; oi.len()], vec![0.0f32; oi.len()]);
                f.apply(
                    (oi, oq),
                    (&mut bi, &mut bq),
                    &mut ComplexFirScratch::default(),
                );
                (bi, bq)
            }
            None => (oi.to_vec(), oq.to_vec()),
        };
        let n = bi.len();
        let spl = wanted.samples_per_line() as usize;
        for (line, (li, lq)) in i
            .chunks_exact_mut(spl)
            .zip(q.chunks_exact_mut(spl))
            .enumerate()
        {
            let start = (wanted.absolute_line(line as u32) as f64 * shift.per_line).rem_euclid(1.0);
            for (k, (x, y)) in li.iter_mut().zip(lq.iter_mut()).enumerate() {
                let from = (line * spl + k + n - shift.timing % n) % n;
                let turns = (start + k as f64 * shift.per_sample).rem_euclid(1.0);
                let (s, c) = sin_cos_turns(turns as f32);
                let (a, b) = (bi[from], bq[from]);
                *x += a * c - b * s;
                *y += a * s + b * c;
            }
        }
    }

    fn add_impulses(
        &self,
        impulses: &ImpulseGen,
        wanted: &AnalogField,
        seeder: &Seeder,
        i: &mut [f32],
        q: &mut [f32],
    ) {
        let spl = wanted.samples_per_line() as usize;
        let fs = self.format.sample_rate.hz().to_f64();
        let seeder = seeder.stream(IMPULSE_STREAM);
        let half = libm::ceil(impulses.width / 2.0) as isize;
        let sigma = (impulses.peak_v / std::f64::consts::SQRT_2) as f32;
        for line in 0..wanted.line_count() {
            let mut rng = seeder.rng(wanted.field_index(), line);
            let line_start = wanted.absolute_line(line) as f64 * spl as f64;
            let mut t = -libm::log(1.0 - f64::from(uniform(&mut rng))) * impulses.gap;
            while t < spl as f64 {
                let (re, im) = gaussian_pair(&mut rng);
                let keep = impulses.mains_hz.is_none_or(|m| {
                    let phase = ((line_start + t) / fs * 2.0 * m).rem_euclid(1.0);
                    phase.min(1.0 - phase) / (2.0 * m) < MAINS_WINDOW_S
                });
                if keep {
                    let centre = line as isize * spl as isize + libm::round(t) as isize;
                    for d in -half..=half {
                        let x = d as f64 / impulses.width;
                        let k = centre + d;
                        if x.abs() <= 0.5 && k >= 0 && (k as usize) < i.len() {
                            let (_, c) = sin_cos_turns((x / 2.0) as f32);
                            i[k as usize] += re * sigma * c * c;
                            q[k as usize] += im * sigma * c * c;
                        }
                    }
                }
                t -= libm::log(1.0 - f64::from(uniform(&mut rng))) * impulses.gap;
            }
        }
    }
}

/// The interferer's band-limit: keeps the frequencies `f` that stay inside ±fs/2 after moving
/// up by `shift` Hz, with raised-cosine edges inside the band.
fn band_kept(fs: f64, shift: f64, f: f64) -> f64 {
    let hi = fs / 2.0 - shift - BAND_EDGE_HZ / 2.0;
    let lo = -fs / 2.0 - shift + BAND_EDGE_HZ / 2.0;
    cosine_edge((hi - f) / BAND_EDGE_HZ) * cosine_edge((f - lo) / BAND_EDGE_HZ)
}
