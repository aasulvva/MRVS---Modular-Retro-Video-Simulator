//! A single-layer DVD's geometry (ECMA-267): one spiral track read at constant linear velocity.
//!
//! The data zone starts at physical sector 0x30000, 24 mm from the centre. The track pitch is
//! 0.74 µm and a channel bit 0.1333 µm (4.7 GB), so a physical sector (26 sync frames of 1488
//! channel bits) is 5.157 mm of track and a 16-sector ECC block 82.5 mm. Sector `n` of the data
//! zone sits where the spiral has covered the area `n · L · p` beyond 24 mm:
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

/// The radius, mm, `track_mm` along the spiral from the data zone's start.
pub fn radius_at(track_mm: f64) -> f64 {
    (DATA_RADIUS_MM * DATA_RADIUS_MM + track_mm * TRACK_PITCH_MM / PI).sqrt()
}

/// The distance along the spiral, mm, to radius `r` (the inverse of [`radius_at`]).
pub fn track_to(r: f64) -> f64 {
    PI * (r * r - DATA_RADIUS_MM * DATA_RADIUS_MM) / TRACK_PITCH_MM
}

/// The turns the spiral has made at radius `r` (from the data zone's start, at angle 0).
pub fn turns_at(r: f64) -> f64 {
    (r - DATA_RADIUS_MM) / TRACK_PITCH_MM
}

/// The distance along the spiral, mm, where turn `k` passes angle `theta` (radians, 0 … 2π).
pub fn track_at_turn(k: u64, theta: f64) -> f64 {
    track_to(DATA_RADIUS_MM + TRACK_PITCH_MM * (k as f64 + theta / (2.0 * PI)))
}

/// Where data-zone sector `n` starts: (radius mm, angle radians in 0 … 2π).
pub fn position(n: f64) -> (f64, f64) {
    let r = radius_at(n * SECTOR_MM);
    (r, (turns_at(r).fract()) * 2.0 * PI)
}

/// The data zone's outer radius, mm.
pub fn outer_radius() -> f64 {
    radius_at(CAPACITY_SECTORS as f64 * SECTOR_MM)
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
}
