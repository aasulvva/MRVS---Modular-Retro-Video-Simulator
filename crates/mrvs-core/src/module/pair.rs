//! Pairing two inputs unit by unit (#94): a video unit and the audio block that goes with it, as
//! a tape deck, a disc or an RF modulator takes them.
//!
//! The executor doesn't pair a module's inputs: units arrive on each port in order, but in any
//! order across ports (see [the determinism rule](super#determinism)). A module that needs them
//! in lock-step buffers each port and takes them out in pairs, so its output depends only on the
//! order within each port. [`Lockstep`] does that for any two ports; [`AvPair`] does it for video
//! and audio and checks that they line up.
//!
//! Both always take what they are given, so a join never holds up the queues feeding it.

use std::collections::VecDeque;
use std::sync::Arc;

use super::ModuleError;
use crate::signal::{Signal, SignalFormat};

/// Two queues, emptied in pairs.
#[derive(Debug, Clone)]
pub struct Lockstep<A, B> {
    a: VecDeque<A>,
    b: VecDeque<B>,
}

impl<A, B> Default for Lockstep<A, B> {
    fn default() -> Self {
        Lockstep {
            a: VecDeque::new(),
            b: VecDeque::new(),
        }
    }
}

impl<A, B> Lockstep<A, B> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_a(&mut self, unit: A) {
        self.a.push_back(unit);
    }

    pub fn push_b(&mut self, unit: B) {
        self.b.push_back(unit);
    }

    /// The next pair, once both sides have one.
    pub fn next_pair(&mut self) -> Option<(A, B)> {
        if self.a.is_empty() || self.b.is_empty() {
            return None;
        }
        Some((self.a.pop_front()?, self.b.pop_front()?))
    }

    /// What is left unpaired on each side (at the end of the streams), in order.
    pub fn take_leftovers(&mut self) -> (Vec<A>, Vec<B>) {
        (self.a.drain(..).collect(), self.b.drain(..).collect())
    }
}

/// Checks that an audio stream goes with a video stream: one is video, the other audio, and the
/// audio's blocks come at the video's unit rate. For a module's `configure`.
pub fn check_av_formats(video: &SignalFormat, audio: &SignalFormat) -> Result<(), ModuleError> {
    if video.kind().is_audio() || !audio.kind().is_audio() {
        return Err(ModuleError::InvalidInput(format!(
            "video and audio, not {} and {}",
            video.kind(),
            audio.kind()
        )));
    }
    if video.unit_rate() != audio.unit_rate() {
        return Err(ModuleError::InvalidInput(format!(
            "the audio's blocks come at {}/s, the video's units at {}/s: they must be cut to the \
             video they go with (wire the audio through a standards converter with its video, \
             or re-cut it at another speed with an Audio Conform)",
            audio.unit_rate(),
            video.unit_rate()
        )));
    }
    Ok(())
}

/// A video unit and its audio block, paired in order.
pub type AvUnits = (Arc<Signal>, Arc<Signal>);

/// Video units and audio blocks, paired in order, checked as they go: the blocks follow on from
/// each other, and an `[ANALOG-VIDEO]` field's index is its block's.
#[derive(Debug, Default)]
pub struct AvPair {
    pairs: Lockstep<Arc<Signal>, Arc<Signal>>,
    /// The index the next audio block must have, once one has come.
    next_block: Option<u64>,
}

impl AvPair {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_video(&mut self, unit: Arc<Signal>) -> Result<(), ModuleError> {
        if unit.kind().is_audio() {
            return Err(ModuleError::InvalidInput(format!(
                "a {} block on the video input",
                unit.kind()
            )));
        }
        self.pairs.push_a(unit);
        Ok(())
    }

    pub fn push_audio(&mut self, unit: Arc<Signal>) -> Result<(), ModuleError> {
        let index = block_index(&unit).ok_or_else(|| {
            ModuleError::InvalidInput(format!("a {} unit on the audio input", unit.kind()))
        })?;
        if let Some(want) = self.next_block
            && index != want
        {
            return Err(ModuleError::InvalidInput(format!(
                "audio block {index} came after block {}: the audio skips or repeats",
                want - 1
            )));
        }
        self.next_block = Some(index + 1);
        self.pairs.push_b(unit);
        Ok(())
    }

    /// The next video unit and its audio block, once both have come.
    pub fn next_pair(&mut self) -> Result<Option<AvUnits>, ModuleError> {
        let Some((video, audio)) = self.pairs.next_pair() else {
            return Ok(None);
        };
        if let (Signal::AnalogVideo(field), Some(block)) = (&*video, block_index(&audio))
            && field.field_index() != block
        {
            return Err(ModuleError::InvalidInput(format!(
                "audio block {block} arrived with field {}: the audio and video are out of step",
                field.field_index()
            )));
        }
        Ok(Some((video, audio)))
    }

    /// What is left unpaired at the end: video units without audio, audio blocks without video.
    pub fn take_leftovers(&mut self) -> (Vec<Arc<Signal>>, Vec<Arc<Signal>>) {
        self.pairs.take_leftovers()
    }
}

fn block_index(unit: &Signal) -> Option<u64> {
    match unit {
        Signal::DigitalAudio(block) => Some(block.block_index()),
        Signal::AnalogAudio(block) => Some(block.block_index()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Rational;
    use crate::signal::{AudioBlock, AudioClock, ChannelLayout, DigitalAudioFormat};

    fn audio(rate: Rational) -> DigitalAudioFormat {
        DigitalAudioFormat::new(AudioClock::new(48_000, ChannelLayout::Stereo, rate), 16)
    }

    fn block(k: u64) -> Arc<Signal> {
        Arc::new(Signal::DigitalAudio(
            AudioBlock::new(audio(Rational::integer(25)), k).unwrap(),
        ))
    }

    #[test]
    fn lockstep_pairs_in_order_whatever_the_arrival() {
        let mut a = Lockstep::new();
        let mut b = Lockstep::new();
        // Interleaved one way and the other: the same pairs.
        for i in 0..3 {
            a.push_a(i);
            a.push_b(10 + i);
        }
        for i in 0..3 {
            b.push_b(10 + i);
        }
        for i in 0..4 {
            b.push_a(i);
        }
        let pairs = |l: &mut Lockstep<i32, i32>| std::iter::from_fn(|| l.next_pair()).collect();
        let (pa, pb): (Vec<_>, Vec<_>) = (pairs(&mut a), pairs(&mut b));
        assert_eq!(pa, pb);
        assert_eq!(b.take_leftovers(), (vec![3], vec![]));
    }

    #[test]
    fn av_pairs_check_the_blocks() {
        let mut p = AvPair::new();
        p.push_audio(block(7)).unwrap();
        p.push_audio(block(8)).unwrap();
        assert!(p.push_audio(block(10)).is_err());
        assert!(p.push_video(block(9)).is_err());
        assert!(p.next_pair().unwrap().is_none());
        let video = SignalFormat::DigitalAudio(audio(Rational::integer(25)));
        assert!(check_av_formats(&video, &video).is_err());
    }
}
