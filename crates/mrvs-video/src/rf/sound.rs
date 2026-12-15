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
use mrvs_dsp::emphasis::LinearEmphasis;
use mrvs_dsp::eq::{FM_50_US, FM_75_US, fm_de, fm_pre};
use mrvs_dsp::fir::{Fir, FirStream};
use mrvs_dsp::iir::CascadeState;
use mrvs_dsp::math::{atan2, sin_cos_turns, sinc};
use mrvs_dsp::pulse::cosine_edge;
use mrvs_dsp::resample::RateConverter;
use mrvs_dsp::response::Complex;
use mrvs_dsp::window::{kaiser, kaiser_beta, kaiser_len};

use super::receiver::if_shape_with;
use super::{RfSystem, filter_len};

/// The permitted maximum programme level, in dBu: a low-frequency sine at this level deviates
/// the carrier by the system's peak deviation (approximate: broadcasters lined up 0 dBu a few
/// dB under it).
pub const PEAK_DBU: f64 = 9.0;
/// System L's AM depth at the permitted maximum level.
pub const AM_DEPTH: f64 = 0.8;
/// The programme's band: the transmitter's and receiver's low-pass pass this and stop
/// [`AUDIO_STOP_HZ`].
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
}

impl Default for SoundSpec {
    fn default() -> Self {
        SoundSpec {
            detector: SoundDetector::Intercarrier,
            audio_rate: 48_000,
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
struct Oscillator {
    per_sample: f64,
    per_line: f64,
    spl: u64,
}

impl Oscillator {
    fn new(hz: f64, fs: f64, spl: u64) -> Self {
        let per_sample = hz / fs;
        Oscillator {
            per_sample,
            per_line: (per_sample * spl as f64).fract(),
            spl,
        }
    }

    fn turns(&self, a: u64) -> f64 {
        ((a / self.spl) as f64 * self.per_line).fract() + (a % self.spl) as f64 * self.per_sample
    }
}

// --- The modulator's side -------------------------------------------------------------------

/// `[ANALOG-AUDIO]` to the sound carrier's modulation, block by block in order (see the
/// module docs). A field's modulation is ready once the audio a little past its end has come
/// (the next block), or after [`finish`](Self::finish).
#[derive(Debug, Clone)]
pub struct SoundModulator {
    rf: AnalogFormat,
    clock: AudioClock,
    /// The fraction of the peak deviation (or of full AM depth) per normalised unit.
    depth: f32,
    lowpass: FirStream,
    /// The low-pass's delay, in audio samples.
    delay: u64,
    pre: Option<(LinearEmphasis, CascadeState)>,
    converter: Option<RateConverter>,
    /// Low-passed samples still to drop before the converter (the stream's start).
    skip: u64,
    /// The modulation at the field's rate, from absolute sample `start`.
    out: VecDeque<f32>,
    start: u64,
    finished: bool,
    /// The FM phase (turns) carried from field to field.
    pub(crate) phase: f64,
    scratch: Vec<f32>,
}

impl SoundModulator {
    /// For the modulator's output `rf` (an RF format of `system`) and the audio `audio`.
    pub fn new(
        rf: &AnalogFormat,
        system: RfSystem,
        audio: &AnalogAudioFormat,
    ) -> Result<SoundModulator, CoreError> {
        audio.clock.validate()?;
        let fa = f64::from(audio.clock.sample_rate);
        let lowpass = audio_lowpass(fa);
        let depth = if system.params().sound_deviation_hz > 0.0 {
            1.0
        } else {
            AM_DEPTH as f32
        };
        Ok(SoundModulator {
            rf: *rf,
            clock: audio.clock,
            depth,
            lowpass: FirStream::new(&lowpass),
            delay: lowpass.delay() as u64,
            pre: emphasis_s(system).map(|tau| {
                let pre = fm_pre(fa, tau);
                let state = pre.cascade().state();
                (pre, state)
            }),
            converter: None,
            skip: 0,
            out: VecDeque::new(),
            start: 0,
            finished: false,
            phase: 0.0,
            scratch: Vec::new(),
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
        if self.converter.is_none() {
            self.start_at(block.block_index(), block.first_sample())?;
        }
        let n = block.len();
        let channels = block.channel_count().max(1);
        let mono: Vec<f32> = (0..n)
            .map(|i| {
                (0..block.channel_count())
                    .map(|c| block.channel(c)[i])
                    .sum::<f32>()
                    / channels as f32
            })
            .collect();
        let mut x = vec![0.0f32; n];
        self.lowpass.process(&mono, &mut x);
        if let Some((pre, state)) = &mut self.pre {
            let input = x.clone();
            pre.process(state, &input, &mut x);
        }
        let scale = (1.0 / peak_volts()) as f32;
        let limit = 1.0 + LIMIT_HEADROOM;
        for v in &mut x {
            *v = soft_clip(*v * scale, -limit, limit, LIMIT_HEADROOM) * self.depth;
        }
        let skip = (self.skip as usize).min(x.len());
        self.skip -= skip as u64;
        self.convert(&x[skip..]);
        Ok(())
    }

    /// The audio is over: what follows it is silence.
    pub fn finish(&mut self) {
        if !self.finished
            && let Some(c) = &mut self.converter
        {
            let mut tail = std::mem::take(&mut self.scratch);
            tail.clear();
            c.finish(&mut tail);
            self.out.extend(&tail);
            self.scratch = tail;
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
        Ok(self.converter.is_some() && self.start + self.out.len() as u64 >= begin + len)
    }

    /// Field `field`'s modulation, sample by sample, as a fraction of the peak deviation (or
    /// of full AM depth); silence where there is no audio.
    pub(crate) fn take(&mut self, field: &AnalogField) -> Result<Vec<f32>, CoreError> {
        let begin = field_start(&self.rf, field.field_index())?;
        let len = (field.samples_per_line() * field.line_count()) as usize;
        if begin > self.start {
            let drop = ((begin - self.start) as usize).min(self.out.len());
            self.out.drain(..drop);
            self.start += drop as u64;
        }
        let mut m = vec![0.0f32; len];
        // Audio that starts after the field begins (or none at all) leaves silence before it.
        let lead = (self.start.saturating_sub(begin) as usize).min(len);
        let have = (len - lead).min(self.out.len());
        for (o, v) in m[lead..lead + have].iter_mut().zip(self.out.drain(..have)) {
            *o = v;
        }
        self.start += have as u64;
        Ok(m)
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
        self.converter = Some(RateConverter::starting_at(
            fa * den,
            num,
            first_input,
            start,
        ));
        self.skip = skip;
        self.start = start;
        Ok(())
    }

    fn convert(&mut self, x: &[f32]) {
        let Some(c) = &mut self.converter else {
            return;
        };
        let mut up = std::mem::take(&mut self.scratch);
        up.clear();
        c.process(x, &mut up);
        self.out.extend(&up);
        self.scratch = up;
    }
}

// --- The receiver's side --------------------------------------------------------------------

/// Filters a complex stream at the field's rate and keeps every `factor`th output (at absolute
/// sample indices that are multiples of `factor`), after mixing it down by an oscillator.
#[derive(Debug, Clone)]
struct Decimator {
    taps: Vec<f32>,
    factor: u64,
    osc: Option<Oscillator>,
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
            hist_i: vec![0.0; h],
            hist_q: vec![0.0; h],
        }
    }

    /// The filter's delay, in samples at the field's rate.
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
                    let turns = osc.turns(a0 + n as u64);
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
/// and the sound carrier on a shelf [`SHELF_DB`] down, all moved by the fine tuning.
fn intercarrier_if(system: RfSystem, f: f64, selectivity_db: f64) -> f64 {
    let x = (f - system.params().sound_hz).abs();
    let shelf = libm::pow(10.0, SHELF_DB / 20.0)
        * cosine_edge((SHELF_HALF_HZ + SHELF_EDGE_HZ / 2.0 - x) / SHELF_EDGE_HZ);
    if_shape_with(system, f, selectivity_db, false).max(shelf)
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

/// The receiver's sound channel, field by field in order (see the module docs).
#[derive(Debug, Clone)]
pub struct SoundReceiver {
    input: AnalogFormat,
    format: AnalogAudioFormat,
    front: Front,
    channel: Decimator,
    /// The decimated rate, and the delay ahead of the converter in its samples.
    fd: f64,
    lead: u64,
    deviation_hz: f64,
    prev: (f32, f32),
    /// Channel samples still to mute while the filters fill (after a start), and how many
    /// that is.
    warm: u64,
    warm_len: u64,
    converter: Option<RateConverter>,
    skip: u64,
    lowpass: FirStream,
    /// The low-pass's outputs still to drop (its delay, at the stream's start).
    drop: u64,
    de: Option<(LinearEmphasis, CascadeState)>,
    /// Finished audio from absolute sample `start`.
    out: Vec<f32>,
    start: u64,
    /// The fields received whose blocks haven't gone out yet.
    pending: VecDeque<u64>,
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
        let clock = AudioClock::new(
            spec.audio_rate,
            ChannelLayout::Mono,
            input.line_standard.field_rate(),
        );
        clock.validate()?;
        let rf = system.params();
        let fs = input.sample_rate.hz().to_f64();
        let spl = u64::from(input.samples_per_line()?);
        let factor = libm::round(fs / SUB_RATE_HZ).max(1.0) as u64;
        let fd = fs / factor as f64;
        let len = kaiser_len(CHANNEL_ATTEN_DB, CHANNEL_STOP_HZ - CHANNEL_PASS_HZ, fs);
        let cutoff = (CHANNEL_PASS_HZ + CHANNEL_STOP_HZ) / 2.0;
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
                            intercarrier_if(system, f - fine_tuning_hz, selectivity_db),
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
        let channel = Decimator::new(
            lowpass_taps(fs, cutoff, len),
            factor,
            Some(Oscillator::new(mix_hz, fs, spl)),
        );
        // The discriminator's half sample (none for AM).
        let discriminator = if am { 0.0 } else { 0.5 / fd };
        let delay_s = (front_delay + channel.delay()) / fs + discriminator;
        let fa = f64::from(spec.audio_rate);
        let lowpass = audio_lowpass(fa);
        let fill = match &front {
            Front::Intercarrier { filter, .. } => filter.len(),
            _ => 0,
        } + channel.taps.len();
        let warm_len = (fill as u64).div_ceil(factor) + 1;
        Ok(SoundReceiver {
            input: *input,
            format: AnalogAudioFormat::new(clock),
            front,
            channel,
            fd,
            lead: libm::round(delay_s * fd) as u64,
            deviation_hz: rf.sound_deviation_hz,
            prev: (0.0, 0.0),
            warm: warm_len,
            warm_len,
            converter: None,
            skip: 0,
            drop: lowpass.delay() as u64,
            lowpass: FirStream::new(&lowpass),
            de: emphasis_s(system).map(|tau| {
                let de = fm_de(fa, tau);
                let state = de.cascade().state();
                (de, state)
            }),
            out: Vec::new(),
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

    /// Takes field `index`'s received envelope (I and Q, volts, after the receiver's noise and
    /// overload). A field that doesn't follow the last starts the chain again.
    pub fn push(&mut self, i: &[f32], q: &[f32], index: u64) -> Result<(), CoreError> {
        if self.last.is_some_and(|l| index != l + 1) {
            let mut fresh = self.restarted();
            fresh.ready = std::mem::take(&mut self.ready);
            *self = fresh;
        }
        if self.converter.is_none() {
            self.start_at(index)?;
        }
        self.last = Some(index);
        self.pending.push_back(index);
        let a0 = field_start(&self.input, index)?;
        self.run(i, q, a0);
        self.emit(false)
    }

    /// The input is over: sends the blocks still held back.
    pub fn finish(&mut self) -> Result<(), CoreError> {
        let Some(last) = self.last else {
            return Ok(());
        };
        // Silence after the end (an unmodulated carrier, not none, whose filters' ringing would
        // click) pushes the last field's sound through.
        for next in (last + 1..).take(4) {
            if self.ready_through(last) {
                break;
            }
            let len = field_start(&self.input, next + 1)? - field_start(&self.input, next)?;
            self.back(&vec![0.0; len.div_ceil(self.channel.factor) as usize]);
        }
        self.emit(true)
    }

    /// The blocks finished so far.
    pub fn take(&mut self) -> Vec<AudioBlock<AnalogAudioFormat>> {
        std::mem::take(&mut self.ready)
    }

    fn restarted(&self) -> SoundReceiver {
        let mut s = self.clone();
        let h = s.channel.taps.len() - 1;
        s.channel.hist_i = vec![0.0; h];
        s.channel.hist_q = vec![0.0; h];
        s.front = match &self.front {
            Front::Intercarrier { filter, .. } => Front::Intercarrier {
                filter: filter.clone(),
                hist_i: vec![0.0; filter.len() - 1],
                hist_q: vec![0.0; filter.len() - 1],
            },
            Front::QuasiSplit { reference } => Front::QuasiSplit {
                reference: Decimator::new(reference.taps.clone(), reference.factor, None),
            },
            Front::Am { alpha, .. } => Front::Am {
                level: None,
                alpha: *alpha,
            },
        };
        s.prev = (0.0, 0.0);
        s.warm = s.warm_len;
        s.converter = None;
        s.skip = 0;
        s.lowpass = FirStream::new(&audio_lowpass(f64::from(self.format.clock.sample_rate)));
        s.drop = audio_lowpass(f64::from(self.format.clock.sample_rate)).delay() as u64;
        if let Some((de, state)) = &mut s.de {
            *state = de.cascade().state();
        }
        s.out.clear();
        s.pending.clear();
        s.last = None;
        s
    }

    fn start_at(&mut self, index: u64) -> Result<(), CoreError> {
        let (num, den) = rate_parts(&self.input);
        let factor = self.channel.factor;
        let clock = self.format.clock;
        // The decimated stream's first sample and the time it stands for: `lead` samples
        // earlier.
        let first = field_start(&self.input, index)?.div_ceil(factor);
        let (first_input, skip) = if first >= self.lead {
            (first - self.lead, 0)
        } else {
            (0, self.lead - first)
        };
        let start = clock.first_sample(index);
        self.converter = Some(RateConverter::starting_at(
            num,
            u64::from(clock.sample_rate) * den * factor,
            first_input,
            start,
        ));
        self.skip = skip;
        self.start = start;
        Ok(())
    }

    /// Runs `len` samples from absolute sample `a0` through the chain.
    fn run(&mut self, i: &[f32], q: &[f32], a0: u64) {
        let mut z = Vec::with_capacity(i.len() / self.channel.factor as usize + 1);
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
            }
            Front::QuasiSplit { reference } => {
                self.channel.process(i, q, a0, &mut z);
                let mut r = Vec::with_capacity(z.len());
                reference.process(i, q, a0, &mut r);
                for ((zi, zq), (ri, rq)) in z.iter_mut().zip(&r) {
                    let m = ri.hypot(*rq);
                    if m > 0.0 {
                        let (ci, cq) = (ri / m, -rq / m);
                        (*zi, *zq) = (*zi * ci - *zq * cq, *zi * cq + *zq * ci);
                    }
                }
            }
            Front::Am { .. } => self.channel.process(i, q, a0, &mut z),
        }
        let mut x = self.detect(&z);
        let warm = (self.warm as usize).min(x.len());
        x[..warm].fill(0.0);
        self.warm -= warm as u64;
        self.back(&x);
    }

    /// The programme at the channel's rate on to the audio: resampled, low-passed and
    /// de-emphasised.
    fn back(&mut self, x: &[f32]) {
        let skip = (self.skip as usize).min(x.len());
        self.skip -= skip as u64;
        let mut resampled = Vec::new();
        if let Some(c) = &mut self.converter {
            c.process(&x[skip..], &mut resampled);
        }
        let mut y = vec![0.0f32; resampled.len()];
        self.lowpass.process(&resampled, &mut y);
        if let Some((de, state)) = &mut self.de {
            let input = y.clone();
            de.process(state, &input, &mut y);
        }
        let drop = (self.drop as usize).min(y.len());
        self.drop -= drop as u64;
        let volts = peak_volts() as f32;
        self.out.extend(y[drop..].iter().map(|v| v * volts));
    }

    /// The channel's samples to the programme, normalised (1 at the permitted maximum).
    fn detect(&mut self, z: &[(f32, f32)]) -> Vec<f32> {
        match &mut self.front {
            Front::Am { level, alpha } => {
                let e: Vec<f64> = z.iter().map(|(x, y)| f64::from(x.hypot(*y))).collect();
                // The carrier level starts from the first field's mean, past the filters'
                // start-up.
                let settled = &e[e.len() / 2..];
                let l =
                    level.get_or_insert(settled.iter().sum::<f64>() / settled.len().max(1) as f64);
                e.iter()
                    .map(|&e| {
                        *l += *alpha * (e - *l);
                        if *l > 0.0 {
                            ((e / *l - 1.0) / AM_DEPTH) as f32
                        } else {
                            0.0
                        }
                    })
                    .collect()
            }
            _ => {
                let k = (self.fd / TAU / self.deviation_hz) as f32;
                z.iter()
                    .map(|&(x, y)| {
                        let (px, py) = self.prev;
                        self.prev = (x, y);
                        // x[n]·x*[n−1]: the limiter's gain doesn't change its angle.
                        let (re, im) = (x * px + y * py, y * px - x * py);
                        if re == 0.0 && im == 0.0 {
                            0.0
                        } else {
                            atan2(im, re) * k
                        }
                    })
                    .collect()
            }
        }
    }

    fn ready_through(&self, index: u64) -> bool {
        let end = self.format.clock.first_sample(index + 1);
        self.start + self.out.len() as u64 >= end
    }

    /// Cuts the finished blocks (all of them, padding with silence, at the end).
    fn emit(&mut self, end: bool) -> Result<(), CoreError> {
        let clock = self.format.clock;
        while let Some(&k) = self.pending.front() {
            if !end && !self.ready_through(k) {
                break;
            }
            self.pending.pop_front();
            let first = clock.first_sample(k);
            if first > self.start {
                let drop = ((first - self.start) as usize).min(self.out.len());
                self.out.drain(..drop);
                self.start += drop as u64;
            }
            let len = clock.block_len(k);
            let mut samples = vec![0.0f32; len];
            let lead = (self.start.saturating_sub(first) as usize).min(len);
            let have = (len - lead).min(self.out.len());
            samples[lead..lead + have].copy_from_slice(&self.out[..have]);
            self.out.drain(..have);
            self.start += have as u64;
            self.ready
                .push(AudioBlock::from_channels(self.format, k, vec![samples])?);
        }
        Ok(())
    }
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
