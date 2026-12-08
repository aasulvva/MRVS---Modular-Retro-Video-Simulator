//! Soft 2:3 pulldown, as film is put on an NTSC DVD.
//!
//! The 23.976 frames/s film is coded as progressive pictures, but the stream says 29.97
//! frames/s and is not a progressive sequence: each picture is flagged `progressive_frame` and
//! carries `top_field_first` and `repeat_first_field` in the cadence (1,1) (0,0) (0,1) (1,0) by
//! display order. The player shows the pictures for 3, 2, 3, 2 fields, top field first: 2:3
//! pulldown, done by the player, with only 24 pictures a second to code.
//!
//! FFmpeg's `mpeg2video` codes 23.976 frames/s progressive streams, which this module patches:
//! the sequence header's `frame_rate_code` (1 → 4), the sequence extension's
//! `progressive_sequence` (1 → 0), and every picture coding extension. Timestamps move to a
//! field time base (1001/60000 s), where picture `k` starts at field ⌈5k/2⌉.

use mrvs_core::Rational;
use mrvs_core::signal::RawPacket;

use super::es::{
    self, EXTENSION, PICTURE, PICTURE_CODING_EXTENSION, PictureCodingExtension, SEQUENCE_EXTENSION,
    SEQUENCE_HEADER, SequenceExtension, SequenceHeader,
};

/// The stream's time base after pulldown: one field.
pub const FIELD_TIME_BASE: Rational = Rational::new(1001, 60000);
/// `frame_rate_code` of 29.97 frames/s.
pub const NTSC_RATE_CODE: u8 = 4;

/// `(top_field_first, repeat_first_field)` of the picture displayed `k`-th. Starting with three
/// fields from the top matches the 2:3 phase of `mrvs_video`'s per-field rate conversion.
pub const fn cadence(k: i64) -> (bool, bool) {
    match k.rem_euclid(4) {
        0 => (true, true),
        1 => (false, false),
        2 => (false, true),
        _ => (true, false),
    }
}

/// The field picture `k` starts at: ⌈5k/2⌉ (0, 3, 5, 8, 10, …).
pub const fn field_of(k: i64) -> i64 {
    (5 * k + 1).div_euclid(2)
}

/// The picture shown at field `f` (the inverse of [`field_of`] at picture starts).
pub const fn picture_at(f: i64) -> i64 {
    (2 * f).div_euclid(5)
}

/// Patches one packet of a 23.976p stream (timestamps in frames) to soft pulldown, in place.
pub fn patch(packet: &mut RawPacket) {
    let data = &mut packet.data;
    let codes = es::start_codes(data);
    // Packets hold one picture each; its display index is the packet's pts.
    let k = packet.pts.unwrap_or(0);
    let mut in_picture = false;
    for sc in codes {
        match sc.code {
            SEQUENCE_HEADER => {
                SequenceHeader::set_frame_rate_code(data, sc, NTSC_RATE_CODE);
                in_picture = false;
            }
            EXTENSION => match es::extension_id(data, sc) {
                SEQUENCE_EXTENSION if !in_picture => {
                    SequenceExtension::set_progressive_sequence(data, sc, false);
                }
                PICTURE_CODING_EXTENSION if in_picture => {
                    let (tff, rff) = cadence(k);
                    PictureCodingExtension::set_fields(data, sc, true, tff, rff);
                }
                _ => {}
            },
            PICTURE => in_picture = true,
            es::GROUP => in_picture = false,
            _ => {}
        }
    }
    let (_, rff) = cadence(k);
    packet.pts = packet.pts.map(field_of);
    packet.dts = packet.dts.map(field_of);
    packet.duration = if rff { 3 } else { 2 };
}

/// Patches one packet of a progressive stream to progressive segmented frames (PsF), in place:
/// an interlaced sequence (`progressive_sequence` 0) whose pictures are each flagged
/// `progressive_frame`, top field first, with no field repeated. The pictures and timing stay.
pub fn patch_psf(packet: &mut RawPacket) {
    let data = &mut packet.data;
    let mut in_picture = false;
    for sc in es::start_codes(data) {
        match sc.code {
            SEQUENCE_HEADER | es::GROUP => in_picture = false,
            PICTURE => in_picture = true,
            EXTENSION => match es::extension_id(data, sc) {
                SEQUENCE_EXTENSION if !in_picture => {
                    SequenceExtension::set_progressive_sequence(data, sc, false);
                }
                PICTURE_CODING_EXTENSION if in_picture => {
                    PictureCodingExtension::set_fields(data, sc, true, true, false);
                }
                _ => {}
            },
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cadence_is_2_3() {
        let starts: Vec<i64> = (0..6).map(field_of).collect();
        assert_eq!(starts, vec![0, 3, 5, 8, 10, 13]);
        for k in -4..20 {
            let (_, rff) = cadence(k);
            assert_eq!(
                field_of(k + 1) - field_of(k),
                if rff { 3 } else { 2 },
                "{k}"
            );
            assert_eq!(picture_at(field_of(k)), k);
            // Fields alternate: a picture starts on the parity after the last one's last field.
            let (tff, _) = cadence(k);
            assert_eq!(
                tff,
                field_of(k) % 2 == 0,
                "{k}: top fields are the even ones"
            );
        }
        assert_eq!(field_of(-1), -2);
    }
}
