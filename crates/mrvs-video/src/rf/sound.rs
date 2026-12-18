//! Programme sound on the sound carrier (#102): what the modulator puts on it and what the
//! receiver gets back.
//!
//! The sound travels inside the RF field, so whatever happens to the RF on the way (ghosts,
//! another station, impulses, the receiver's noise and overload) happens to the sound too.
//!
//! - [`SoundModulator`]: `[ANALOG-AUDIO]` to the carrier's modulation. Mono (the channels'
//!   mean), a 15 kHz low-pass, pre-emphasis (75 µs on M and N, 50 µs on the others, none on L's
//!   AM), scaled so the permitted maximum level ([`PEAK_DBU`]) reaches the system's peak
//!   deviation (or [`AM_DEPTH`] on L), with a soft limiter just above it, then resampled to the
//!   field's sample rate. The [`Modulator`](super::Modulator) adds it to the carrier's own
//!   noise and buzz, with the FM phase running on across fields.
//! - [`SoundReceiver`]: the received envelope (after the receiver's noise and overload) to
//!   `[ANALOG-AUDIO]`. The [`SoundDetector`] picks how the sound is taken off: intercarrier (the
//!   beat between vision and sound carriers in the envelope, carrying the vision carrier's
//!   phase and amplitude modulation into the sound as buzz), quasi-split (against the vision
//!   carrier narrow-filtered and limited, much less buzz); system L's AM sound always has its
//!   own channel and an envelope detector. Then a decimating channel filter to about 500 kHz,
//!   a limiter and a phase-difference discriminator (whose threshold and clicks come of
//!   themselves), resampling to the audio rate, a 15 kHz low-pass and de-emphasis. The
//!   filters' delays are made up, so audio block k goes with field k.

use std::collections::VecDeque;
use std::f64::consts::{SQRT_2, TAU};

use mrvs_core::CoreError;
use mrvs_core::signal::audio::DBU_VOLTS;
use mrvs_core::signal::{
    AnalogAudioFormat, AnalogField, AnalogFormat, AudioBlock, AudioClock, ChannelLayout,
};
use mrvs_dsp::cfir::{ComplexFir, ComplexFirScratch};
use mrvs_dsp::clip::soft_clip;
use mrvs_dsp::compander::{Compander, CompanderState};
use mrvs_dsp::emphasis::LinearEmphasis;
use mrvs_dsp::eq::{FM_50_US, FM_75_US, fm_de, fm_pre};
use mrvs_dsp::fir::{Fir, FirStream};
use mrvs_dsp::iir::CascadeState;
use mrvs_dsp::math::{atan2, sin_cos_turns, sinc};
use mrvs_dsp::pulse::cosine_edge;
use mrvs_dsp::resample::RateConverter;
use mrvs_dsp::response::Complex;
use mrvs_dsp::window::{kaiser, kaiser_beta, kaiser_len};

use super::nicam::{self, NicamRx, NicamStatus, NicamTx};
use super::receiver::if_shape_with;
use super::{RfSystem, filter_len};

/// The permitted maximum programme level, in dBu: a low-frequency sine at this level deviates
/// the carrier by the system's peak deviation (approximate: broadcasters lined up 0 dBu a few
/// dB under it).
pub const PEAK_DBU: f64 = 9.0;
/// System L's AM depth at the permitted maximum level.
pub const AM_DEPTH: f64 = 0.8;
/// The programme's band: the transmitter's and receiver's low-pass pass this and stop
/// 18 kHz.
pub const AUDIO_PASS_HZ: f64 = 15.0e3;
const AUDIO_STOP_HZ: f64 = 18.0e3;
/// The soft limiter: linear to the peak deviation, flattening out this far above it.
const LIMIT_HEADROOM: f32 = 0.1;
/// The rate the sound channel is filtered down to (an integer fraction of the field's rate).
const SUB_RATE_HZ: f64 = 500.0e3;
/// The FM sound channel: flat to this far either side of the carrier, stopping at
/// [`CHANNEL_STOP_HZ`] (a TV's ceramic sound filter).
const CHANNEL_PASS_HZ: f64 = 130.0e3;
const CHANNEL_STOP_HZ: f64 = 200.0e3;
/// Quasi-split sound's vision-carrier reference: a low-pass this wide, then a limiter.
const REFERENCE_HZ: f64 = 50.0e3;
/// The intercarrier IF's sound shelf: this far below the vision carrier's level at the IF's
/// flat top, flat this far either side of the sound carrier, with raised-cosine edges this wide.
const SHELF_DB: f64 = -20.0;
const SHELF_HALF_HZ: f64 = 250.0e3;
const SHELF_EDGE_HZ: f64 = 200.0e3;
/// The AM detector's carrier-level time constant.
const AM_LEVEL_S: f64 = 0.2;
/// The filters' stopband.
const ATTEN_DB: f64 = 60.0;
/// The decimating channel filters' stopband: deep, as everything past it folds into the sound
/// channel, the vision carrier and the picture 20 dB and more above the sound included.
const CHANNEL_ATTEN_DB: f64 = 100.0;

// The stereo and dual-sound multiplexes, as fractions of the main channel's peak deviation.
/// BTSC: the pilot at the line rate (5 kHz of 25) and the L−R subcarrier at 2 fH, DSB-SC,
/// dbx-TV companded (50 kHz peak).
const BTSC_PILOT: f64 = 0.2;
const BTSC_DIFFERENCE: f64 = 2.0;
/// EIAJ: the FM subcarrier at 2 fH (20 kHz of 25), itself deviated 10 kHz; the control carrier
/// at 3.5 fH (2 kHz), AM'd 60% by its ident tone.
const EIAJ_SUB: f64 = 0.8;
const EIAJ_SUB_DEVIATION_HZ: f64 = 10.0e3;
const EIAJ_CONTROL: f64 = 0.08;
const EIAJ_CONTROL_DEPTH: f64 = 0.6;
const EIAJ_STEREO_HZ: f64 = 982.5;
const EIAJ_DUAL_HZ: f64 = 922.5;
/// A2 (Zweikanalton): the second carrier 15.5 fH (242.1875 kHz) above the first and 7 dB under
/// it; its pilot at 3.5 fH (2.5 kHz of 50), AM'd 50% by fH/133 (117.5 Hz, stereo) or fH/57
/// (274.1 Hz, dual).
const A2_OFFSET_LINES: f64 = 15.5;
pub(crate) const A2_LEVEL_DB: f64 = -7.0;
const A2_PILOT: f64 = 0.05;
const A2_PILOT_DEPTH: f64 = 0.5;
const A2_STEREO_DIV: f64 = 133.0;
const A2_DUAL_DIV: f64 = 57.0;
/// The receiver's multiplex rate: about this, an integer fraction of the channel's.
const MUX_RATE_HZ: f64 = 160.0e3;
/// What the multiplex decimator passes (the pilots at 3.5 fH included).
const MUX_PASS_HZ: f64 = 62.0e3;
/// A2's sound channels: narrower, to keep the other carrier out.
const A2_CHANNEL_PASS_HZ: f64 = 80.0e3;
const A2_CHANNEL_STOP_HZ: f64 = 160.0e3;
/// EIAJ's subchannel filter around 2 fH.
const EIAJ_SUB_PASS_HZ: f64 = 12.0e3;
const EIAJ_SUB_STOP_HZ: f64 = 20.0e3;
/// The ident detectors: the pilot's envelope low-pass, and the averaging of its tones.
const IDENT_LOWPASS_HZ: f64 = 2.0e3;
const IDENT_S: f64 = 0.1;
/// BTSC's pilot averaging, and the levels (of the nominal) it switches to stereo and back at.
const PILOT_S: f64 = 0.02;
const PILOT_ON: f64 = 0.65;
const PILOT_OFF: f64 = 0.35;
/// An ident tone this deep (of the pilot) means its mode.
const IDENT_DEPTH: f64 = 0.2;

/// What the sound carrier carries: mono, or a stereo / dual-sound multiplex.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Multiplex {
    Mono,
    /// BTSC / MTS (system M, the Americas): L+R, a pilot at fH and dbx-TV L−R at 2 fH.
    Btsc,
    /// EIAJ FM-FM (system M, Japan): an FM subcarrier at 2 fH with L−R or the second language.
    Eiaj,
    /// A2 / Zweikanalton (B, G, D/K): a second FM carrier with R or the second language.
    A2,
    /// NICAM 728 (I and L, and B, G and D/K in some countries): digital stereo or two
    /// languages on a carrier of its own, the FM (or AM) carrier keeping the mono.
    Nicam,
}

impl Multiplex {
    pub const ALL: [Multiplex; 5] = [
        Multiplex::Mono,
        Multiplex::Btsc,
        Multiplex::Eiaj,
        Multiplex::A2,
        Multiplex::Nicam,
    ];

    pub const fn id(self) -> &'static str {
        match self {
            Multiplex::Mono => "mono",
            Multiplex::Btsc => "btsc",
            Multiplex::Eiaj => "eiaj",
            Multiplex::A2 => "a2",
            Multiplex::Nicam => "nicam",
        }
    }

    pub fn from_id(id: &str) -> Option<Multiplex> {
        Multiplex::ALL.into_iter().find(|m| m.id() == id)
    }

    /// The system's usual stereo sound: BTSC on M, A2 on B, G and D/K, NICAM on I and L, none
    /// on N.
    pub fn usual(system: RfSystem) -> Multiplex {
        match system {
            RfSystem::M => Multiplex::Btsc,
            RfSystem::B | RfSystem::G | RfSystem::DK => Multiplex::A2,
            RfSystem::I | RfSystem::L => Multiplex::Nicam,
            RfSystem::N => Multiplex::Mono,
        }
    }

    /// The system's usual stereo sound where `format`'s sample rate can carry it (NICAM needs
    /// about 14 MHz on I, 12.2 MHz on the others), mono where it can't.
    pub fn usual_for(system: RfSystem, format: &AnalogFormat) -> Multiplex {
        match Multiplex::usual(system) {
            Multiplex::Nicam
                if nicam::top_hz(system)
                    .is_none_or(|top| top >= format.sample_rate.hz().to_f64() / 2.0) =>
            {
                Multiplex::Mono
            }
            m => m,
        }
    }

    /// Whether it can carry two languages (BTSC's second language is SAP, not simulated).
    pub fn has_dual(self) -> bool {
        matches!(self, Multiplex::Eiaj | Multiplex::A2 | Multiplex::Nicam)
    }

    /// Checks that `system` can carry it.
    pub fn check(self, system: RfSystem) -> Result<(), CoreError> {
        let ok = match self {
            Multiplex::Mono => true,
            Multiplex::Btsc | Multiplex::Eiaj => system == RfSystem::M,
            Multiplex::A2 => matches!(system, RfSystem::B | RfSystem::G | RfSystem::DK),
            Multiplex::Nicam => nicam::carrier_hz(system).is_some(),
        };
        if ok {
            Ok(())
        } else {
            Err(CoreError::Incompatible(format!(
                "{} sound isn't carried on system {} ({})",
                self.id().to_uppercase(),
                system.id().to_uppercase(),
                match self {
                    Multiplex::A2 => "A2 is for B, G and D/K",
                    Multiplex::Nicam => "NICAM is for B, G, I, D/K and L",
                    _ => "BTSC and EIAJ are system M's",
                }
            )))
        }
    }
}

/// What a multiplex is signalling (its pilot or ident).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Received {
    #[default]
    Mono,
    Stereo,
    Dual,
}

/// Which programme a receiver plays from a dual-sound broadcast.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DualOutput {
    /// The first (main) language on both channels.
    #[default]
    A,
    /// The second language on both channels.
    B,
    /// The first on the left, the second on the right.
    Both,
}

/// The receiver's stereo decoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StereoDecoder {
    /// None: a mono set, mono output.
    #[default]
    None,
    /// The system's usual multiplex where the sample rate carries it
    /// ([`Multiplex::usual_for`]).
    Auto,
    Only(Multiplex),
}

/// Pre-emphasis, de-emphasis or a compander on one channel of the sound.
#[derive(Debug, Clone)]
enum Shaping {
    Flat,
    Emphasis(LinearEmphasis, CascadeState),
    /// dbx-TV, its levels `scale` times the signal's (1.0 at the permitted maximum).
    Dbx {
        compander: Box<Compander>,
        state: CompanderState,
        decode: bool,
        scale: f32,
    },
}

impl Shaping {
    /// The system's FM emphasis at `fs` (pre or de), or none.
    fn emphasis(system: RfSystem, fs: f64, pre: bool) -> Shaping {
        match emphasis_s(system) {
            Some(tau) => {
                let e = if pre { fm_pre(fs, tau) } else { fm_de(fs, tau) };
                let state = e.cascade().state();
                Shaping::Emphasis(e, state)
            }
            None => Shaping::Flat,
        }
    }

    fn dbx(fs: f64, decode: bool, scale: f64) -> Shaping {
        let compander = Compander::btsc(fs);
        let state = compander.state();
        Shaping::Dbx {
            compander: Box::new(compander),
            state,
            decode,
            scale: scale as f32,
        }
    }

    fn run(&mut self, x: &mut [f32]) {
        match self {
            Shaping::Flat => {}
            Shaping::Emphasis(e, state) => {
                let input = x.to_vec();
                e.process(state, &input, x);
            }
            Shaping::Dbx {
                compander,
                state,
                decode,
                scale,
            } => {
                let input: Vec<f32> = x.iter().map(|v| v * *scale).collect();
                if *decode {
                    compander.decode(state, &input, x);
                } else {
                    compander.encode(state, &input, x);
                }
                x.iter_mut().for_each(|v| *v /= *scale);
            }
        }
    }
}

/// The peak voltage of the permitted maximum level.
pub fn peak_volts() -> f64 {
    SQRT_2 * DBU_VOLTS * libm::pow(10.0, PEAK_DBU / 20.0)
}

/// The system's sound pre-emphasis time constant (none for L's AM sound).
pub fn emphasis_s(system: RfSystem) -> Option<f64> {
    match system {
        RfSystem::L => None,
        RfSystem::M | RfSystem::N => Some(FM_75_US),
        _ => Some(FM_50_US),
    }
}

/// How the receiver takes the sound off an FM-sound system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SoundDetector {
    /// The beat between the vision and sound carriers in the detected envelope (most sets):
    /// the vision carrier's amplitude and phase modulation reach the sound as buzz.
    #[default]
    Intercarrier,
    /// Quasi-split sound (later sets): the sound against the vision carrier narrow-filtered and
    /// limited, which leaves far less buzz.
    QuasiSplit,
}

/// The receiver's sound output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SoundSpec {
    pub detector: SoundDetector,
    /// The output's sample rate, in Hz.
    pub audio_rate: u32,
    /// The stereo decoder (with one, the output is stereo).
    pub stereo: StereoDecoder,
    /// What a dual-sound broadcast plays.
    pub dual: DualOutput,
}

impl Default for SoundSpec {
    fn default() -> Self {
        SoundSpec {
            detector: SoundDetector::Intercarrier,
            audio_rate: 48_000,
            stereo: StereoDecoder::None,
            dual: DualOutput::A,
        }
    }
}

/// The absolute index of the first sample of field `k` of `format`.
pub(crate) fn field_start(format: &AnalogFormat, k: u64) -> Result<u64, CoreError> {
    let standard = format.line_standard;
    let total = u64::from(standard.total_lines());
    let line = if standard.is_interlaced() {
        (k / 2) * total + (k % 2) * u64::from(standard.lines_per_field()[0])
    } else {
        k * total
    };
    Ok(line * u64::from(format.samples_per_line()?))
}

/// The field's sample rate as an exact ratio `(num, den)` in Hz.
fn rate_parts(format: &AnalogFormat) -> (u64, u64) {
    let hz = format.sample_rate.hz();
    (hz.num() as u64, hz.den() as u64)
}

/// The audio low-pass at `fs`: [`AUDIO_PASS_HZ`] to [`AUDIO_STOP_HZ`], scaled down below
/// 40 kHz.
fn audio_lowpass(fs: f64) -> Fir {
    let pass = AUDIO_PASS_HZ.min(0.4 * fs);
    let stop = AUDIO_STOP_HZ.min(0.48 * fs);
    Fir::lowpass(fs, (pass + stop) / 2.0, stop - pass, ATTEN_DB)
}

/// Turns of a carrier at `per_sample` cycles per sample at absolute sample `a`, computed by
/// lines (as the modulator places its carrier) so it stays exact far into a stream.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Oscillator {
    per_sample: f64,
    per_line: f64,
    spl: u64,
}

impl Oscillator {
    pub(crate) fn new(hz: f64, fs: f64, spl: u64) -> Self {
        let per_sample = hz / fs;
        Oscillator {
            per_sample,
            per_line: (per_sample * spl as f64).fract(),
            spl,
        }
    }

    pub(crate) fn turns(&self, a: u64) -> f64 {
        ((a / self.spl) as f64 * self.per_line).fract() + (a % self.spl) as f64 * self.per_sample
    }
}

// --- The modulator's side -------------------------------------------------------------------

/// One channel of the programme on its way to the carrier: low-passed, emphasised (or
/// companded), limited and resampled to the field's rate.
#[derive(Debug, Clone)]
struct TxLeg {
    lowpass: FirStream,
    shaping: Shaping,
    converter: Option<RateConverter>,
    out: VecDeque<f32>,
}

/// A field's worth of carrier modulation from [`SoundModulator::take`]: the (first) carrier's,
/// and A2's second carrier's, per sample as fractions of the peak deviation (or AM depth); and
/// NICAM's carrier, I and Q at unit power.
#[derive(Debug, Clone)]
pub(crate) struct Programme {
    pub main: Vec<f32>,
    pub second: Option<Vec<f32>>,
    pub nicam: Option<(Vec<f32>, Vec<f32>)>,
}

/// `[ANALOG-AUDIO]` to the sound carrier's modulation, block by block in order (see the
/// module docs). A field's modulation is ready once the audio a little past its end has come
/// (the next block), or after [`finish`](Self::finish).
#[derive(Debug, Clone)]
pub struct SoundModulator {
    rf: AnalogFormat,
    clock: AudioClock,
    multiplex: Multiplex,
    dual: bool,
    /// The fraction of the peak deviation (or of full AM depth) per normalised unit.
    depth: f32,
    /// The low-pass's delay, in audio samples.
    delay: u64,
    legs: Vec<TxLeg>,
    /// Low-passed samples still to drop before the converters (the stream's start).
    skip: u64,
    /// The legs' output at the field's rate starts at absolute sample `start`.
    start: u64,
    finished: bool,
    /// The FM phases (turns) carried from field to field: the carrier's, A2's second carrier's
    /// and EIAJ's subcarrier's deviation.
    pub(crate) phase: f64,
    pub(crate) phase2: f64,
    sub_phase: f64,
    nicam: Option<NicamTx>,
}

impl SoundModulator {
    /// For the modulator's output `rf` (an RF format of `system`) and the audio `audio`, sent
    /// as `multiplex` (the two channels as two languages if `dual`).
    pub fn new(
        rf: &AnalogFormat,
        system: RfSystem,
        audio: &AnalogAudioFormat,
        multiplex: Multiplex,
        dual: bool,
    ) -> Result<SoundModulator, CoreError> {
        audio.clock.validate()?;
        multiplex.check(system)?;
        if dual && !multiplex.has_dual() {
            return Err(CoreError::Incompatible(format!(
                "{} sound carries no second language (BTSC's is SAP, not simulated): choose \
                 EIAJ or A2, or clear dual sound",
                multiplex.id().to_uppercase()
            )));
        }
        let fa = f64::from(audio.clock.sample_rate);
        let lowpass = audio_lowpass(fa);
        let depth = if system.params().sound_deviation_hz > 0.0 {
            1.0
        } else {
            AM_DEPTH as f32
        };
        let leg = |shaping| TxLeg {
            lowpass: FirStream::new(&lowpass),
            shaping,
            converter: None,
            out: VecDeque::new(),
        };
        let mut legs = vec![leg(Shaping::emphasis(system, fa, true))];
        match multiplex {
            Multiplex::Mono | Multiplex::Nicam => {}
            Multiplex::Btsc => legs.push(leg(Shaping::dbx(fa, false, 1.0 / peak_volts()))),
            Multiplex::Eiaj | Multiplex::A2 => legs.push(leg(Shaping::emphasis(system, fa, true))),
        }
        Ok(SoundModulator {
            rf: *rf,
            clock: audio.clock,
            multiplex,
            dual,
            depth,
            delay: lowpass.delay() as u64,
            legs,
            skip: 0,
            start: 0,
            finished: false,
            phase: 0.0,
            phase2: 0.0,
            sub_phase: 0.0,
            nicam: (multiplex == Multiplex::Nicam)
                .then(|| NicamTx::new(rf, system, audio, dual))
                .transpose()?,
        })
    }

    /// Takes the next audio block (blocks in order, one after another).
    pub fn push(&mut self, block: &AudioBlock<AnalogAudioFormat>) -> Result<(), CoreError> {
        if block.clock() != &self.clock {
            return Err(CoreError::Incompatible(format!(
                "the sound modulator was set up for {}, not {}",
                self.clock.sample_rate,
                block.clock().sample_rate
            )));
        }
        if self.legs[0].converter.is_none() {
            self.start_at(block.block_index(), block.first_sample())?;
        }
        if let Some(nicam) = &mut self.nicam {
            nicam.push(block);
        }
        // NICAM's FM carrier takes the first leg: the mean, or the first language.
        let n = block.len();
        let inputs: Vec<Vec<f32>> = if self.multiplex == Multiplex::Mono {
            let channels = block.channel_count().max(1);
            vec![
                (0..n)
                    .map(|i| {
                        (0..block.channel_count())
                            .map(|c| block.channel(c)[i])
                            .sum::<f32>()
                            / channels as f32
                    })
                    .collect(),
            ]
        } else {
            let l = block.channel(0);
            let r = block.channel(block.channel_count().min(2) - 1);
            let mean = || l.iter().zip(r).map(|(l, r)| (l + r) / 2.0).collect();
            match (self.multiplex, self.dual) {
                (_, true) => vec![l.to_vec(), r.to_vec()],
                (Multiplex::A2, false) => vec![mean(), r.to_vec()],
                _ => vec![
                    mean(),
                    l.iter().zip(r).map(|(l, r)| (l - r) / 2.0).collect(),
                ],
            }
        };
        let scale = (1.0 / peak_volts()) as f32;
        let limit = 1.0 + LIMIT_HEADROOM;
        let skip = (self.skip as usize).min(n);
        self.skip -= skip as u64;
        for (leg, input) in self.legs.iter_mut().zip(inputs) {
            let mut x = vec![0.0f32; n];
            leg.lowpass.process(&input, &mut x);
            leg.shaping.run(&mut x);
            for v in &mut x {
                *v = soft_clip(*v * scale, -limit, limit, LIMIT_HEADROOM) * self.depth;
            }
            if let Some(c) = &mut leg.converter {
                let mut up = Vec::new();
                c.process(&x[skip..], &mut up);
                leg.out.extend(&up);
            }
        }
        Ok(())
    }

    /// The audio is over: what follows it is silence.
    pub fn finish(&mut self) {
        if let Some(nicam) = &mut self.nicam {
            nicam.finish();
        }
        if !self.finished {
            for leg in &mut self.legs {
                if let Some(c) = &mut leg.converter {
                    let mut tail = Vec::new();
                    c.finish(&mut tail);
                    leg.out.extend(&tail);
                }
            }
        }
        self.finished = true;
    }

    /// Whether field `field`'s modulation is ready.
    pub fn covers(&self, field: &AnalogField) -> Result<bool, CoreError> {
        if self.finished {
            return Ok(true);
        }
        let begin = field_start(&self.rf, field.field_index())?;
        let len = (field.samples_per_line() * field.line_count()) as u64;
        Ok(self.legs[0].converter.is_some()
            && self.start + self.legs[0].out.len() as u64 >= begin + len
            && self.nicam.as_ref().map_or(Ok(true), |n| n.covers(field))?)
    }

    /// Field `field`'s modulation (silence where there is no audio), with the multiplex's
    /// pilots and subcarriers.
    pub(crate) fn take(&mut self, field: &AnalogField) -> Result<Programme, CoreError> {
        let begin = field_start(&self.rf, field.field_index())?;
        let len = (field.samples_per_line() * field.line_count()) as usize;
        if begin > self.start {
            let drop = ((begin - self.start) as usize).min(self.legs[0].out.len());
            for leg in &mut self.legs {
                leg.out.drain(..drop);
            }
            self.start += drop as u64;
        }
        // Audio that starts after the field begins (or none at all) leaves silence before it.
        let lead = (self.start.saturating_sub(begin) as usize).min(len);
        let have = (len - lead).min(self.legs[0].out.len());
        let mut legs = Vec::with_capacity(self.legs.len());
        for leg in &mut self.legs {
            let mut m = vec![0.0f32; len];
            for (o, v) in m[lead..lead + have].iter_mut().zip(leg.out.drain(..have)) {
                *o = v;
            }
            legs.push(m);
        }
        self.start += have as u64;
        let mut legs = legs.into_iter();
        let main = legs.next().unwrap_or_default();
        Ok(match self.multiplex {
            Multiplex::Mono => Programme {
                main,
                second: None,
                nicam: None,
            },
            Multiplex::Nicam => Programme {
                main,
                second: None,
                nicam: match &mut self.nicam {
                    Some(n) => Some(n.take(field)?),
                    None => None,
                },
            },
            Multiplex::Btsc => {
                let s = legs.next().unwrap_or_default();
                let pilot = line_oscillator(&self.rf, 1.0)?;
                let main = main
                    .iter()
                    .zip(&s)
                    .enumerate()
                    .map(|(n, (m, s))| {
                        let t = pilot.turns(begin + n as u64);
                        let (_, c1) = sin_cos_turns(t.fract() as f32);
                        let (_, c2) = sin_cos_turns((2.0 * t).fract() as f32);
                        m + BTSC_PILOT as f32 * c1 + (BTSC_DIFFERENCE as f32 * s) * c2
                    })
                    .collect();
                Programme {
                    main,
                    second: None,
                    nicam: None,
                }
            }
            Multiplex::Eiaj => {
                let s = legs.next().unwrap_or_default();
                let sub = line_oscillator(&self.rf, 2.0)?;
                let control = line_oscillator(&self.rf, 3.5)?;
                let ident = Oscillator::new(
                    if self.dual {
                        EIAJ_DUAL_HZ
                    } else {
                        EIAJ_STEREO_HZ
                    },
                    self.fs(),
                    self.spl(),
                );
                let k = EIAJ_SUB_DEVIATION_HZ / self.fs();
                let mut phase = self.sub_phase;
                let main = main
                    .iter()
                    .zip(&s)
                    .enumerate()
                    .map(|(n, (m, s))| {
                        let a = begin + n as u64;
                        let (_, cs) = sin_cos_turns((sub.turns(a) + phase).fract() as f32);
                        phase = (phase + k * f64::from(*s)).fract();
                        let (_, ci) = sin_cos_turns(ident.turns(a).fract() as f32);
                        let (_, cc) = sin_cos_turns(control.turns(a).fract() as f32);
                        let pilot = EIAJ_CONTROL as f32 * (1.0 + EIAJ_CONTROL_DEPTH as f32 * ci);
                        m + EIAJ_SUB as f32 * cs + pilot * cc
                    })
                    .collect();
                self.sub_phase = phase;
                Programme {
                    main,
                    second: None,
                    nicam: None,
                }
            }
            Multiplex::A2 => {
                let x = legs.next().unwrap_or_default();
                let pilot = line_oscillator(&self.rf, 3.5)?;
                let ident = line_oscillator(
                    &self.rf,
                    1.0 / if self.dual {
                        A2_DUAL_DIV
                    } else {
                        A2_STEREO_DIV
                    },
                )?;
                let second = x
                    .iter()
                    .enumerate()
                    .map(|(n, x)| {
                        let a = begin + n as u64;
                        let (_, ci) = sin_cos_turns(ident.turns(a).fract() as f32);
                        let (_, cp) = sin_cos_turns(pilot.turns(a).fract() as f32);
                        x + A2_PILOT as f32 * (1.0 + A2_PILOT_DEPTH as f32 * ci) * cp
                    })
                    .collect();
                Programme {
                    main,
                    second: Some(second),
                    nicam: None,
                }
            }
        })
    }

    fn fs(&self) -> f64 {
        self.rf.sample_rate.hz().to_f64()
    }

    fn spl(&self) -> u64 {
        u64::from(self.rf.samples_per_line().unwrap_or(1))
    }

    fn start_at(&mut self, block: u64, first_sample: u64) -> Result<(), CoreError> {
        let (num, den) = rate_parts(&self.rf);
        let fa = u64::from(self.clock.sample_rate);
        // The low-passed stream is `delay` samples late: its sample j is the audio at
        // first_sample + j − delay, so the converter is told it starts that much earlier.
        let (first_input, skip) = if first_sample >= self.delay {
            (first_sample - self.delay, 0)
        } else {
            (0, self.delay - first_sample)
        };
        let start = field_start(&self.rf, block)?;
        for leg in &mut self.legs {
            leg.converter = Some(RateConverter::starting_at(
                fa * den,
                num,
                first_input,
                start,
            ));
        }
        self.skip = skip;
        self.start = start;
        Ok(())
    }
}

/// The line rate's multiple `lines` as an exact per-sample oscillator for `format`.
fn line_oscillator(format: &AnalogFormat, lines: f64) -> Result<Oscillator, CoreError> {
    let fs = format.sample_rate.hz().to_f64();
    let spl = u64::from(format.samples_per_line()?);
    Ok(Oscillator::new(lines * fs / spl as f64, fs, spl))
}

/// A2's second carrier's offset above the first, in Hz, for `format`.
pub(crate) fn a2_offset_hz(format: &AnalogFormat) -> Result<f64, CoreError> {
    Ok(A2_OFFSET_LINES * format.sample_rate.hz().to_f64() / f64::from(format.samples_per_line()?))
}

// --- The receiver's side --------------------------------------------------------------------

/// Filters a complex stream at the field's rate and keeps every `factor`th output (at absolute
/// sample indices that are multiples of `factor`), after mixing it down by an oscillator.
#[derive(Debug, Clone)]
struct Decimator {
    taps: Vec<f32>,
    factor: u64,
    osc: Option<Oscillator>,
    /// Field samples per input sample (for the oscillator).
    stride: u64,
    /// The last `taps − 1` mixed samples.
    hist_i: Vec<f32>,
    hist_q: Vec<f32>,
}

impl Decimator {
    fn new(taps: Vec<f32>, factor: u64, osc: Option<Oscillator>) -> Self {
        let h = taps.len() - 1;
        Decimator {
            taps,
            factor,
            osc,
            stride: 1,
            hist_i: vec![0.0; h],
            hist_q: vec![0.0; h],
        }
    }

    /// The same with its input `stride` field samples apart.
    fn strided(mut self, stride: u64) -> Self {
        self.stride = stride;
        self
    }

    /// The filter's delay, in its input's samples.
    fn delay(&self) -> f64 {
        (self.taps.len() - 1) as f64 / 2.0
    }

    /// Takes `len` samples from absolute sample `a0` (`q` empty for a real input); appends the
    /// outputs to `out`.
    fn process(&mut self, i: &[f32], q: &[f32], a0: u64, out: &mut Vec<(f32, f32)>) {
        let h = self.taps.len() - 1;
        let mut bi = std::mem::take(&mut self.hist_i);
        let mut bq = std::mem::take(&mut self.hist_q);
        bi.reserve(i.len());
        bq.reserve(i.len());
        for (n, x) in i.iter().enumerate() {
            let y = q.get(n).copied().unwrap_or(0.0);
            match &self.osc {
                Some(osc) => {
                    let turns = osc.turns((a0 + n as u64) * self.stride);
                    let (s, c) = sin_cos_turns(-(turns.fract() as f32));
                    bi.push(x * c - y * s);
                    bq.push(x * s + y * c);
                }
                None => {
                    bi.push(*x);
                    bq.push(y);
                }
            }
        }
        let first = (a0.div_ceil(self.factor) * self.factor - a0) as usize;
        for n in (first..i.len()).step_by(self.factor as usize) {
            let end = n + h + 1;
            out.push((dot(&self.taps, &bi[n..end]), dot(&self.taps, &bq[n..end])));
        }
        let keep = bi.len() - h;
        bi.drain(..keep);
        bq.drain(..keep);
        self.hist_i = bi;
        self.hist_q = bq;
    }
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut acc = [0.0f32; 8];
    let ((ca, ra), (cb, rb)) = (a.as_chunks::<8>(), b.as_chunks::<8>());
    for (x, y) in ca.iter().zip(cb) {
        for k in 0..8 {
            acc[k] += x[k] * y[k];
        }
    }
    let tail: f32 = ra.iter().zip(rb).map(|(x, y)| x * y).sum();
    acc.iter().sum::<f32>() + tail
}

/// A windowed-sinc low-pass of `len` taps (odd) cutting off at `cutoff_hz`, unity at DC, with
/// [`CHANNEL_ATTEN_DB`]'s window.
fn lowpass_taps(fs: f64, cutoff_hz: f64, len: usize) -> Vec<f32> {
    let w = kaiser(len, kaiser_beta(CHANNEL_ATTEN_DB));
    let fc = 2.0 * cutoff_hz / fs;
    let m = (len - 1) as f64 / 2.0;
    let taps: Vec<f64> = (0..len)
        .map(|n| fc * sinc(fc * (n as f64 - m)) * w[n])
        .collect();
    let sum: f64 = taps.iter().sum();
    taps.iter().map(|t| (t / sum) as f32).collect()
}

/// The intercarrier IF: the vision IF's Nyquist slope and upper edge without the sound trap,
/// and the sound carrier on a shelf [`SHELF_DB`] down (reaching over NICAM's carrier, for a
/// NICAM set), all moved by the fine tuning.
fn intercarrier_if(system: RfSystem, f: f64, selectivity_db: f64, nicam: bool) -> f64 {
    let shelf = |centre: f64, half: f64| {
        libm::pow(10.0, SHELF_DB / 20.0)
            * cosine_edge((half + SHELF_EDGE_HZ / 2.0 - (f - centre).abs()) / SHELF_EDGE_HZ)
    };
    let mut s = shelf(system.params().sound_hz, SHELF_HALF_HZ);
    if nicam && let (Some(c), Some(top)) = (nicam::carrier_hz(system), nicam::top_hz(system)) {
        s = s.max(shelf(c, top - c + SHELF_EDGE_HZ / 2.0));
    }
    if_shape_with(system, f, selectivity_db, false).max(s)
}

/// How the sound comes off the envelope.
#[derive(Debug, Clone)]
enum Front {
    Intercarrier {
        filter: ComplexFir,
        hist_i: Vec<f32>,
        hist_q: Vec<f32>,
    },
    QuasiSplit {
        reference: Decimator,
    },
    Am {
        /// The carrier level, once seen.
        level: Option<f64>,
        alpha: f64,
    },
}

/// One channel of the received programme: resampled to the audio rate, low-passed and
/// de-emphasised (or expanded).
#[derive(Debug, Clone)]
struct RxLeg {
    converter: Option<RateConverter>,
    lowpass: FirStream,
    /// The low-pass's outputs still to drop (its delay, at the stream's start).
    drop: u64,
    shaping: Shaping,
    /// Finished audio from the receiver's `start`.
    out: Vec<f32>,
}

impl RxLeg {
    fn new(fa: f64, shaping: Shaping) -> RxLeg {
        let lowpass = audio_lowpass(fa);
        RxLeg {
            converter: None,
            drop: lowpass.delay() as u64,
            lowpass: FirStream::new(&lowpass),
            shaping,
            out: Vec::new(),
        }
    }

    fn back(&mut self, x: &[f32]) {
        let mut resampled = Vec::new();
        if let Some(c) = &mut self.converter {
            c.process(x, &mut resampled);
        }
        let mut y = vec![0.0f32; resampled.len()];
        self.lowpass.process(&resampled, &mut y);
        self.shaping.run(&mut y);
        let drop = (self.drop as usize).min(y.len());
        self.drop -= drop as u64;
        let volts = peak_volts() as f32;
        self.out.extend(y[drop..].iter().map(|v| v * volts));
    }
}

/// An ident detector: a pilot's envelope, and how deep each of two tones (stereo's, dual's)
/// modulates it.
#[derive(Debug, Clone)]
struct Ident {
    pilot: Oscillator,
    tones: [Oscillator; 2],
    nominal: f64,
    alpha: f64,
    lowpass: [(f64, f64); 2],
    beta: f64,
    mean: f64,
    corr: [(f64, f64); 2],
}

impl Ident {
    fn new(rate: f64, pilot: Oscillator, tones: [Oscillator; 2], nominal: f64) -> Ident {
        Ident {
            pilot,
            tones,
            nominal,
            alpha: 1.0 - libm::exp(-TAU * IDENT_LOWPASS_HZ / rate),
            lowpass: [(0.0, 0.0); 2],
            beta: 1.0 - libm::exp(-1.0 / (IDENT_S * rate)),
            mean: 0.0,
            corr: [(0.0, 0.0); 2],
        }
    }

    /// Takes the multiplex `c` from sample `j0`, `stride` field samples apart.
    fn feed(&mut self, c: &[f32], j0: u64, stride: u64) {
        for (n, v) in c.iter().enumerate() {
            let a = (j0 + n as u64) * stride;
            let (s, co) = sin_cos_turns(self.pilot.turns(a).fract() as f32);
            let v = f64::from(*v);
            let (mut re, mut im) = (v * f64::from(co), -v * f64::from(s));
            for p in &mut self.lowpass {
                p.0 += self.alpha * (re - p.0);
                p.1 += self.alpha * (im - p.1);
                (re, im) = *p;
            }
            let envelope = 2.0 * re.hypot(im);
            self.mean += self.beta * (envelope - self.mean);
            for (tone, corr) in self.tones.iter().zip(&mut self.corr) {
                let (s, co) = sin_cos_turns(tone.turns(a).fract() as f32);
                corr.0 += self.beta * (envelope * f64::from(co) - corr.0);
                corr.1 += self.beta * (-envelope * f64::from(s) - corr.1);
            }
        }
    }

    fn received(&self) -> Received {
        if self.mean < 0.5 * self.nominal {
            return Received::Mono;
        }
        let depth = |c: &(f64, f64)| 2.0 * c.0.hypot(c.1) / self.mean;
        let (stereo, dual) = (depth(&self.corr[0]), depth(&self.corr[1]));
        if stereo >= IDENT_DEPTH && stereo >= dual {
            Received::Stereo
        } else if dual >= IDENT_DEPTH {
            Received::Dual
        } else {
            Received::Mono
        }
    }
}

/// The stereo decoder, on the discriminator's output decimated to the multiplex rate.
#[derive(Debug, Clone)]
enum Mux {
    Mono,
    Btsc {
        comp: Decimator,
        pilot: Oscillator,
        /// The pilot's phasor (half its amplitude), averaged.
        iq: (f64, f64),
        alpha: f64,
        stereo: bool,
    },
    Eiaj {
        comp: Decimator,
        ident: Ident,
        /// The subcarrier mixed down and filtered, its discriminator, and the main channel
        /// held back to match.
        sub: Decimator,
        prev: (f32, f32),
        k: f32,
        delay: VecDeque<f32>,
    },
    A2 {
        comp: Decimator,
        comp2: Decimator,
        ident: Ident,
    },
}

impl Mux {
    fn received(&self) -> Received {
        match self {
            Mux::Mono => Received::Mono,
            Mux::Btsc { stereo, .. } => {
                if *stereo {
                    Received::Stereo
                } else {
                    Received::Mono
                }
            }
            Mux::Eiaj { ident, .. } | Mux::A2 { ident, .. } => ident.received(),
        }
    }
}

/// The two channels from the main channel `m` and the second `x` of `multiplex`, as received.
fn matrix(multiplex: Multiplex, received: Received, dual: DualOutput, m: f32, x: f32) -> [f32; 2] {
    match received {
        Received::Stereo if multiplex == Multiplex::A2 => [2.0 * m - x, x],
        Received::Stereo => [m + x, m - x],
        Received::Dual => match dual {
            DualOutput::A => [m, m],
            DualOutput::B => [x, x],
            DualOutput::Both => [m, x],
        },
        Received::Mono => [m, m],
    }
}

/// The receiver's sound channel, field by field in order (see the module docs).
#[derive(Debug, Clone)]
pub struct SoundReceiver {
    input: AnalogFormat,
    system: RfSystem,
    fine_tuning_hz: f64,
    selectivity_db: f64,
    spec: SoundSpec,
    format: AnalogAudioFormat,
    front: Front,
    channel: Decimator,
    /// A2's second carrier's channel.
    channel2: Option<Decimator>,
    /// The decimated rate.
    fd: f64,
    /// Field samples per sample into the legs' converters, and the delay ahead of them in
    /// those samples.
    stride: u64,
    lead: u64,
    deviation_hz: f64,
    prev: (f32, f32),
    prev2: (f32, f32),
    /// Channel samples still to mute while the filters fill (after a start).
    warm: u64,
    skip: u64,
    multiplex: Multiplex,
    mux: Mux,
    /// The legs: the FM (or AM) carrier's one or two, then NICAM's two.
    legs: Vec<RxLeg>,
    nicam: Option<Box<NicamRx>>,
    /// The legs' finished audio starts at absolute sample `start`.
    start: u64,
    /// The fields received whose blocks haven't gone out yet, with what the multiplex
    /// signalled.
    pending: VecDeque<(u64, Received)>,
    last: Option<u64>,
    ready: Vec<AudioBlock<AnalogAudioFormat>>,
}

impl SoundReceiver {
    /// For RF `input` of `system`, tuned `fine_tuning_hz` above the vision carrier with
    /// `selectivity_db` of IF selectivity.
    pub fn new(
        input: &AnalogFormat,
        system: RfSystem,
        fine_tuning_hz: f64,
        selectivity_db: f64,
        spec: &SoundSpec,
    ) -> Result<SoundReceiver, CoreError> {
        let decoder = match spec.stereo {
            StereoDecoder::None => None,
            StereoDecoder::Auto => Some(Multiplex::usual_for(system, input)),
            StereoDecoder::Only(m) => {
                m.check(system)?;
                Some(m)
            }
        };
        let clock = AudioClock::new(
            spec.audio_rate,
            if decoder.is_some() {
                ChannelLayout::Stereo
            } else {
                ChannelLayout::Mono
            },
            input.line_standard.field_rate(),
        );
        clock.validate()?;
        let multiplex = decoder.unwrap_or(Multiplex::Mono);
        let rf = system.params();
        let fs = input.sample_rate.hz().to_f64();
        let spl = u64::from(input.samples_per_line()?);
        let factor = libm::round(fs / SUB_RATE_HZ).max(1.0) as u64;
        let fd = fs / factor as f64;
        let (pass, stop) = if multiplex == Multiplex::A2 {
            (A2_CHANNEL_PASS_HZ, A2_CHANNEL_STOP_HZ)
        } else {
            (CHANNEL_PASS_HZ, CHANNEL_STOP_HZ)
        };
        let len = kaiser_len(CHANNEL_ATTEN_DB, stop - pass, fs);
        let cutoff = (pass + stop) / 2.0;
        let am = rf.sound_deviation_hz <= 0.0;
        // The intercarrier (and quasi-split's product) lies at the carriers' spacing whatever
        // the tuning; L's own channel is tuned with the set.
        let (front, mix_hz, front_delay) = if am {
            (
                Front::Am {
                    level: None,
                    alpha: 1.0 - libm::exp(-1.0 / (AM_LEVEL_S * fd)),
                },
                rf.sound_hz + fine_tuning_hz,
                0.0,
            )
        } else {
            match spec.detector {
                SoundDetector::Intercarrier => {
                    let filter = ComplexFir::from_response(fs, filter_len(fs), ATTEN_DB, |f| {
                        Complex::new(
                            intercarrier_if(
                                system,
                                f - fine_tuning_hz,
                                selectivity_db,
                                multiplex == Multiplex::Nicam,
                            ),
                            0.0,
                        )
                    });
                    let h = filter.len() - 1;
                    let delay = filter.delay() as f64;
                    (
                        Front::Intercarrier {
                            filter,
                            hist_i: vec![0.0; h],
                            hist_q: vec![0.0; h],
                        },
                        rf.sound_hz,
                        delay,
                    )
                }
                SoundDetector::QuasiSplit => (
                    Front::QuasiSplit {
                        reference: Decimator::new(
                            lowpass_taps(fs, REFERENCE_HZ, len),
                            factor,
                            None,
                        ),
                    },
                    rf.sound_hz,
                    0.0,
                ),
            }
        };
        let taps = lowpass_taps(fs, cutoff, len);
        let channel2 = (multiplex == Multiplex::A2)
            .then(|| -> Result<Decimator, CoreError> {
                Ok(Decimator::new(
                    taps.clone(),
                    factor,
                    Some(Oscillator::new(mix_hz + a2_offset_hz(input)?, fs, spl)),
                ))
            })
            .transpose()?;
        let channel = Decimator::new(taps, factor, Some(Oscillator::new(mix_hz, fs, spl)));
        // The discriminator's half sample (none for AM).
        let discriminator = if am { 0.0 } else { 0.5 / fd };
        let mut delay_s = (front_delay + channel.delay()) / fs + discriminator;
        let fa = f64::from(spec.audio_rate);
        let emphasis = || RxLeg::new(fa, Shaping::emphasis(system, fa, false));
        let (mux, stride, mut legs) = if matches!(multiplex, Multiplex::Mono | Multiplex::Nicam) {
            (Mux::Mono, factor, vec![emphasis()])
        } else {
            let factor2 = libm::round(fd / MUX_RATE_HZ).max(1.0) as u64;
            let fd2 = fd / factor2 as f64;
            let width = (fd2 - 2.0 * MUX_PASS_HZ).max(10.0e3);
            let comp = Decimator::new(
                lowpass_taps(fd, fd2 / 2.0, kaiser_len(CHANNEL_ATTEN_DB, width, fd)),
                factor2,
                None,
            );
            delay_s += comp.delay() / fd;
            let stride = factor * factor2;
            let pilot = line_oscillator(input, 3.5)?;
            let tone = |hz: f64| Oscillator::new(hz, fs, spl);
            let (mux, second) = match multiplex {
                Multiplex::Btsc => (
                    Mux::Btsc {
                        comp,
                        pilot: line_oscillator(input, 1.0)?,
                        iq: (0.0, 0.0),
                        alpha: 1.0 - libm::exp(-1.0 / (PILOT_S * fd2)),
                        stereo: false,
                    },
                    RxLeg::new(fa, Shaping::dbx(fa, true, 1.0)),
                ),
                Multiplex::Eiaj => {
                    let sub_len =
                        kaiser_len(CHANNEL_ATTEN_DB, EIAJ_SUB_STOP_HZ - EIAJ_SUB_PASS_HZ, fd2) | 1;
                    let sub = Decimator::new(
                        lowpass_taps(fd2, (EIAJ_SUB_PASS_HZ + EIAJ_SUB_STOP_HZ) / 2.0, sub_len),
                        1,
                        Some(line_oscillator(input, 2.0)?),
                    )
                    .strided(stride);
                    let hold = (sub_len - 1) / 2;
                    delay_s += hold as f64 / fd2;
                    (
                        Mux::Eiaj {
                            comp,
                            ident: Ident::new(
                                fd2,
                                pilot,
                                [tone(EIAJ_STEREO_HZ), tone(EIAJ_DUAL_HZ)],
                                EIAJ_CONTROL,
                            ),
                            sub,
                            prev: (0.0, 0.0),
                            k: (fd2 / TAU / EIAJ_SUB_DEVIATION_HZ) as f32,
                            delay: std::iter::repeat_n(0.0, hold).collect(),
                        },
                        emphasis(),
                    )
                }
                _ => (
                    Mux::A2 {
                        comp2: comp.clone(),
                        comp,
                        ident: Ident::new(
                            fd2,
                            pilot,
                            [
                                line_oscillator(input, 1.0 / A2_STEREO_DIV)?,
                                line_oscillator(input, 1.0 / A2_DUAL_DIV)?,
                            ],
                            A2_PILOT,
                        ),
                    },
                    emphasis(),
                ),
            };
            (mux, stride, vec![emphasis(), second])
        };
        let nicam = if multiplex == Multiplex::Nicam {
            legs.push(RxLeg::new(fa, Shaping::Flat));
            legs.push(RxLeg::new(fa, Shaping::Flat));
            Some(Box::new(NicamRx::new(input, system, front_delay)?))
        } else {
            None
        };
        let fill = match &front {
            Front::Intercarrier { filter, .. } => filter.len(),
            _ => 0,
        } + channel.taps.len();
        let warm_len = (fill as u64).div_ceil(factor) + 1;
        let rate_in = fs / stride as f64;
        Ok(SoundReceiver {
            input: *input,
            system,
            fine_tuning_hz,
            selectivity_db,
            spec: *spec,
            format: AnalogAudioFormat::new(clock),
            front,
            channel,
            channel2,
            fd,
            stride,
            lead: libm::round(delay_s * rate_in) as u64,
            deviation_hz: rf.sound_deviation_hz,
            prev: (0.0, 0.0),
            prev2: (0.0, 0.0),
            warm: warm_len,
            skip: 0,
            multiplex,
            mux,
            legs,
            nicam,
            start: 0,
            pending: VecDeque::new(),
            last: None,
            ready: Vec::new(),
        })
    }

    pub fn format(&self) -> AnalogAudioFormat {
        self.format
    }

    /// The decimated rate the sound channel runs at, in Hz.
    pub fn channel_rate(&self) -> f64 {
        self.fd
    }

    /// What the multiplex signals, as last decided (once a field); with NICAM, what the decoder
    /// plays (mono when it has fallen back to the FM carrier).
    pub fn received(&self) -> Received {
        match &self.nicam {
            Some(n) => n.received(),
            None => self.mux.received(),
        }
    }

    /// The NICAM decoder's counts, with one.
    pub fn nicam_status(&self) -> Option<NicamStatus> {
        self.nicam.as_ref().map(|n| n.status())
    }

    /// Takes field `index`'s received envelope (I and Q, volts, after the receiver's noise and
    /// overload). A field that doesn't follow the last starts the chain again.
    pub fn push(&mut self, i: &[f32], q: &[f32], index: u64) -> Result<(), CoreError> {
        if self.last.is_some_and(|l| index != l + 1) {
            let mut fresh = SoundReceiver::new(
                &self.input,
                self.system,
                self.fine_tuning_hz,
                self.selectivity_db,
                &self.spec,
            )?;
            fresh.ready = std::mem::take(&mut self.ready);
            *self = fresh;
        }
        if self.legs[0].converter.is_none() {
            self.start_at(index)?;
        }
        self.last = Some(index);
        let a0 = field_start(&self.input, index)?;
        self.run(i, q, a0);
        self.pending.push_back((index, self.received()));
        self.emit(false)
    }

    /// The input is over: sends the blocks still held back.
    pub fn finish(&mut self) -> Result<(), CoreError> {
        let Some(last) = self.last else {
            return Ok(());
        };
        if let Some(n) = &mut self.nicam {
            // The intercarrier's envelope it holds back: the IF filter's tail, into silence.
            let mut pcm = [Vec::new(), Vec::new()];
            if let Front::Intercarrier {
                filter,
                hist_i,
                hist_q,
            } = &self.front
            {
                let (h, d) = (hist_i.len(), filter.delay());
                let bi: Vec<f32> = hist_i
                    .iter()
                    .copied()
                    .chain(std::iter::repeat_n(0.0, h))
                    .collect();
                let bq: Vec<f32> = hist_q
                    .iter()
                    .copied()
                    .chain(std::iter::repeat_n(0.0, h))
                    .collect();
                let (mut yi, mut yq) = (vec![0.0f32; bi.len()], vec![0.0f32; bi.len()]);
                filter.apply(
                    (&bi, &bq),
                    (&mut yi, &mut yq),
                    &mut ComplexFirScratch::default(),
                );
                let tail: Vec<f32> = yi[h - d..h]
                    .iter()
                    .zip(&yq[h - d..h])
                    .map(|(x, y)| x.hypot(*y))
                    .collect();
                pcm = n.push(&tail, &[], field_start(&self.input, last + 1)?);
            }
            let [a, b] = n.finish();
            pcm[0].extend(a);
            pcm[1].extend(b);
            self.back_nicam(&pcm);
        }
        // Silence after the end (an unmodulated carrier, not none, whose filters' ringing would
        // click) pushes the last field's sound through.
        for next in (last + 1..).take(4) {
            if self.ready_through(last) {
                break;
            }
            let len = field_start(&self.input, next + 1)? - field_start(&self.input, next)?;
            let zeros = vec![0.0; len.div_ceil(self.stride) as usize];
            self.back(&vec![zeros; self.legs.len()]);
        }
        self.emit(true)
    }

    /// The blocks finished so far.
    pub fn take(&mut self) -> Vec<AudioBlock<AnalogAudioFormat>> {
        std::mem::take(&mut self.ready)
    }

    fn start_at(&mut self, index: u64) -> Result<(), CoreError> {
        let (num, den) = rate_parts(&self.input);
        let clock = self.format.clock;
        // The converters' first input sample and the time it stands for: `lead` samples
        // earlier.
        let first = field_start(&self.input, index)?.div_ceil(self.stride);
        let (first_input, skip) = if first >= self.lead {
            (first - self.lead, 0)
        } else {
            (0, self.lead - first)
        };
        let start = clock.first_sample(index);
        for leg in &mut self.legs {
            leg.converter = Some(RateConverter::starting_at(
                num,
                u64::from(clock.sample_rate) * den * self.stride,
                first_input,
                start,
            ));
        }
        if let Some(n) = &mut self.nicam {
            let first32 = n.start(field_start(&self.input, index)?);
            let k = self.legs.len() - 2;
            for leg in &mut self.legs[k..] {
                leg.converter = Some(RateConverter::starting_at(
                    u64::from(nicam::SAMPLE_RATE),
                    u64::from(clock.sample_rate),
                    first32,
                    start,
                ));
            }
        }
        self.skip = skip;
        self.start = start;
        Ok(())
    }

    /// NICAM's decoded A and B on to their legs.
    fn back_nicam(&mut self, pcm: &[Vec<f32>; 2]) {
        let k = self.legs.len() - 2;
        for (leg, x) in self.legs[k..].iter_mut().zip(pcm) {
            leg.back(x);
        }
    }

    /// Runs `len` samples from absolute sample `a0` through the chain.
    fn run(&mut self, i: &[f32], q: &[f32], a0: u64) {
        let mut z = Vec::with_capacity(i.len() / self.channel.factor as usize + 1);
        let mut z2 = Vec::new();
        // The intercarrier's envelope, kept for NICAM.
        let mut beat = None;
        match &mut self.front {
            Front::Intercarrier {
                filter,
                hist_i,
                hist_q,
            } => {
                // Streamed: the history ahead of the field, the outputs `delay` late.
                let h = hist_i.len();
                let d = filter.delay();
                let bi: Vec<f32> = hist_i.iter().chain(i).copied().collect();
                let bq: Vec<f32> = hist_q.iter().chain(q).copied().collect();
                let (mut yi, mut yq) = (vec![0.0f32; bi.len()], vec![0.0f32; bi.len()]);
                filter.apply(
                    (&bi, &bq),
                    (&mut yi, &mut yq),
                    &mut ComplexFirScratch::default(),
                );
                let envelope: Vec<f32> = yi[h - d..h - d + i.len()]
                    .iter()
                    .zip(&yq[h - d..h - d + i.len()])
                    .map(|(x, y)| x.hypot(*y))
                    .collect();
                hist_i.copy_from_slice(&bi[bi.len() - h..]);
                hist_q.copy_from_slice(&bq[bq.len() - h..]);
                self.channel.process(&envelope, &[], a0, &mut z);
                if let Some(c) = &mut self.channel2 {
                    c.process(&envelope, &[], a0, &mut z2);
                }
                if self.nicam.is_some() {
                    beat = Some(envelope);
                }
            }
            Front::QuasiSplit { reference } => {
                self.channel.process(i, q, a0, &mut z);
                if let Some(c) = &mut self.channel2 {
                    c.process(i, q, a0, &mut z2);
                }
                let mut r = Vec::with_capacity(z.len());
                reference.process(i, q, a0, &mut r);
                for (n, (ri, rq)) in r.iter().enumerate() {
                    let m = ri.hypot(*rq);
                    if m > 0.0 {
                        let (ci, cq) = (ri / m, -rq / m);
                        for z in [&mut z, &mut z2] {
                            if let Some((zi, zq)) = z.get_mut(n) {
                                (*zi, *zq) = (*zi * ci - *zq * cq, *zi * cq + *zq * ci);
                            }
                        }
                    }
                }
            }
            Front::Am { .. } => self.channel.process(i, q, a0, &mut z),
        }
        let k = (self.fd / TAU / self.deviation_hz) as f32;
        let mut x = match &mut self.front {
            Front::Am { level, alpha } => detect_am(z.as_slice(), level, *alpha),
            _ => discriminate(&z, &mut self.prev, k),
        };
        let mut x2 = discriminate(&z2, &mut self.prev2, k);
        let warm = (self.warm as usize).min(x.len());
        x[..warm].fill(0.0);
        let warm2 = warm.min(x2.len());
        x2[..warm2].fill(0.0);
        self.warm -= warm as u64;
        // The multiplex's input starts at this channel sample, and its output at that sample.
        let m0 = a0.div_ceil(self.channel.factor);
        let decimate = |comp: &mut Decimator, x: &[f32]| -> (Vec<f32>, u64) {
            let mut c = Vec::new();
            comp.process(x, &[], m0, &mut c);
            (
                c.into_iter().map(|v| v.0).collect(),
                m0.div_ceil(comp.factor),
            )
        };
        let stride = self.stride;
        let legs = match &mut self.mux {
            Mux::Mono => vec![x],
            Mux::Btsc {
                comp,
                pilot,
                iq,
                alpha,
                stereo,
            } => {
                let (c, j0) = decimate(comp, &x);
                let mut m = Vec::with_capacity(c.len());
                let mut s = Vec::with_capacity(c.len());
                for (n, v) in c.iter().enumerate() {
                    let t = pilot.turns((j0 + n as u64) * stride);
                    let (sn, cs) = sin_cos_turns(t.fract() as f32);
                    let v = f64::from(*v);
                    iq.0 += *alpha * (v * f64::from(cs) - iq.0);
                    iq.1 += *alpha * (-v * f64::from(sn) - iq.1);
                    // Take the pilot out, and the difference off twice its phase.
                    let amplitude = 2.0 * iq.0.hypot(iq.1);
                    let phase = (t + libm::atan2(iq.1, iq.0) / TAU).rem_euclid(1.0);
                    let (_, c1) = sin_cos_turns(phase as f32);
                    let (_, c2) = sin_cos_turns((2.0 * phase).fract() as f32);
                    let clean = (v - amplitude * f64::from(c1)) as f32;
                    m.push(clean);
                    s.push(clean * c2 * (2.0 / BTSC_DIFFERENCE) as f32);
                }
                let level = 2.0 * iq.0.hypot(iq.1) / BTSC_PILOT;
                if level > PILOT_ON {
                    *stereo = true;
                } else if level < PILOT_OFF {
                    *stereo = false;
                }
                vec![m, s]
            }
            Mux::Eiaj {
                comp,
                ident,
                sub,
                prev,
                k,
                delay,
            } => {
                let (c, j0) = decimate(comp, &x);
                ident.feed(&c, j0, stride);
                let mut w = Vec::with_capacity(c.len());
                sub.process(&c, &[], j0, &mut w);
                let s = discriminate(&w, prev, *k);
                let m = c
                    .iter()
                    .map(|v| {
                        delay.push_back(*v);
                        delay.pop_front().unwrap_or(0.0)
                    })
                    .collect();
                vec![m, s]
            }
            Mux::A2 { comp, comp2, ident } => {
                let (c, j0) = decimate(comp, &x);
                let (c2, _) = decimate(comp2, &x2);
                ident.feed(&c2, j0, stride);
                vec![c, c2]
            }
        };
        self.back(&legs);
        // NICAM off the intercarrier's envelope, or (quasi-split and L) the received I and Q.
        if let Some(n) = &mut self.nicam {
            let pcm = match &beat {
                Some(e) => n.push(e, &[], a0),
                None => n.push(i, q, a0),
            };
            self.back_nicam(&pcm);
        }
    }

    /// The legs' programme (at the converters' input rate) on to the audio.
    fn back(&mut self, xs: &[Vec<f32>]) {
        let skip = (self.skip as usize).min(xs[0].len());
        self.skip -= skip as u64;
        for (leg, x) in self.legs.iter_mut().zip(xs) {
            leg.back(&x[skip..]);
        }
    }

    fn ready_through(&self, index: u64) -> bool {
        let end = self.format.clock.first_sample(index + 1);
        let have = self.legs.iter().map(|l| l.out.len()).min().unwrap_or(0);
        self.start + have as u64 >= end
    }

    /// Cuts the finished blocks (all of them, padding with silence, at the end).
    fn emit(&mut self, end: bool) -> Result<(), CoreError> {
        let clock = self.format.clock;
        while let Some(&(k, received)) = self.pending.front() {
            if !end && !self.ready_through(k) {
                break;
            }
            self.pending.pop_front();
            let first = clock.first_sample(k);
            if first > self.start {
                let drop = ((first - self.start) as usize).min(self.legs[0].out.len());
                for leg in &mut self.legs {
                    let d = drop.min(leg.out.len());
                    leg.out.drain(..d);
                }
                self.start += drop as u64;
            }
            let len = clock.block_len(k);
            let lead = (self.start.saturating_sub(first) as usize).min(len);
            let have = (len - lead).min(self.legs[0].out.len());
            let mut legs: Vec<Vec<f32>> = self
                .legs
                .iter_mut()
                .map(|leg| {
                    let mut samples = vec![0.0f32; len];
                    let h = have.min(leg.out.len());
                    samples[lead..lead + h].copy_from_slice(&leg.out[..h]);
                    leg.out.drain(..h);
                    samples
                })
                .collect();
            self.start += have as u64;
            let channels = if clock.layout == ChannelLayout::Mono {
                vec![legs.remove(0)]
            } else if self.nicam.is_some() {
                let [m, a, b] = [0, 1, 2].map(|c| legs[c].clone());
                match (received, self.spec.dual) {
                    (Received::Stereo, _) | (Received::Dual, DualOutput::Both) => vec![a, b],
                    (Received::Dual, DualOutput::A) => vec![a.clone(), a],
                    (Received::Dual, DualOutput::B) => vec![b.clone(), b],
                    (Received::Mono, _) => vec![m.clone(), m],
                }
            } else {
                let m = legs.remove(0);
                let x = legs.into_iter().next();
                let x = x.as_ref().unwrap_or(&m);
                let (mut l, mut r) = (vec![0.0f32; len], vec![0.0f32; len]);
                for n in 0..len {
                    [l[n], r[n]] = matrix(self.multiplex, received, self.spec.dual, m[n], x[n]);
                }
                vec![l, r]
            };
            self.ready
                .push(AudioBlock::from_channels(self.format, k, channels)?);
        }
        Ok(())
    }
}

/// System L's AM sound: the envelope against the carrier's level, normalised (1 at the
/// permitted maximum).
fn detect_am(z: &[(f32, f32)], level: &mut Option<f64>, alpha: f64) -> Vec<f32> {
    let e: Vec<f64> = z.iter().map(|(x, y)| f64::from(x.hypot(*y))).collect();
    // The carrier level starts from the first field's mean, past the filters' start-up.
    let settled = &e[e.len() / 2..];
    let l = level.get_or_insert(settled.iter().sum::<f64>() / settled.len().max(1) as f64);
    e.iter()
        .map(|&e| {
            *l += alpha * (e - *l);
            if *l > 0.0 {
                ((e / *l - 1.0) / AM_DEPTH) as f32
            } else {
                0.0
            }
        })
        .collect()
}

/// A phase-difference discriminator: the angle of x[n]·x*[n−1] times `k` (whatever the
/// limiter's gain, the angle is the same).
fn discriminate(z: &[(f32, f32)], prev: &mut (f32, f32), k: f32) -> Vec<f32> {
    z.iter()
        .map(|&(x, y)| {
            let (px, py) = *prev;
            *prev = (x, y);
            let (re, im) = (x * px + y * py, y * px - x * py);
            if re == 0.0 && im == 0.0 {
                0.0
            } else {
                atan2(im, re) * k
            }
        })
        .collect()
}

/// The sound's SNR in dB that receiver noise alone gives with the sound carrier `carrier_v`
/// (r.m.s. volts at the input) against the noise density `n0` (V²/Hz, I and Q together): the
/// permitted maximum's sine over the noise through the audio low-pass and de-emphasis. Valid
/// above the FM threshold.
pub(crate) fn expected_snr_db(system: RfSystem, carrier_v: f64, n0: f64) -> f64 {
    let rf = system.params();
    let band = (AUDIO_PASS_HZ + AUDIO_STOP_HZ) / 2.0;
    let de = emphasis_s(system).map(|tau| fm_de(1.0e7, tau));
    let gain2 = |f: f64| de.as_ref().map_or(1.0, |d| d.analog_response(f).norm_sqr());
    let steps = 2000;
    let df = band / f64::from(steps);
    let a2 = carrier_v * carrier_v;
    if rf.sound_deviation_hz <= 0.0 {
        // AM: the in-phase noise, N0/2 a side, over ±band.
        let noise = n0 * band;
        let signal = (AM_DEPTH * carrier_v).powi(2) / 2.0;
        return 10.0 * libm::log10(signal / noise);
    }
    // FM: the frequency noise f²·N0/(2A²) a side.
    let integral: f64 = (0..steps)
        .map(|k| {
            let f = (f64::from(k) + 0.5) * df;
            f * f * gain2(f) * df
        })
        .sum();
    let noise = n0 / a2 * integral;
    let signal = rf.sound_deviation_hz.powi(2) / 2.0;
    10.0 * libm::log10(signal / noise)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimator_streams() {
        // Split anywhere, the outputs are the same.
        let fs = 13.5e6;
        let taps = lowpass_taps(fs, 150e3, 301);
        let osc = Oscillator::new(4.5e6, fs, 858);
        let x: Vec<f32> = (0..20_000)
            .map(|n| ((n * 7919) % 1000) as f32 / 1000.0)
            .collect();
        let y: Vec<f32> = (0..20_000)
            .map(|n| ((n * 104_729) % 997) as f32 / 997.0)
            .collect();
        let mut whole = Vec::new();
        Decimator::new(taps.clone(), 27, Some(osc)).process(&x, &y, 100, &mut whole);
        let mut parts = Vec::new();
        let mut d = Decimator::new(taps, 27, Some(osc));
        d.process(&x[..7_001], &y[..7_001], 100, &mut parts);
        d.process(&x[7_001..], &y[7_001..], 7_101, &mut parts);
        assert_eq!(whole.len(), parts.len());
        for (a, b) in whole.iter().zip(&parts) {
            assert!((a.0 - b.0).abs() < 1e-6 && (a.1 - b.1).abs() < 1e-6);
        }
    }

    #[test]
    fn oscillator_matches_direct_phase() {
        let osc = Oscillator::new(5.5e6, 17_734_475.0, 1135);
        for a in [0u64, 1, 1134, 1135, 99_999, 12_345_678] {
            let direct = (a as f64 * 5.5e6 / 17_734_475.0).fract();
            let d = (osc.turns(a).fract() - direct).abs();
            assert!(d.min(1.0 - d) < 1e-6, "{a}: {d}");
        }
    }

    #[test]
    fn nicam_needs_the_rate() {
        use mrvs_core::signal::SignalForm;
        use mrvs_core::standards::LineStandard;
        for m in [1, 2] {
            let f = AnalogFormat::component(LineStandard::Sd625, SignalForm::YPbPr, m);
            let fits = f.sample_rate.hz().to_f64() > 14.0e6;
            let want = if fits {
                Multiplex::Nicam
            } else {
                Multiplex::Mono
            };
            assert_eq!(Multiplex::usual_for(RfSystem::I, &f), want, "{m}");
            assert_eq!(Multiplex::usual_for(RfSystem::G, &f), Multiplex::A2);
        }
    }

    #[test]
    fn emphasis_by_system() {
        assert_eq!(emphasis_s(RfSystem::M), Some(FM_75_US));
        assert_eq!(emphasis_s(RfSystem::I), Some(FM_50_US));
        assert_eq!(emphasis_s(RfSystem::L), None);
        assert!((peak_volts() - 3.088).abs() < 0.01);
    }

    /// An unmodulated sound carrier with a steady vision carrier comes back as silence (no
    /// clicks where the filters start and the stream ends), a block per field.
    #[test]
    fn clean_carrier_is_silence() {
        use mrvs_core::signal::{SignalForm, SyncType};
        use mrvs_core::standards::ColorSystem;

        let rf = AnalogFormat {
            form: SignalForm::Rf,
            sync: SyncType::Embedded,
            ..AnalogFormat::composite(ColorSystem::NtscM, 2)
        };
        let fs = rf.sample_rate.hz().to_f64();
        let spl = u64::from(rf.samples_per_line().unwrap());
        for det in [SoundDetector::QuasiSplit, SoundDetector::Intercarrier] {
            let mut r = SoundReceiver::new(
                &rf,
                RfSystem::M,
                0.0,
                50.0,
                &SoundSpec {
                    detector: det,
                    audio_rate: 48_000,
                    ..SoundSpec::default()
                },
            )
            .unwrap();
            let osc = Oscillator::new(4.5e6, fs, spl);
            let mut out = Vec::new();
            for k in 0..10u64 {
                let a0 = field_start(&rf, k).unwrap();
                let len = (field_start(&rf, k + 1).unwrap() - a0) as usize;
                let (mut i, mut q) = (vec![0.0f32; len], vec![0.0f32; len]);
                for n in 0..len {
                    let (s, c) = sin_cos_turns(osc.turns(a0 + n as u64).fract() as f32);
                    i[n] = 3e-3 + 1e-3 * c;
                    q[n] = 1e-3 * s;
                }
                r.push(&i, &q, k).unwrap();
                out.extend(r.take());
            }
            r.finish().unwrap();
            out.extend(r.take());
            let indices: Vec<u64> = out.iter().map(AudioBlock::block_index).collect();
            assert_eq!(indices, (0..10).collect::<Vec<_>>());
            let x: Vec<f32> = out.iter().flat_map(|b| b.channel(0).to_vec()).collect();
            let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            assert!(f64::from(peak) < 1e-5 * peak_volts(), "{det:?}: {peak} V");
        }
    }
}
