//! Discs' geometry: one spiral track read at constant linear velocity ([`Disc`]).
//!
//! - **DVD** (single layer, ECMA-267): the data zone starts at physical sector 0x30000, 24 mm
//!   from the centre. The track pitch is 0.74 µm and a channel bit 0.1333 µm (4.7 GB), so a
//!   physical sector (26 sync frames of 1488 channel bits) is 5.157 mm of track and a 16-sector
//!   ECC block 82.5 mm. The module's constants and free functions are the DVD's.
//! - **CD** (74 minutes, IEC 60908 and the CD-ROM's Mode 2): the program area starts 25 mm out,
//!   the track pitch is 1.6 µm, and the disc turns for 1.2 m/s at the head: a sector, 1/75 s
//!   (98 frames), is 16 mm of track, and 333,000 of them reach 57.8 mm.
//!
//! Sector `n` sits where the spiral has covered the area `n · L · p` beyond r₀:
//! r = √(r₀² + n·L·p/π), and the track has turned (r − r₀)/p times.

use std::f64::consts::PI;

/// The data zone's inner radius, mm.
pub const DATA_RADIUS_MM: f64 = 24.0;
/// The track pitch, mm.
pub const TRACK_PITCH_MM: f64 = 0.74e-3;
/// A channel bit's length on the track, mm.
pub const CHANNEL_BIT_MM: f64 = 0.1333e-3;
/// Channel bits in a physical sector: 26 sync frames of 1488.
pub const SECTOR_CHANNEL_BITS: f64 = 26.0 * 1488.0;
/// A physical sector's length of track, mm.
pub const SECTOR_MM: f64 = SECTOR_CHANNEL_BITS * CHANNEL_BIT_MM;
/// The data zone's first physical sector number.
pub const DATA_START_PSN: u64 = 0x30000;
/// Sectors in a single-layer disc's data zone (4.7 GB).
pub const CAPACITY_SECTORS: u64 = 2_298_496;
/// Sectors in an ECC block.
pub const ECC_SECTORS: u64 = 16;
/// Rows of an ECC block (192 data, 16 PO parity), interleaved 13 to a sector.
pub const ECC_ROWS: u64 = 208;
/// Erased rows the PO code (RS(208,192)) fills in a block.
pub const PO_ERASURES: u64 = 16;
/// The longest erasure, mm of track, an ECC block survives: 16 rows of 208.
pub const CORRECTABLE_MM: f64 =
    PO_ERASURES as f64 / ECC_ROWS as f64 * ECC_SECTORS as f64 * SECTOR_MM;

/// How a drive corrects what it can't read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Correction {
    /// DVD's RS-PC product code: a block of `sectors` survives up to `correctable_mm` of erased
    /// track in all, and is lost whole beyond it.
    Block { sectors: u64, correctable_mm: f64 },
    /// CD's CIRC, the only correction a Mode 2 Form 2 sector has: a burst up to `correctable_mm`
    /// is corrected; a longer one loses the sectors it touches, and the de-interleaving
    /// (108 frames) spreads it `interleave_mm` further along.
    Circ {
        correctable_mm: f64,
        interleave_mm: f64,
    },
}

/// A disc: its spiral, its sectors, the laser spot at its surface and its error correction.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Disc {
    pub name: &'static str,
    /// Where the data starts, mm from the centre.
    pub data_radius_mm: f64,
    pub track_pitch_mm: f64,
    /// A sector's length of track, mm.
    pub sector_mm: f64,
    /// Sectors on a full disc.
    pub capacity_sectors: u64,
    /// The laser spot's diameter at the read surface, mm.
    pub spot_mm: f64,
    pub correction: Correction,
}

/// A single-layer DVD.
pub const DVD: Disc = Disc {
    name: "DVD",
    data_radius_mm: DATA_RADIUS_MM,
    track_pitch_mm: TRACK_PITCH_MM,
    sector_mm: SECTOR_MM,
    capacity_sectors: CAPACITY_SECTORS,
    // NA 0.6 through 0.6 mm of polycarbonate.
    spot_mm: 0.5,
    correction: Correction::Block {
        sectors: ECC_SECTORS,
        correctable_mm: CORRECTABLE_MM,
    },
};

/// CD frames a CIRC burst's de-interleaving spreads over, and frames in a sector.
const CIRC_SPREAD_FRAMES: f64 = 108.0;
const CD_SECTOR_FRAMES: f64 = 98.0;
/// A 74-minute CD's sector: 1.2 m/s for 1/75 s, mm.
const CD_SECTOR_MM: f64 = 1200.0 / 75.0;

/// A 74-minute CD (Video CD and Super Video CD's Mode 2 Form 2 sectors).
pub const CD: Disc = Disc {
    name: "CD",
    data_radius_mm: 25.0,
    track_pitch_mm: 1.6e-3,
    sector_mm: CD_SECTOR_MM,
    capacity_sectors: 74 * 60 * 75,
    // NA 0.45 through 1.2 mm of polycarbonate (n 1.55): about 0.75 mm.
    spot_mm: 0.8,
    correction: Correction::Circ {
        // CIRC fills a burst of about 3,500 bits, 2.4 mm of track.
        correctable_mm: 2.4,
        interleave_mm: CIRC_SPREAD_FRAMES / CD_SECTOR_FRAMES * CD_SECTOR_MM,
    },
};

impl Disc {
    /// The radius, mm, `track_mm` along the spiral from the data's start.
    pub fn radius_at(&self, track_mm: f64) -> f64 {
        (self.data_radius_mm * self.data_radius_mm + track_mm * self.track_pitch_mm / PI).sqrt()
    }

    /// The distance along the spiral, mm, to radius `r` (the inverse of [`Disc::radius_at`]).
    pub fn track_to(&self, r: f64) -> f64 {
        PI * (r * r - self.data_radius_mm * self.data_radius_mm) / self.track_pitch_mm
    }

    /// The turns the spiral has made at radius `r` (from the data's start, at angle 0).
    pub fn turns_at(&self, r: f64) -> f64 {
        (r - self.data_radius_mm) / self.track_pitch_mm
    }

    /// The distance along the spiral, mm, where turn `k` passes angle `theta` (0 … 2π).
    pub fn track_at_turn(&self, k: u64, theta: f64) -> f64 {
        self.track_to(self.data_radius_mm + self.track_pitch_mm * (k as f64 + theta / (2.0 * PI)))
    }

    /// Where sector `n` starts: (radius mm, angle radians in 0 … 2π).
    pub fn position(&self, n: f64) -> (f64, f64) {
        let r = self.radius_at(n * self.sector_mm);
        (r, (self.turns_at(r).fract()) * 2.0 * PI)
    }

    /// The data's outer radius on a full disc, mm.
    pub fn outer_radius(&self) -> f64 {
        self.radius_at(self.capacity_sectors as f64 * self.sector_mm)
    }

    /// The sectors the drive judges together: an ECC block, or one sector.
    pub fn unit_sectors(&self) -> u64 {
        match self.correction {
            Correction::Block { sectors, .. } => sectors,
            Correction::Circ { .. } => 1,
        }
    }
}

/// The DVD's [`Disc::radius_at`].
pub fn radius_at(track_mm: f64) -> f64 {
    DVD.radius_at(track_mm)
}

/// The DVD's [`Disc::track_to`].
pub fn track_to(r: f64) -> f64 {
    DVD.track_to(r)
}

/// The DVD's [`Disc::turns_at`].
pub fn turns_at(r: f64) -> f64 {
    DVD.turns_at(r)
}

/// The DVD's [`Disc::track_at_turn`].
pub fn track_at_turn(k: u64, theta: f64) -> f64 {
    DVD.track_at_turn(k, theta)
}

/// The DVD's [`Disc::position`].
pub fn position(n: f64) -> (f64, f64) {
    DVD.position(n)
}

/// The DVD's [`Disc::outer_radius`].
pub fn outer_radius() -> f64 {
    DVD.outer_radius()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_spiral_fills_the_data_zone() {
        assert!((SECTOR_MM - 5.157).abs() < 0.001);
        assert!((CORRECTABLE_MM - 6.347).abs() < 0.001);
        assert_eq!(position(0.0), (24.0, 0.0));
        // A full disc ends just inside 58 mm (ECMA-267: at most 58.0).
        let r = outer_radius();
        assert!((57.8..58.1).contains(&r), "{r}");
        // A turn from r out is 2π(r + p/2) of track.
        let r = 40.0;
        let one = track_to(r + TRACK_PITCH_MM) - track_to(r);
        assert!(
            (one - 2.0 * PI * (r + TRACK_PITCH_MM / 2.0)).abs() < 1e-6,
            "{one}"
        );
        assert!((track_at_turn(1000, 0.0) - track_to(24.0 + 0.74)).abs() < 1e-6);
        let (r, theta) = position(track_at_turn(77, 1.0) / SECTOR_MM);
        assert!((turns_at(r) - 77.0 - 1.0 / (2.0 * PI)).abs() < 1e-6);
        assert!((theta - 1.0).abs() < 1e-5);
    }

    #[test]
    fn a_74_minute_cd_fills_its_program_area() {
        assert_eq!(CD.sector_mm, 16.0);
        assert_eq!(CD.capacity_sectors, 333_000);
        assert_eq!(CD.position(0.0), (25.0, 0.0));
        // The program area ends inside 58 mm (IEC 60908: 58.0 at most).
        let r = CD.outer_radius();
        assert!((57.5..58.0).contains(&r), "{r}");
        let Correction::Circ { interleave_mm, .. } = CD.correction else {
            panic!("a CD has CIRC");
        };
        assert!((interleave_mm - 17.63).abs() < 0.01, "{interleave_mm}");
        assert_eq!((CD.unit_sectors(), DVD.unit_sectors()), (1, 16));
    }
}
