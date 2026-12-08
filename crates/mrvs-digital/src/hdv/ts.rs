//! The transport stream an HDV recorder writes, as far as the tape needs it: which 188-byte
//! packet (slot) each byte of a coded picture travels in.
//!
//! Each picture is one PES packet: a 9-byte header with its timestamps (PTS and DTS for
//! reference pictures, 10 bytes; PTS alone for B-pictures, 5), then the picture, cut into the
//! 184-byte payloads of consecutive video packets; the last is stuffed (with an adaptation
//! field) to the end. Between them go the other packets at their rates, by the time recorded so
//! far: MPEG-1 Layer II audio at 384 kbit/s (a 1152-byte frame each 24 ms in its own PES
//! packet, 7 packets) and the PAT and PMT ten times a second each. HDV's private auxiliary
//! streams and the PCR are left out.

use std::ops::Range;

use mrvs_core::Rational;
use mrvs_core::signal::RawPacket;

/// A transport stream packet, bytes.
pub const PACKET: usize = 188;
/// Its payload without an adaptation field, bytes.
pub const PAYLOAD: usize = 184;
/// A PES header without timestamps, bytes.
pub const PES_HEADER: usize = 9;
/// PTS and DTS, bytes (PTS alone: 5).
pub const PTS_DTS: usize = 10;
/// Audio packets a second: a 7-packet PES each 24 ms (1152 bytes + a 14-byte header).
pub const AUDIO_PACKETS_PER_SECOND: f64 = 7.0 / 0.024;
/// PAT and PMT packets a second.
pub const PSI_PACKETS_PER_SECOND: f64 = 20.0;

/// Where a recording's pictures go in its transport stream.
#[derive(Debug, Clone)]
pub struct TsLayout {
    time_base: Rational,
    /// The next free slot.
    next: u64,
    /// Other packets owed, by the time recorded.
    other_due: f64,
}

impl TsLayout {
    /// A layout for pictures timed in `time_base`.
    pub fn new(time_base: Rational) -> TsLayout {
        TsLayout {
            time_base,
            next: 0,
            other_due: 0.0,
        }
    }

    /// Slots used so far.
    pub fn slots(&self) -> u64 {
        self.next
    }

    /// Places one coded picture (in coded order): each byte range of it with its slot.
    pub fn place(&mut self, packet: &RawPacket) -> Vec<(Range<usize>, u64)> {
        let duration = packet.duration as f64 * self.time_base.to_f64();
        self.other_due += duration * (AUDIO_PACKETS_PER_SECOND + PSI_PACKETS_PER_SECOND);
        // B-pictures are shown as decoded: no DTS.
        let stamps = if packet.dts.is_some() && packet.dts != packet.pts {
            PTS_DTS
        } else {
            PTS_DTS / 2
        };
        let mut out = Vec::with_capacity(packet.data.len() / PAYLOAD + 1);
        let mut room = PAYLOAD - PES_HEADER - stamps;
        let mut at = 0;
        while at < packet.data.len() {
            while self.other_due >= 1.0 {
                self.next += 1;
                self.other_due -= 1.0;
            }
            let take = room.min(packet.data.len() - at);
            out.push((at..at + take, self.next));
            self.next += 1;
            at += take;
            room = PAYLOAD;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(len: usize, pts: i64, dts: i64) -> RawPacket {
        RawPacket {
            data: vec![0; len],
            pts: Some(pts),
            dts: Some(dts),
            duration: 1,
            keyframe: false,
        }
    }

    #[test]
    fn a_picture_fills_consecutive_payloads_after_its_header() {
        let mut ts = TsLayout::new(Rational::new(1, 1_000_000));
        let r = ts.place(&packet(500, 1, 0));
        assert_eq!(r, vec![(0..165, 0), (165..349, 1), (349..500, 2)]);
        // A B-picture's header has its PTS alone; the next picture starts a new packet.
        let b = ts.place(&packet(200, 1, 1));
        assert_eq!(b, vec![(0..170, 3), (170..200, 4)]);
        assert_eq!(ts.slots(), 5);
    }

    #[test]
    fn audio_and_tables_take_their_share() {
        // A second of 25 pictures at 25 Mbit/s.
        let mut ts = TsLayout::new(Rational::new(1, 25));
        let mut video = 0;
        for _ in 0..25 {
            video += ts.place(&packet(125_000, 1, 0)).len() as u64;
        }
        let other = ts.slots() - video;
        let want = AUDIO_PACKETS_PER_SECOND + PSI_PACKETS_PER_SECOND;
        assert!((other as f64 - want).abs() <= 1.0, "{other} vs {want}");
        // The stream comes to about 26 Mbit/s.
        let rate = ts.slots() as f64 * PACKET as f64 * 8.0;
        assert!((25.9e6..26.3e6).contains(&rate), "{rate}");
    }
}
