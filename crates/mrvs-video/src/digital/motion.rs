//! Motion-compensated interpolation between two pictures, as late-1990s standards converters
//! did it: estimate how blocks move from one picture to the next, then build the picture in
//! between by fetching each pixel from both along its motion vector, so a moving object is in
//! one place instead of two.
//!
//! - **Estimation** ([`estimate`]): forward vectors (picture A → B) for 8×8 blocks of the luma
//!   (plane 0), by block matching (sum of absolute differences, with a small bias towards short
//!   vectors so flat areas stay still). A full search at half resolution, ±`range` across and
//!   ±`range`/2 down, finds the coarse motion; at full resolution each block tries its own and
//!   its neighbours' coarse vectors and zero, refines ±2 pixels and then to half a pixel; a 3×3
//!   median smooths the field.
//! - **Interpolation** ([`interpolate`]) at a time α between A (0) and B (1): each block of the
//!   output picks, from the forward vectors around it and zero, the one along which A and B
//!   agree best (`A(q − αv)` against `B(q + (1 − α)v)`). Each pixel mixes the predictions of the
//!   four nearest blocks' vectors, weighted by distance and by how well A and B agree at that
//!   pixel, so the vector that fits wins at an object's edge. A block that matches badly
//!   (a cut, an uncovered area, a vector out of range) falls back towards a plain mix of A and B,
//!   as real converters did.
//!
//! All arithmetic is in a fixed order, and rayon only splits independent rows and blocks, so the
//! result is the same on every machine.

use mrvs_core::signal::{Frame, FrameFormat, Plane};
use rayon::prelude::*;

/// Block size, in pixels.
pub const BLOCK: usize = 8;

/// Cost per pixel and per pixel of vector length (the bias towards short vectors).
const LENGTH_BIAS: f32 = 5e-4;

/// Mean absolute difference per pixel (black to white is 1) at which a block starts to fall
/// back to a plain mix, and at which it has fully fallen back.
const FALLBACK: (f32, f32) = (0.03, 0.08);

/// How much a pixel's own mismatch counts against a vector, as `1 / (EPS + |A − B|)`.
const PIXEL_EPS: f32 = 0.02;

/// A vector per block: `v` pixels across and down from A to B.
#[derive(Debug, Clone, PartialEq)]
pub struct Vectors {
    /// Blocks across and down.
    pub cols: usize,
    pub rows: usize,
    pub v: Vec<[f32; 2]>,
}

impl Vectors {
    fn new(width: usize, height: usize) -> Vectors {
        let (cols, rows) = (width.div_ceil(BLOCK), height.div_ceil(BLOCK));
        Vectors {
            cols,
            rows,
            v: vec![[0.0; 2]; cols * rows],
        }
    }

    pub fn at(&self, col: usize, row: usize) -> [f32; 2] {
        self.v[row * self.cols + col]
    }
}

/// A sample at integer coordinates, clamped to the plane.
#[inline]
fn px(p: &Plane, x: i64, y: i64) -> f32 {
    let x = x.clamp(0, i64::from(p.width()) - 1) as usize;
    let y = y.clamp(0, i64::from(p.height()) - 1) as usize;
    p.row(y)[x]
}

/// A bilinear sample at `(x, y)`, clamped to the plane.
#[inline]
fn sample(p: &Plane, x: f32, y: f32) -> f32 {
    let (fx, fy) = (x.floor(), y.floor());
    let (ax, ay) = (x - fx, y - fy);
    let (x0, y0) = (fx as i64, fy as i64);
    let top = px(p, x0, y0) * (1.0 - ax) + px(p, x0 + 1, y0) * ax;
    let bottom = px(p, x0, y0 + 1) * (1.0 - ax) + px(p, x0 + 1, y0 + 1) * ax;
    top * (1.0 - ay) + bottom * ay
}

/// Half the size, each sample the mean of a 2×2 square.
fn half(p: &Plane) -> Plane {
    let (w, h) = (p.width().div_ceil(2), p.height().div_ceil(2));
    let mut out = Plane::new(w, h);
    out.data_mut()
        .par_chunks_mut(w as usize)
        .enumerate()
        .for_each(|(y, row)| {
            let y = 2 * y as i64;
            for (x, o) in row.iter_mut().enumerate() {
                let x = 2 * x as i64;
                *o = 0.25 * (px(p, x, y) + px(p, x + 1, y) + px(p, x, y + 1) + px(p, x + 1, y + 1));
            }
        });
    out
}

/// The cost of block `(x0, y0)` (size `n`) of `a` matching `b` moved by `v`: the sum of
/// absolute differences plus the length bias.
fn cost(a: &Plane, b: &Plane, x0: usize, y0: usize, n: usize, v: [f32; 2]) -> f32 {
    let (w, h) = (a.width() as usize, a.height() as usize);
    let (x1, y1) = ((x0 + n).min(w), (y0 + n).min(h));
    let whole = v[0].fract() == 0.0 && v[1].fract() == 0.0;
    let mut sum = 0.0f32;
    for y in y0..y1 {
        let row = a.row(y);
        for (x, &s) in row.iter().enumerate().take(x1).skip(x0) {
            let t = if whole {
                px(b, x as i64 + v[0] as i64, y as i64 + v[1] as i64)
            } else {
                sample(b, x as f32 + v[0], y as f32 + v[1])
            };
            sum += (s - t).abs();
        }
    }
    let count = ((x1 - x0) * (y1 - y0)) as f32;
    sum + LENGTH_BIAS * count * (v[0].abs() + v[1].abs())
}

/// The best of `candidates` (the first wins a tie).
fn best(
    candidates: impl Iterator<Item = [f32; 2]>,
    f: impl Fn([f32; 2]) -> f32,
) -> ([f32; 2], f32) {
    let mut out = ([0.0; 2], f32::INFINITY);
    for c in candidates {
        let k = f(c);
        if k < out.1 {
            out = (c, k);
        }
    }
    out
}

/// Forward motion vectors from `a` to `b` (same size), searching ±`range` pixels across and
/// ±`range`/2 down.
pub fn estimate(a: &Plane, b: &Plane, range: u32) -> Vectors {
    debug_assert_eq!((a.width(), a.height()), (b.width(), b.height()));
    let (w, h) = (a.width() as usize, a.height() as usize);

    // Coarse: a full search at half resolution, blocks of BLOCK there (2·BLOCK here).
    let (ah, bh) = (half(a), half(b));
    let mut coarse = Vectors::new(ah.width() as usize, ah.height() as usize);
    let (rx, ry) = (range.div_ceil(2) as i32, range.div_ceil(4) as i32);
    let cols = coarse.cols;
    coarse.v.par_iter_mut().enumerate().for_each(|(i, out)| {
        let (x0, y0) = ((i % cols) * BLOCK, (i / cols) * BLOCK);
        let candidates = (-ry..=ry).flat_map(|vy| (-rx..=rx).map(move |vx| [vx as f32, vy as f32]));
        *out = best(candidates, |v| cost(&ah, &bh, x0, y0, BLOCK, v)).0;
    });

    // Fine: candidates from the coarse field, refined to whole and then half pixels.
    let mut fine = Vectors::new(w, h);
    let cols = fine.cols;
    fine.v.par_iter_mut().enumerate().for_each(|(i, out)| {
        let (bx, by) = (i % cols, i / cols);
        let (x0, y0) = (bx * BLOCK, by * BLOCK);
        let (cx, cy) = (bx / 2, by / 2);
        let mut candidates = vec![[0.0f32; 2]];
        for (dx, dy) in [(0, 0), (-1, 0), (1, 0), (0, -1), (0, 1)] {
            let (x, y) = (cx as i64 + dx, cy as i64 + dy);
            if (0..coarse.cols as i64).contains(&x) && (0..coarse.rows as i64).contains(&y) {
                let v = coarse.at(x as usize, y as usize);
                candidates.push([2.0 * v[0], 2.0 * v[1]]);
            }
        }
        let f = |v: [f32; 2]| cost(a, b, x0, y0, BLOCK, v);
        let (start, _) = best(candidates.into_iter(), f);
        let around = |c: [f32; 2], r: i32, step: f32| {
            (-r..=r).flat_map(move |dy| {
                (-r..=r).map(move |dx| [c[0] + dx as f32 * step, c[1] + dy as f32 * step])
            })
        };
        // The centre goes first, so it wins ties.
        let (whole, _) = best(std::iter::once(start).chain(around(start, 2, 1.0)), f);
        *out = best(std::iter::once(whole).chain(around(whole, 1, 0.5)), f).0;
    });
    median(&fine)
}

/// A 3×3 median of each component (clamped at the edges).
fn median(field: &Vectors) -> Vectors {
    let mut out = field.clone();
    let (cols, rows) = (field.cols as i64, field.rows as i64);
    out.v.par_iter_mut().enumerate().for_each(|(i, o)| {
        let (bx, by) = ((i as i64) % cols, (i as i64) / cols);
        for (c, out) in o.iter_mut().enumerate() {
            let mut n = [0.0f32; 9];
            let mut k = 0;
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let x = (bx + dx).clamp(0, cols - 1) as usize;
                    let y = (by + dy).clamp(0, rows - 1) as usize;
                    n[k] = field.at(x, y)[c];
                    k += 1;
                }
            }
            n.sort_by(f32::total_cmp);
            *out = n[4];
        }
    });
    out
}

/// The picture at time `alpha` (0 = `a`, 1 = `b`) between two pictures of the same format,
/// along the forward vectors `fwd` ([`estimate`] on their plane 0).
pub fn interpolate(a: &Frame, b: &Frame, fwd: &Vectors, alpha: f32) -> Frame {
    if alpha == 0.0 {
        return a.clone();
    }
    let format: FrameFormat = *a.format();
    let (la, lb) = (a.plane(0), b.plane(0));
    let (w, h) = (la.width() as usize, la.height() as usize);
    let beta = 1.0 - alpha;

    // Each output block's vector, and how far it falls back to a plain mix.
    let mut chosen = Vectors::new(w, h);
    let cols = chosen.cols;
    let mut fallback = vec![0.0f32; chosen.v.len()];
    chosen
        .v
        .par_iter_mut()
        .zip(fallback.par_iter_mut())
        .enumerate()
        .for_each(|(i, (out, fall))| {
            let (bx, by) = (i % cols, i / cols);
            let (x0, y0) = (bx * BLOCK, by * BLOCK);
            let (x1, y1) = ((x0 + BLOCK).min(w), (y0 + BLOCK).min(h));
            let mut candidates = vec![[0.0f32; 2]];
            for dy in -1i64..=1 {
                for dx in -1i64..=1 {
                    let (x, y) = (bx as i64 + dx, by as i64 + dy);
                    if (0..fwd.cols as i64).contains(&x) && (0..fwd.rows as i64).contains(&y) {
                        let v = fwd.at(x as usize, y as usize);
                        if !candidates.contains(&v) {
                            candidates.push(v);
                        }
                    }
                }
            }
            let count = ((x1 - x0) * (y1 - y0)) as f32;
            let f = |v: [f32; 2]| {
                let mut sum = 0.0f32;
                for y in y0..y1 {
                    for x in x0..x1 {
                        let (x, y) = (x as f32, y as f32);
                        sum += (sample(la, x - alpha * v[0], y - alpha * v[1])
                            - sample(lb, x + beta * v[0], y + beta * v[1]))
                        .abs();
                    }
                }
                sum + LENGTH_BIAS * count * (v[0].abs() + v[1].abs())
            };
            let (v, k) = best(candidates.into_iter(), f);
            *out = v;
            let mad = k / count;
            *fall = ((mad - FALLBACK.0) / (FALLBACK.1 - FALLBACK.0)).clamp(0.0, 1.0);
        });

    let mut out = Frame::new(format).expect("the input's format is valid");
    let centre = (BLOCK as f32 - 1.0) / 2.0;
    let (cols, rows) = (chosen.cols, chosen.rows);
    // Each block's influence on a pixel: the four nearest block centres, bilinear.
    let neighbours = |x: usize, y: usize| {
        let u = ((x as f32 - centre) / BLOCK as f32).clamp(0.0, (cols - 1) as f32);
        let v = ((y as f32 - centre) / BLOCK as f32).clamp(0.0, (rows - 1) as f32);
        let (i0, j0) = (u.floor() as usize, v.floor() as usize);
        let (i1, j1) = ((i0 + 1).min(cols - 1), (j0 + 1).min(rows - 1));
        let (fu, fv) = (u - i0 as f32, v - j0 as f32);
        [
            (i0, j0, (1.0 - fu) * (1.0 - fv)),
            (i1, j0, fu * (1.0 - fv)),
            (i0, j1, (1.0 - fu) * fv),
            (i1, j1, fu * fv),
        ]
    };
    // Per pixel: each neighbour's weight (distance and local agreement), vector and fallback,
    // worked out on plane 0 and used for every plane.
    let (chosen, fallback) = (&chosen, &fallback);
    let weights: Vec<[(f32, [f32; 2], f32); 4]> = (0..h)
        .into_par_iter()
        .flat_map_iter(|y| {
            (0..w).map(move |x| {
                let (xf, yf) = (x as f32, y as f32);
                neighbours(x, y).map(|(i, j, d)| {
                    let v = chosen.at(i, j);
                    let diff = (sample(la, xf - alpha * v[0], yf - alpha * v[1])
                        - sample(lb, xf + beta * v[0], yf + beta * v[1]))
                    .abs();
                    (d / (PIXEL_EPS + diff), v, fallback[j * cols + i])
                })
            })
        })
        .collect();
    for p in 0..FrameFormat::PLANES {
        let (pa, pb) = (a.plane(p), b.plane(p));
        out.plane_mut(p)
            .data_mut()
            .par_chunks_mut(w)
            .enumerate()
            .for_each(|(y, row)| {
                let yf = y as f32;
                for (x, o) in row.iter_mut().enumerate() {
                    let xf = x as f32;
                    let plain = beta * pa.row(y)[x] + alpha * pb.row(y)[x];
                    let (mut sum, mut total) = (0.0f32, 0.0f32);
                    for &(wt, v, fall) in &weights[y * w + x] {
                        if wt == 0.0 {
                            continue;
                        }
                        let moved = beta * sample(pa, xf - alpha * v[0], yf - alpha * v[1])
                            + alpha * sample(pb, xf + beta * v[0], yf + beta * v[1]);
                        sum += wt * (fall * plain + (1.0 - fall) * moved);
                        total += wt;
                    }
                    *o = if total > 0.0 { sum / total } else { plain };
                }
            });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A smooth random value at `(x, y)`: a hashed lattice `cell` pixels apart, bilinear.
    fn noise(x: f32, y: f32, cell: f32, salt: u32) -> f32 {
        let hash = |i: i64, j: i64| {
            let mut h =
                (i as u32).wrapping_mul(0x9e37_79b1) ^ (j as u32).wrapping_mul(0x85eb_ca77) ^ salt;
            h ^= h >> 15;
            h = h.wrapping_mul(0x2c1b_3c6d);
            h ^= h >> 12;
            (h & 0xffff) as f32 / 65535.0
        };
        let (u, v) = (x / cell, y / cell);
        let (i, j) = (u.floor() as i64, v.floor() as i64);
        let (fu, fv) = (u - u.floor(), v - v.floor());
        let top = hash(i, j) * (1.0 - fu) + hash(i + 1, j) * fu;
        let bottom = hash(i, j + 1) * (1.0 - fu) + hash(i + 1, j + 1) * fu;
        top * (1.0 - fv) + bottom * fv
    }

    /// A textured picture with no repeats, moved by `(dx, dy)`.
    fn texture(w: u32, h: u32, dx: f32, dy: f32) -> Plane {
        let mut p = Plane::new(w, h);
        for y in 0..h as usize {
            for (x, v) in p.row_mut(y).iter_mut().enumerate() {
                let (x, y) = (x as f32 - dx, y as f32 - dy);
                *v = 0.2 + 0.4 * noise(x, y, 3.0, 1) + 0.3 * noise(x, y, 9.0, 2);
            }
        }
        p
    }

    #[test]
    fn recovers_a_known_shift() {
        for shift in [[3.5f32, 1.0], [-6.0, 0.5], [13.0, -2.5]] {
            let a = texture(96, 64, 0.0, 0.0);
            let b = texture(96, 64, shift[0], shift[1]);
            let field = estimate(&a, &b, 32);
            // Interior blocks (the edges see clamped samples).
            for by in 1..field.rows - 1 {
                for bx in 2..field.cols - 2 {
                    let v = field.at(bx, by);
                    assert!(
                        (v[0] - shift[0]).abs() <= 0.25 && (v[1] - shift[1]).abs() <= 0.25,
                        "{shift:?}: block {bx},{by} has {v:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_flat_picture_stays_still() {
        let mut a = Plane::new(32, 32);
        a.data_mut().fill(0.4);
        let field = estimate(&a, &a.clone(), 16);
        assert!(field.v.iter().all(|v| *v == [0.0, 0.0]));
    }

    #[test]
    fn interpolation_puts_the_picture_half_way() {
        use mrvs_core::Rational;
        use mrvs_core::signal::{ChromaSiting, ColorModel, Colorimetry, Range, Scan, Subsampling};
        let format = FrameFormat {
            width: 96,
            height: 64,
            color_model: ColorModel::YCbCr,
            subsampling: Subsampling::S444,
            siting: ChromaSiting::Left,
            bit_depth: 8,
            range: Range::Limited,
            colorimetry: Colorimetry::Bt709,
            scan: Scan::Progressive,
            frame_rate: Rational::integer(25),
            par: Rational::ONE,
        };
        let frame = |dx: f32| {
            let mut f = Frame::new(format).unwrap();
            *f.plane_mut(0) = texture(96, 64, dx, 0.0);
            f
        };
        let (a, b) = (frame(0.0), frame(8.0));
        let fwd = estimate(a.plane(0), b.plane(0), 16);
        let mid = interpolate(&a, &b, &fwd, 0.5);
        let want = texture(96, 64, 4.0, 0.0);
        let mut worst = 0.0f32;
        for y in 8..56 {
            for x in 16..80 {
                worst = worst.max((mid.plane(0).row(y)[x] - want.row(y)[x]).abs());
            }
        }
        assert!(worst < 0.03, "{worst}");
        // At α = 0 the result is A.
        let start = interpolate(&a, &b, &fwd, 0.0);
        assert_eq!(start.plane(0), a.plane(0));
    }
}
