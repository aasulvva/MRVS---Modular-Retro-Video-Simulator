//! Where a title's coded pictures sit in the disc's sectors, as FFmpeg's `dvd`, `vcd` and
//! `svcd` muxers lay them out ([`PackFormat`]).
//!
//! - **DVD**: each GOP is a VOBU that starts with a navigation pack. Video goes in 2048-byte
//!   packs: a 14-byte pack header and a 9-byte PES header, plus 10 bytes of PTS and DTS when a
//!   picture starts in the pack (each picture its own PES packet).
//! - **Video CD**: 2324-byte Mode 2 Form 2 sectors, each one pack with a 12-byte MPEG-1 pack
//!   header and one PES packet: 7 bytes of header, 16 with PTS and DTS when a picture starts in
//!   it. The disc plays 75 sectors a second: the muxer fills those the video and audio don't
//!   with empty sectors, so by each picture's start at least that many have gone. A
//!   system-header pack and the buffer's preload come first.
//! - **Super Video CD**: the same sectors with a 14-byte MPEG-2 pack header and one PES packet
//!   each: 10 bytes of header, 20 when a picture starts in it. FFmpeg's `svcd` muxer keeps no
//!   sector rate, so there are no empty sectors; a system-header pack comes first.
//!
//! The audio's packs (a fixed track, AC-3 at 192 kbit/s on a DVD, MP2 at 224 kbit/s on a CD:
//! the video is all the MRVS graph carries, but a disc's sectors are shared) are interleaved
//! between video packs as the audio's time comes.

use std::ops::Range;

use mrvs_core::Rational;
use mrvs_core::signal::RawPacket;

use crate::formats::dvd::SECTOR_BYTES;

/// A DVD pack header, bytes.
pub const PACK_HEADER: usize = 14;
/// A DVD PES header without timestamps, bytes.
pub const PES_HEADER: usize = 9;
/// PTS and DTS in a PES header, bytes.
pub const PTS_DTS: usize = 10;
/// The DVD's audio track's rate, bytes a second (192 kbit/s AC-3).
pub const AUDIO_BYTES_PER_S: f64 = 24_000.0;
/// A DVD audio pack's payload: pack and PES headers, a PTS and the 4-byte AC-3 substream
/// header.
pub const AUDIO_PAYLOAD: f64 = (SECTOR_BYTES - PACK_HEADER - PES_HEADER - 5 - 4) as f64;

/// A Mode 2 Form 2 sector's user data, bytes: one pack.
pub const CD_SECTOR_BYTES: usize = 2324;

/// How a muxer packs a stream into sectors.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PackFormat {
    /// A pack (a sector), bytes.
    pub pack: usize,
    /// Its pack header.
    pub pack_header: usize,
    /// A PES header without timestamps.
    pub pes_header: usize,
    /// What PTS and DTS add to it.
    pub pts_dts: usize,
    /// Whether each picture is its own PES packet (a new header in the open pack), else one PES
    /// packet a pack, stamped when a picture starts in it.
    pub pes_per_picture: bool,
    /// A navigation pack starts each GOP.
    pub nav_packs: bool,
    /// Sectors before the first video pack.
    pub lead_in: u64,
    /// The audio track: bytes a second, and an audio pack's payload.
    pub audio_bytes_per_s: f64,
    pub audio_payload: f64,
    /// A constant sector rate the muxer keeps up with empty sectors (0: none).
    pub sectors_per_second: f64,
}

/// A DVD's VOB, as FFmpeg's `dvd` muxer writes it.
pub const DVD: PackFormat = PackFormat {
    pack: SECTOR_BYTES,
    pack_header: PACK_HEADER,
    pes_header: PES_HEADER,
    pts_dts: PTS_DTS,
    pes_per_picture: true,
    nav_packs: true,
    lead_in: 0,
    audio_bytes_per_s: AUDIO_BYTES_PER_S,
    audio_payload: AUDIO_PAYLOAD,
    sectors_per_second: 0.0,
};

/// A Video CD's MPEG-1 program stream, as FFmpeg's `vcd` muxer writes it: the system-header
/// pack and six packs of the buffer's preload; MP2 audio at 224 kbit/s in packs with a PTS and
/// the 20 bytes of padding the White Book asks for.
pub const VCD: PackFormat = PackFormat {
    pack: CD_SECTOR_BYTES,
    pack_header: 12,
    pes_header: 7,
    pts_dts: 9,
    pes_per_picture: false,
    nav_packs: false,
    lead_in: 7,
    audio_bytes_per_s: 28_000.0,
    audio_payload: (CD_SECTOR_BYTES - 12 - 6 - 5 - 20) as f64,
    sectors_per_second: 75.0,
};

/// A Super Video CD's MPEG-2 program stream, as FFmpeg's `svcd` muxer writes it: the
/// system-header pack first; MP2 audio at 224 kbit/s in packs with a PTS.
pub const SVCD: PackFormat = PackFormat {
    pack: CD_SECTOR_BYTES,
    pack_header: 14,
    pes_header: 10,
    pts_dts: 10,
    pes_per_picture: false,
    nav_packs: false,
    lead_in: 1,
    audio_bytes_per_s: 28_000.0,
    audio_payload: (CD_SECTOR_BYTES - 14 - 9 - 5) as f64,
    sectors_per_second: 0.0,
};

/// Lays out the stream's packets in sectors, in coded order.
#[derive(Debug, Clone)]
pub struct Layout {
    format: &'static PackFormat,
    time_base: Rational,
    /// Bytes a second of audio interleaved.
    audio: f64,
    /// The next unused sector, from the title's start.
    next: u64,
    /// The open video pack: its sector and the payload room left.
    open: Option<(u64, usize)>,
    /// Whether the open pack's PES header has its timestamps (one PES packet a pack).
    stamped: bool,
    /// Audio bytes due but not yet written.
    audio_due: f64,
    /// The time of the next picture's start, seconds.
    elapsed: f64,
}

impl Layout {
    /// A DVD layout for packets timed in `time_base`, with the usual audio track.
    pub fn new(time_base: Rational) -> Layout {
        Layout::with_audio(time_base, AUDIO_BYTES_PER_S)
    }

    /// A DVD layout with `audio` bytes a second of audio (0: video alone, as MRVS's own
    /// `.vob`).
    pub fn with_audio(time_base: Rational, audio: f64) -> Layout {
        Layout::of(&DVD, time_base, audio)
    }

    /// A layout in `format` with `audio` bytes a second of audio. (On a CD the muxer fills the
    /// audio's sectors with empty ones when there is no audio: pass the format's rate.)
    pub fn of(format: &'static PackFormat, time_base: Rational, audio: f64) -> Layout {
        Layout {
            format,
            time_base,
            audio,
            next: format.lead_in,
            open: None,
            stamped: false,
            audio_due: 0.0,
            elapsed: 0.0,
        }
    }

    /// Sectors used so far.
    pub fn sectors(&self) -> u64 {
        self.next
    }

    /// Places one coded picture: each byte range of it with the sector it is in.
    pub fn place(&mut self, packet: &RawPacket) -> Vec<(Range<usize>, u64)> {
        let f = self.format;
        if packet.keyframe && f.nav_packs {
            // A new VOBU: the last pack is padded out and a navigation pack starts it.
            self.open = None;
            self.next += 1;
        }
        if f.sectors_per_second > 0.0 {
            // Empty sectors keep the disc's rate.
            let due = f.lead_in + (self.elapsed * f.sectors_per_second) as u64;
            self.next = self.next.max(due);
        }
        let duration = packet.duration as f64 * self.time_base.to_f64();
        self.elapsed += duration;
        self.audio_due += duration * self.audio;
        let mut out = Vec::new();
        let mut at = 0;
        let mut starting = true;
        while at < packet.data.len() {
            let (sector, mut room) = match self.open {
                Some((sector, room)) if starting && f.pes_per_picture => {
                    // The picture's own PES packet, with timestamps, within the open pack.
                    (sector, room.saturating_sub(f.pes_header + f.pts_dts))
                }
                Some((sector, room)) if starting && !self.stamped => {
                    // The pack's PES header takes the picture's timestamps.
                    self.stamped = true;
                    (sector, room.saturating_sub(f.pts_dts))
                }
                Some(open) => open,
                None => (0, 0),
            };
            if room == 0 {
                while self.audio_due >= f.audio_payload {
                    self.next += 1;
                    self.audio_due -= f.audio_payload;
                }
                let sector = self.next;
                self.next += 1;
                let room =
                    f.pack - f.pack_header - f.pes_header - if starting { f.pts_dts } else { 0 };
                self.open = Some((sector, room));
                self.stamped = starting;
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

    #[test]
    fn a_vcd_pack_is_one_pes_packet() {
        let mut layout = Layout::of(&VCD, Rational::new(1, 25), 0.0);
        // After the lead-in, 2296 bytes in a stamped pack, then 2305 in each.
        let first = layout.place(&packet(5000, true));
        assert_eq!(first, vec![(0..2296, 7), (2296..4601, 8), (4601..5000, 9)]);
        // A picture starting in the open pack stamps it: 9 bytes less room.
        let room = 2305 - 399 - 9;
        let second = layout.place(&packet(3000, false));
        assert_eq!(second, vec![(0..room, 9), (room..3000, 10)]);
        // The next stamps pack 10 (opened by the last picture's tail); one after it, in the
        // same pack, finds it stamped.
        let left = 2305 - (3000 - room) - 9 - 10;
        assert_eq!(layout.place(&packet(10, false)), vec![(0..10, 10)]);
        assert_eq!(layout.place(&packet(3000, false))[0], (0..left, 10));
    }
}
