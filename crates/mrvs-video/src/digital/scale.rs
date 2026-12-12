//! Spatial scaling of one picture (a frame or a field) onto some rows of an output frame.
//!
//! Positions are mapped through the aspect [`Placement`] in frame-row units, so a field is
//! scaled as a field: its rows sit at frame rows `2i + parity`, and an output field's rows at
//! `2j + parity`. Moving a field to the other parity (a field-order change) or making a full
//! frame from one field (bob) is the same vertical resampling. Output pixels outside the
//! placement's target rectangle are black.
//!
//! **Anti-flicker:** when output fields are cut from a progressive picture, each output row can
//! be mixed with its frame neighbours, `[s/4, 1 − s/2, s/4]`, which softens interline twitter on
//! fine vertical detail as broadcast encoders did. At full strength the vertical frequency of
//! one cycle per two frame rows is removed.

use mrvs_core::signal::{Parity, Plane};
use rayon::prelude::*;

use super::aspect::Placement;
use super::kernel::{Kernel, Scaling, Weights};

/// The rows of a frame that a picture or an output part covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Rows {
    All,
    Field(Parity),
}

impl Rows {
    fn step(self) -> usize {
        match self {
            Rows::All => 1,
            Rows::Field(_) => 2,
        }
    }

    fn offset(self) -> usize {
        match self {
            Rows::All | Rows::Field(Parity::Top) => 0,
            Rows::Field(Parity::Bottom) => 1,
        }
    }

    /// How many rows of a frame `height` tall it covers.
    fn count(self, height: usize) -> usize {
        (height + self.step() - 1 - self.offset()) / self.step()
    }

    /// Whether frame row `y` belongs to it.
    fn contains(self, y: usize) -> bool {
        y % self.step() == self.offset()
    }
}

/// Writes `rows` of `src` (a picture already scaled at weight one) into the same rows of `dst`,
/// times `weight`; with `accumulate`, adds to what is there instead. The same arithmetic as
/// [`Scaler::run`] writing those rows, so scaling once and blending later is exact.
pub(crate) fn blend_rows(src: &Plane, dst: &mut Plane, rows: Rows, weight: f32, accumulate: bool) {
    let w = dst.width() as usize;
    debug_assert_eq!((src.width(), src.height()), (dst.width(), dst.height()));
    dst.data_mut()
        .par_chunks_mut(w)
        .zip(src.data().par_chunks(w))
        .enumerate()
        .filter(|(y, _)| rows.contains(*y))
        .for_each(|(_, (out, value))| {
            for (o, &v) in out.iter_mut().zip(value) {
                if accumulate {
                    *o += weight * v;
                } else {
                    *o = weight * v;
                }
            }
        });
}

/// A precomputed scaling from source rows to output rows.
#[derive(Debug, Clone)]
pub struct Scaler {
    src_rows: Rows,
    dst_rows: Rows,
    dst_width: usize,
    /// Output columns `x0 .. x0 + h.len()` are inside the picture.
    x0: usize,
    h: Weights,
    /// Output frame rows inside the picture, and their weights over source picture rows.
    rows: Vec<usize>,
    v: Weights,
    /// Whether every output sample is a copy of the same source sample.
    identity: bool,
}

/// What a [`Scaler`] maps.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScaleSpec {
    pub src_size: (u32, u32),
    pub src_rows: Rows,
    pub dst_size: (u32, u32),
    pub dst_rows: Rows,
    pub placement: Placement,
    pub scaling: Scaling,
    /// Anti-flicker strength (0–1); applied only from a progressive picture to a field.
    pub anti_flicker: f64,
}

impl Scaler {
    pub fn new(spec: &ScaleSpec) -> Scaler {
        let ScaleSpec {
            src_size: (sw, sh),
            src_rows,
            dst_size: (dw, dh),
            dst_rows,
            placement: Placement { src, dst },
            scaling,
            anti_flicker,
        } = *spec;
        let kernel = Kernel::Scaling(scaling);
        let (x0, x1) = (dst.x as usize, (dst.x + dst.w) as usize);
        let (y0, y1) = (dst.y as usize, (dst.y + dst.h) as usize);

        let sx = src.w / dst.w;
        let h = Weights::new(
            sw as usize,
            x1 - x0,
            |j| src.x + ((x0 + j) as f64 + 0.5 - dst.x) * sx - 0.5,
            kernel,
            sx,
        );

        let sy = src.h / dst.h;
        let (step, off) = (src_rows.step() as f64, src_rows.offset() as f64);
        let rows: Vec<usize> = (0..dh as usize)
            .filter(|&y| dst_rows.contains(y) && (y0..y1).contains(&y))
            .collect();
        let n_src = src_rows.count(sh as usize).max(1);
        let at = |shift: f64| {
            let rows = &rows;
            Weights::new(
                n_src,
                rows.len(),
                move |j| {
                    let y = rows[j] as f64 + shift;
                    (src.y + (y + 0.5 - dst.y) * sy - 0.5 - off) / step
                },
                kernel,
                sy / step,
            )
        };
        let s = anti_flicker.clamp(0.0, 1.0);
        let v = if s > 0.0 && src_rows == Rows::All && dst_rows != Rows::All {
            Weights::mix(&[
                (s / 4.0, &at(-1.0)),
                (1.0 - s / 2.0, &at(0.0)),
                (s / 4.0, &at(1.0)),
            ])
        } else {
            at(0.0)
        };
        let identity = (x0, x1) == (0, dw as usize)
            && sw == dw
            && h.is_identity()
            && rows.iter().enumerate().all(|(j, &y)| {
                // A row outside the source's field rows can't be a copy (and is checked first,
                // so the index below doesn't underflow).
                src_rows.contains(y)
                    && v.taps(j) == [(((y - src_rows.offset()) / src_rows.step()) as u32, 1.0)]
            });
        Scaler {
            src_rows,
            dst_rows,
            dst_width: dw as usize,
            x0,
            h,
            rows,
            v,
            identity,
        }
    }

    /// Scales `src` (a whole frame's plane; the picture is its `src_rows`) into the output rows
    /// of `dst`, times `weight`. With `accumulate`, adds to what is there instead.
    pub fn run(&self, src: &Plane, dst: &mut Plane, weight: f32, accumulate: bool) {
        let w = self.dst_width;
        debug_assert_eq!(dst.width() as usize, w);
        let src_row = |i: usize| self.src_rows.offset() + self.src_rows.step() * i;
        // Which output row index each frame row has, if any.
        let mut index = vec![usize::MAX; dst.height() as usize];
        for (j, &y) in self.rows.iter().enumerate() {
            index[y] = j;
        }
        let write = |out: &mut [f32], value: &[f32]| {
            for (o, &v) in out.iter_mut().zip(value) {
                if accumulate {
                    *o += weight * v;
                } else {
                    *o = weight * v;
                }
            }
        };
        if self.identity {
            dst.data_mut()
                .par_chunks_mut(w)
                .enumerate()
                .filter(|(y, _)| self.dst_rows.contains(*y))
                .for_each(|(y, out)| write(out, src.row(src_row(index[y]))));
            return;
        }

        // Horizontal pass over the source rows the vertical pass reads.
        let (lo, hi) = (0..self.v.len())
            .flat_map(|j| self.v.taps(j).iter().map(|t| t.0 as usize))
            .fold((usize::MAX, 0), |(lo, hi), i| (lo.min(i), hi.max(i)));
        let mut tmp = vec![0.0f32; if lo > hi { 0 } else { (hi - lo + 1) * w }];
        let (x0, n) = (self.x0, self.h.len());
        tmp.par_chunks_mut(w).enumerate().for_each(|(k, row)| {
            self.h.apply(src.row(src_row(lo + k)), &mut row[x0..x0 + n]);
        });

        dst.data_mut()
            .par_chunks_mut(w)
            .enumerate()
            .filter(|(y, _)| self.dst_rows.contains(*y))
            .for_each_init(
                || vec![0.0f32; w],
                |line, (y, out)| {
                    let j = index[y];
                    if j == usize::MAX {
                        // Outside the picture: black.
                        line.fill(0.0);
                    } else {
                        self.v
                            .apply_rows(j, |i| &tmp[(i - lo) * w..(i - lo + 1) * w], line);
                    }
                    write(out, line);
                },
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::digital::aspect::Rect;

    fn plane(w: u32, h: u32, f: impl Fn(usize, usize) -> f32) -> Plane {
        let mut p = Plane::new(w, h);
        for y in 0..h as usize {
            for (x, v) in p.row_mut(y).iter_mut().enumerate() {
                *v = f(x, y);
            }
        }
        p
    }

    fn full(sw: u32, sh: u32, dw: u32, dh: u32) -> Placement {
        Placement {
            src: Rect::full(sw, sh),
            dst: Rect::full(dw, dh),
        }
    }

    fn spec(sw: u32, sh: u32, dw: u32, dh: u32, scaling: Scaling) -> ScaleSpec {
        ScaleSpec {
            src_size: (sw, sh),
            src_rows: Rows::All,
            dst_size: (dw, dh),
            dst_rows: Rows::All,
            placement: full(sw, sh, dw, dh),
            scaling,
            anti_flicker: 0.0,
        }
    }

    #[test]
    fn one_to_one_is_exact() {
        let src = plane(16, 8, |x, y| (x * 7 + y * 3) as f32 * 0.01);
        for scaling in [Scaling::Nearest, Scaling::Bilinear, Scaling::Bicubic] {
            let s = Scaler::new(&spec(16, 8, 16, 8, scaling));
            assert!(s.identity);
            let mut dst = Plane::new(16, 8);
            s.run(&src, &mut dst, 1.0, false);
            assert_eq!(dst, src);
        }
    }

    #[test]
    fn nearest_doubles_exactly() {
        let src = plane(8, 4, |x, y| (x + 10 * y) as f32);
        let s = Scaler::new(&spec(8, 4, 16, 8, Scaling::Nearest));
        let mut dst = Plane::new(16, 8);
        s.run(&src, &mut dst, 1.0, false);
        for y in 0..8 {
            for x in 0..16 {
                assert_eq!(dst.row(y)[x], src.row(y / 2)[x / 2], "{x},{y}");
            }
        }
    }

    #[test]
    fn flat_stays_flat_and_outside_is_black() {
        let src = plane(40, 30, |_, _| 0.6);
        let placement = Placement {
            src: Rect::full(40, 30),
            dst: Rect {
                x: 4.0,
                y: 3.0,
                w: 20.0,
                h: 15.0,
            },
        };
        let s = Scaler::new(&ScaleSpec {
            placement,
            ..spec(40, 30, 32, 24, Scaling::Bicubic)
        });
        let mut dst = plane(32, 24, |_, _| 9.0);
        s.run(&src, &mut dst, 1.0, false);
        for y in 0..24 {
            for x in 0..32 {
                let inside = (4..24).contains(&x) && (3..18).contains(&y);
                let want = if inside { 0.6 } else { 0.0 };
                assert!(
                    (dst.row(y)[x] - want).abs() < 1e-6,
                    "{x},{y}: {}",
                    dst.row(y)[x]
                );
            }
        }
    }

    #[test]
    fn a_field_moved_to_the_other_parity_is_shifted_half_a_field_line() {
        // A vertical ramp v = frame row: the top field's rows hold 0, 2, 4, … Moved onto bottom
        // rows 1, 3, 5, … it should read the ramp at the bottom rows' positions in the top
        // field's frame (1, 3, 5: interpolated between neighbours).
        let src = plane(4, 20, |_, y| y as f32);
        let s = Scaler::new(&ScaleSpec {
            src_rows: Rows::Field(Parity::Top),
            dst_rows: Rows::Field(Parity::Bottom),
            ..spec(4, 20, 4, 20, Scaling::Bilinear)
        });
        let mut dst = Plane::new(4, 20);
        s.run(&src, &mut dst, 1.0, false);
        for y in (3..17).step_by(2) {
            assert!(
                (dst.row(y)[0] - y as f32).abs() < 1e-5,
                "row {y}: {}",
                dst.row(y)[0]
            );
        }
        // The top rows weren't touched.
        assert!(dst.row(4).iter().all(|&v| v == 0.0));
    }

    #[test]
    fn anti_flicker_removes_line_rate_detail() {
        // Alternating rows (+1, −1): the vertical frequency of interline twitter.
        let src = plane(4, 20, |_, y| if y % 2 == 0 { 1.0 } else { -1.0 });
        for (s, want) in [(0.0, 1.0), (0.5, 0.5), (1.0, 0.0)] {
            let sc = Scaler::new(&ScaleSpec {
                dst_rows: Rows::Field(Parity::Top),
                anti_flicker: s,
                ..spec(4, 20, 4, 20, Scaling::Bicubic)
            });
            let mut dst = Plane::new(4, 20);
            sc.run(&src, &mut dst, 1.0, false);
            assert!(
                (dst.row(8)[0] - want).abs() < 1e-6,
                "{s}: {}",
                dst.row(8)[0]
            );
        }
    }

    #[test]
    fn weights_accumulate() {
        let a = plane(8, 8, |_, _| 1.0);
        let b = plane(8, 8, |_, _| 0.0);
        let s = Scaler::new(&spec(8, 8, 8, 8, Scaling::Bicubic));
        let mut dst = Plane::new(8, 8);
        s.run(&a, &mut dst, 0.25, false);
        s.run(&b, &mut dst, 0.75, true);
        assert!(dst.data().iter().all(|&v| (v - 0.25).abs() < 1e-7));
    }
}
