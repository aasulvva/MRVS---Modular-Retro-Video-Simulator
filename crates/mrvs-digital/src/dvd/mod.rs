//! The DVD as a medium: the title's sectors on the disc's spiral, and what scratches, rot and
//! the drive's error correction leave of them.
//!
//! - [`layout`]: the coded pictures in 2048-byte packs, as FFmpeg's `dvd` muxer writes them.
//! - [`disc`]: the single-layer disc's CLV geometry: where each sector is.
//! - [`damage`]: scratches, disc rot and RS-PC error correction, by ECC block.
//!
//! [`DiscMedium`] plays a title back for the MPEG engine: an unreadable sector's bytes are cut
//! from the coded pictures, as a player's demuxer skips a sector the drive couldn't read.

pub mod damage;
pub mod disc;
pub mod layout;

use std::ops::Range;

use mrvs_core::Rational;
use mrvs_core::module::Seeder;
use mrvs_core::signal::RawPacket;

use crate::mpeg::Medium;

pub use damage::{Condition, Damage, Direction, Scratch};
use disc::CAPACITY_SECTORS;
use layout::Layout;

/// A title on a disc.
pub struct DiscMedium {
    layout: Layout,
    damage: Damage,
    /// The title's first sector in the data zone.
    start: u64,
    /// Sectors lost so far.
    lost: u64,
}

impl DiscMedium {
    /// A title starting `position` (0 … 1) of the way through a disc in `condition`, its packets
    /// timed in `time_base`.
    pub fn new(condition: Condition, position: f64, time_base: Rational, seeder: &Seeder) -> Self {
        DiscMedium::with_damage(
            Damage::new(condition, seeder),
            position,
            Layout::new(time_base),
        )
    }

    pub fn with_damage(damage: Damage, position: f64, layout: Layout) -> Self {
        DiscMedium {
            layout,
            damage,
            start: (position.clamp(0.0, 1.0) * CAPACITY_SECTORS as f64) as u64,
            lost: 0,
        }
    }

    /// The title's first sector in the data zone.
    pub fn start(&self) -> u64 {
        self.start
    }

    /// Sectors the title has used so far.
    pub fn sectors(&self) -> u64 {
        self.layout.sectors()
    }

    /// Sectors that couldn't be read so far.
    pub fn lost_sectors(&self) -> u64 {
        self.lost
    }
}

impl Medium for DiscMedium {
    fn read(&mut self, _: u64, packet: &RawPacket) -> Vec<Range<usize>> {
        let mut lost = Vec::new();
        let mut last = None;
        for (range, sector) in self.layout.place(packet) {
            if self.damage.lost(self.start + sector) {
                if last != Some(sector) {
                    self.lost += 1;
                }
                last = Some(sector);
                lost.push(range);
            }
        }
        lost
    }
}
