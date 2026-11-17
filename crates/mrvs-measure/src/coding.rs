//! The artefacts of block-transform coding (MPEG, DV, JPEG): blocking and ringing (mosquito
//! noise), measured on the coding error (decoded − reference) so the picture's own content
//! doesn't count.

use mrvs_core::signal::{Frame, Plane};

/// The transform block, samples.
pub const BLOCK: usize = 8;

/// How much the coding error jumps at block boundaries compared with inside blocks: the mean
/// absolute step of the error between horizontally adjacent samples across the 8-sample
/// boundaries, over the same inside blocks. Uncorrelated error gives about 1; blocking (each
/// block off by its own amount) gives more. 1 when there is no error.
pub fn blockiness(decoded: &Frame, reference: &Frame, plane: usize) -> f64 {
    let (d, r) = (decoded.plane(plane), reference.plane(plane));
    let w = d.width() as usize;
    let (mut edge, mut edges, mut inner, mut inners) = (0.0f64, 0usize, 0.0f64, 0usize);
    for y in 0..d.height() as usize {
        let (dr, rr) = (d.row(y), r.row(y));
        for x in 1..w {
            let step = (f64::from(dr[x] - rr[x]) - f64::from(dr[x - 1] - rr[x - 1])).abs();
            if x % BLOCK == 0 {
                edge += step;
                edges += 1;
            } else {
                inner += step;
                inners += 1;
            }
        }
    }
    let (edge, inner) = (edge / edges.max(1) as f64, inner / inners.max(1) as f64);
    if inner == 0.0 {
        if edge == 0.0 { 1.0 } else { f64::INFINITY }
    } else {
        edge / inner
    }
}

/// A reference sample's largest step to a neighbour (left, right, up or down).
fn gradient(p: &Plane, x: usize, y: usize) -> f32 {
    let (w, h) = (p.width() as usize, p.height() as usize);
    let v = p.row(y)[x];
    let mut g = 0.0f32;
    if x > 0 {
        g = g.max((v - p.row(y)[x - 1]).abs());
    }
    if x + 1 < w {
        g = g.max((v - p.row(y)[x + 1]).abs());
    }
    if y > 0 {
        g = g.max((v - p.row(y - 1)[x]).abs());
    }
    if y + 1 < h {
        g = g.max((v - p.row(y + 1)[x]).abs());
    }
    g
}

/// A step this large in the reference is an edge.
const EDGE: f32 = 0.1;
/// Below this the reference is flat.
const FLAT: f32 = 0.01;

/// Mosquito noise: the RMS coding error over the flat samples of the 8 × 8 blocks that hold
/// an edge of the reference, where ringing from the edge's lost high frequencies shows. 0 if no
/// block has both.
pub fn ringing(decoded: &Frame, reference: &Frame, plane: usize) -> f64 {
    let (d, r) = (decoded.plane(plane), reference.plane(plane));
    let (w, h) = (r.width() as usize, r.height() as usize);
    let (mut sum, mut n) = (0.0f64, 0usize);
    for by in (0..h).step_by(BLOCK) {
        for bx in (0..w).step_by(BLOCK) {
            let ys = by..(by + BLOCK).min(h);
            let xs = bx..(bx + BLOCK).min(w);
            let has_edge = ys
                .clone()
                .any(|y| xs.clone().any(|x| gradient(r, x, y) > EDGE));
            if !has_edge {
                continue;
            }
            for y in ys {
                for x in xs.clone() {
                    if gradient(r, x, y) < FLAT {
                        let e = f64::from(d.row(y)[x] - r.row(y)[x]);
                        sum += e * e;
                        n += 1;
                    }
                }
            }
        }
    }
    if n == 0 { 0.0 } else { (sum / n as f64).sqrt() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::Rational;
    use mrvs_core::signal::{
        ChromaSiting, ColorModel, Colorimetry, FrameFormat, Range, Scan, Subsampling,
    };

    fn frame(f: impl Fn(usize, usize) -> f32) -> Frame {
        let format = FrameFormat {
            width: 64,
            height: 16,
            color_model: ColorModel::YCbCr,
            subsampling: Subsampling::S444,
            siting: ChromaSiting::Center,
            bit_depth: 8,
            range: Range::Limited,
            colorimetry: Colorimetry::Bt709,
            scan: Scan::Progressive,
            frame_rate: Rational::integer(25),
            par: Rational::integer(1),
        };
        let mut fr = Frame::new(format).unwrap();
        for (i, v) in fr.plane_mut(0).data_mut().iter_mut().enumerate() {
            *v = f(i % 64, i / 64);
        }
        fr
    }

    #[test]
    fn block_offsets_are_blocky_and_noise_is_not() {
        let reference = frame(|x, y| ((x * 7 + y * 3) % 50) as f32 / 100.0);
        assert_eq!(blockiness(&reference, &reference, 0), 1.0);
        // Each block off by its own amount, plus a little noise inside.
        let blocky = frame(|x, y| {
            ((x * 7 + y * 3) % 50) as f32 / 100.0
                + (x / 8 % 3) as f32 * 0.02
                + ((x * 13 + y * 5) % 7) as f32 * 0.001
        });
        assert!(blockiness(&blocky, &reference, 0) > 5.0);
        let noisy = frame(|x, y| {
            ((x * 7 + y * 3) % 50) as f32 / 100.0 + ((x * 13 + y * 5) % 7) as f32 * 0.001
        });
        let b = blockiness(&noisy, &reference, 0);
        assert!((0.5..2.0).contains(&b), "{b}");
    }

    #[test]
    fn ringing_is_error_beside_edges() {
        // A vertical edge at x = 20 between flat areas.
        let reference = frame(|x, _| if x < 20 { 0.2 } else { 0.8 });
        assert_eq!(ringing(&reference, &reference, 0), 0.0);
        // Ripples next to the edge, inside its blocks.
        let ringing_frame = frame(|x, y| {
            let base = if x < 20 { 0.2 } else { 0.8 };
            let near = (16..24).contains(&x) && x != 19 && x != 20;
            base + if near {
                0.03 * if (x + y) % 2 == 0 { 1.0 } else { -1.0 }
            } else {
                0.0
            }
        });
        let r = ringing(&ringing_frame, &reference, 0);
        assert!((r - 0.03).abs() < 1e-6, "{r}");
        // The same error far from the edge doesn't count.
        let far = frame(|x, y| {
            let base = if x < 20 { 0.2 } else { 0.8 };
            base + if x >= 40 {
                0.03 * if (x + y) % 2 == 0 { 1.0 } else { -1.0 }
            } else {
                0.0
            }
        });
        assert_eq!(ringing(&far, &reference, 0), 0.0);
    }
}
