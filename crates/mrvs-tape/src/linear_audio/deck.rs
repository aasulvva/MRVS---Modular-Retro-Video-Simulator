//! A deck's linear audio, end to end: the sound fitted to the track's layout, recorded and
//! played back once per generation (each copy re-recorded from the last one's playback on its
//! own deck, with the video's generation seeds and transport), and put back in time.
//!
//! **Timing.** The chain is late by [`LinearAudio::latency`] samples per generation; the
//! machine holds the played samples back and drops that many from the start, so block `k` out
//! holds the same moments as block `k` in, and the sound stays with the picture. It emits a
//! block once it has played all of it (so a block or so after the one it was given), and the
//! rest at [`AudioMachine::finish`], playing silence through to push them out.

use std::collections::VecDeque;

use mrvs_core::error::CoreError;
use mrvs_core::module::Seeder;
use mrvs_core::signal::{Alignment, AnalogAudioFormat, AudioBlock, AudioClock, ChannelLayout};

use super::{AudioCondition, LinearAudio, LinearTrack};

/// Records and plays back a deck's linear audio track through `generations` copies.
pub struct AudioMachine {
    track: LinearTrack,
    condition: AudioCondition,
    generations: u32,
    /// The input's channels (none wired: silence of the output's).
    input_channels: usize,
    output: AnalogAudioFormat,
    /// One per generation, made at the first block (they need the node's seeder).
    stages: Vec<LinearAudio>,
    /// The samples still to drop from the start of the playback.
    skip: usize,
    /// Played samples not yet emitted, a queue per track.
    held: Vec<VecDeque<f32>>,
    /// The block after the last taken in, and the next to emit (from the first block taken in:
    /// a ranged render starts part of the way through).
    blocks_in: u64,
    blocks_out: u64,
    /// The sample the next block recorded starts at.
    next_sample: u64,
}

impl AudioMachine {
    /// The machine for `track` in `condition` through `generations` copies. `input` is the
    /// audio wired in (`None`: the deck records silence); `clock` its clock, or the clock the
    /// output follows when nothing is wired. The output has the track's channels: one track
    /// mono, two stereo.
    pub fn new(
        track: &LinearTrack,
        condition: &AudioCondition,
        generations: u32,
        input: Option<ChannelLayout>,
        clock: AudioClock,
    ) -> AudioMachine {
        let layout = match track.tracks {
            1 => ChannelLayout::Mono,
            _ => ChannelLayout::Stereo,
        };
        AudioMachine {
            track: track.clone(),
            condition: condition.clone(),
            generations: generations.clamp(1, 10),
            input_channels: input.unwrap_or(layout).channels(),
            output: AnalogAudioFormat::new(AudioClock { layout, ..clock }),
            stages: Vec::new(),
            skip: 0,
            held: vec![VecDeque::new(); track.tracks],
            blocks_in: 0,
            blocks_out: 0,
            next_sample: 0,
        }
    }

    /// The same, playing back audio a DAC at `alignment` made (or none did): the output says
    /// so, as the line it plays back to carries the same levels.
    pub fn with_alignment(mut self, alignment: Option<Alignment>) -> AudioMachine {
        self.output = self.output.with_alignment(alignment);
        self
    }

    pub fn format(&self) -> AnalogAudioFormat {
        self.output
    }

    fn stages(&mut self, seeder: &Seeder) {
        if self.stages.is_empty() {
            let fs = f64::from(self.output.clock.sample_rate);
            self.stages = (0..self.generations)
                .map(|g| LinearAudio::new(&self.track, &self.condition, fs, seeder, g))
                .collect();
            self.skip = self.stages.iter().map(LinearAudio::latency).sum();
        }
    }

    /// Records block `block_index` (a buffer per input channel; empty: silence) and returns
    /// the blocks now played through.
    pub fn push(
        &mut self,
        block_index: u64,
        channels: &[Vec<f32>],
        seeder: &Seeder,
    ) -> Result<Vec<AudioBlock<AnalogAudioFormat>>, CoreError> {
        let clock = self.output.clock;
        let len = clock.block_len(block_index);
        let first = clock.first_sample(block_index);
        let tracks = if channels.is_empty() {
            vec![vec![0.0; len]; self.track.tracks]
        } else {
            if channels.len() != self.input_channels || channels.iter().any(|c| c.len() != len) {
                return Err(CoreError::Incompatible(format!(
                    "audio block {block_index}: {} channels of {len} samples expected",
                    self.input_channels
                )));
            }
            fit(channels, self.track.tracks)
        };
        if self.stages.is_empty() {
            self.blocks_out = block_index;
        }
        self.run(block_index, first, tracks, seeder);
        self.blocks_in = self.blocks_in.max(block_index + 1);
        self.emit()
    }

    /// Plays out what is held back, through the last block taken in.
    pub fn finish(
        &mut self,
        seeder: &Seeder,
    ) -> Result<Vec<AudioBlock<AnalogAudioFormat>>, CoreError> {
        let clock = self.output.clock;
        let mut out = Vec::new();
        let mut k = self.blocks_in;
        while self.blocks_out < self.blocks_in {
            let len = clock.block_len(k);
            let first = self.next_sample;
            self.run(k, first, vec![vec![0.0; len]; self.track.tracks], seeder);
            out.extend(self.emit()?);
            k += 1;
        }
        Ok(out)
    }

    fn run(&mut self, block_index: u64, first: u64, mut tracks: Vec<Vec<f32>>, seeder: &Seeder) {
        self.stages(seeder);
        for stage in &mut self.stages {
            stage.process(block_index, first, &mut tracks);
        }
        self.next_sample = first + tracks.first().map_or(0, Vec::len) as u64;
        let drop = self.skip.min(tracks.first().map_or(0, Vec::len));
        self.skip -= drop;
        for (held, t) in self.held.iter_mut().zip(tracks) {
            held.extend(&t[drop..]);
        }
    }

    fn emit(&mut self) -> Result<Vec<AudioBlock<AnalogAudioFormat>>, CoreError> {
        let mut out = Vec::new();
        while self.blocks_out < self.blocks_in {
            let len = self.output.clock.block_len(self.blocks_out);
            if self.held[0].len() < len {
                break;
            }
            let channels = self
                .held
                .iter_mut()
                .map(|h| h.drain(..len).collect())
                .collect();
            out.push(AudioBlock::from_channels(
                self.output,
                self.blocks_out,
                channels,
            )?);
            self.blocks_out += 1;
        }
        Ok(out)
    }
}

/// `channels` onto `tracks` tracks: as they are when they match, a stereo pair mixed half and
/// half onto a mono track (a centred sound keeps its level), a mono channel on both tracks.
fn fit(channels: &[Vec<f32>], tracks: usize) -> Vec<Vec<f32>> {
    match (channels, tracks) {
        ([l, r], 1) => vec![l.iter().zip(r).map(|(l, r)| 0.5 * (l + r)).collect()],
        ([m], n) => vec![m.clone(); n],
        _ => channels.to_vec(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linear_audio::Layout;
    use mrvs_core::Rational;
    use mrvs_core::graph::NodeId;

    #[test]
    fn a_ranged_render_starts_where_it_is_given() {
        let speed = crate::formats::vhs::vhs(625, None, false)
            .expect("VHS")
            .speeds[0]
            .clone();
        let track = LinearTrack::vhs(625, &speed, Layout::Stereo);
        let clock = AudioClock::new(48_000, ChannelLayout::Mono, Rational::integer(50));
        let mut m = AudioMachine::new(&track, &AudioCondition::default(), 2, None, clock);
        let seeder = Seeder::new(1, NodeId(1));
        let mut out = Vec::new();
        for k in 100..110 {
            out.extend(m.push(k, &[], &seeder).unwrap());
        }
        out.extend(m.finish(&seeder).unwrap());
        let indices: Vec<u64> = out.iter().map(AudioBlock::block_index).collect();
        assert_eq!(indices, (100..110).collect::<Vec<_>>());
        assert!(out.iter().all(|b| b.channel_count() == 2 && b.len() == 960));
    }
}
