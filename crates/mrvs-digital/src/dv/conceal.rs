//! The deck's error concealment, on the DIF stream.
//!
//! A video segment is the unit DV codes to a fixed size, with bits overflowing between its
//! five macroblocks, so a bad block spoils its whole segment: concealment works per segment.
//! DV is intra-frame and its segments independent, so a segment from another frame is a valid
//! replacement: the stream stays decodable, and the picture shows exactly that frame's five
//! macroblocks, scattered by the shuffle.
//! - **Previous frame** (as decks do): bad segments are replaced by the last good copy of the
//!   same segment, flagged STA `0xA` ("replaced by the previous frame's data"). A segment never
//!   read yet is taken from black and flagged `0xE` (unspecified concealment).
//! - **Grey** and **none**: the deck passes the errors on, flagged STA `0xF`, with the bad
//!   blocks' data garbled. *Grey* is a player that shows them as grey blocks, as most do;
//!   *none* decodes them as they are (FFmpeg drops such a segment's AC coefficients).
//! - **Total loss** (every segment bad): the deck freezes the last picture, or shows its blue
//!   or black screen.

use mrvs_core::module::Seeder;
use rand_core::Rng as _;

use crate::dv::dif::{self, BLOCK_BYTES, SEGMENTS};
use crate::dv::tape::Damage;
use crate::formats::dv25::DvProfile;

/// Seeder stream ("DX") for garbled data.
pub(crate) const GARBLE_STREAM: u32 = 0x4458;

/// STA values (IEC 61834-2).
pub const STA_OK: u8 = 0x0;
pub const STA_PREVIOUS: u8 = 0xA;
pub const STA_CONCEALED: u8 = 0xE;
pub const STA_ERROR: u8 = 0xF;

/// What the deck does with segments it can't read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Concealment {
    #[default]
    PreviousFrame,
    Grey,
    None,
}

/// What the deck shows when a whole frame is lost.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TotalLoss {
    #[default]
    Freeze,
    Blue,
    Black,
}

/// How the deck plays back damage. The default is a typical deck.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct DeckSpec {
    pub concealment: Concealment,
    pub total_loss: TotalLoss,
}

/// DIF frames of plain screens, from the same encoder.
#[derive(Debug, Clone)]
pub struct Screens {
    pub black: Vec<u8>,
    pub blue: Vec<u8>,
    pub grey: Vec<u8>,
}

/// One DIF frame after concealment.
#[derive(Debug, Clone)]
pub struct Concealed {
    /// What the deck outputs.
    pub stream: Vec<u8>,
    /// What the picture is decoded from, when it differs (a player's grey blocks).
    pub picture: Option<Vec<u8>>,
}

/// The deck's concealment, with its store of the last good segments.
#[derive(Debug, Clone)]
pub struct Concealer {
    /// Tracks (DIF sequences) per frame.
    tracks: usize,
    spec: DeckSpec,
    screens: Screens,
    /// The last good copy of every segment, and whether it has been read yet.
    store: Vec<u8>,
    filled: Vec<bool>,
}

fn copy_segment(to: &mut [u8], from: &[u8], seq: usize, seg: usize, sta: u8) {
    let r = dif::segment_bytes(seq, seg);
    to[r.clone()].copy_from_slice(&from[r.clone()]);
    for block in to[r].as_chunks_mut::<BLOCK_BYTES>().0 {
        dif::set_sta(block, sta);
    }
}

impl Concealer {
    pub fn new(profile: impl Into<DvProfile>, spec: DeckSpec, screens: Screens) -> Concealer {
        let tracks = profile.into().tracks();
        Concealer {
            tracks,
            spec,
            store: screens.black.clone(),
            filled: vec![false; tracks * SEGMENTS],
            screens,
        }
    }

    /// Plays DIF frame `frame` back with `damage`.
    pub fn apply(
        &mut self,
        mut data: Vec<u8>,
        damage: &Damage,
        frame: u64,
        seeder: &Seeder,
    ) -> Concealed {
        let n = self.tracks;
        let segments = (0..n).flat_map(|q| (0..SEGMENTS).map(move |s| (q, s)));
        if damage.is_total() {
            let screen = match self.spec.total_loss {
                TotalLoss::Freeze => None,
                TotalLoss::Blue => Some(&self.screens.blue),
                TotalLoss::Black => Some(&self.screens.black),
            };
            for (q, s) in segments {
                match screen {
                    Some(screen) => copy_segment(&mut data, screen, q, s, STA_OK),
                    None => self.restore(&mut data, q, s),
                }
            }
            return Concealed {
                stream: data,
                picture: None,
            };
        }
        for (q, s) in segments {
            if !damage.segment_bad(q, s) {
                copy_segment(&mut self.store, &data, q, s, STA_OK);
                self.filled[q * SEGMENTS + s] = true;
                continue;
            }
            match self.spec.concealment {
                Concealment::PreviousFrame => self.restore(&mut data, q, s),
                Concealment::Grey | Concealment::None => {
                    garble(&mut data, damage, q, s, frame, seeder)
                }
            }
        }
        // A player that greys the errors.
        let picture =
            (self.spec.concealment == Concealment::Grey && !damage.is_clean()).then(|| {
                let mut p = data.clone();
                for q in 0..n {
                    for s in 0..SEGMENTS {
                        if damage.segment_bad(q, s) {
                            copy_segment(&mut p, &self.screens.grey, q, s, STA_OK);
                        }
                    }
                }
                p
            });
        Concealed {
            stream: data,
            picture,
        }
    }

    fn restore(&self, data: &mut [u8], q: usize, s: usize) {
        let sta = if self.filled[q * SEGMENTS + s] {
            STA_PREVIOUS
        } else {
            STA_CONCEALED
        };
        copy_segment(data, &self.store, q, s, sta);
    }
}

/// Garbles a bad segment's bad blocks and flags the whole segment as an error.
fn garble(data: &mut [u8], damage: &Damage, q: usize, s: usize, frame: u64, seeder: &Seeder) {
    let r = dif::segment_bytes(q, s);
    for (k, block) in data[r]
        .as_chunks_mut::<BLOCK_BYTES>()
        .0
        .iter_mut()
        .enumerate()
    {
        dif::set_sta(block, STA_ERROR);
        let b = s * dif::SEGMENT_MBS + k;
        if damage.is_bad(q, b) {
            let line = (q * dif::VIDEO_BLOCKS + b) as u32;
            let mut rng = seeder.stream(GARBLE_STREAM).rng(frame, line);
            for byte in &mut block[4..] {
                *byte = rng.next_u32() as u8;
            }
        }
    }
}
