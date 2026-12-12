//! `[DIGITAL-VIDEO]` frame conversion: chroma subsampling, scaling, colour model and colorimetry,
//! aspect ratio, frame rate and interlacing.
//!
//! [`Converter`] chains them for a stream of frames; the parts are usable on their own (the
//! utility modules, the output and the digital formats reuse them). Everything works on `f32`
//! planes in a fixed summation order, so output is identical on every machine.
//!
//! - [`kernel`]: resampling kernels and precomputed weight tables.
//! - [`chroma`]: siting-aware chroma decimation and interpolation, per field when interlaced.
//! - [`matrix`]: R'G'B' ↔ Y'CbCr and BT.601 ↔ BT.709 (matrix only).
//! - [`aspect`]: 4:3/16:9 pixel aspect ratios (ITU 704 or MPEG 720) and pad/crop/14:9/stretch.
//! - [`scale`]: field-aware scaling of a picture onto some rows of a frame, with anti-flicker.
//! - [`temporal`]: which source frames or fields make each output frame (drop/dup, blend,
//!   per-field pulldown).
//! - [`convert`]: the [`Converter`] and its [`Spec`].
//! - [`crop`]: pixel-exact cropping and padding.
//! - [`shrink`]: pre-shrinking large sources by a whole factor as they are read.
//! - [`motion`]: block motion estimation and motion-compensated interpolation.
//! - [`standards`]: 50 ↔ 59.94 Hz standards conversion (drop/repeat, field blend, motion
//!   compensated).

pub mod aspect;
pub mod chroma;
pub mod convert;
pub mod crop;
pub mod kernel;
pub mod matrix;
pub mod motion;
pub mod optical;
pub mod scale;
pub mod shrink;
pub mod standards;
pub mod temporal;

pub use aspect::{Fit, ParConvention};
pub use convert::{Converter, Spec};
pub use kernel::Scaling;
pub use temporal::RateMode;

use mrvs_core::signal::Plane;
use rayon::prelude::*;

use kernel::Weights;

/// Resamples every row of `src` into the same row of `dst` (`dst` is as wide as `w` has
/// outputs).
pub(crate) fn horizontal(src: &Plane, dst: &mut Plane, w: &Weights) {
    let (sw, dw) = (src.width() as usize, dst.width() as usize);
    dst.data_mut()
        .par_chunks_mut(dw)
        .zip(src.data().par_chunks(sw))
        .for_each(|(out, input)| w.apply(input, out));
}

/// Resamples columns: each `dst` row `y` with an output index `out_index(y)` becomes the
/// weighted sum of `src` rows `in_row(i)`.
pub(crate) fn vertical(
    src: &Plane,
    dst: &mut Plane,
    w: &Weights,
    in_row: impl Fn(usize) -> usize + Sync,
    out_index: impl Fn(usize) -> Option<usize> + Sync,
) {
    let dw = dst.width() as usize;
    dst.data_mut()
        .par_chunks_mut(dw)
        .enumerate()
        .for_each(|(y, out)| {
            if let Some(j) = out_index(y) {
                w.apply_rows(j, |i| src.row(in_row(i)), out);
            }
        });
}
