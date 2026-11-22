//! A disc's damage and the drive's error correction.
//!
//! - **Scratches** on the read side: straight segments with a position, length, width and
//!   direction, drawn once for the disc. Each turn of the spiral that crosses one at angle φ
//!   loses the length of track under it: its width, plus half the laser spot (the spot is
//!   0.5 mm across at a DVD's surface and 0.8 mm at a CD's, so a scratch spoils the read while
//!   it covers enough of the beam), over sin φ, and no more than the scratch's extent or the arc of a turn that fits in
//!   its width. A radial scratch takes a fraction of a millimetre at every turn; one along
//!   the track takes centimetres for as many turns as it grazes.
//! - **Disc rot**: spots where the reflective layer has gone, more of them towards the rim
//!   (where the bond and the lacquer fail first), drawn per ECC block.
//! - **Error correction** ([`Correction`]): on a DVD, an ECC block's RS-PC product code fills up
//!   to 16 erased rows of its 208, or 6.35 mm of erased track in all; a block with more is
//!   unreadable, all 16 sectors of it. On a CD, CIRC corrects up to 2.4 mm of erasure within
//!   its de-interleaving span (17.6 mm of track, 108 frames): more, and the sectors it reaches
//!   are lost (Mode 2 Form 2 has no further correction). Without correction any erased sector is lost (on a CD
//!   with the interleave's spread).
//!
//! Scratches are drawn once per disc (seeded by the render's seed), rot per ECC block or CD
//! sector (seeded by its place on the disc).

use std::collections::BTreeMap;
use std::f64::consts::PI;

use mrvs_core::module::{Rng, Seeder};
use mrvs_dsp::noise::{gaussian_pair, uniform};

use super::disc::{Correction, DVD, Disc};

/// Seeder streams ("DS", "DR").
pub(crate) const SCRATCH_STREAM: u32 = 0x4453;
pub(crate) const ROT_STREAM: u32 = 0x4452;

/// The laser spot's diameter at a DVD's surface, mm (NA 0.6 through 0.6 mm of polycarbonate).
pub const SPOT_MM: f64 = DVD.spot_mm;
/// The median scratch, mm.
const SCRATCH_LENGTH_MM: f64 = 15.0;
/// The spread of scratch lengths and widths (σ of the log).
const LENGTH_SPREAD: f64 = 0.6;
const WIDTH_SPREAD: f64 = 0.5;
/// How far radial and circular scratches stray from their direction, radians (σ).
const RADIAL_SPREAD: f64 = 10.0 * PI / 180.0;
const CIRCULAR_SPREAD: f64 = 2.0 * PI / 180.0;
/// Rot spots in a DVD ECC block's length of track (82.5 mm) at the rim, at full rot.
const ROT_SPOTS: f64 = 0.1;
/// The median rot spot, mm of track, and its spread.
const ROT_SPOT_MM: f64 = 3.0;
const ROT_SPREAD: f64 = 0.8;

/// Which way scratches run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Direction {
    /// From the centre out, as discs should be wiped: every turn loses a little.
    #[default]
    Radial,
    /// Any way.
    Random,
    /// Along the track, from wiping round the disc: the worst.
    Circular,
}

/// The disc's condition.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Condition {
    /// Scratches deep enough to disturb the reading, over the whole disc.
    pub scratches: u32,
    pub direction: Direction,
    /// The median scratch width, mm.
    pub width_mm: f64,
    /// Disc rot, 0 (none) … 1 (far gone).
    pub rot: f64,
    /// The drive's error correction.
    pub ecc: bool,
}

impl Default for Condition {
    /// A perfect disc.
    fn default() -> Self {
        Condition {
            scratches: 0,
            direction: Direction::Radial,
            width_mm: 0.2,
            rot: 0.0,
            ecc: true,
        }
    }
}

/// One scratch: a segment on the disc, mm from the centre.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scratch {
    /// One end.
    pub start: (f64, f64),
    /// Its direction (a unit vector).
    pub direction: (f64, f64),
    pub length: f64,
    pub width: f64,
}

impl Scratch {
    /// A scratch centred `radius` mm out at angle `angle`, running at `heading` to the track
    /// (0: along it, π/2: radially).
    pub fn at(radius: f64, angle: f64, heading: f64, length: f64, width: f64) -> Scratch {
        let radial = (angle.cos(), angle.sin());
        let tangent = (-angle.sin(), angle.cos());
        let direction = (
            heading.cos() * tangent.0 + heading.sin() * radial.0,
            heading.cos() * tangent.1 + heading.sin() * radial.1,
        );
        let centre = (radius * radial.0, radius * radial.1);
        Scratch {
            start: (
                centre.0 - direction.0 * length / 2.0,
                centre.1 - direction.1 * length / 2.0,
            ),
            direction,
            length,
            width,
        }
    }

    /// The radii it spans, mm.
    fn radii(&self) -> (f64, f64) {
        let (x, y) = self.start;
        let (ux, uy) = self.direction;
        let end = (x + ux * self.length, y + uy * self.length);
        let r0 = x.hypot(y);
        let r1 = end.0.hypot(end.1);
        // The closest point, if it is inside the segment.
        let t = -(x * ux + y * uy);
        let near = if (0.0..=self.length).contains(&t) {
            (x + ux * t).hypot(y + uy * t)
        } else {
            r0.min(r1)
        };
        (near, r0.max(r1))
    }

    /// Where it crosses the circle of radius `r`: (angle, mm of track lost) for each crossing,
    /// read through a spot `spot` mm across.
    fn crossings(&self, r: f64, spot: f64) -> Vec<(f64, f64)> {
        let (x, y) = self.start;
        let (ux, uy) = self.direction;
        // |start + t·u|² = r²: t² + 2bt + c = 0.
        let b = x * ux + y * uy;
        let c = x * x + y * y - r * r;
        let disc = b * b - c;
        if disc < 0.0 {
            return Vec::new();
        }
        let erase = self.width + spot / 2.0;
        let root = disc.sqrt();
        [-b - root, -b + root]
            .into_iter()
            .filter(|t| (0.0..=self.length).contains(t))
            .map(|t| {
                let (px, py) = (x + ux * t, y + uy * t);
                let angle = py.atan2(px).rem_euclid(2.0 * PI);
                // The sine of the angle to the track is the direction's radial part.
                let sin = ((ux * px + uy * py) / r).abs();
                let grazing = 2.0 * (r * erase).sqrt();
                // No more than the scratch's own extent along the track.
                let lost = (erase / sin.max(1e-9))
                    .min(self.length + erase)
                    .min(grazing);
                (angle, lost)
            })
            .collect()
    }
}

/// A log-normal draw: `median` · e^(σ·g).
fn log_normal(rng: &mut Rng, median: f64, sigma: f64) -> f64 {
    median * (sigma * f64::from(gaussian_pair(rng).0)).exp()
}

fn poisson(rng: &mut Rng, mean: f64) -> usize {
    if mean <= 0.0 {
        return 0;
    }
    let limit = (-mean).exp();
    let mut p = 1.0;
    let mut k = 0;
    loop {
        p *= f64::from(uniform(rng)).max(1e-12);
        if p <= limit {
            return k;
        }
        k += 1;
    }
}

/// Draws a DVD's scratches.
pub fn draw_scratches(condition: &Condition, seeder: &Seeder) -> Vec<Scratch> {
    draw_scratches_on(&DVD, condition, seeder)
}

/// Draws the scratches of a `disc`.
pub fn draw_scratches_on(disc: &Disc, condition: &Condition, seeder: &Seeder) -> Vec<Scratch> {
    let mut rng = seeder.stream(SCRATCH_STREAM).field_rng(0);
    let (r0, r1) = (disc.data_radius_mm, disc.outer_radius());
    (0..condition.scratches)
        .map(|_| {
            // Uniform over the data zone's area.
            let u = f64::from(uniform(&mut rng));
            let radius = (r0 * r0 + u * (r1 * r1 - r0 * r0)).sqrt();
            let angle = f64::from(uniform(&mut rng)) * 2.0 * PI;
            let g = f64::from(gaussian_pair(&mut rng).0);
            let heading = match condition.direction {
                Direction::Radial => PI / 2.0 + RADIAL_SPREAD * g,
                Direction::Circular => CIRCULAR_SPREAD * g,
                Direction::Random => f64::from(uniform(&mut rng)) * PI,
            };
            let length = log_normal(&mut rng, SCRATCH_LENGTH_MM, LENGTH_SPREAD);
            let width = log_normal(&mut rng, condition.width_mm, WIDTH_SPREAD);
            Scratch::at(radius, angle, heading, length, width)
        })
        .collect()
}

/// The disc's damage, worked out turn by turn as the reading goes out.
pub struct Damage {
    disc: &'static Disc,
    condition: Condition,
    scratches: Vec<Scratch>,
    /// Each scratch's radii.
    spans: Vec<(f64, f64)>,
    seeder: Seeder,
    /// The next turn whose scratch crossings aren't yet known.
    turn: u64,
    /// The longest erasure a crossing can make, mm.
    reach: f64,
    /// Erased track, mm from the data zone's start, by unit (ECC block or CD sector) it
    /// reaches, interleaving included (not yet judged).
    erased: BTreeMap<u64, Vec<(f64, f64)>>,
    /// Judged units: which of their sectors are lost (bit per sector).
    judged: BTreeMap<u64, u16>,
}

impl Damage {
    /// A DVD in `condition`, its scratches drawn from `seeder`.
    pub fn new(condition: Condition, seeder: &Seeder) -> Damage {
        Damage::on(&DVD, condition, seeder)
    }

    /// A `disc` in `condition`, its scratches drawn from `seeder`.
    pub fn on(disc: &'static Disc, condition: Condition, seeder: &Seeder) -> Damage {
        let scratches = draw_scratches_on(disc, &condition, seeder);
        Damage::with_scratches_on(disc, condition, scratches, seeder)
    }

    /// A DVD with these scratches (`condition.scratches` ignored).
    pub fn with_scratches(
        condition: Condition,
        scratches: Vec<Scratch>,
        seeder: &Seeder,
    ) -> Damage {
        Damage::with_scratches_on(&DVD, condition, scratches, seeder)
    }

    /// A `disc` with these scratches (`condition.scratches` ignored).
    pub fn with_scratches_on(
        disc: &'static Disc,
        condition: Condition,
        scratches: Vec<Scratch>,
        seeder: &Seeder,
    ) -> Damage {
        let spans = scratches.iter().map(Scratch::radii).collect();
        let reach = scratches.iter().map(|s| s.length).fold(0.0, f64::max);
        Damage {
            disc,
            condition,
            scratches,
            spans,
            seeder: *seeder,
            turn: 0,
            reach,
            erased: BTreeMap::new(),
            judged: BTreeMap::new(),
        }
    }

    pub fn scratches(&self) -> &[Scratch] {
        &self.scratches
    }

    pub fn disc(&self) -> &'static Disc {
        self.disc
    }

    /// How far past a burst the de-interleaving spreads it, mm.
    fn spread(&self) -> f64 {
        match self.disc.correction {
            Correction::Block { .. } => 0.0,
            Correction::Circ { interleave_mm, .. } => interleave_mm,
        }
    }

    /// Whether data-zone sector `n` is unreadable. Sectors are best asked in increasing order
    /// (as a title plays); earlier ones are forgotten once judged.
    pub fn lost(&mut self, n: u64) -> bool {
        let unit = self.disc.unit_sectors();
        let block = n / unit;
        let mask = match self.judged.get(&block) {
            Some(&m) => m,
            None => {
                let m = self.judge(block);
                self.judged.insert(block, m);
                // Keep only recent verdicts.
                while self.judged.len() > 64 {
                    self.judged.pop_first();
                }
                m
            }
        };
        mask & (1 << (n % unit)) != 0
    }

    /// Lost sectors of a unit: an ECC block, or a CD sector.
    fn judge(&mut self, block: u64) -> u16 {
        let disc = self.disc;
        let block_mm = disc.unit_sectors() as f64 * disc.sector_mm;
        let (start, end) = (block as f64 * block_mm, (block + 1) as f64 * block_mm);
        // Every turn whose crossings could reach this block.
        if self.turn == 0 {
            let back = start - self.reach - self.spread();
            let first = disc.turns_at(disc.radius_at(back.max(0.0))).floor();
            self.turn = first as u64;
        }
        while disc.track_at_turn(self.turn, 0.0) <= end + self.reach {
            self.cross(self.turn);
            self.turn += 1;
        }
        // Forget blocks already past.
        while let Some((&b, _)) = self.erased.first_key_value() {
            if b >= block {
                break;
            }
            self.erased.pop_first();
        }
        let mut spans = self.erased.remove(&block).unwrap_or_default();
        spans.extend(self.rot(block, start, block_mm));
        if let Correction::Circ {
            correctable_mm,
            interleave_mm,
        } = disc.correction
        {
            // The last sector's rot reaches into this one too, de-interleaved.
            if block > 0 {
                spans.extend(self.rot(block - 1, start - block_mm, block_mm));
            }
            return self.judge_circ(spans, start, end, correctable_mm, interleave_mm);
        }
        let Correction::Block {
            sectors,
            correctable_mm,
        } = disc.correction
        else {
            unreachable!()
        };
        spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        // Merge overlaps.
        let mut merged: Vec<(f64, f64)> = Vec::new();
        for (a, b) in spans {
            let (a, b) = (a.max(start), b.min(end));
            if b <= a {
                continue;
            }
            match merged.last_mut() {
                Some(last) if a <= last.1 => last.1 = last.1.max(b),
                _ => merged.push((a, b)),
            }
        }
        if self.condition.ecc {
            let total: f64 = merged.iter().map(|(a, b)| b - a).sum();
            if total > correctable_mm { u16::MAX } else { 0 }
        } else {
            let mut mask = 0u16;
            for (a, b) in merged {
                let first = ((a - start) / disc.sector_mm).floor() as u64;
                let last = (((b - start) / disc.sector_mm).ceil() as u64).min(sectors);
                for s in first..last {
                    mask |= 1 << s;
                }
            }
            mask
        }
    }

    /// A CD sector (`start` … `end` mm of track) under CIRC: lost when the erasures that reach
    /// it through the interleaving (from `interleave_mm` before it to its end, the span whose
    /// codewords it shares) add up to more than CIRC corrects, or, without correction, when
    /// any does.
    fn judge_circ(
        &self,
        mut spans: Vec<(f64, f64)>,
        start: f64,
        end: f64,
        correctable_mm: f64,
        interleave_mm: f64,
    ) -> u16 {
        spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        // Overlapping erasures are one burst.
        let mut bursts: Vec<(f64, f64)> = Vec::new();
        for (a, b) in spans {
            match bursts.last_mut() {
                Some(last) if a <= last.1 => last.1 = last.1.max(b),
                _ => bursts.push((a, b)),
            }
        }
        let from = start - interleave_mm;
        let reaching = bursts
            .iter()
            .map(|&(a, b)| (a.max(from), b.min(end)))
            .filter(|(a, b)| b > a);
        let lost = if self.condition.ecc {
            reaching.map(|(a, b)| b - a).sum::<f64>() > correctable_mm
        } else {
            reaching.count() > 0
        };
        u16::from(lost)
    }

    /// Records the scratch crossings of turn `k`.
    fn cross(&mut self, k: u64) {
        let disc = self.disc;
        let r = disc.data_radius_mm + disc.track_pitch_mm * (k as f64 + 0.5);
        let block_mm = disc.unit_sectors() as f64 * disc.sector_mm;
        let spread = self.spread();
        for (scratch, &(near, far)) in self.scratches.iter().zip(&self.spans) {
            if r < near - scratch.width || r > far + scratch.width {
                continue;
            }
            for (angle, lost) in scratch.crossings(r, disc.spot_mm) {
                let at = disc.track_at_turn(k, angle);
                let (a, b) = (at - lost / 2.0, at + lost / 2.0);
                let (first, last) = ((a / block_mm).floor(), ((b + spread) / block_mm).floor());
                for block in first.max(0.0) as u64..=last.max(0.0) as u64 {
                    self.erased.entry(block).or_default().push((a, b));
                }
            }
        }
    }

    /// Rot spots in unit `block` (starting `start` mm along the track).
    fn rot(&self, block: u64, start: f64, block_mm: f64) -> Vec<(f64, f64)> {
        if self.condition.rot <= 0.0 {
            return Vec::new();
        }
        let disc = self.disc;
        let r = disc.radius_at(start);
        let (r0, r1) = (disc.data_radius_mm, disc.outer_radius());
        let x = ((r - r0) / (r1 - r0)).clamp(0.0, 1.0);
        // As many spots a millimetre of track as on a DVD.
        let per_unit = block_mm / (DVD.unit_sectors() as f64 * DVD.sector_mm);
        let mean = self.condition.rot * ROT_SPOTS * per_unit * (0.1 + 0.9 * x * x * x);
        let mut rng = self.seeder.stream(ROT_STREAM).field_rng(block);
        (0..poisson(&mut rng, mean))
            .map(|_| {
                let at = start + f64::from(uniform(&mut rng)) * block_mm;
                let len = log_normal(&mut rng, ROT_SPOT_MM, ROT_SPREAD);
                (at - len / 2.0, at + len / 2.0)
            })
            .collect()
    }
}
