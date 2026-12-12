//! A deck's sound, end to end: the linear track and/or the Hi-Fi / AFM carriers recorded from
//! the same input and played back once per generation (each copy re-recorded from the last
//! one's playback on its own deck, with the video's generation seeds and transport), and put
//! back in time.
//!
//! **The output switch.** A deck with both tracks plays one of them, or both, and that is what
//! the next copy records: [`AudioOutput::HiFi`] plays the carriers, falling back to the linear
//! track (crossfading over [`CROSSFADE_S`]) where the carrier is lost; [`AudioOutput::Normal`]
//! plays the linear track; [`AudioOutput::Mix`] plays the two half and half (the linear track
//! alone where the carrier is lost). With no linear track (8 mm), a lost carrier mutes. A
//! stereo deck plays a mono linear track on both channels, and records it from L+R.
//!
//! **Timing.** Each generation is late by its slower track's latency (the other is held back
//! to match, so the two sit sample for sample); the machine holds the played samples back and
//! drops that many from the start, so block `k` out holds the same moments as block `k` in, and
//! the sound stays with the picture. It emits a block once it has played all of it (so a block
//! or so after the one it was given), and the rest at [`AudioMachine::finish`], playing silence
//! through to push them out.
//!
//! **The picture's AFM tones.** On formats whose carriers share the video heads' RF, the video
//! carries each generation's record-side deviation ([`AudioMachine::with_drives`]): generation
//! `g` records sound that is late by the earlier generations' latency, its *lead*.

use std::collections::VecDeque;

use mrvs_core::error::CoreError;
use mrvs_core::module::Seeder;
use mrvs_core::signal::{Alignment, AnalogAudioFormat, AudioBlock, AudioClock, ChannelLayout};

use crate::hifi_audio::{HiFiAudio, HiFiCondition, HiFiTrack, Modulation};
use crate::linear_audio::{AudioCondition, LinearAudio, LinearTrack};

/// The fall back between the Hi-Fi and the linear track, s (each way).
pub const CROSSFADE_S: f64 = 0.01;

/// What a deck with both tracks plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AudioOutput {
    /// The Hi-Fi / AFM carriers, falling back to the linear track where they are lost.
    #[default]
    HiFi,
    /// The linear track.
    Normal,
    /// The two half and half.
    Mix,
}

/// What a deck records its sound on: the linear track, the Hi-Fi / AFM carriers, or both (at
/// least one), each with its condition, and what it plays back.
#[derive(Debug, Clone, PartialEq)]
pub struct DeckTracks {
    pub linear: Option<(LinearTrack, AudioCondition)>,
    pub hifi: Option<(HiFiTrack, HiFiCondition)>,
    pub output: AudioOutput,
}

impl DeckTracks {
    /// A deck with only a linear track.
    pub fn linear(track: LinearTrack, condition: AudioCondition) -> DeckTracks {
        DeckTracks {
            linear: Some((track, condition)),
            hifi: None,
            output: AudioOutput::Normal,
        }
    }

    /// What it plays, given the tracks it has: the switch on a deck with both.
    pub fn plays(&self) -> AudioOutput {
        match (&self.linear, &self.hifi) {
            (_, None) => AudioOutput::Normal,
            (None, Some(_)) => AudioOutput::HiFi,
            (Some(_), Some(_)) => self.output,
        }
    }

    /// The output's channels: the Hi-Fi's if it has it, else the linear track's.
    pub fn channels(&self) -> usize {
        match (&self.linear, &self.hifi) {
            (_, Some((h, _))) => h.channels(),
            (Some((l, _)), None) => l.tracks,
            (None, None) => 1,
        }
    }
}

/// A fixed delay, per channel.
struct Delay(Vec<VecDeque<f32>>);

impl Delay {
    fn new(channels: usize, samples: usize) -> Delay {
        Delay(vec![std::iter::repeat_n(0.0, samples).collect(); channels])
    }

    fn apply(&mut self, buffers: &mut [Vec<f32>]) {
        for (line, b) in self.0.iter_mut().zip(buffers) {
            let len = b.len();
            line.extend(b.iter());
            for (x, y) in b.iter_mut().zip(line.drain(..len)) {
                *x = y;
            }
        }
    }
}

/// One generation: its tracks, the delays lining them up, and the switch's crossfade.
struct Generation {
    linear: Option<(LinearAudio, Delay)>,
    hifi: Option<(HiFiAudio, Delay, VecDeque<bool>)>,
    /// The Hi-Fi's share of the output now (0: the linear track, or muted), and its step per
    /// sample.
    weight: f32,
    step: f32,
    latency: usize,
}

impl Generation {
    fn new(tracks: &DeckTracks, fs: f64, seeder: &Seeder, g: u32) -> Generation {
        let linear = tracks
            .linear
            .as_ref()
            .map(|(t, c)| LinearAudio::new(t, c, fs, seeder, g));
        let hifi = tracks
            .hifi
            .as_ref()
            .map(|(t, c)| HiFiAudio::new(t, c, fs, seeder, g));
        let latency = linear
            .as_ref()
            .map_or(0, LinearAudio::latency)
            .max(hifi.as_ref().map_or(0, HiFiAudio::latency));
        Generation {
            linear: linear.map(|l| {
                let d = Delay::new(l.track().tracks, latency - l.latency());
                (l, d)
            }),
            hifi: hifi.map(|h| {
                let pad = latency - h.latency();
                let d = Delay::new(h.track().channels(), pad);
                (h, d, std::iter::repeat_n(false, pad).collect())
            }),
            weight: 1.0,
            step: (1.0 / (CROSSFADE_S * fs)) as f32,
            latency,
        }
    }

    /// Records and plays `input` (the output's channels), returning the played sound.
    fn process(
        &mut self,
        plays: AudioOutput,
        block_index: u64,
        first: u64,
        input: Vec<Vec<f32>>,
    ) -> Vec<Vec<f32>> {
        let channels = input.len();
        let len = input.first().map_or(0, Vec::len);
        let linear = self.linear.as_mut().map(|(stage, delay)| {
            let mut t = fit(&input, stage.track().tracks);
            stage.process(block_index, first, &mut t);
            delay.apply(&mut t);
            fit(&t, channels)
        });
        let Some((stage, delay, mute_delay)) = &mut self.hifi else {
            return linear.unwrap_or(input);
        };
        let mut hifi = fit(&input, stage.track().channels());
        stage.process(block_index, first, &mut hifi);
        delay.apply(&mut hifi);
        mute_delay.extend(stage.mute());
        let mut hifi = fit(&hifi, channels);
        if plays == AudioOutput::Normal {
            mute_delay.drain(..len);
            return linear.expect("a linear track to play");
        }
        let share = if plays == AudioOutput::Mix { 0.5 } else { 1.0 };
        for (i, muted) in mute_delay.drain(..len).enumerate() {
            self.weight = if muted {
                (self.weight - self.step).max(0.0)
            } else {
                (self.weight + self.step).min(1.0)
            };
            let w = share * self.weight;
            for (c, h) in hifi.iter_mut().enumerate() {
                let l = linear.as_ref().map_or(0.0, |l| l[c][i]);
                h[i] = w * h[i] + (1.0 - w) * l;
            }
        }
        hifi
    }
}

/// A block of one generation's Hi-Fi record-side deviation, for the picture's AFM tones.
#[derive(Debug, Clone, PartialEq)]
pub struct GenerationDrive {
    pub generation: usize,
    /// How far the generation's sound runs behind the source, samples.
    pub lead: u64,
    pub modulation: Modulation,
}

/// Records and plays back a deck's sound through `generations` copies.
pub struct AudioMachine {
    tracks: DeckTracks,
    generations: u32,
    /// The input's channels (none wired: silence of the output's).
    input_channels: usize,
    output: AnalogAudioFormat,
    /// One per generation, made at the first block (they need the node's seeder).
    stages: Vec<Generation>,
    /// The samples still to drop from the start of the playback.
    skip: usize,
    /// Played samples not yet emitted, a queue per channel.
    held: Vec<VecDeque<f32>>,
    /// The block after the last taken in, and the next to emit (from the first block taken in:
    /// a ranged render starts part of the way through).
    blocks_in: u64,
    blocks_out: u64,
    /// The sample the next block recorded starts at.
    next_sample: u64,
    /// The Hi-Fi drives not yet taken, when kept.
    drives: Option<Vec<GenerationDrive>>,
}

impl AudioMachine {
    /// The machine for `tracks` through `generations` copies. `input` is the audio wired in
    /// (`None`: the deck records silence); `clock` its clock, or the clock the output follows
    /// when nothing is wired. The output has [`DeckTracks::channels`]: one mono, two stereo.
    pub fn new(
        tracks: &DeckTracks,
        generations: u32,
        input: Option<ChannelLayout>,
        clock: AudioClock,
    ) -> AudioMachine {
        assert!(
            tracks.linear.is_some() || tracks.hifi.is_some(),
            "a deck records on at least one track"
        );
        let channels = tracks.channels();
        let layout = match channels {
            1 => ChannelLayout::Mono,
            _ => ChannelLayout::Stereo,
        };
        AudioMachine {
            tracks: tracks.clone(),
            generations: generations.clamp(1, 10),
            input_channels: input.unwrap_or(layout).channels(),
            output: AnalogAudioFormat::new(AudioClock { layout, ..clock }),
            stages: Vec::new(),
            skip: 0,
            held: vec![VecDeque::new(); channels],
            blocks_in: 0,
            blocks_out: 0,
            next_sample: 0,
            drives: None,
        }
    }

    /// The same, keeping each generation's Hi-Fi record-side deviation for the picture's AFM
    /// tones ([`AudioMachine::take_drives`]).
    pub fn with_drives(mut self) -> AudioMachine {
        self.drives = Some(Vec::new());
        self
    }

    /// The Hi-Fi drives recorded since the last call, in order (none without a Hi-Fi track, or
    /// unless kept).
    pub fn take_drives(&mut self) -> Vec<GenerationDrive> {
        self.drives.as_mut().map(std::mem::take).unwrap_or_default()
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
                .map(|g| Generation::new(&self.tracks, fs, seeder, g))
                .collect();
            self.skip = self.stages.iter().map(|s| s.latency).sum();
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
            vec![vec![0.0; len]; self.held.len()]
        } else {
            if channels.len() != self.input_channels || channels.iter().any(|c| c.len() != len) {
                return Err(CoreError::Incompatible(format!(
                    "audio block {block_index}: {} channels of {len} samples expected",
                    self.input_channels
                )));
            }
            fit(channels, self.held.len())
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
            self.run(k, first, vec![vec![0.0; len]; self.held.len()], seeder);
            out.extend(self.emit()?);
            k += 1;
        }
        Ok(out)
    }

    fn run(&mut self, block_index: u64, first: u64, mut tracks: Vec<Vec<f32>>, seeder: &Seeder) {
        self.stages(seeder);
        let plays = self.tracks.plays();
        let mut lead = 0;
        for (generation, stage) in self.stages.iter_mut().enumerate() {
            tracks = stage.process(plays, block_index, first, tracks);
            if let (Some(drives), Some((hifi, ..))) = (&mut self.drives, &stage.hifi) {
                drives.push(GenerationDrive {
                    generation,
                    lead: lead as u64,
                    modulation: hifi.modulation().clone(),
                });
            }
            lead += stage.latency;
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

    fn vhs_linear(layout: Layout) -> LinearTrack {
        let speed = crate::formats::vhs::vhs(625, None, false)
            .expect("VHS")
            .speeds[0]
            .clone();
        LinearTrack::vhs(625, &speed, layout)
    }

    fn render(tracks: &DeckTracks, generations: u32, input: &[Vec<Vec<f32>>]) -> Vec<Vec<f32>> {
        let layout = match input[0].len() {
            1 => ChannelLayout::Mono,
            _ => ChannelLayout::Stereo,
        };
        let clock = AudioClock::new(48_000, layout, Rational::integer(50));
        let mut m = AudioMachine::new(tracks, generations, Some(layout), clock);
        let seeder = Seeder::new(7, NodeId(3));
        let mut out = Vec::new();
        for (k, block) in input.iter().enumerate() {
            out.extend(m.push(k as u64, block, &seeder).unwrap());
        }
        out.extend(m.finish(&seeder).unwrap());
        let mut ch = vec![Vec::new(); out[0].channel_count()];
        for b in &out {
            for (c, x) in ch.iter_mut().zip(b.channels()) {
                c.extend_from_slice(x);
            }
        }
        ch
    }

    /// `blocks` blocks of 960 samples of a 1 kHz sine at `amp` V peak on the left (and `r` × it
    /// on the right).
    fn tone(blocks: usize, amp: f32, r: f32) -> Vec<Vec<Vec<f32>>> {
        (0..blocks)
            .map(|k| {
                let l: Vec<f32> = (0..960)
                    .map(|i| {
                        let n = (k * 960 + i) as f32;
                        amp * (std::f32::consts::TAU * 1000.0 * n / 48_000.0).sin()
                    })
                    .collect();
                let right = l.iter().map(|x| r * x).collect();
                vec![l, right]
            })
            .collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    #[test]
    fn a_ranged_render_starts_where_it_is_given() {
        let tracks = DeckTracks::linear(vhs_linear(Layout::Stereo), AudioCondition::default());
        let clock = AudioClock::new(48_000, ChannelLayout::Mono, Rational::integer(50));
        let mut m = AudioMachine::new(&tracks, 2, None, clock);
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

    fn hifi_deck(output: AudioOutput, tracking: f64) -> DeckTracks {
        let condition = AudioCondition {
            alc: None,
            ..AudioCondition::default()
        };
        DeckTracks {
            linear: Some((vhs_linear(Layout::Mono), condition)),
            hifi: Some((
                HiFiTrack::vhs(625),
                HiFiCondition {
                    tracking,
                    ..HiFiCondition::default()
                },
            )),
            output,
        }
    }

    #[test]
    fn the_switch_picks_the_track_and_keeps_stereo() {
        // Left only: the Hi-Fi keeps the right silent, the mono linear track plays on both.
        let input = tone(25, 0.3, 0.0);
        let mid = 12 * 960..20 * 960;
        let hifi = render(&hifi_deck(AudioOutput::HiFi, 0.0), 1, &input);
        assert_eq!(hifi.len(), 2);
        let (l, r) = (rms(&hifi[0][mid.clone()]), rms(&hifi[1][mid.clone()]));
        assert!(l > 0.18 && r < 0.01 * l, "Hi-Fi: L {l}, R {r}");
        let normal = render(&hifi_deck(AudioOutput::Normal, 0.0), 1, &input);
        let (l, r) = (rms(&normal[0][mid.clone()]), rms(&normal[1][mid.clone()]));
        assert!(l > 0.05 && (l - r).abs() < 1e-6, "Normal: L {l}, R {r}");
        let mix = render(&hifi_deck(AudioOutput::Mix, 0.0), 1, &input);
        let r = rms(&mix[1][mid.clone()]);
        assert!(r > 0.3 * rms(&normal[1][mid]), "Mix: R {r}");
    }

    #[test]
    fn the_tracks_line_up_in_the_mix() {
        // The two tracks are held to the same moment: mixed, a tone keeps its level rather
        // than cancelling at some frequency (the mix of two equal tracks out of step).
        let input = tone(25, 0.3, 1.0);
        let mid = 12 * 960..20 * 960;
        let hifi = render(&hifi_deck(AudioOutput::HiFi, 0.0), 1, &input);
        let normal = render(&hifi_deck(AudioOutput::Normal, 0.0), 1, &input);
        let mix = render(&hifi_deck(AudioOutput::Mix, 0.0), 1, &input);
        let (h, n, m) = (
            rms(&hifi[0][mid.clone()]),
            rms(&normal[0][mid.clone()]),
            rms(&mix[0][mid]),
        );
        assert!(m > 0.95 * 0.5 * (h + n), "mix {m}, Hi-Fi {h}, linear {n}");
    }

    #[test]
    fn a_lost_carrier_falls_back_to_the_linear_track_or_mutes() {
        // Far off track the carrier is lost: the deck plays the linear track, and 8 mm (no
        // linear track) goes quiet.
        let input = tone(25, 0.3, 1.0);
        let mid = 12 * 960..20 * 960;
        let normal = render(&hifi_deck(AudioOutput::Normal, 0.0), 1, &input);
        let lost = render(&hifi_deck(AudioOutput::HiFi, 0.95), 1, &input);
        let (n, f) = (rms(&normal[0][mid.clone()]), rms(&lost[0][mid.clone()]));
        assert!((f - n).abs() < 0.1 * n, "fall back {f}, linear {n}");
        let afm = DeckTracks {
            linear: None,
            hifi: Some((
                HiFiTrack::eight_mm(625, false),
                HiFiCondition {
                    tracking: 0.95,
                    ..HiFiCondition::default()
                },
            )),
            output: AudioOutput::HiFi,
        };
        let muted = render(&afm, 1, &input);
        assert_eq!(muted.len(), 1);
        assert!(rms(&muted[0][mid]) < 0.01, "8 mm off track");
    }

    #[test]
    fn hifi_dubs_through_generations_and_repeats() {
        let input = tone(20, 0.3, 0.5);
        let tracks = hifi_deck(AudioOutput::HiFi, 0.0);
        let a = render(&tracks, 2, &input);
        let b = render(&tracks, 2, &input);
        assert_eq!(a, b);
        assert_eq!(a[0].len(), 20 * 960);
        let mid = 10 * 960..18 * 960;
        let one = render(&tracks, 1, &input);
        let (l1, l2) = (rms(&one[0][mid.clone()]), rms(&a[0][mid]));
        assert!((l1 - l2).abs() < 0.05 * l1, "1st {l1}, 2nd generation {l2}");
    }
}
