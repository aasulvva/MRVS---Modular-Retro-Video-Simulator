//! Where a title's coded pictures sit in the disc's sectors, as FFmpeg's `dvd` muxer lays them
//! out.
//!
//! Each GOP is a VOBU that starts with a navigation pack. Video goes in 2048-byte packs: a
//! 14-byte pack header and a 9-byte PES header, plus 10 bytes of PTS and DTS when a picture
//! starts in the pack. The audio's packs (a fixed 192 kbit/s AC-3 track: the video is all the
//! MRVS graph carries, but a disc's sectors are shared) are interleaved between video packs as
//! the audio's time comes.

use std::ops::Range;

use mrvs_core::Rational;
use mrvs_core::signal::RawPacket;

use crate::formats::dvd::SECTOR_BYTES;

/// A pack header, bytes.
pub const PACK_HEADER: usize = 14;
/// A PES header without timestamps, bytes.
pub const PES_HEADER: usize = 9;
/// PTS and DTS in a PES header, bytes.
pub const PTS_DTS: usize = 10;
/// The audio track's rate, bytes a second (192 kbit/s AC-3).
pub const AUDIO_BYTES_PER_S: f64 = 24_000.0;
/// An audio pack's payload: pack and PES headers, a PTS and the 4-byte AC-3 substream header.
pub const AUDIO_PAYLOAD: f64 = (SECTOR_BYTES - PACK_HEADER - PES_HEADER - 5 - 4) as f64;

/// Lays out the stream's packets in sectors, in coded order.
#[derive(Debug, Clone)]
pub struct Layout {
    time_base: Rational,
    /// Bytes a second of audio interleaved.
    audio: f64,
    /// The next unused sector, from the title's start.
    next: u64,
    /// The open video pack: its sector and the payload room left.
    open: Option<(u64, usize)>,
    /// Audio bytes due but not yet written.
    audio_due: f64,
}

impl Layout {
    /// A layout for packets timed in `time_base`, with the usual audio track.
    pub fn new(time_base: Rational) -> Layout {
        Layout::with_audio(time_base, AUDIO_BYTES_PER_S)
    }

    /// A layout with `audio` bytes a second of audio (0: video alone, as MRVS's own `.vob`).
    pub fn with_audio(time_base: Rational, audio: f64) -> Layout {
        Layout {
            time_base,
            audio,
            next: 0,
            open: None,
            audio_due: 0.0,
        }
    }

    /// Sectors used so far.
    pub fn sectors(&self) -> u64 {
        self.next
    }

    /// Places one coded picture: each byte range of it with the sector it is in.
    pub fn place(&mut self, packet: &RawPacket) -> Vec<(Range<usize>, u64)> {
        if packet.keyframe {
            // A new VOBU: the last pack is padded out and a navigation pack starts it.
            self.open = None;
            self.next += 1;
        }
        self.audio_due += packet.duration as f64 * self.time_base.to_f64() * self.audio;
        let mut out = Vec::new();
        let mut at = 0;
        let mut starting = true;
        while at < packet.data.len() {
            let (sector, mut room) = match self.open {
                Some((sector, room)) if starting => {
                    // The picture's own PES packet, with timestamps, within the open pack.
                    (sector, room.saturating_sub(PES_HEADER + PTS_DTS))
                }
                Some(open) => open,
                None => (0, 0),
            };
            if room == 0 {
                while self.audio_due >= AUDIO_PAYLOAD {
                    self.next += 1;
                    self.audio_due -= AUDIO_PAYLOAD;
                }
                let sector = self.next;
                self.next += 1;
                let room =
                    SECTOR_BYTES - PACK_HEADER - PES_HEADER - if starting { PTS_DTS } else { 0 };
                self.open = Some((sector, room));
                starting = false;
                continue;
            }
            starting = false;
            let take = room.min(packet.data.len() - at);
            out.push((at..at + take, sector));
            at += take;
            room -= take;
            self.open = Some((sector, room));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(len: usize, keyframe: bool) -> RawPacket {
        RawPacket {
            data: vec![0; len],
            pts: Some(0),
            dts: Some(0),
            duration: 1,
            keyframe,
        }
    }

    #[test]
    fn pictures_fill_packs_after_a_nav_pack() {
        let mut layout = Layout::with_audio(Rational::new(1, 25), 0.0);
        // NAV pack in sector 0, then the I-picture from sector 1.
        let first = layout.place(&packet(5000, true));
        assert_eq!(first, vec![(0..2015, 1), (2015..4040, 2), (4040..5000, 3)]);
        // A P-picture continues the open pack after its own PES header.
        let room = 2025 - 960 - 19;
        let second = layout.place(&packet(3000, false));
        assert_eq!(second, vec![(0..room, 3), (room..3000, 4)]);
        // The next GOP pads the pack and starts with a NAV pack.
        assert_eq!(layout.place(&packet(10, true)), vec![(0..10, 6)]);
        assert_eq!(layout.sectors(), 7);
    }

    #[test]
    fn audio_packs_come_between_video_packs() {
        let mut layout = Layout::new(Rational::new(1, 25));
        let mut sectors = 0;
        for i in 0..250 {
            sectors = layout.place(&packet(20_000, i % 12 == 0)).last().unwrap().1;
        }
        // 10 s: 5 MB of video in 2025-byte packs, 21 NAV packs, 240 kB of audio.
        let video = (250.0 * 20_000.0 / 2025.0) as u64;
        let audio = (10.0 * AUDIO_BYTES_PER_S / AUDIO_PAYLOAD) as u64;
        let expected = video + audio + 21;
        assert!(sectors.abs_diff(expected) < 30, "{sectors} {expected}");
    }
}
