//! Macroblock shuffling (IEC 61834-2): where each macroblock of a video segment sits in the
//! picture.
//!
//! The picture is divided into superblocks, 5 across and one row per DIF sequence (10 at 525,
//! 12 at 625), of 27 macroblocks each. Video segment `s` of DIF sequence `i` takes macroblock
//! `s` from five superblocks spread over the picture: in columns 2, 1, 3, 0 and 4, rows
//! `i + 2`, `i + 6`, `i + 8`, `i` and `i + 4` (modulo the row count). A burst of errors along
//! one track therefore lands as scattered blocks rather than a band.
//!
//! Inside a superblock, macroblocks run in a serpentine down and up its columns. At 625 a
//! macroblock is 16×16 (4:2:0) and a superblock 9 × 3 of them; at 525 a macroblock is 32×8
//! (4:1:1) and a superblock 4½ columns by 6 rows, the half column on the right made of 16×16
//! macroblocks. These are FFmpeg's tables, checked against the decoder by this crate's tests.

use crate::dv::dif::{SEGMENT_MBS, SEGMENTS};
use crate::formats::dv25::DvSystem;

/// A rectangle of luma pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MbRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl MbRect {
    pub fn contains(&self, x: u32, y: u32) -> bool {
        (self.x..self.x + self.w).contains(&x) && (self.y..self.y + self.h).contains(&y)
    }
}

/// The superblock row offsets of a segment's five macroblocks.
const ROW_OFFSET: [usize; SEGMENT_MBS] = [2, 6, 8, 0, 4];
/// 625: the first macroblock column of each one's superblock.
const COLUMN_625: [u32; SEGMENT_MBS] = [18, 9, 27, 0, 36];
/// 525: the first 32-pixel column of each one's superblock.
const COLUMN_525: [u32; SEGMENT_MBS] = [9, 4, 13, 0, 18];
/// 625: the macroblock row within a superblock, in transmission order.
const SERPENT_625: [u32; SEGMENTS] = [
    0, 1, 2, 2, 1, 0, 0, 1, 2, 2, 1, 0, 0, 1, 2, 2, 1, 0, 0, 1, 2, 2, 1, 0, 0, 1, 2,
];
/// 525: the 8-line row within a superblock, in transmission order.
const SERPENT_525: [u32; 30] = [
    0, 1, 2, 3, 4, 5, 5, 4, 3, 2, 1, 0, 0, 1, 2, 3, 4, 5, 5, 4, 3, 2, 1, 0, 0, 1, 2, 3, 4, 5,
];

/// Where macroblock `k` (0–4) of video segment `segment` (0–26) of DIF sequence `sequence`
/// sits in the picture.
pub fn macroblock(system: DvSystem, sequence: usize, segment: usize, k: usize) -> MbRect {
    debug_assert!(sequence < system.sequences() && segment < SEGMENTS && k < SEGMENT_MBS);
    let row = ((sequence + ROW_OFFSET[k]) % system.sequences()) as u32;
    match system {
        DvSystem::Sys625 => {
            let x = COLUMN_625[k] + segment as u32 / 3;
            let y = SERPENT_625[segment] + row * 3;
            MbRect {
                x: 16 * x,
                y: 16 * y,
                w: 16,
                h: 16,
            }
        }
        DvSystem::Sys525 => {
            // Columns 1 and 2 start halfway down the shared column 4 (and 13).
            let k_in = segment + if k == 1 || k == 2 { 3 } else { 0 };
            let x = COLUMN_525[k] + k_in as u32 / 6;
            let y = SERPENT_525[k_in] + row * 6;
            if x > 21 {
                // The right-hand half column: 16×16 macroblocks.
                MbRect {
                    x: 32 * x,
                    y: 8 * (2 * SERPENT_525[k_in] + row * 6),
                    w: 16,
                    h: 16,
                }
            } else {
                MbRect {
                    x: 32 * x,
                    y: 8 * y,
                    w: 32,
                    h: 8,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_macroblocks_tile_the_picture() {
        for system in [DvSystem::Sys525, DvSystem::Sys625] {
            let (w, h) = (720usize, system.height() as usize);
            let mut cover = vec![0u8; w * h];
            for seq in 0..system.sequences() {
                for seg in 0..SEGMENTS {
                    for k in 0..SEGMENT_MBS {
                        let r = macroblock(system, seq, seg, k);
                        for y in r.y..r.y + r.h {
                            for x in r.x..r.x + r.w {
                                cover[y as usize * w + x as usize] += 1;
                            }
                        }
                    }
                }
            }
            assert!(cover.iter().all(|&c| c == 1), "{system:?}");
        }
    }
}
