//! The MPEG-1/MPEG-2 video elementary stream (ISO/IEC 11172-2, 13818-2): its start codes and
//! the header fields MRVS reads or rewrites.
//!
//! A stream is a series of units, each starting with the start code prefix `00 00 01` and a code
//! byte. MPEG video has no emulation prevention: the prefix never occurs inside a unit, so
//! units are found by scanning for it. Fields are read and written at their bit positions
//! after the code byte, big-endian, as the standard lays them out.

/// `picture_start_code`.
pub const PICTURE: u8 = 0x00;
/// The last slice start code (slices are `0x01..=0xAF`).
pub const LAST_SLICE: u8 = 0xAF;
pub const USER_DATA: u8 = 0xB2;
pub const SEQUENCE_HEADER: u8 = 0xB3;
pub const EXTENSION: u8 = 0xB5;
pub const SEQUENCE_END: u8 = 0xB7;
pub const GROUP: u8 = 0xB8;

/// Extension IDs (the first four bits after [`EXTENSION`]).
pub const SEQUENCE_EXTENSION: u8 = 1;
pub const SEQUENCE_DISPLAY_EXTENSION: u8 = 2;
pub const PICTURE_CODING_EXTENSION: u8 = 8;

/// `profile_and_level_indication` of Main Profile at Main Level.
pub const MP_AT_ML: u8 = 0x48;
/// `profile_and_level_indication` of Main Profile at High-1440 Level.
pub const MP_AT_H14: u8 = 0x46;
/// `profile_and_level_indication` of Main Profile at High Level.
pub const MP_AT_HL: u8 = 0x44;

/// A start code: where its `00 00 01` prefix is and its code byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StartCode {
    pub pos: usize,
    pub code: u8,
}

impl StartCode {
    /// Where the unit's fields start (after the code byte).
    pub const fn body(self) -> usize {
        self.pos + 4
    }
}

/// Every start code in `data`, in order.
pub fn start_codes(data: &[u8]) -> Vec<StartCode> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 3 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            out.push(StartCode {
                pos: i,
                code: data[i + 3],
            });
            i += 4;
        } else if data[i + 2] > 1 {
            i += 3;
        } else {
            i += 1;
        }
    }
    out
}

/// `n` (≤ 32) bits at bit `bit` after byte `at`; bits past the end read as 0.
pub fn get(data: &[u8], at: usize, bit: usize, n: usize) -> u32 {
    debug_assert!(n <= 32);
    let mut v = 0u64;
    for k in 0..n {
        let b = bit + k;
        let byte = data.get(at + b / 8).copied().unwrap_or(0);
        v = (v << 1) | u64::from((byte >> (7 - b % 8)) & 1);
    }
    v as u32
}

/// Writes `n` (≤ 32) bits of `value` at bit `bit` after byte `at`.
pub fn set(data: &mut [u8], at: usize, bit: usize, n: usize, value: u32) {
    debug_assert!(n <= 32);
    for k in 0..n {
        let b = bit + k;
        let mask = 1u8 << (7 - b % 8);
        let on = (value >> (n - 1 - k)) & 1 == 1;
        let byte = &mut data[at + b / 8];
        if on {
            *byte |= mask;
        } else {
            *byte &= !mask;
        }
    }
}

/// The extension ID of an [`EXTENSION`] unit.
pub fn extension_id(data: &[u8], sc: StartCode) -> u8 {
    get(data, sc.body(), 0, 4) as u8
}

/// `sequence_header()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SequenceHeader {
    pub width: u32,
    pub height: u32,
    /// `aspect_ratio_information`: 1 square samples, 2 4:3, 3 16:9, 4 2.21:1.
    pub aspect: u8,
    pub frame_rate_code: u8,
    /// `bit_rate_value`, in 400 bit/s (0x3FFFF: variable, unspecified).
    pub bit_rate: u32,
    /// `vbv_buffer_size_value`, in 16 384 bits.
    pub vbv_buffer: u32,
    /// `constrained_parameters_flag` (MPEG-1; 0 in MPEG-2).
    pub constrained: bool,
}

/// The bit offset of `frame_rate_code` in a sequence header.
const FRAME_RATE_BIT: usize = 28;

impl SequenceHeader {
    pub fn read(data: &[u8], sc: StartCode) -> SequenceHeader {
        let at = sc.body();
        SequenceHeader {
            width: get(data, at, 0, 12),
            height: get(data, at, 12, 12),
            aspect: get(data, at, 24, 4) as u8,
            frame_rate_code: get(data, at, FRAME_RATE_BIT, 4) as u8,
            bit_rate: get(data, at, 32, 18),
            vbv_buffer: get(data, at, 51, 10),
            constrained: get(data, at, 61, 1) == 1,
        }
    }

    pub fn set_frame_rate_code(data: &mut [u8], sc: StartCode, code: u8) {
        set(data, sc.body(), FRAME_RATE_BIT, 4, u32::from(code));
    }
}

/// The frame rate of a `frame_rate_code`, as (numerator, denominator).
pub const fn frame_rate(code: u8) -> Option<(i64, i64)> {
    match code {
        1 => Some((24000, 1001)),
        2 => Some((24, 1)),
        3 => Some((25, 1)),
        4 => Some((30000, 1001)),
        5 => Some((30, 1)),
        6 => Some((50, 1)),
        7 => Some((60000, 1001)),
        8 => Some((60, 1)),
        _ => None,
    }
}

/// `sequence_extension()` (MPEG-2 only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SequenceExtension {
    pub profile_level: u8,
    pub progressive_sequence: bool,
    /// 1 4:2:0, 2 4:2:2, 3 4:4:4.
    pub chroma_format: u8,
    /// High bits of `bit_rate_value`, << 18.
    pub bit_rate_ext: u32,
    /// High bits of `vbv_buffer_size_value`, << 10.
    pub vbv_buffer_ext: u32,
    pub low_delay: bool,
}

const PROGRESSIVE_SEQUENCE_BIT: usize = 12;

impl SequenceExtension {
    pub fn read(data: &[u8], sc: StartCode) -> SequenceExtension {
        let at = sc.body();
        SequenceExtension {
            profile_level: get(data, at, 4, 8) as u8,
            progressive_sequence: get(data, at, PROGRESSIVE_SEQUENCE_BIT, 1) == 1,
            chroma_format: get(data, at, 13, 2) as u8,
            bit_rate_ext: get(data, at, 19, 12),
            vbv_buffer_ext: get(data, at, 32, 8),
            low_delay: get(data, at, 40, 1) == 1,
        }
    }

    pub fn set_progressive_sequence(data: &mut [u8], sc: StartCode, progressive: bool) {
        set(
            data,
            sc.body(),
            PROGRESSIVE_SEQUENCE_BIT,
            1,
            u32::from(progressive),
        );
    }
}

/// `group_of_pictures_header()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GopHeader {
    pub closed: bool,
    pub broken_link: bool,
}

impl GopHeader {
    pub fn read(data: &[u8], sc: StartCode) -> GopHeader {
        let at = sc.body();
        GopHeader {
            closed: get(data, at, 25, 1) == 1,
            broken_link: get(data, at, 26, 1) == 1,
        }
    }
}

/// `picture_coding_type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PictureType {
    I,
    P,
    B,
    /// D-pictures (MPEG-1) and reserved values.
    Other(u8),
}

impl PictureType {
    pub const fn is_reference(self) -> bool {
        matches!(self, PictureType::I | PictureType::P)
    }
}

/// `picture_header()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PictureHeader {
    pub temporal_reference: u32,
    pub coding_type: PictureType,
}

impl PictureHeader {
    pub fn read(data: &[u8], sc: StartCode) -> PictureHeader {
        let at = sc.body();
        PictureHeader {
            temporal_reference: get(data, at, 0, 10),
            coding_type: match get(data, at, 10, 3) {
                1 => PictureType::I,
                2 => PictureType::P,
                3 => PictureType::B,
                t => PictureType::Other(t as u8),
            },
        }
    }
}

/// `picture_coding_extension()`: the fields about fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PictureCodingExtension {
    /// 1 top field, 2 bottom field, 3 frame.
    pub picture_structure: u8,
    pub top_field_first: bool,
    pub repeat_first_field: bool,
    pub progressive_frame: bool,
}

const PICTURE_STRUCTURE_BIT: usize = 22;
const TOP_FIELD_FIRST_BIT: usize = 24;
const REPEAT_FIRST_FIELD_BIT: usize = 30;
const CHROMA_420_TYPE_BIT: usize = 31;
const PROGRESSIVE_FRAME_BIT: usize = 32;

impl PictureCodingExtension {
    pub fn read(data: &[u8], sc: StartCode) -> PictureCodingExtension {
        let at = sc.body();
        PictureCodingExtension {
            picture_structure: get(data, at, PICTURE_STRUCTURE_BIT, 2) as u8,
            top_field_first: get(data, at, TOP_FIELD_FIRST_BIT, 1) == 1,
            repeat_first_field: get(data, at, REPEAT_FIRST_FIELD_BIT, 1) == 1,
            progressive_frame: get(data, at, PROGRESSIVE_FRAME_BIT, 1) == 1,
        }
    }

    /// Rewrites the field flags of a frame picture: `progressive_frame` (and `chroma_420_type`,
    /// which must equal it in 4:2:0), `top_field_first` and `repeat_first_field`.
    pub fn set_fields(data: &mut [u8], sc: StartCode, progressive: bool, tff: bool, rff: bool) {
        let at = sc.body();
        set(data, at, TOP_FIELD_FIRST_BIT, 1, u32::from(tff));
        set(data, at, REPEAT_FIRST_FIELD_BIT, 1, u32::from(rff));
        set(data, at, CHROMA_420_TYPE_BIT, 1, u32::from(progressive));
        set(data, at, PROGRESSIVE_FRAME_BIT, 1, u32::from(progressive));
    }

    /// The fields this picture is displayed for, in a non-progressive sequence: two per frame
    /// picture, three with `repeat_first_field`, one for a field picture.
    pub const fn fields(self) -> u32 {
        match (self.picture_structure, self.repeat_first_field) {
            (3, true) => 3,
            (3, false) => 2,
            _ => 1,
        }
    }
}

/// One coded picture in a stream: its headers and its share of the bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Picture {
    /// Where its headers start: the sequence or GOP header before it, if any, else the
    /// picture header.
    pub start: usize,
    /// Bytes up to the next picture's `start` (or the end).
    pub len: usize,
    pub header: PictureHeader,
    pub extension: Option<PictureCodingExtension>,
    /// The GOP it belongs to (counting from 0), and whether it starts it.
    pub gop: usize,
    pub gop_start: bool,
    /// The GOP header in force, if any has been seen.
    pub gop_header: Option<GopHeader>,
    /// The sequence header and extension in force.
    pub sequence: Option<SequenceHeader>,
    pub sequence_extension: Option<SequenceExtension>,
}

impl Picture {
    /// The fields it is displayed for: 2 in a progressive sequence (or MPEG-1), else as its
    /// coding extension says.
    pub fn fields(&self) -> u32 {
        match (self.sequence_extension, self.extension) {
            (Some(x), Some(e)) if !x.progressive_sequence => e.fields(),
            _ => 2,
        }
    }
}

/// Every picture of a stream (or of one packet), in coded order.
pub fn pictures(data: &[u8]) -> Vec<Picture> {
    let codes = start_codes(data);
    let mut out: Vec<Picture> = Vec::new();
    let mut sequence = None;
    let mut sequence_extension = None;
    let mut gop_header = None;
    // Where the headers before the next picture start.
    let mut pending: Option<usize> = None;
    let mut new_gop = false;
    let mut gop = 0usize;
    // Whether the last header seen belongs to a picture (so extensions are its).
    let mut in_picture = false;
    for sc in codes {
        match sc.code {
            SEQUENCE_HEADER => {
                sequence = Some(SequenceHeader::read(data, sc));
                pending.get_or_insert(sc.pos);
                in_picture = false;
            }
            GROUP => {
                gop_header = Some(GopHeader::read(data, sc));
                pending.get_or_insert(sc.pos);
                new_gop = true;
                in_picture = false;
            }
            EXTENSION => match extension_id(data, sc) {
                SEQUENCE_EXTENSION if !in_picture => {
                    sequence_extension = Some(SequenceExtension::read(data, sc));
                }
                PICTURE_CODING_EXTENSION if in_picture => {
                    if let Some(p) = out.last_mut() {
                        p.extension = Some(PictureCodingExtension::read(data, sc));
                    }
                }
                _ => {}
            },
            PICTURE => {
                let start = pending.take().unwrap_or(sc.pos);
                if let Some(prev) = out.last_mut() {
                    prev.len = start - prev.start;
                }
                if new_gop && !out.is_empty() {
                    gop += 1;
                }
                out.push(Picture {
                    start,
                    len: data.len() - start,
                    header: PictureHeader::read(data, sc),
                    extension: None,
                    gop,
                    gop_start: new_gop,
                    gop_header,
                    sequence,
                    sequence_extension,
                });
                new_gop = false;
                in_picture = true;
            }
            SEQUENCE_END => in_picture = false,
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bits_round_trip() {
        let mut d = vec![0u8; 6];
        set(&mut d, 1, 3, 12, 0xABC);
        assert_eq!(get(&d, 1, 3, 12), 0xABC);
        assert_eq!(d[0], 0);
        set(&mut d, 1, 3, 12, 0);
        assert!(d.iter().all(|&b| b == 0));
        assert_eq!(get(&[0xFF], 0, 4, 8), 0xF0, "past the end reads 0");
    }

    #[test]
    fn start_codes_are_found_after_any_zeros() {
        let d = [0, 0, 0, 1, 0xB3, 7, 0, 0, 1, 0, 0, 0, 0, 0, 1, 0xB8];
        let codes: Vec<(usize, u8)> = start_codes(&d).iter().map(|s| (s.pos, s.code)).collect();
        assert_eq!(codes, vec![(1, 0xB3), (6, 0x00), (12, 0xB8)]);
    }

    /// A sequence header, then a GOP, then an I picture with its coding extension; then a
    /// B picture.
    fn stream() -> Vec<u8> {
        let mut d = vec![0, 0, 1, SEQUENCE_HEADER, 0, 0, 0, 0, 0, 0, 0, 0];
        let at = 4;
        set(&mut d, at, 0, 12, 720);
        set(&mut d, at, 12, 12, 480);
        set(&mut d, at, 24, 4, 2);
        set(&mut d, at, 28, 4, 1);
        set(&mut d, at, 32, 18, 24500);
        set(&mut d, at, 51, 10, 112);
        let x = d.len();
        d.extend([0, 0, 1, EXTENSION, 0, 0, 0, 0, 0, 0]);
        set(&mut d, x + 4, 0, 4, 1);
        set(&mut d, x + 4, 4, 8, u32::from(MP_AT_ML));
        set(&mut d, x + 4, 12, 1, 1);
        set(&mut d, x + 4, 13, 2, 1);
        let g = d.len();
        d.extend([0, 0, 1, GROUP, 0, 0, 0, 0]);
        set(&mut d, g + 4, 25, 1, 1);
        let p = d.len();
        d.extend([0, 0, 1, PICTURE, 0, 0, 0, 0]);
        set(&mut d, p + 4, 10, 3, 1);
        let e = d.len();
        d.extend([0, 0, 1, EXTENSION, 0, 0, 0, 0, 0]);
        set(&mut d, e + 4, 0, 4, 8);
        set(&mut d, e + 4, 22, 2, 3);
        d.extend([0, 0, 1, 1, 0xAA, 0xBB]);
        d.extend([0, 0, 1, PICTURE, 0, 0x5C, 0, 0]);
        d
    }

    #[test]
    fn pictures_and_their_headers() {
        let mut d = stream();
        let pics = pictures(&d);
        assert_eq!(pics.len(), 2);
        let (i, b) = (pics[0], pics[1]);
        assert_eq!((i.start, i.gop, i.gop_start), (0, 0, true));
        assert_eq!(i.start + i.len, b.start);
        assert_eq!(b.start + b.len, d.len());
        assert_eq!(i.header.coding_type, PictureType::I);
        assert_eq!(b.header.coding_type, PictureType::B);
        assert_eq!(b.header.temporal_reference, 1);
        assert!(!b.gop_start);
        let s = i.sequence.unwrap();
        assert_eq!(
            (
                s.width,
                s.height,
                s.aspect,
                s.frame_rate_code,
                s.bit_rate,
                s.vbv_buffer
            ),
            (720, 480, 2, 1, 24500, 112)
        );
        let x = i.sequence_extension.unwrap();
        assert_eq!(
            (x.profile_level, x.progressive_sequence, x.chroma_format),
            (MP_AT_ML, true, 1)
        );
        assert!(i.gop_header.unwrap().closed);
        let e = i.extension.unwrap();
        assert_eq!((e.picture_structure, e.fields()), (3, 2));
        assert_eq!(i.fields(), 2, "progressive sequence");

        let codes = start_codes(&d);
        SequenceHeader::set_frame_rate_code(&mut d, codes[0], 4);
        SequenceExtension::set_progressive_sequence(&mut d, codes[1], false);
        PictureCodingExtension::set_fields(&mut d, codes[4], true, true, true);
        let i = pictures(&d)[0];
        assert_eq!(i.sequence.unwrap().frame_rate_code, 4);
        assert!(!i.sequence_extension.unwrap().progressive_sequence);
        let e = i.extension.unwrap();
        assert!(e.progressive_frame && e.top_field_first && e.repeat_first_field);
        assert_eq!(i.fields(), 3);
        assert_eq!(frame_rate(4), Some((30000, 1001)));
    }
}
