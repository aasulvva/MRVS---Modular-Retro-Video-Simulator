//! The DIF structure (IEC 61834-2): how a DV frame is laid out in 80-byte DIF blocks.
//!
//! A DIF sequence is 150 blocks: a header, two subcode blocks, three VAUX blocks, then nine
//! groups of one audio block and fifteen video blocks. Its 135 video blocks form 27 video
//! segments of five macroblocks each; a segment is five consecutive blocks, and is the unit
//! the encoder fills to a fixed size (bits that don't fit in one macroblock's block overflow
//! into the others of its segment).
//!
//! Every block starts with a three-byte ID: the section type in the top three bits of byte 0,
//! the DIF sequence number in the top four bits of byte 1, and the block number within its
//! section in byte 2. A frame of several channels (DVCPRO50) has them one after the other, each
//! numbering its sequences from 0; byte 1's FSC and FSP bits say which channel a block is in. Video blocks carry STA (error status) and QNO (quantiser) in byte 3.

use std::ops::Range;

use crate::formats::dv25::DvProfile;

/// Bytes in a DIF block.
pub const BLOCK_BYTES: usize = 80;
/// DIF blocks in a DIF sequence.
pub const SEQUENCE_BLOCKS: usize = 150;
/// Bytes in a DIF sequence.
pub const SEQUENCE_BYTES: usize = SEQUENCE_BLOCKS * BLOCK_BYTES;
/// Video segments in a DIF sequence.
pub const SEGMENTS: usize = 27;
/// Macroblocks (video DIF blocks) in a video segment.
pub const SEGMENT_MBS: usize = 5;
/// Video DIF blocks in a DIF sequence.
pub const VIDEO_BLOCKS: usize = SEGMENTS * SEGMENT_MBS;
/// Blocks before the first audio block: header, two subcode, three VAUX.
const LEADING_BLOCKS: usize = 6;

/// The section a DIF block belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Section {
    Header,
    Subcode,
    Vaux,
    Audio,
    Video,
}

impl Section {
    fn code(self) -> u8 {
        match self {
            Section::Header => 0,
            Section::Subcode => 1,
            Section::Vaux => 2,
            Section::Audio => 3,
            Section::Video => 4,
        }
    }

    fn from_code(code: u8) -> Option<Section> {
        Some(match code {
            0 => Section::Header,
            1 => Section::Subcode,
            2 => Section::Vaux,
            3 => Section::Audio,
            4 => Section::Video,
            _ => return None,
        })
    }
}

/// A DIF block's ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlockId {
    pub section: Section,
    /// The DIF sequence number.
    pub sequence: u8,
    /// The block's number within its section of the sequence.
    pub number: u8,
}

/// Reads a block's ID.
pub fn block_id(block: &[u8]) -> Option<BlockId> {
    Some(BlockId {
        section: Section::from_code(block[0] >> 5)?,
        sequence: block[1] >> 4,
        number: block[2],
    })
}

/// What sits at block `index` (0–149) of every DIF sequence.
pub fn layout(index: usize) -> (Section, u8) {
    match index {
        0 => (Section::Header, 0),
        1 | 2 => (Section::Subcode, (index - 1) as u8),
        3..=5 => (Section::Vaux, (index - 3) as u8),
        _ => {
            let i = index - LEADING_BLOCKS;
            let (group, at) = (i / 16, i % 16);
            if at == 0 {
                (Section::Audio, group as u8)
            } else {
                (Section::Video, (group * 15 + at - 1) as u8)
            }
        }
    }
}

/// The index in its sequence of video block `k` (0–4) of segment `segment` (0–26).
pub const fn video_block(segment: usize, k: usize) -> usize {
    LEADING_BLOCKS + segment / 3 + 1 + SEGMENT_MBS * segment + k
}

/// The bytes of video segment `segment` of sequence `sequence` within a DIF frame (counting
/// the sequences of all channels in order: the frame's tracks).
pub fn segment_bytes(sequence: usize, segment: usize) -> Range<usize> {
    let start = (sequence * SEQUENCE_BLOCKS + video_block(segment, 0)) * BLOCK_BYTES;
    start..start + SEGMENT_MBS * BLOCK_BYTES
}

/// A video block's STA nibble: its error status (0 when it was read without error).
pub fn sta(block: &[u8]) -> u8 {
    block[3] >> 4
}

/// Sets a video block's STA nibble.
pub fn set_sta(block: &mut [u8], sta: u8) {
    block[3] = (block[3] & 0x0F) | (sta << 4);
}

/// A block's channel, from its FSC and FSP bits: channels 0 and 1 have FSP set, and FSC tells
/// the two of a pair apart.
pub fn channel(block: &[u8]) -> usize {
    let (fsc, fsp) = ((block[1] >> 3) & 1, (block[1] >> 2) & 1);
    usize::from(fsc) + 2 * usize::from(1 - fsp)
}

/// Checks that `data` is one DIF frame of `profile`, every block where it belongs.
pub fn check_frame(profile: impl Into<DvProfile>, data: &[u8]) -> Result<(), String> {
    let profile = profile.into();
    if data.len() != profile.frame_bytes() {
        return Err(format!(
            "a {:?} {}-line DIF frame is {} bytes, not {}",
            profile.kind,
            profile.system.lines(),
            profile.frame_bytes(),
            data.len()
        ));
    }
    let sequences = profile.system.sequences();
    for (i, block) in data.as_chunks::<BLOCK_BYTES>().0.iter().enumerate() {
        let (track, at) = (i / SEQUENCE_BLOCKS, i % SEQUENCE_BLOCKS);
        let (section, number) = layout(at);
        let want = BlockId {
            section,
            sequence: (track % sequences) as u8,
            number,
        };
        let id = block_id(block);
        if id != Some(want) {
            return Err(format!("DIF block {i}: {id:?}, expected {want:?}"));
        }
        // Only DVCPRO50 and HD use the channel bits: single-channel streams set FSP (and
        // leave FSC clear) or, in older DV25, may leave both clear.
        if profile.channels() > 1 && channel(block) != track / sequences {
            return Err(format!(
                "DIF block {i}: channel {}, expected {}",
                channel(block),
                track / sequences
            ));
        }
        debug_assert_eq!(section.code(), block[0] >> 5);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sequence_has_its_blocks_in_order() {
        let mut counts = [0usize; 5];
        for i in 0..SEQUENCE_BLOCKS {
            counts[layout(i).0.code() as usize] += 1;
        }
        assert_eq!(counts, [1, 2, 3, 9, VIDEO_BLOCKS]);
        for segment in 0..SEGMENTS {
            for k in 0..SEGMENT_MBS {
                let (section, number) = layout(video_block(segment, k));
                assert_eq!(section, Section::Video);
                assert_eq!(number as usize, segment * SEGMENT_MBS + k);
            }
        }
        assert_eq!(
            video_block(SEGMENTS - 1, SEGMENT_MBS - 1),
            SEQUENCE_BLOCKS - 1
        );
    }

    #[test]
    fn sta_keeps_the_quantiser() {
        let mut block = [0u8; BLOCK_BYTES];
        block[3] = 0x07;
        set_sta(&mut block, 0b0010);
        assert_eq!((sta(&block), block[3] & 0x0F), (0b0010, 0x07));
    }
}
