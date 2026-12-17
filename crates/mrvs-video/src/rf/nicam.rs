//! NICAM 728 digital stereo on its own carrier (#102): the frames, their coding and the DQPSK
//! modem around [`mrvs_dsp::nicam`]'s companding.
//!
//! - Audio at 32 kHz, J.17 pre-emphasised and companded to 10-bit codes in blocks of 32, each
//!   with its 3-bit scale factor: in stereo one block per channel per frame; in dual mono the
//!   frames alternate, the first language's 64 samples (two blocks) in even frames and the
//!   second's in odd ones.
//! - A frame a millisecond: 728 bits. The frame alignment word (`01001110`), five control bits
//!   (C0 the frame flag, 8 frames 1 then 8 frames 0; C1–C3 000 stereo, 010 dual mono; C4 1, the
//!   FM carrier carrying the same programme), 11 additional-data bits, then 64 samples of 11
//!   bits (A and B alternating: left and right, or a language's two blocks): the code, MSB first,
//!   and an even parity bit over its 6 MSBs. The scale factors ride in the parity: each of a
//!   block's three bits inverts the parity of 9 of its samples, and the decoder takes a
//!   majority. The 704 sample bits are interleaved 44 × 16, and everything after the FAW is
//!   scrambled by the x⁹ + x⁴ + 1 sequence, restarted each frame.
//! - DQPSK at 364 kbaud (two bits a symbol as a quarter-turn step, Gray coded), root-raised-
//!   cosine shaped at both ends (100% roll-off on I, 40% on the others), on a carrier 6.552 MHz
//!   above the vision carrier on I and 5.85 MHz on B, G, D/K and L, 20 dB under peak vision.
//!
//! The receiver's matched filter is read at the symbol instants, the transmitter's clock (ideal
//! clock recovery), and its symbols differentially detected, which needs no carrier recovery.
//! A sample whose parity fails is concealed (the mean of its neighbours, or the last), errors
//! in the unprotected LSBs and double errors pass as clicks, and above an error rate the set
//! falls back to the FM (AM on L) carrier's mono, as sets did. The mode is taken once four
//! frames agree on it, and changes only at an even frame, so the languages never slip.

use std::collections::VecDeque;
use std::f64::consts::{PI, SQRT_2};

use mrvs_core::CoreError;
use mrvs_core::signal::{AnalogAudioFormat, AnalogField, AnalogFormat, AudioBlock, AudioClock};
use mrvs_dsp::fir::{Fir, FirStream};
use mrvs_dsp::math::sin_cos_turns;
use mrvs_dsp::nicam::{BLOCK, MAX_SHIFT, Nicam, NicamBlock, NicamState};
use mrvs_dsp::resample::RateConverter;

use super::RfSystem;
use super::sound::{Oscillator, Received, field_start, peak_volts};

/// NICAM's sample rate, in Hz.
pub(crate) const SAMPLE_RATE: u32 = 32_000;
/// The symbol rate (728 kbit/s, two bits a symbol).
const SYMBOL_RATE: u64 = 364_000;
const FRAME_BITS: usize = 728;
const FRAME_SYMBOLS: u64 = 364;
/// The frame alignment word, sent first.
const FAW: [u8; 8] = [0, 1, 0, 0, 1, 1, 1, 0];
/// Where the samples start in a frame: after the FAW, 5 control and 11 data bits.
const HEADER_BITS: usize = 24;
const SAMPLE_BITS: usize = 11;
/// Interleaving: 44 columns of 16.
const COLUMNS: usize = 44;
const ROWS: usize = 16;
/// Samples whose parity carries each scale-factor bit, and how many must fail to read a 1.
const SIGNAL_SAMPLES: usize = 9;
const MAJORITY: usize = 5;
/// The carrier's level against peak vision, in dB.
pub(crate) const LEVEL_DB: f64 = -20.0;
/// How far the pulses reach each side, in symbols.
const SPAN: f64 = 5.0;
/// The pulse table's steps per field sample.
const STEPS: f64 = 16.0;
/// The anti-alias filter before 32 kHz: flat to 15 kHz, down by 16 kHz.
const PASS_HZ: f64 = 15.0e3;
const STOP_HZ: f64 = 16.0e3;
const ATTEN_DB: f64 = 60.0;
/// The error-rate window, in frames, and the parity-error rates (of samples) above which the
/// set falls back to the FM carrier and below which it comes back.
const WINDOW: usize = 32;
const FALLBACK_ABOVE: f64 = 0.01;
const RETURN_BELOW: f64 = 0.002;
/// Missing FAWs in a row that lose the lock, and good ones that regain it.
const FAW_LOSE: u32 = 4;
const FAW_GAIN: u32 = 2;
/// Frames in a row that must agree on a new mode before the decoder takes it.
const MODE_GAIN: u32 = 4;

/// The NICAM carrier above the vision carrier on `system`, if it had NICAM.
pub(crate) fn carrier_hz(system: RfSystem) -> Option<f64> {
    match system {
        RfSystem::I => Some(6.552e6),
        RfSystem::B | RfSystem::G | RfSystem::DK | RfSystem::L => Some(5.85e6),
        RfSystem::M | RfSystem::N => None,
    }
}

/// The spectrum's roll-off: 100% on I, 40% on the others.
fn roll_off(system: RfSystem) -> f64 {
    if system == RfSystem::I { 1.0 } else { 0.4 }
}

/// How far the NICAM spectrum reaches above the vision carrier, in Hz.
pub(crate) fn top_hz(system: RfSystem) -> Option<f64> {
    carrier_hz(system).map(|f| f + (1.0 + roll_off(system)) * SYMBOL_RATE as f64 / 2.0)
}

/// The scrambling sequence for the 720 bits after the FAW: x⁹ + x⁴ + 1 from all ones.
fn prbs() -> Vec<u8> {
    let mut s: u16 = 0x1FF;
    (0..FRAME_BITS - FAW.len())
        .map(|_| {
            let bit = ((s >> 8) ^ (s >> 3)) & 1;
            s = ((s << 1) | bit) & 0x1FF;
            bit as u8
        })
        .collect()
}

/// Where payload bit `i` (of 704) goes in the frame.
fn interleaved(i: usize) -> usize {
    HEADER_BITS + (i % COLUMNS) * ROWS + i / COLUMNS
}

/// The 3-bit scale factor that carries a block's shift.
fn scale_bit(shift: u8, g: usize) -> u8 {
    (shift >> g) & 1
}

/// The even parity of a code's 6 MSBs.
fn parity(code: i16) -> u8 {
    let u = (code as u16) & 0x3FF;
    ((u >> 4).count_ones() & 1) as u8
}

/// The frame `index` carrying the blocks `a` and `b` (left and right, or one language's two
/// blocks in dual mono), scrambled.
fn frame_bits(index: u64, dual: bool, a: &NicamBlock, b: &NicamBlock, prbs: &[u8]) -> Vec<u8> {
    let mut bits = vec![0u8; FRAME_BITS];
    bits[..8].copy_from_slice(&FAW);
    bits[8] = u8::from((index / 8).is_multiple_of(2));
    // C1–C3: 000 stereo, 010 dual mono; C4: the FM carrier has the same programme.
    bits[10] = u8::from(dual);
    bits[12] = 1;
    for k in 0..2 * BLOCK {
        let block = if k % 2 == 0 { a } else { b };
        let s = k / 2;
        let code = block.codes[s];
        let u = (code as u16) & 0x3FF;
        let first = k * SAMPLE_BITS;
        for bit in 0..10 {
            bits[interleaved(first + bit)] = ((u >> (9 - bit)) & 1) as u8;
        }
        let signal = if s < 3 * SIGNAL_SAMPLES {
            scale_bit(block.shift, s / SIGNAL_SAMPLES)
        } else {
            0
        };
        bits[interleaved(first + 10)] = parity(code) ^ signal;
    }
    for (b, p) in bits[FAW.len()..].iter_mut().zip(prbs) {
        *b ^= p;
    }
    bits
}

/// The quarter turns a dibit steps the phase (Gray coded).
fn step(b0: u8, b1: u8) -> u8 {
    match (b0, b1) {
        (0, 0) => 0,
        (0, 1) => 1,
        (1, 1) => 2,
        _ => 3,
    }
}

/// The dibit of a quarter-turn step.
fn dibit(step: u8) -> (u8, u8) {
    [(0, 0), (0, 1), (1, 1), (1, 0)][usize::from(step & 3)]
}

/// The root-raised-cosine pulse at `t` symbols with roll-off `a`, its energy one symbol.
fn rrc(t: f64, a: f64) -> f64 {
    if t.abs() < 1e-9 {
        return 1.0 - a + 4.0 * a / PI;
    }
    let x = 4.0 * a * t;
    if (x.abs() - 1.0).abs() < 1e-9 {
        let w = PI / (4.0 * a);
        return a / SQRT_2 * ((1.0 + 2.0 / PI) * libm::sin(w) + (1.0 - 2.0 / PI) * libm::cos(w));
    }
    (libm::sin(PI * t * (1.0 - a)) + x * libm::cos(PI * t * (1.0 + a))) / (PI * t * (1.0 - x * x))
}

/// The pulse tabulated at the field's rate.
#[derive(Debug, Clone)]
struct Pulse {
    /// How far it reaches each side, in field samples.
    reach: f64,
    table: Vec<f32>,
}

impl Pulse {
    fn new(sps: f64, a: f64) -> Pulse {
        let reach = SPAN * sps;
        let n = libm::ceil(2.0 * reach * STEPS) as usize + 2;
        let table = (0..n)
            .map(|k| rrc((k as f64 / STEPS - reach) / sps, a) as f32)
            .collect();
        Pulse { reach, table }
    }

    /// The pulse `x` field samples from its centre.
    fn at(&self, x: f64) -> f32 {
        let u = (x + self.reach) * STEPS;
        if u < 0.0 {
            return 0.0;
        }
        let k = u as usize;
        if k + 1 >= self.table.len() {
            return 0.0;
        }
        let f = (u - k as f64) as f32;
        self.table[k] + f * (self.table[k + 1] - self.table[k])
    }
}

/// The symbol clock against the field's samples, in exact integers.
#[derive(Debug, Clone, Copy)]
struct SymbolClock {
    num: u128,
    den: u128,
}

impl SymbolClock {
    fn new(format: &AnalogFormat) -> SymbolClock {
        let hz = format.sample_rate.hz();
        SymbolClock {
            num: hz.num() as u128,
            den: hz.den() as u128 * u128::from(SYMBOL_RATE),
        }
    }

    fn sps(&self) -> f64 {
        self.num as f64 / self.den as f64
    }

    /// Symbol `n`'s centre: the field sample and the fraction past it.
    fn centre(&self, n: u64) -> (u64, f64) {
        let p = u128::from(n) * self.num;
        (
            (p / self.den) as u64,
            (p % self.den) as f64 / self.den as f64,
        )
    }

    /// The first symbol centred at or after field sample position `x`.
    fn first_at(&self, x: f64) -> u64 {
        let n = libm::ceil(x.max(0.0) / self.sps()).max(0.0) as u64;
        let mut n = n.saturating_sub(1);
        while self.position(n) < x {
            n += 1;
        }
        n
    }

    fn position(&self, n: u64) -> f64 {
        let (w, f) = self.centre(n);
        w as f64 + f
    }
}

fn check_rate(rf: &AnalogFormat, system: RfSystem) -> Result<f64, CoreError> {
    let top = top_hz(system).ok_or_else(|| {
        CoreError::Incompatible(format!(
            "NICAM isn't carried on system {} (it is for B, G, I, D/K and L)",
            system.id().to_uppercase()
        ))
    })?;
    let fs = rf.sample_rate.hz().to_f64();
    if top >= fs / 2.0 {
        return Err(CoreError::Incompatible(format!(
            "NICAM on system {} reaches {:.2} MHz and needs a sample rate above {:.2} MHz",
            system.id().to_uppercase(),
            top / 1.0e6,
            2.0 * top / 1.0e6
        )));
    }
    Ok(fs)
}

// --- The transmitter ------------------------------------------------------------------------

/// Stereo or two languages to the NICAM carrier, block by block in order: each field's I and Q
/// at unit power, on the carrier.
#[derive(Debug, Clone)]
pub(crate) struct NicamTx {
    rf: AnalogFormat,
    clock: AudioClock,
    dual: bool,
    lowpass: [FirStream; 2],
    delay: u64,
    skip: u64,
    converters: Option<[RateConverter; 2]>,
    codec: Nicam,
    states: [NicamState; 2],
    /// 32 kHz samples from `pcm_start`.
    pcm: [VecDeque<f32>; 2],
    pcm_start: u64,
    finished: bool,
    /// Symbols from `sym_start`, and the next frame to build.
    symbols: VecDeque<(f32, f32)>,
    sym_start: u64,
    next_frame: Option<u64>,
    quadrant: u8,
    prbs: Vec<u8>,
    symbol_clock: SymbolClock,
    pulse: Pulse,
    carrier: Oscillator,
}

impl NicamTx {
    pub(crate) fn new(
        rf: &AnalogFormat,
        system: RfSystem,
        audio: &AnalogAudioFormat,
        dual: bool,
    ) -> Result<NicamTx, CoreError> {
        let fs = check_rate(rf, system)?;
        let fa = f64::from(audio.clock.sample_rate);
        let pass = PASS_HZ.min(0.45 * fa);
        let stop = STOP_HZ.min(0.5 * fa);
        let lowpass = Fir::lowpass(fa, (pass + stop) / 2.0, (stop - pass).max(500.0), ATTEN_DB);
        let codec = Nicam::new(f64::from(SAMPLE_RATE));
        let symbol_clock = SymbolClock::new(rf);
        let spl = u64::from(rf.samples_per_line()?);
        Ok(NicamTx {
            rf: *rf,
            clock: audio.clock,
            dual,
            delay: lowpass.delay() as u64,
            lowpass: [FirStream::new(&lowpass), FirStream::new(&lowpass)],
            skip: 0,
            converters: None,
            states: [codec.state(), codec.state()],
            codec,
            pcm: [VecDeque::new(), VecDeque::new()],
            pcm_start: 0,
            finished: false,
            symbols: VecDeque::new(),
            sym_start: 0,
            next_frame: None,
            quadrant: 0,
            prbs: prbs(),
            pulse: Pulse::new(symbol_clock.sps(), roll_off(system)),
            symbol_clock,
            carrier: Oscillator::new(carrier_hz(system).unwrap_or(0.0), fs, spl),
        })
    }

    /// Takes the next audio block (its left and right, or a mono block's channel twice).
    pub(crate) fn push(&mut self, block: &AudioBlock<AnalogAudioFormat>) {
        let fa = u64::from(self.clock.sample_rate);
        if self.converters.is_none() {
            let first = block.first_sample();
            let (first_input, skip) = if first >= self.delay {
                (first - self.delay, 0)
            } else {
                (0, self.delay - first)
            };
            let first_output = (first * u64::from(SAMPLE_RATE)).div_ceil(fa);
            let c =
                RateConverter::starting_at(fa, u64::from(SAMPLE_RATE), first_input, first_output);
            self.converters = Some([c.clone(), c]);
            self.skip = skip;
            self.pcm_start = first_output;
        }
        let n = block.len();
        let skip = (self.skip as usize).min(n);
        self.skip -= skip as u64;
        let scale = (1.0 / peak_volts()) as f32;
        let last = block.channel_count().min(2) - 1;
        let Some(converters) = &mut self.converters else {
            return;
        };
        for (c, ((lowpass, conv), pcm)) in self
            .lowpass
            .iter_mut()
            .zip(converters.iter_mut())
            .zip(&mut self.pcm)
            .enumerate()
        {
            let input: Vec<f32> = block
                .channel(c.min(last))
                .iter()
                .map(|v| v * scale)
                .collect();
            let mut x = vec![0.0f32; n];
            lowpass.process(&input, &mut x);
            let mut out = Vec::new();
            conv.process(&x[skip..], &mut out);
            pcm.extend(out);
        }
    }

    /// The audio is over: the anti-alias filter's tail, then silence.
    pub(crate) fn finish(&mut self) {
        if !self.finished
            && let Some(converters) = &mut self.converters
        {
            let zeros = vec![0.0f32; self.delay as usize];
            let skip = (self.skip as usize).min(zeros.len());
            for ((lowpass, conv), pcm) in self
                .lowpass
                .iter_mut()
                .zip(converters.iter_mut())
                .zip(&mut self.pcm)
            {
                let mut x = vec![0.0f32; zeros.len()];
                lowpass.process(&zeros, &mut x);
                let mut tail = Vec::new();
                conv.process(&x[skip..], &mut tail);
                conv.finish(&mut tail);
                pcm.extend(tail);
            }
        }
        self.finished = true;
    }

    /// The symbols field `field` needs: the first and the last.
    fn span(&self, field: &AnalogField) -> Result<(u64, u64), CoreError> {
        let begin = field_start(&self.rf, field.field_index())? as f64;
        let len = (field.samples_per_line() * field.line_count()) as f64;
        let first = self.symbol_clock.first_at(begin - self.pulse.reach);
        let last = self.symbol_clock.first_at(begin + len + self.pulse.reach);
        Ok((first, last))
    }

    /// Whether the audio field `field` needs has come.
    pub(crate) fn covers(&self, field: &AnalogField) -> Result<bool, CoreError> {
        if self.finished {
            return Ok(true);
        }
        let (_, last) = self.span(field)?;
        let frame = last / FRAME_SYMBOLS;
        // In dual mono an even frame carries its language a frame ahead.
        let ahead = u64::from(self.dual && frame.is_multiple_of(2));
        let need = (frame + 1 + ahead) * BLOCK as u64;
        Ok(self.converters.is_some() && self.pcm_start + self.pcm[0].len() as u64 >= need)
    }

    /// Field `field`'s I and Q on the carrier, unit power.
    pub(crate) fn take(&mut self, field: &AnalogField) -> Result<(Vec<f32>, Vec<f32>), CoreError> {
        let begin = field_start(&self.rf, field.field_index())?;
        let len = (field.samples_per_line() * field.line_count()) as usize;
        let (first, last) = self.span(field)?;
        if self.next_frame.is_none() || first < self.sym_start {
            // A fresh start: begin at the frame holding the first symbol.
            self.symbols.clear();
            self.next_frame = Some(first / FRAME_SYMBOLS);
            self.sym_start = first / FRAME_SYMBOLS * FRAME_SYMBOLS;
        }
        while let Some(f) = self.next_frame
            && f * FRAME_SYMBOLS <= last
        {
            self.build_frame(f);
            self.next_frame = Some(f + 1);
        }
        // Drop what no later field needs.
        if first > self.sym_start {
            let drop = ((first - self.sym_start) as usize).min(self.symbols.len());
            self.symbols.drain(..drop);
            self.sym_start += drop as u64;
        }
        let (mut bi, mut bq) = (vec![0.0f32; len], vec![0.0f32; len]);
        for (k, &(si, sq)) in self.symbols.iter().enumerate() {
            let n = self.sym_start + k as u64;
            if n > last {
                break;
            }
            let (w, f) = self.symbol_clock.centre(n);
            let c = w as f64 - begin as f64 + f;
            let lo = libm::ceil(c - self.pulse.reach).max(0.0) as usize;
            let hi = (libm::floor(c + self.pulse.reach) as i64).min(len as i64 - 1);
            if hi < lo as i64 {
                continue;
            }
            for j in lo..=hi as usize {
                let p = self.pulse.at(j as f64 - c);
                bi[j] += p * si;
                bq[j] += p * sq;
            }
        }
        for (j, (x, y)) in bi.iter_mut().zip(&mut bq).enumerate() {
            let turns = self.carrier.turns(begin + j as u64);
            let (s, c) = sin_cos_turns(turns.fract() as f32);
            (*x, *y) = (*x * c - *y * s, *x * s + *y * c);
        }
        Ok((bi, bq))
    }

    /// Frame `f`'s symbols onto the queue.
    fn build_frame(&mut self, f: u64) {
        let pcm_start = self.pcm_start;
        let samples = |pcm: &VecDeque<f32>, first: u64, len: usize| -> Vec<f32> {
            (first..first + len as u64)
                .map(|j| {
                    j.checked_sub(pcm_start)
                        .and_then(|k| pcm.get(k as usize).copied())
                        .unwrap_or(0.0)
                })
                .collect()
        };
        let mut blocks = Vec::with_capacity(2);
        if self.dual {
            // Frames 2m and 2m + 1 carry samples 64m to 64m + 64 of A, then of B.
            let ch = (f % 2) as usize;
            let first = (f - f % 2) * BLOCK as u64;
            let x = samples(&self.pcm[ch], first, 2 * BLOCK);
            self.codec.encode(&mut self.states[ch], &x, &mut blocks);
        } else {
            let first = f * BLOCK as u64;
            for (pcm, state) in self.pcm.iter().zip(&mut self.states) {
                let x = samples(pcm, first, BLOCK);
                self.codec.encode(state, &x, &mut blocks);
            }
        }
        // Keep nothing this frame used (an even dual frame leaves B for the next).
        let end = (f + 1) * BLOCK as u64;
        if !(self.dual && f.is_multiple_of(2)) && end > self.pcm_start {
            let drop = ((end - self.pcm_start) as usize).min(self.pcm[0].len());
            for pcm in &mut self.pcm {
                pcm.drain(..drop);
            }
            self.pcm_start = end;
        }
        let bits = frame_bits(f, self.dual, &blocks[0], &blocks[1], &self.prbs);
        for pair in bits.as_chunks::<2>().0 {
            self.quadrant = (self.quadrant + step(pair[0], pair[1])) & 3;
            let (s, c) = sin_cos_turns(0.125 + 0.25 * f32::from(self.quadrant));
            self.symbols.push_back((c, s));
        }
    }
}

// --- The receiver ---------------------------------------------------------------------------

/// What the NICAM decoder has seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NicamStatus {
    /// Frames decoded.
    pub frames: u64,
    /// Frames whose alignment word was wrong.
    pub faw_errors: u64,
    /// Samples whose parity failed (concealed).
    pub parity_errors: u64,
    /// Whether the set is playing NICAM (not fallen back to the FM carrier).
    pub playing: bool,
}

/// The NICAM carrier to 32 kHz audio, field by field in order.
#[derive(Debug, Clone)]
pub(crate) struct NicamRx {
    symbol_clock: SymbolClock,
    pulse: Pulse,
    carrier: Oscillator,
    sps: f32,
    /// How late the input comes, in field samples (the intercarrier's IF filter).
    lag: f64,
    /// The mixed-down carrier from field sample `buf_start`.
    buf_i: Vec<f32>,
    buf_q: Vec<f32>,
    buf_start: u64,
    next_sym: u64,
    prev: Option<(f32, f32)>,
    bits: Vec<u8>,
    collecting: bool,
    prbs: Vec<u8>,
    codec: Nicam,
    states: [NicamState; 2],
    last: [i16; 2],
    window: VecDeque<u32>,
    faw_bad: u32,
    faw_good: u32,
    locked: bool,
    playing: bool,
    /// The first frame decoded (even, so dual mono starts with a pair).
    first_frame: u64,
    /// The mode the frames carry, and how many in a row have read so.
    seen: (Received, u32),
    /// The mode decoded by: taken from `seen`, at even frames.
    mode: Received,
    status: NicamStatus,
}

impl NicamRx {
    /// For RF `input` of `system`, its samples `lag` late.
    pub(crate) fn new(
        input: &AnalogFormat,
        system: RfSystem,
        lag: f64,
    ) -> Result<NicamRx, CoreError> {
        let fs = check_rate(input, system)?;
        let symbol_clock = SymbolClock::new(input);
        let codec = Nicam::new(f64::from(SAMPLE_RATE));
        Ok(NicamRx {
            sps: symbol_clock.sps() as f32,
            lag,
            pulse: Pulse::new(symbol_clock.sps(), roll_off(system)),
            carrier: Oscillator::new(
                carrier_hz(system).unwrap_or(0.0),
                fs,
                u64::from(input.samples_per_line()?),
            ),
            symbol_clock,
            buf_i: Vec::new(),
            buf_q: Vec::new(),
            buf_start: 0,
            next_sym: 0,
            prev: None,
            bits: Vec::with_capacity(FRAME_BITS),
            collecting: false,
            prbs: prbs(),
            states: [codec.state(), codec.state()],
            codec,
            last: [0; 2],
            window: VecDeque::with_capacity(WINDOW + 1),
            faw_bad: 0,
            faw_good: 0,
            locked: false,
            playing: false,
            first_frame: 0,
            seen: (Received::Mono, 0),
            mode: Received::Mono,
            status: NicamStatus::default(),
        })
    }

    /// Starts at field sample `a0`: the first 32 kHz sample it will decode.
    pub(crate) fn start(&mut self, a0: u64) -> u64 {
        self.buf_start = a0;
        self.next_sym = self
            .symbol_clock
            .first_at(a0 as f64 + self.pulse.reach - self.lag);
        // The first whole frame after the first symbol (which has no symbol before it), made
        // even.
        let f = (self.next_sym + 1).div_ceil(FRAME_SYMBOLS);
        self.first_frame = f + f % 2;
        self.first_frame * BLOCK as u64
    }

    /// What the decoder is playing: the broadcast's mode, or mono (the FM carrier).
    pub(crate) fn received(&self) -> Received {
        if self.playing {
            self.mode
        } else {
            Received::Mono
        }
    }

    pub(crate) fn status(&self) -> NicamStatus {
        NicamStatus {
            playing: self.playing,
            ..self.status
        }
    }

    /// Takes `len` samples from `a0` (`q` empty for the intercarrier's envelope); returns the
    /// decoded A and B at 32 kHz.
    pub(crate) fn push(&mut self, i: &[f32], q: &[f32], a0: u64) -> [Vec<f32>; 2] {
        debug_assert_eq!(a0, self.buf_start + self.buf_i.len() as u64);
        self.buf_i.reserve(i.len());
        self.buf_q.reserve(i.len());
        for (n, x) in i.iter().enumerate() {
            let y = q.get(n).copied().unwrap_or(0.0);
            let turns = self.carrier.turns(a0 + n as u64);
            let (s, c) = sin_cos_turns(-(turns.fract() as f32));
            self.buf_i.push(x * c - y * s);
            self.buf_q.push(x * s + y * c);
        }
        self.demodulate()
    }

    /// The input is over: the symbols still waiting for samples past the end (silence).
    pub(crate) fn finish(&mut self) -> [Vec<f32>; 2] {
        let pad = libm::ceil(2.0 * self.pulse.reach) as usize + 2;
        self.buf_i.extend(std::iter::repeat_n(0.0, pad));
        self.buf_q.extend(std::iter::repeat_n(0.0, pad));
        self.demodulate()
    }

    fn demodulate(&mut self) -> [Vec<f32>; 2] {
        let mut out = [Vec::new(), Vec::new()];
        let len = self.buf_i.len() as f64;
        loop {
            let (w, f) = self.symbol_clock.centre(self.next_sym);
            let c = w as f64 - self.buf_start as f64 + f + self.lag;
            if c + self.pulse.reach >= len {
                break;
            }
            let lo = libm::ceil(c - self.pulse.reach).max(0.0) as usize;
            let hi = libm::floor(c + self.pulse.reach) as usize;
            let (mut yi, mut yq) = (0.0f32, 0.0f32);
            for j in lo..=hi {
                let p = self.pulse.at(j as f64 - c);
                yi += p * self.buf_i[j];
                yq += p * self.buf_q[j];
            }
            self.symbol((yi / self.sps, yq / self.sps), &mut out);
            self.next_sym += 1;
        }
        let (w, _) = self.symbol_clock.centre(self.next_sym);
        let keep = (w as f64 + self.lag - self.pulse.reach - 1.0 - self.buf_start as f64).max(0.0)
            as usize;
        let keep = keep.min(self.buf_i.len());
        self.buf_i.drain(..keep);
        self.buf_q.drain(..keep);
        self.buf_start += keep as u64;
        out
    }

    fn symbol(&mut self, y: (f32, f32), out: &mut [Vec<f32>; 2]) {
        let n = self.next_sym;
        let pos = n % FRAME_SYMBOLS;
        if pos == 0 {
            self.bits.clear();
            self.collecting = self.prev.is_some() && n / FRAME_SYMBOLS >= self.first_frame;
        }
        if let Some((pi, pq)) = self.prev
            && self.collecting
        {
            let (re, im) = (y.0 * pi + y.1 * pq, y.1 * pi - y.0 * pq);
            let q = if re.abs() >= im.abs() {
                if re >= 0.0 { 0 } else { 2 }
            } else if im >= 0.0 {
                1
            } else {
                3
            };
            let (b0, b1) = dibit(q);
            self.bits.push(b0);
            self.bits.push(b1);
        }
        self.prev = Some(y);
        if pos == FRAME_SYMBOLS - 1 && self.collecting && self.bits.len() == FRAME_BITS {
            let bits = std::mem::take(&mut self.bits);
            self.decode(n / FRAME_SYMBOLS, &bits, out);
            self.bits = bits;
        }
    }

    fn decode(&mut self, frame: u64, bits: &[u8], out: &mut [Vec<f32>; 2]) {
        let mut bits = bits.to_vec();
        let faw = bits[..8] == FAW;
        for (b, p) in bits[FAW.len()..].iter_mut().zip(&self.prbs) {
            *b ^= p;
        }
        let read = match (bits[9], bits[10], bits[11]) {
            (0, 0, 0) => Received::Stereo,
            (0, 1, 0) => Received::Dual,
            _ => Received::Mono,
        };
        if read == self.seen.0 {
            self.seen.1 += 1;
        } else {
            self.seen = (read, 1);
        }
        // A new mode starts with a pair, so the two languages stay level.
        if frame.is_multiple_of(2) && self.seen.1 >= MODE_GAIN {
            self.mode = self.seen.0;
        }
        let dual = self.mode == Received::Dual;
        let mut errors = 0u32;
        for slot in 0..2 {
            // Stereo: A left, B right. Dual mono: both blocks are the frame's language.
            let ch = if dual { (frame % 2) as usize } else { slot };
            let mut codes = [0i16; BLOCK];
            let mut checks = [0u8; BLOCK];
            for (s, (code, check)) in codes.iter_mut().zip(&mut checks).enumerate() {
                let first = (2 * s + slot) * SAMPLE_BITS;
                let mut u = 0u16;
                for bit in 0..10 {
                    u = (u << 1) | u16::from(bits[interleaved(first + bit)]);
                }
                // Sign-extend the 10 bits.
                *code = ((u << 6) as i16) >> 6;
                *check = parity(*code) ^ bits[interleaved(first + 10)];
            }
            let mut shift = 0u8;
            for g in 0..3 {
                let fails = checks[g * SIGNAL_SAMPLES..(g + 1) * SIGNAL_SAMPLES]
                    .iter()
                    .filter(|&&c| c == 1)
                    .count();
                if fails >= MAJORITY {
                    shift |= 1 << g;
                }
            }
            let shift = shift.min(MAX_SHIFT);
            let bad: Vec<bool> = (0..BLOCK)
                .map(|s| {
                    let signal = if s < 3 * SIGNAL_SAMPLES {
                        scale_bit(shift, s / SIGNAL_SAMPLES)
                    } else {
                        0
                    };
                    checks[s] ^ signal == 1
                })
                .collect();
            // Concealment: the mean of the neighbours, or the last good sample.
            for s in 0..BLOCK {
                if !bad[s] {
                    continue;
                }
                errors += 1;
                let before = if s > 0 {
                    codes[s - 1]
                } else {
                    self.last[ch] >> shift
                };
                codes[s] = match codes.get(s + 1) {
                    Some(&after) if !bad[s + 1] => {
                        ((i32::from(before) + i32::from(after)) / 2) as i16
                    }
                    _ => before,
                };
            }
            self.last[ch] = codes[BLOCK - 1] << shift;
            let mut pcm = vec![0.0f32; BLOCK];
            self.codec.decode(
                &mut self.states[ch],
                &[NicamBlock { shift, codes }],
                &mut pcm,
            );
            out[ch].extend(pcm);
        }
        self.judge(faw, errors);
    }

    /// Updates the lock, the error rate and whether to play NICAM.
    fn judge(&mut self, faw: bool, errors: u32) {
        self.status.frames += 1;
        self.status.parity_errors += u64::from(errors);
        if faw {
            self.faw_good += 1;
            self.faw_bad = 0;
            if self.faw_good >= FAW_GAIN {
                self.locked = true;
            }
        } else {
            self.status.faw_errors += 1;
            self.faw_bad += 1;
            self.faw_good = 0;
            if self.faw_bad >= FAW_LOSE {
                self.locked = false;
            }
        }
        self.window.push_back(errors);
        if self.window.len() > WINDOW {
            self.window.pop_front();
        }
        let rate = f64::from(self.window.iter().sum::<u32>()) / (WINDOW * 2 * BLOCK) as f64;
        let good = if self.playing {
            rate <= FALLBACK_ABOVE
        } else {
            rate < RETURN_BELOW
        };
        self.playing =
            self.locked && self.window.len() == WINDOW && good && self.mode != Received::Mono;
    }
}

/// The pulse's energy normalisation, for tests: √(Σp²/sps) is 1.
#[cfg(test)]
fn energy(sps: f64, a: f64) -> f64 {
    let p = Pulse::new(sps, a);
    let n = libm::floor(p.reach) as i64;
    (-n..=n)
        .map(|k| f64::from(p.at(k as f64)).powi(2))
        .sum::<f64>()
        / sps
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_dsp::nicam::compress;

    /// A 625-line RF format at 27 MHz.
    fn rf() -> AnalogFormat {
        use mrvs_core::signal::{SignalForm, SyncType};
        AnalogFormat {
            form: SignalForm::Rf,
            sync: SyncType::Embedded,
            color_system: Some(mrvs_core::standards::ColorSystem::Pal),
            ..AnalogFormat::component(
                mrvs_core::standards::LineStandard::Sd625,
                SignalForm::YPbPr,
                2,
            )
        }
    }

    /// The modem alone, transmitter straight into receiver: no errors, the frames line up and a
    /// tone comes back on its side (or language) at its level.
    #[test]
    fn modem_round_trip() {
        use mrvs_core::signal::{AudioClock, ChannelLayout};
        for (system, dual) in [
            (RfSystem::I, false),
            (RfSystem::G, false),
            (RfSystem::I, true),
        ] {
            let rf = rf();
            let clock =
                AudioClock::new(48_000, ChannelLayout::Stereo, rf.line_standard.field_rate());
            let format = AnalogAudioFormat::new(clock);
            let mut tx = NicamTx::new(&rf, system, &format, dual).unwrap();
            let mut rx = NicamRx::new(&rf, system, 0.0).unwrap();
            let fields = 6u64;
            for k in 0..fields {
                let s0 = clock.first_sample(k);
                let left = (0..clock.block_len(k))
                    .map(|n| {
                        let t = (s0 + n as u64) as f64 / 48_000.0;
                        (0.5 * peak_volts() * libm::sin(std::f64::consts::TAU * 1000.0 * t)) as f32
                    })
                    .collect();
                let right = vec![0.0; clock.block_len(k)];
                tx.push(&AudioBlock::from_channels(format, k, vec![left, right]).unwrap());
            }
            tx.finish();
            let first = rx.start(0);
            assert_eq!(first, 64);
            let mut out = [Vec::new(), Vec::new()];
            for k in 0..fields {
                let field = AnalogField::new(rf, k).unwrap();
                assert!(tx.covers(&field).unwrap());
                let (i, q) = tx.take(&field).unwrap();
                let a0 = field_start(&rf, k).unwrap();
                let [a, b] = rx.push(&i, &q, a0);
                out[0].extend(a);
                out[1].extend(b);
            }
            let status = rx.status();
            assert_eq!(
                (status.faw_errors, status.parity_errors),
                (0, 0),
                "{system:?}"
            );
            assert_eq!(
                rx.mode,
                if dual {
                    Received::Dual
                } else {
                    Received::Stereo
                }
            );
            // Sample j of the output is 32 kHz sample 64 + j.
            let peak = |x: &[f32]| x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            let tail = &out[0][out[0].len() / 2..];
            assert!(
                (peak(tail) - 0.5).abs() < 0.01,
                "{system:?}: {}",
                peak(tail)
            );
            assert!(peak(&out[1][out[1].len() / 2..]) < 1e-3, "{system:?}");
            let j = 3200usize;
            let want = 0.5 * libm::sin(std::f64::consts::TAU * 1000.0 * (j + 64) as f64 / 32_000.0);
            assert!((f64::from(out[0][j]) - want).abs() < 0.01, "{system:?}");
        }
    }

    #[test]
    fn pulses_have_unit_energy_and_no_isi() {
        for a in [0.4, 1.0] {
            let sps = 74.18;
            assert!((energy(sps, a) - 1.0).abs() < 0.01, "{a}");
            // Through the matched filter: one at the centre, nothing a symbol away.
            let p = Pulse::new(sps, a);
            let n = libm::floor(2.0 * p.reach) as i64;
            let rc = |shift: f64| -> f64 {
                (-n..=n)
                    .map(|k| {
                        let t = k as f64 / 2.0;
                        f64::from(p.at(t)) * f64::from(p.at(t - shift))
                    })
                    .sum::<f64>()
                    / (2.0 * sps)
            };
            assert!((rc(0.0) - 1.0).abs() < 0.01, "{a}");
            assert!(rc(sps).abs() < 0.01, "{a}: {}", rc(sps));
        }
    }

    #[test]
    fn prbs_runs_511() {
        assert_eq!(prbs().len(), FRAME_BITS - FAW.len());
        let mut s: u16 = 0x1FF;
        let mut period = 0;
        loop {
            let bit = ((s >> 8) ^ (s >> 3)) & 1;
            s = ((s << 1) | bit) & 0x1FF;
            period += 1;
            if s == 0x1FF {
                break;
            }
        }
        assert_eq!(period, 511);
    }

    #[test]
    fn interleaving_is_a_permutation() {
        let mut seen = vec![false; FRAME_BITS];
        for i in 0..2 * BLOCK * SAMPLE_BITS {
            let k = interleaved(i);
            assert!(!seen[k]);
            seen[k] = true;
        }
        assert!(seen[..HEADER_BITS].iter().all(|s| !s));
        assert!(seen[HEADER_BITS..].iter().all(|s| *s));
        // Neighbouring bits go 16 apart.
        assert_eq!(interleaved(1) - interleaved(0), ROWS);
    }

    /// Frames coded and decoded back with no channel: every sample, scale factor and the mode.
    #[test]
    fn frames_round_trip() {
        let mut rx = NicamRx::new(&rf(), RfSystem::I, 0.0).unwrap();
        let prbs = prbs();
        for (k, dual) in [(0u64, false), (9, true)] {
            rx.mode = if dual {
                Received::Dual
            } else {
                Received::Stereo
            };
            let a: [i16; BLOCK] = std::array::from_fn(|i| (i as i16 - 16) * 250);
            let b: [i16; BLOCK] = std::array::from_fn(|i| (i as i16 * 7) % 300 - 150);
            let (a, b) = (compress(&a), compress(&b));
            assert_eq!((a.shift, b.shift), (3, 0));
            let bits = frame_bits(k, dual, &a, &b, &prbs);
            assert_eq!(bits[..8], FAW);
            let mut out = [Vec::new(), Vec::new()];
            rx.decode(k, &bits, &mut out);
            assert_eq!(rx.status.parity_errors, 0);
            assert_eq!(rx.seen.0, rx.mode);
            if dual {
                // Odd frame: both blocks are the second language's.
                assert_eq!(rx.last[1], b.codes[31]);
                assert_eq!((out[0].len(), out[1].len()), (0, 2 * BLOCK));
            } else {
                assert_eq!(rx.last, [a.codes[31] << 3, b.codes[31]]);
            }
        }
        // A flipped MSB is caught by its parity and concealed.
        let a = compress(&[100; BLOCK]);
        let mut bits = frame_bits(0, false, &a, &a, &prbs);
        bits[interleaved(30 * 2 * SAMPLE_BITS)] ^= 1;
        let mut out = [Vec::new(), Vec::new()];
        let before = rx.status.parity_errors;
        rx.mode = Received::Stereo;
        rx.decode(0, &bits, &mut out);
        assert_eq!(rx.status.parity_errors - before, 1);
        assert_eq!(rx.last[0], 100);
    }
}
