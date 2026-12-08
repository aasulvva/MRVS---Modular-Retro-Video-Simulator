//! HDV's tape: the transport stream's packets on DV's helical tracks, the errors and clogs DV
//! tape suffers ([`crate::dv::tape`]), and HDV's error correction.
//!
//! - **Tracks**: HDV records on DV tape at DV's 300 tracks a second (299.7 on 59.94 systems),
//!   ten or twelve to a DV frame's time, two heads taking them in turn. Here the transport
//!   stream fills each track's video sector, its 135 sync blocks of 77 bytes (10 395 bytes)
//!   one after another, a packet running on into the next sync block and track where it
//!   doesn't fit. (HDV 1080's stream, about 26 Mbit/s here, is a little more than a DV video
//!   sector's 24.9: its tape runs some 4 % long against the clock. How HDV really packs
//!   packets into sync blocks isn't public.)
//! - **Errors and clogs** are DV's, drawn per frame time (seeded by its index), the same
//!   bursts of sync blocks along a track and the same chain of clogged heads. A burst can run
//!   on into the next tracks (up to 16), as a dropout across the tape does.
//! - **Error correction**: the outer code is interleaved over 16 tracks, so a burst is spread
//!   over the 16 tracks' codewords; an ECC block corrects up to 16 × 11 erased sync blocks
//!   (DV's 11 a track), and beyond that every erased sync block's packets are lost. The
//!   16-track interleave is from a 2006 DVinfo.net forum thread about HDV 1080, not the
//!   specification, which isn't public; HDV 720 is taken to have the same, as both systems
//!   share HDV's tape format (DV's code alone, a track at a time, would break HDV 720 up every
//!   half minute on a fresh tape).
//!
//! A lost packet's bytes are cut out of the picture it carried, as a demuxer drops a packet
//! that failed its check; the MPEG engine's decoder then runs into the damage, and it spreads
//! through prediction to the next I-picture: HDV's notorious half-second break-up.

use std::collections::BTreeMap;
use std::ops::Range;

use mrvs_core::Rational;
use mrvs_core::module::Seeder;
use mrvs_core::signal::RawPacket;

use super::ts::{PACKET, TsLayout};
use crate::dv::dif::VIDEO_BLOCKS;
use crate::dv::tape::{
    C2_ERASURES, Clog, Clogs, FIRST_VIDEO, SECTOR_BLOCKS, TapeSpec, draw_bursts,
};
use crate::mpeg::Medium;

/// A sync block's data, bytes.
pub const SYNC_BYTES: usize = 77;
/// The transport stream a track holds, bytes.
pub const TRACK_BYTES: usize = VIDEO_BLOCKS * SYNC_BYTES;
/// The tracks the outer code is interleaved over: an ECC block.
pub const ECC_TRACKS: usize = 16;
/// The most tracks a burst runs over.
pub const BURST_TRACKS: usize = 16;
/// HDV's heads.
pub const HEADS: usize = 2;

/// The sync-block erasures an ECC block corrects.
pub const CORRECTABLE: usize = ECC_TRACKS * C2_ERASURES;

/// The tape's timing for a recording.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TapeFormat {
    /// Tracks in a DV frame's time: 12 on 50 Hz systems, 10 on 59.94.
    pub tracks_per_frame: usize,
    /// DV frames a second: 25 or 29.97.
    pub fps: f64,
}

impl TapeFormat {
    /// The tape of a recording at `frame_rate` (the coded pictures'): 50 Hz for 25 and 50
    /// frames/s, else 59.94 (23.976 goes on 59.94 too).
    pub fn new(frame_rate: Rational) -> TapeFormat {
        let fifty = (frame_rate.to_f64() / 25.0).fract() < 1e-6;
        let (tracks_per_frame, fps) = if fifty {
            (12, 25.0)
        } else {
            (10, Rational::NTSC_FRAME.to_f64())
        };
        TapeFormat {
            tracks_per_frame,
            fps,
        }
    }
}

/// The track (counted from the start of the recording) holding byte `byte` of the transport
/// stream.
pub fn track_of(byte: u64) -> u64 {
    byte / TRACK_BYTES as u64
}

/// The tracks transport stream packet (slot) `slot` is recorded on.
pub fn tracks_of_slot(slot: u64) -> Range<u64> {
    let start = slot * PACKET as u64;
    track_of(start)..track_of(start + PACKET as u64 - 1) + 1
}

/// An HDV recording on tape, played back for the MPEG engine.
pub struct TapeMedium {
    layout: TsLayout,
    spec: TapeSpec,
    format: TapeFormat,
    seeder: Seeder,
    clogs: Clogs,
    /// Erased sync blocks (in recording order, as [`SECTOR_BLOCKS`]) of the tracks that have any.
    erased: BTreeMap<u64, [bool; SECTOR_BLOCKS]>,
    /// The clogged frame times.
    clogged: BTreeMap<u64, Clog>,
    /// Frame times drawn so far.
    drawn: u64,
    /// The current ECC block and which of its data sync blocks are lost.
    block: Option<(u64, Vec<bool>)>,
    lost: u64,
    failed: u64,
}

impl TapeMedium {
    /// A recording of pictures timed in `time_base` on tape in condition `spec`.
    pub fn new(format: TapeFormat, spec: TapeSpec, time_base: Rational, seeder: &Seeder) -> Self {
        TapeMedium {
            layout: TsLayout::new(time_base),
            spec,
            format,
            seeder: *seeder,
            clogs: Clogs::new(&spec, HEADS, format.fps),
            erased: BTreeMap::new(),
            clogged: BTreeMap::new(),
            drawn: 0,
            block: None,
            lost: 0,
            failed: 0,
        }
    }

    /// Erases sync blocks `blocks` (in recording order, as [`SECTOR_BLOCKS`]) of track `track`,
    /// as well as what the tape's condition does: a burst put where a test wants it. Before the
    /// track plays.
    pub fn erase(&mut self, track: u64, blocks: Range<usize>) {
        self.erased.entry(track).or_insert([false; SECTOR_BLOCKS])[blocks].fill(true);
    }

    /// Transport stream packets lost so far.
    pub fn lost_packets(&self) -> u64 {
        self.lost
    }

    /// ECC blocks that failed so far.
    pub fn failed_blocks(&self) -> u64 {
        self.failed
    }

    /// Whether transport stream packet `slot` is lost.
    fn slot_lost(&mut self, slot: u64) -> bool {
        let start = slot * PACKET as u64;
        let first = start / SYNC_BYTES as u64;
        let last = (start + PACKET as u64 - 1) / SYNC_BYTES as u64;
        (first..=last).any(|d| self.data_block_lost(d))
    }

    /// Whether data sync block `d` (counted along the recording's video sectors) is lost.
    fn data_block_lost(&mut self, d: u64) -> bool {
        let track = d / VIDEO_BLOCKS as u64;
        let e = ECC_TRACKS as u64;
        let k = track / e;
        if self.block.as_ref().is_none_or(|(b, _)| *b != k) {
            let lost = self.resolve(k);
            self.block = Some((k, lost));
        }
        let lost = &self.block.as_ref().expect("resolved").1;
        lost[(track - k * e) as usize * VIDEO_BLOCKS + (d % VIDEO_BLOCKS as u64) as usize]
    }

    /// Plays back ECC block `k`: which of its data sync blocks are lost after correction.
    fn resolve(&mut self, k: u64) -> Vec<bool> {
        let e = ECC_TRACKS;
        let tpf = self.format.tracks_per_frame as u64;
        let tracks = k * e as u64..(k + 1) * e as u64;
        // Bursts run on forwards only: the block is complete once its last frame time is drawn.
        while self.drawn <= (tracks.end - 1) / tpf {
            self.draw(self.drawn);
            self.drawn += 1;
        }
        let none = [false; SECTOR_BLOCKS];
        let sectors: Vec<(bool, &[bool; SECTOR_BLOCKS])> = tracks
            .clone()
            .map(|t| {
                let clogged = self
                    .clogged
                    .get(&(t / tpf))
                    .is_some_and(|c| c.loses(t as usize, HEADS));
                (clogged, self.erased.get(&t).unwrap_or(&none))
            })
            .collect();
        let count: usize = sectors
            .iter()
            .map(|&(clogged, s)| {
                if clogged {
                    SECTOR_BLOCKS
                } else {
                    s.iter().filter(|&&b| b).count()
                }
            })
            .sum();
        let mut lost = vec![false; e * VIDEO_BLOCKS];
        if count > 0 && !(self.spec.ecc && count <= CORRECTABLE) {
            self.failed += 1;
            for (i, &(clogged, s)) in sectors.iter().enumerate() {
                for b in 0..VIDEO_BLOCKS {
                    lost[i * VIDEO_BLOCKS + b] = clogged || s[FIRST_VIDEO + b];
                }
            }
        }
        // What's played is done with.
        self.erased = self.erased.split_off(&tracks.end);
        self.clogged = self.clogged.split_off(&(tracks.end / tpf));
        lost
    }

    /// Draws frame time `f`'s clog and bursts.
    fn draw(&mut self, f: u64) {
        let clog = self.clogs.at(f, &self.seeder);
        if clog != Clog::None {
            self.clogged.insert(f, clog);
        }
        let tpf = self.format.tracks_per_frame;
        let bursts = draw_bursts(
            &self.spec,
            f,
            tpf,
            self.format.fps,
            BURST_TRACKS * SECTOR_BLOCKS,
            &self.seeder,
        );
        for b in bursts {
            let start = (f * tpf as u64 + b.track as u64) * SECTOR_BLOCKS as u64 + b.start as u64;
            for p in start..start + b.length as u64 {
                let sector = self
                    .erased
                    .entry(p / SECTOR_BLOCKS as u64)
                    .or_insert([false; SECTOR_BLOCKS]);
                sector[(p % SECTOR_BLOCKS as u64) as usize] = true;
            }
        }
    }
}

impl Medium for TapeMedium {
    fn read(&mut self, _: u64, packet: &RawPacket) -> Vec<Range<usize>> {
        let mut lost = Vec::new();
        for (range, slot) in self.layout.place(packet) {
            if self.slot_lost(slot) {
                self.lost += 1;
                lost.push(range);
            }
        }
        lost
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::graph::NodeId;

    fn seeder() -> Seeder {
        Seeder::new(3, NodeId(1))
    }

    fn i50() -> TapeFormat {
        TapeFormat::new(Rational::integer(25))
    }

    /// Plays `seconds` of 25 pictures a second at 1080's rate; returns the lost packets.
    fn play(medium: &mut TapeMedium, seconds: usize) -> u64 {
        let packet = RawPacket {
            data: vec![0; 125_000],
            pts: Some(0),
            dts: Some(0),
            duration: 1,
            keyframe: false,
        };
        for i in 0..25 * seconds {
            medium.read(i as u64, &packet);
        }
        medium.lost_packets()
    }

    #[test]
    fn the_tape_follows_the_frame_rate() {
        assert_eq!(i50().tracks_per_frame, 12);
        assert_eq!(TapeFormat::new(Rational::integer(50)).tracks_per_frame, 12);
        assert_eq!(TapeFormat::new(Rational::NTSC_FRAME).tracks_per_frame, 10);
        let film = TapeFormat::new(Rational::new(24_000, 1001));
        assert_eq!(film.tracks_per_frame, 10);
        assert_eq!((TRACK_BYTES, CORRECTABLE), (10_395, 176));
        assert_eq!(tracks_of_slot(0), 0..1);
        // Packet 55 runs from byte 10 340 into the second track.
        assert_eq!(tracks_of_slot(55), 0..2);
    }

    #[test]
    fn a_perfect_tape_loses_nothing() {
        let tb = Rational::new(1, 25);
        let mut m = TapeMedium::new(i50(), TapeSpec::default(), tb, &seeder());
        assert_eq!(play(&mut m, 2), 0);
    }

    #[test]
    fn the_outer_code_spans_sixteen_tracks() {
        let tb = Rational::new(1, 25);
        // 176 erasures spread over a block's 16 tracks are corrected …
        let mut m = TapeMedium::new(i50(), TapeSpec::default(), tb, &seeder());
        m.erase(16, 0..SECTOR_BLOCKS);
        m.erase(17, 0..27);
        assert_eq!(play(&mut m, 1), 0);
        // … one more and every erased sync block's packets are lost.
        let mut m = TapeMedium::new(i50(), TapeSpec::default(), tb, &seeder());
        m.erase(16, 0..SECTOR_BLOCKS);
        m.erase(17, 0..28);
        let lost = play(&mut m, 1);
        // The data blocks of track 16 and 26 of 17's: about 1 + (135 + 26) × 77 / 188 packets.
        assert!((66..=69).contains(&lost), "{lost}");
        assert_eq!(m.failed_blocks(), 1);
        // Without the correction, twelve erased sync blocks lose their packets.
        let raw = TapeSpec {
            ecc: false,
            ..TapeSpec::default()
        };
        let mut m = TapeMedium::new(i50(), raw, tb, &seeder());
        m.erase(5, FIRST_VIDEO..FIRST_VIDEO + 12);
        assert!((5..=7).contains(&play(&mut m, 1)));
    }

    #[test]
    fn a_clogged_head_breaks_the_block() {
        let spec = TapeSpec {
            clog: 0.5,
            clog_both: 0.0,
            ..TapeSpec::default()
        };
        let tb = Rational::new(1, 25);
        let mut m = TapeMedium::new(i50(), spec, tb, &seeder());
        let lost = play(&mut m, 8);
        // Every packet of half the tracks for about half the time: a quarter of the stream.
        let share = lost as f64 / m.layout.slots() as f64;
        assert!((0.1..0.4).contains(&share), "{share}");
    }

    #[test]
    fn errors_are_corrected_until_bursts_get_long() {
        let tb = Rational::new(1, 25);
        let short = TapeSpec {
            errors_per_s: 20.0,
            burst_blocks: 6.0,
            ..TapeSpec::default()
        };
        let mut m = TapeMedium::new(i50(), short, tb, &seeder());
        assert_eq!(play(&mut m, 4), 0);
        let long = TapeSpec {
            burst_blocks: 400.0,
            ..short
        };
        let mut m = TapeMedium::new(i50(), long, tb, &seeder());
        assert!(play(&mut m, 4) > 0);
        // Drawn per frame time: the same seed, the same losses.
        let mut again = TapeMedium::new(i50(), long, tb, &seeder());
        assert_eq!(play(&mut again, 4), m.lost_packets());
    }
}
