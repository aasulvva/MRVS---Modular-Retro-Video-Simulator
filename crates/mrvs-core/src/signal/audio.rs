//! The audio signals: `[ANALOG-AUDIO]` (a waveform in volts) and `[DIGITAL-AUDIO]` (PCM), in
//! blocks aligned to the video units they go with (#94).
//!
//! **Blocks.** An audio stream is cut into one block per field (or progressive frame) of the
//! video it goes with: its [`AudioClock::block_rate`] is that stream's unit rate. Block `k` starts
//! at sample `round(k · sample_rate / block_rate)`, worked out exactly in integers, so the cadence
//! never drifts: 48 kHz against 29.97 frames is 1602, 1601, 1602, 1601, 1602 (8008 every five
//! frames, as SMPTE 272M has it), 44.1 kHz against 29.97 frames is 147147 every hundred. Each
//! block carries its index and its first sample's index from the start of the stream, as an
//! [`AnalogField`](super::AnalogField) carries its field index, so a ranged run numbers its
//! blocks as the whole run does.
//!
//! **Levels.** `[DIGITAL-AUDIO]` samples are `f32` with ±1.0 at full scale (0 dBFS, a sine whose
//! peaks touch it, as AES17 has it), quantised to the format's bits and never beyond full scale.
//! `[ANALOG-AUDIO]` samples are volts; above the line-up level is headroom for an analog stage to
//! saturate into. A converter maps one to the other at an [`Alignment`]: EBU R68 (line-up, 0 dBu
//! or 0.775 V r.m.s., is −18 dBFS, so full scale is +18 dBu), SMPTE RP155 (+4 dBu is −20 dBFS,
//! full scale +24 dBu) or a consumer player's (full scale 2 V r.m.s., about +8.2 dBu). An
//! `[ANALOG-AUDIO]` stream a DAC made carries its alignment in its format, so a deck downstream
//! can tell what level full scale arrives at.

use std::fmt;

use crate::Rational;
use crate::error::{CoreError, incompatible, invalid};

/// Full scale, in dBFS.
pub const FULL_SCALE_DBFS: f64 = 0.0;
/// The line-up level in a digital channel, in dBFS (EBU R68).
pub const LINE_UP_DBFS: f64 = -18.0;
/// The line-up level in an analog channel, in dBu (EBU R68).
pub const LINE_UP_DBU: f64 = 0.0;
/// 0 dBu: 1 mW into 600 Ω, in volts r.m.s. (√0.6).
pub const DBU_VOLTS: f64 = 0.774_596_669_241_483_4;

/// The r.m.s. volts of a level in dBu.
pub fn dbu_to_volts(dbu: f64) -> f64 {
    DBU_VOLTS * libm::pow(10.0, dbu / 20.0)
}

/// The peak amplitude (full scale 1.0) of a sine at a level in dBFS.
pub fn dbfs_to_scale(dbfs: f64) -> f64 {
    libm::pow(10.0, dbfs / 20.0)
}

/// The level standard a converter between `[ANALOG-AUDIO]` and `[DIGITAL-AUDIO]` works to: which
/// analog level digital full scale is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Alignment {
    /// EBU R68: 0 dBu is −18 dBFS, so full scale is +18 dBu (European broadcast).
    #[default]
    EbuR68,
    /// SMPTE RP155: +4 dBu is −20 dBFS, so full scale is +24 dBu (North American broadcast).
    SmpteRp155,
    /// A consumer player's line output (CD, DVD): full scale is 2 V r.m.s., about +8.2 dBu.
    Consumer,
}

impl Alignment {
    pub const ALL: [Alignment; 3] = [
        Alignment::EbuR68,
        Alignment::SmpteRp155,
        Alignment::Consumer,
    ];

    /// The parameter value: `ebu_r68`, `smpte_rp155`, `consumer`.
    pub fn id(self) -> &'static str {
        match self {
            Alignment::EbuR68 => "ebu_r68",
            Alignment::SmpteRp155 => "smpte_rp155",
            Alignment::Consumer => "consumer",
        }
    }

    /// The alignment with parameter value `id`, if there is one.
    pub fn from_id(id: &str) -> Option<Alignment> {
        Alignment::ALL.into_iter().find(|a| a.id() == id)
    }

    /// `EBU R68`, `SMPTE RP155`, `consumer`.
    pub fn name(self) -> &'static str {
        match self {
            Alignment::EbuR68 => "EBU R68",
            Alignment::SmpteRp155 => "SMPTE RP155",
            Alignment::Consumer => "consumer",
        }
    }

    /// Whether this is a broadcast studio's alignment (EBU R68 or SMPTE RP155), with full scale
    /// far above a consumer machine's line level.
    pub fn is_broadcast(self) -> bool {
        self != Alignment::Consumer
    }

    /// Full scale, as the r.m.s. level of a sine whose peaks touch it, in dBu.
    pub fn full_scale_dbu(self) -> f64 {
        match self {
            Alignment::EbuR68 => LINE_UP_DBU + FULL_SCALE_DBFS - LINE_UP_DBFS,
            Alignment::SmpteRp155 => 4.0 + FULL_SCALE_DBFS + 20.0,
            Alignment::Consumer => 20.0 * libm::log10(CONSUMER_FULL_SCALE_VOLTS / DBU_VOLTS),
        }
    }

    /// The peak volts of an analog sine at digital full scale: about 8.7 V at EBU R68, 17.4 V at
    /// SMPTE RP155 and 2.83 V for a consumer player. Converters map `[ANALOG-AUDIO]` volts to
    /// `[DIGITAL-AUDIO]` samples by it.
    pub fn full_scale_peak_volts(self) -> f64 {
        let rms = match self {
            Alignment::Consumer => CONSUMER_FULL_SCALE_VOLTS,
            _ => dbu_to_volts(self.full_scale_dbu()),
        };
        core::f64::consts::SQRT_2 * rms
    }
}

impl fmt::Display for Alignment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A consumer player's full scale, volts r.m.s. (the CD's 2 V).
const CONSUMER_FULL_SCALE_VOLTS: f64 = 2.0;

/// How many channels, and which.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChannelLayout {
    Mono,
    /// Left, then right.
    Stereo,
}

impl ChannelLayout {
    pub fn channels(self) -> usize {
        match self {
            ChannelLayout::Mono => 1,
            ChannelLayout::Stereo => 2,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            ChannelLayout::Mono => "mono",
            ChannelLayout::Stereo => "stereo",
        }
    }
}

/// The lowest and highest sample rates an audio stream may have, in Hz.
pub const SAMPLE_RATES: (u32, u32) = (8_000, 192_000);

/// What both audio kinds share: the sample rate, the channels and the blocks' rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AudioClock {
    /// Samples per second per channel: 32000, 44100, 48000, or any other in [`SAMPLE_RATES`].
    pub sample_rate: u32,
    pub layout: ChannelLayout,
    /// Blocks per second: the unit rate (fields, or frames) of the video the audio goes with.
    pub block_rate: Rational,
}

impl AudioClock {
    pub fn new(sample_rate: u32, layout: ChannelLayout, block_rate: Rational) -> Self {
        AudioClock {
            sample_rate,
            layout,
            block_rate,
        }
    }

    pub fn validate(&self) -> Result<(), CoreError> {
        let (low, high) = SAMPLE_RATES;
        if !(low..=high).contains(&self.sample_rate) {
            return Err(invalid(format!(
                "audio sample rate {} Hz (must be {low} to {high})",
                self.sample_rate
            )));
        }
        if self.block_rate.num() <= 0 {
            return Err(invalid(format!(
                "audio block rate {} (must be above 0)",
                self.block_rate
            )));
        }
        Ok(())
    }

    pub fn channels(&self) -> usize {
        self.layout.channels()
    }

    /// The index of block `k`'s first sample: `k · sample_rate / block_rate`, rounded (halves
    /// up), in exact integers.
    pub fn first_sample(&self, k: u64) -> u64 {
        let (num, den) = (
            i128::from(self.block_rate.num()),
            i128::from(self.block_rate.den()),
        );
        let scaled = 2 * i128::from(k) * i128::from(self.sample_rate) * den;
        ((scaled + num) / (2 * num)) as u64
    }

    /// How many samples (per channel) block `k` has.
    pub fn block_len(&self, k: u64) -> usize {
        (self.first_sample(k + 1) - self.first_sample(k)) as usize
    }

    /// The mean block length, in samples.
    pub fn nominal_block_len(&self) -> f64 {
        f64::from(self.sample_rate) / self.block_rate.to_f64()
    }

    /// The first block that starts at or after `seconds` (where a ranged run begins), as the
    /// video's [`TimeRange::first_unit`](crate::module::TimeRange::first_unit) counts units.
    pub fn block_at(&self, seconds: f64) -> u64 {
        libm::ceil(seconds * self.block_rate.to_f64() - 1e-6).max(0.0) as u64
    }

    /// `48 kHz stereo`.
    fn short(&self) -> String {
        let khz = format!("{:.3}", f64::from(self.sample_rate) / 1000.0);
        let khz = khz.trim_end_matches('0').trim_end_matches('.');
        format!("{khz} kHz {}", self.layout.name())
    }

    /// `blocks at 59.94/s`.
    fn blocks_text(&self) -> String {
        let rate = format!("{:.3}", self.block_rate.to_f64());
        let rate = rate.trim_end_matches('0').trim_end_matches('.');
        format!("blocks at {rate}/s")
    }
}

/// An audio format: what [`AudioBlock`] needs of either kind's.
pub trait AudioFormat: fmt::Debug + Clone + Copy + PartialEq {
    fn clock(&self) -> &AudioClock;
    fn validate(&self) -> Result<(), CoreError>;
}

/// `[DIGITAL-AUDIO]`: PCM, quantised to `bits`, ±1.0 at full scale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DigitalAudioFormat {
    pub clock: AudioClock,
    /// Bits per sample: 16, 20 or 24 (8 to 24 accepted).
    pub bits: u8,
}

impl DigitalAudioFormat {
    pub fn new(clock: AudioClock, bits: u8) -> Self {
        DigitalAudioFormat { clock, bits }
    }

    /// One step of the quantiser, against full scale 1.0.
    pub fn lsb(&self) -> f64 {
        libm::ldexp(1.0, 1 - i32::from(self.bits))
    }

    /// `48 kHz stereo 24-bit`.
    pub fn short(&self) -> String {
        format!("{} {}-bit", self.clock.short(), self.bits)
    }
}

impl AudioFormat for DigitalAudioFormat {
    fn clock(&self) -> &AudioClock {
        &self.clock
    }

    fn validate(&self) -> Result<(), CoreError> {
        self.clock.validate()?;
        if !(8..=24).contains(&self.bits) {
            return Err(invalid(format!(
                "{} bits per audio sample (must be 8 to 24)",
                self.bits
            )));
        }
        Ok(())
    }
}

impl fmt::Display for DigitalAudioFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}, {}", self.short(), self.clock.blocks_text())
    }
}

/// `[ANALOG-AUDIO]`: a waveform in volts, sampled at the clock's rate for the simulation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AnalogAudioFormat {
    pub clock: AudioClock,
    /// The alignment of the DAC that made these volts from PCM, if one did (analog stages pass
    /// it on): what level digital full scale arrives at.
    pub alignment: Option<Alignment>,
}

impl AnalogAudioFormat {
    pub fn new(clock: AudioClock) -> Self {
        AnalogAudioFormat {
            clock,
            alignment: None,
        }
    }

    /// The same, from a DAC at `alignment` (or from none).
    pub fn with_alignment(self, alignment: Option<Alignment>) -> Self {
        AnalogAudioFormat { alignment, ..self }
    }

    /// `48 kHz stereo`.
    pub fn short(&self) -> String {
        self.clock.short()
    }
}

impl AudioFormat for AnalogAudioFormat {
    fn clock(&self) -> &AudioClock {
        &self.clock
    }

    fn validate(&self) -> Result<(), CoreError> {
        self.clock.validate()
    }
}

impl fmt::Display for AnalogAudioFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(a) = self.alignment {
            write!(f, "{}, {a}", self.short())?;
        } else {
            write!(f, "{}", self.short())?;
        }
        write!(f, ", {}", self.clock.blocks_text())
    }
}

/// One block of audio: the samples that go with one video unit, planar (a buffer per channel).
#[derive(Debug, Clone, PartialEq)]
pub struct AudioBlock<F> {
    format: F,
    block_index: u64,
    first_sample: u64,
    channels: Vec<Vec<f32>>,
}

impl<F: AudioFormat> AudioBlock<F> {
    /// Block `block_index` (counted from the start of the stream) in silence, as long as the
    /// cadence makes it.
    pub fn new(format: F, block_index: u64) -> Result<Self, CoreError> {
        format.validate()?;
        let clock = *format.clock();
        let len = clock.block_len(block_index);
        Ok(AudioBlock {
            format,
            block_index,
            first_sample: clock.first_sample(block_index),
            channels: vec![vec![0.0; len]; clock.channels()],
        })
    }

    /// Block `block_index` with these samples, a buffer per channel, which must be as many and
    /// as long as the format and the cadence make it.
    pub fn from_channels(
        format: F,
        block_index: u64,
        channels: Vec<Vec<f32>>,
    ) -> Result<Self, CoreError> {
        let mut block = AudioBlock::new(format, block_index)?;
        let len = block.len();
        if channels.len() != block.channels.len() || channels.iter().any(|c| c.len() != len) {
            return Err(incompatible(format!(
                "audio block {block_index} takes {} channels of {len} samples, not {} of {:?}",
                block.channels.len(),
                channels.len(),
                channels.iter().map(Vec::len).collect::<Vec<_>>()
            )));
        }
        block.channels = channels;
        Ok(block)
    }

    pub fn format(&self) -> &F {
        &self.format
    }

    pub fn clock(&self) -> &AudioClock {
        self.format.clock()
    }

    /// Blocks from the start of the stream: the index of the video unit this block goes with.
    pub fn block_index(&self) -> u64 {
        self.block_index
    }

    /// The first sample's index from the start of the stream.
    pub fn first_sample(&self) -> u64 {
        self.first_sample
    }

    /// Samples per channel.
    pub fn len(&self) -> usize {
        self.channels[0].len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn channel_count(&self) -> usize {
        self.channels.len()
    }

    pub fn channel(&self, c: usize) -> &[f32] {
        &self.channels[c]
    }

    pub fn channel_mut(&mut self, c: usize) -> &mut [f32] {
        &mut self.channels[c]
    }

    pub fn channels(&self) -> &[Vec<f32>] {
        &self.channels
    }

    pub fn channels_mut(&mut self) -> &mut [Vec<f32>] {
        &mut self.channels
    }

    /// The same samples under another format of the same clock (a converter's output).
    pub fn with_format<G: AudioFormat>(self, format: G) -> Result<AudioBlock<G>, CoreError> {
        if format.clock() != self.format.clock() {
            return Err(incompatible(format!(
                "an audio block on {:?} can't take the clock {:?}",
                self.format.clock(),
                format.clock()
            )));
        }
        format.validate()?;
        Ok(AudioBlock {
            format,
            block_index: self.block_index,
            first_sample: self.first_sample,
            channels: self.channels,
        })
    }
}

/// Audio re-cut into blocks at another rate at the same speed (#199): the samples pass through
/// unchanged, only the cuts between blocks move. A standards converter re-cuts its audio to the
/// video it puts out, and the output joins field blocks into frames with it.
///
/// Output block `first_block` begins at the first input block's first sample, and the blocks
/// after it follow on: block `k` takes the clock's [`block_len`](AudioClock::block_len) of `k`.
#[derive(Debug, Clone)]
pub struct Recut<G> {
    format: G,
    next_block: u64,
    /// Samples taken in and not yet sent out, per channel.
    pending: Vec<Vec<f32>>,
    /// The first sample the next input block must have, once one has come.
    next_in: Option<u64>,
}

impl<G: AudioFormat> Recut<G> {
    /// Re-cuts into blocks of `format`'s clock, numbered from `first_block`.
    pub fn new(format: G, first_block: u64) -> Self {
        Recut {
            format,
            next_block: first_block,
            pending: vec![Vec::new(); format.clock().channels()],
            next_in: None,
        }
    }

    pub fn format(&self) -> &G {
        &self.format
    }

    /// The index the next output block will have.
    pub fn next_block(&self) -> u64 {
        self.next_block
    }

    /// Takes a block; returns every output block it completes.
    pub fn push<F: AudioFormat>(
        &mut self,
        block: &AudioBlock<F>,
    ) -> Result<Vec<AudioBlock<G>>, CoreError> {
        let (from, to) = (block.clock(), self.format.clock());
        if from.sample_rate != to.sample_rate || from.layout != to.layout {
            return Err(incompatible(format!(
                "audio at {} can't be re-cut to {} (only the blocks' rate may change)",
                from.short(),
                to.short()
            )));
        }
        if let Some(want) = self.next_in
            && block.first_sample() != want
        {
            return Err(invalid(format!(
                "audio block {} starts at sample {}, not {want}: the audio skips or repeats",
                block.block_index(),
                block.first_sample()
            )));
        }
        self.next_in = Some(block.first_sample() + block.len() as u64);
        for (pending, channel) in self.pending.iter_mut().zip(block.channels()) {
            pending.extend_from_slice(channel);
        }
        let mut out = Vec::new();
        while self.pending[0].len() >= self.format.clock().block_len(self.next_block) {
            out.push(self.take(self.next_block)?);
        }
        Ok(out)
    }

    /// The blocks left before `end_block`, the last of them padded with silence when the input
    /// ran out; samples past them are dropped. (Where the video runs on past the audio's end.)
    pub fn finish_to(&mut self, end_block: u64) -> Result<Vec<AudioBlock<G>>, CoreError> {
        let mut out = Vec::new();
        while self.next_block < end_block {
            let len = self.format.clock().block_len(self.next_block);
            for pending in &mut self.pending {
                if pending.len() < len {
                    pending.resize(len, 0.0);
                }
            }
            out.push(self.take(self.next_block)?);
        }
        for pending in &mut self.pending {
            pending.clear();
        }
        Ok(out)
    }

    /// Output block `k` from the front of the pending samples.
    fn take(&mut self, k: u64) -> Result<AudioBlock<G>, CoreError> {
        let len = self.format.clock().block_len(k);
        let channels = self
            .pending
            .iter_mut()
            .map(|p| p.drain(..len).collect())
            .collect();
        self.next_block = k + 1;
        AudioBlock::from_channels(self.format, k, channels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::standards::LineStandard;

    fn clock(sample_rate: u32, block_rate: Rational) -> AudioClock {
        AudioClock::new(sample_rate, ChannelLayout::Stereo, block_rate)
    }

    /// The video unit rates blocks follow: the digital rasters' frame rates, and the analog line
    /// standards' field (or progressive frame) rates, the odd 240p and 288p ones included.
    fn video_rates() -> Vec<Rational> {
        let mut rates = vec![
            Rational::NTSC_FILM,
            Rational::integer(24),
            Rational::integer(25),
            Rational::NTSC_FRAME,
            Rational::integer(30),
            Rational::integer(50),
            Rational::NTSC_FIELD,
            Rational::integer(60),
        ];
        for standard in [
            LineStandard::Sd525,
            LineStandard::Sd625,
            LineStandard::P240 { lines: 262 },
            LineStandard::P240 { lines: 263 },
            LineStandard::P288 { lines: 312 },
            LineStandard::P288 { lines: 313 },
        ] {
            rates.push(standard.field_rate());
        }
        rates
    }

    /// SMPTE 272M's sequence, and 44.1 kHz's hundred-frame one.
    #[test]
    fn cadences() {
        let c = clock(48_000, Rational::NTSC_FRAME);
        let lens: Vec<usize> = (0..10).map(|k| c.block_len(k)).collect();
        assert_eq!(
            lens,
            [1602, 1601, 1602, 1601, 1602, 1602, 1601, 1602, 1601, 1602]
        );
        assert_eq!(c.first_sample(5), 8008);
        let c = clock(44_100, Rational::NTSC_FRAME);
        assert_eq!(c.first_sample(100), 147_147);
        assert_eq!(clock(48_000, Rational::integer(25)).block_len(7), 1920);
        // Fields: 48 kHz against 59.94 fields is 800.8 a field, 4004 every five.
        let c = clock(48_000, Rational::NTSC_FIELD);
        assert_eq!(c.first_sample(5), 4004);
    }

    /// #94's acceptance: at every audio rate against every video rate, the blocks over 24 hours
    /// add up to the closed form, which never strays half a sample from the exact count, and
    /// block lengths differ by one at most.
    #[test]
    fn cadence_sums_exactly_over_24_hours() {
        for sample_rate in [32_000, 44_100, 48_000, 22_050] {
            for rate in video_rates() {
                let c = clock(sample_rate, rate);
                let blocks = libm::ceil(86_400.0 * rate.to_f64()) as u64;
                let (num, den) = (i128::from(rate.num()), i128::from(rate.den()));
                let (mut sum, mut shortest, mut longest) = (0u64, usize::MAX, 0usize);
                for k in 0..blocks {
                    // |first(k) − k·sr/rate| ≤ ½, in integers.
                    let exact = i128::from(k) * i128::from(sample_rate) * den;
                    let error = 2 * (i128::from(sum) * num - exact);
                    assert!(
                        error.abs() <= num,
                        "{sample_rate} Hz at {rate}: block {k} starts at {sum}"
                    );
                    let len = c.block_len(k);
                    sum += len as u64;
                    shortest = shortest.min(len);
                    longest = longest.max(len);
                }
                assert_eq!(sum, c.first_sample(blocks), "{sample_rate} Hz at {rate}");
                assert!(longest - shortest <= 1, "{sample_rate} Hz at {rate}");
            }
        }
    }

    #[test]
    fn levels() {
        // Line-up (0 dBu) is −18 dBFS: a 0 dBu sine's peak, against full scale.
        let line_up_peak = core::f64::consts::SQRT_2 * dbu_to_volts(0.0);
        let fs = line_up_peak / Alignment::EbuR68.full_scale_peak_volts();
        assert!((20.0 * libm::log10(fs) - LINE_UP_DBFS).abs() < 1e-12);
        // Bit for bit what the fixed EBU R68 constant was before #202.
        assert_eq!(
            Alignment::EbuR68.full_scale_peak_volts(),
            core::f64::consts::SQRT_2 * dbu_to_volts(18.0)
        );
        // Each alignment's full scale, as its standard states it.
        let dbu = |a: Alignment| {
            20.0 * libm::log10(a.full_scale_peak_volts() / core::f64::consts::SQRT_2 / DBU_VOLTS)
        };
        assert!((dbu(Alignment::EbuR68) - 18.0).abs() < 0.01);
        assert!((dbu(Alignment::SmpteRp155) - 24.0).abs() < 0.01);
        assert!((dbu(Alignment::Consumer) - 8.24).abs() < 0.01);
        let rp155_line_up = core::f64::consts::SQRT_2 * dbu_to_volts(4.0)
            / Alignment::SmpteRp155.full_scale_peak_volts();
        assert!((20.0 * libm::log10(rp155_line_up) + 20.0).abs() < 1e-9);
        let consumer = Alignment::Consumer.full_scale_peak_volts() / core::f64::consts::SQRT_2;
        assert!((consumer - 2.0).abs() < 1e-12);
        for a in Alignment::ALL {
            assert_eq!(Alignment::from_id(a.id()), Some(a));
            assert!((dbu(a) - a.full_scale_dbu()).abs() < 1e-9);
        }
        assert!((Alignment::EbuR68.full_scale_peak_volts() - 8.7).abs() < 0.05);
        assert!((dbfs_to_scale(-6.0) - 0.501).abs() < 1e-3);
        let f = DigitalAudioFormat::new(clock(48_000, Rational::integer(25)), 16);
        assert_eq!(f.lsb(), 1.0 / 32768.0);
    }

    #[test]
    fn blocks() {
        let f = DigitalAudioFormat::new(clock(48_000, Rational::NTSC_FRAME), 24);
        let b = AudioBlock::new(f, 1).unwrap();
        assert_eq!((b.len(), b.channel_count()), (1601, 2));
        assert_eq!((b.block_index(), b.first_sample()), (1, 1602));
        let wrong = AudioBlock::from_channels(f, 1, vec![vec![0.0; 1602]; 2]);
        assert!(wrong.is_err());
        let analog = AnalogAudioFormat::new(*f.clock());
        let a = b.clone().with_format(analog).unwrap();
        assert_eq!((a.block_index(), a.len()), (1, 1601));
        let other = AnalogAudioFormat::new(clock(44_100, Rational::NTSC_FRAME));
        assert!(b.with_format(other).is_err());
        assert!(AudioBlock::new(DigitalAudioFormat::new(*f.clock(), 32), 0).is_err());
        assert!(
            AudioBlock::new(
                AnalogAudioFormat::new(clock(4_000, Rational::integer(25))),
                0
            )
            .is_err()
        );
        assert_eq!(f.to_string(), "48 kHz stereo 24-bit, blocks at 29.97/s");
        assert_eq!(
            AnalogAudioFormat::new(clock(44_100, Rational::integer(50))).short(),
            "44.1 kHz stereo"
        );
    }

    /// Blocks `range` of a ramp (sample `n` of channel `c` is `n + c / 2`) at `rate`.
    fn ramp(rate: Rational, range: core::ops::Range<u64>) -> Vec<AudioBlock<DigitalAudioFormat>> {
        let f = DigitalAudioFormat::new(clock(48_000, rate), 24);
        range
            .map(|k| {
                let mut b = AudioBlock::new(f, k).unwrap();
                let first = b.first_sample();
                for c in 0..2 {
                    for (i, x) in b.channel_mut(c).iter_mut().enumerate() {
                        *x = (first + i as u64) as f32 + c as f32 / 2.0;
                    }
                }
                b
            })
            .collect()
    }

    fn recut(
        input: &[AudioBlock<DigitalAudioFormat>],
        rate: Rational,
        first: u64,
    ) -> (Recut<AnalogAudioFormat>, Vec<AudioBlock<AnalogAudioFormat>>) {
        let mut r = Recut::new(AnalogAudioFormat::new(clock(48_000, rate)), first);
        let out = input.iter().flat_map(|b| r.push(b).unwrap()).collect();
        (r, out)
    }

    fn joined<F: AudioFormat>(blocks: &[AudioBlock<F>], c: usize) -> Vec<f32> {
        blocks.iter().flat_map(|b| b.channel(c).to_vec()).collect()
    }

    #[test]
    fn recut_keeps_every_sample() {
        let fields = |r: Rational| r.mul(Rational::integer(2));
        for (from, to) in [
            (fields(Rational::integer(25)), Rational::NTSC_FIELD),
            (Rational::NTSC_FIELD, fields(Rational::integer(25))),
            (Rational::integer(50), Rational::integer(25)),
            (Rational::NTSC_FRAME, Rational::integer(25)),
        ] {
            let input = ramp(from, 0..120);
            let (mut r, mut out) = recut(&input, to, 0);
            let whole = joined(&input, 1);
            let cut: Vec<f32> = joined(&out, 1);
            assert_eq!(cut[..], whole[..cut.len()], "{from} → {to}");
            for (k, b) in out.iter().enumerate() {
                assert_eq!(b.block_index(), k as u64);
                assert_eq!(b.len(), b.clock().block_len(k as u64));
            }
            // Padded on to a block past the input's end.
            let end = r.next_block() + 2;
            out.extend(r.finish_to(end).unwrap());
            let cut = joined(&out, 0);
            assert_eq!(cut.len() as u64, out[0].clock().first_sample(end));
            assert_eq!(cut[whole.len() - 1], (whole.len() - 1) as f32);
            assert!(cut[whole.len()..].iter().all(|&x| x == 0.0));
        }
    }

    #[test]
    fn recut_from_a_ranged_start() {
        // Field blocks from 100 on, re-cut into frames numbered from 50: the same samples.
        let input = ramp(Rational::integer(50), 100..110);
        let (_, out) = recut(&input, Rational::integer(25), 50);
        assert_eq!(out.len(), 5);
        assert_eq!(out[0].block_index(), 50);
        assert_eq!(out[0].channel(0)[0], input[0].first_sample() as f32);
        // Numbered from 0 instead (a converter whose video counts from 0): the samples still
        // start at the input's first.
        let (_, out) = recut(&input, Rational::NTSC_FIELD, 0);
        assert_eq!(out[0].channel(0)[0], input[0].first_sample() as f32);
        assert_eq!(out[0].first_sample(), 0);
    }

    #[test]
    fn recut_refuses() {
        let input = ramp(Rational::integer(50), 0..4);
        let mut r = Recut::new(
            AnalogAudioFormat::new(clock(44_100, Rational::integer(25))),
            0,
        );
        assert!(r.push(&input[0]).is_err());
        let mut r = Recut::new(
            AnalogAudioFormat::new(clock(48_000, Rational::integer(25))),
            0,
        );
        r.push(&input[0]).unwrap();
        assert!(r.push(&input[2]).is_err());
        assert!(r.push(&input[0]).is_err());
        assert_eq!(r.push(&input[1]).unwrap().len(), 1);
        assert!(r.finish_to(1).unwrap().is_empty());
    }
}
