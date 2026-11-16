//! The optical standards converter of the 1960s: a camera on one standard pointed at a monitor
//! on the other. [`Optical`] runs on the frames a field-blending
//! [`StandardsConverter`](super::standards::StandardsConverter) makes (the camera's tube
//! integrating more than one monitor field), and adds what the optics and the tubes did. For each
//! output field, in time order:
//!
//! 1. **Geometry**: the monitor's and the lens's barrel distortion (negative: pincushion),
//!    with the camera framed on the monitor's width: the middle of each side stays, the corners
//!    are pulled in by `geometry` of the half-diagonal and go black.
//! 2. **Softness**: the monitor's spot and the lens, a Gaussian that is round on the picture,
//!    −3 dB at `bandwidth_mhz` across.
//! 3. **Beat flicker**: the tube stores the light of each row over one output field; the monitor
//!    refreshes that row once per input field and its phosphor decays (`phosphor_ms`). How much
//!    light a row gets depends on where the monitor's refresh falls in the camera's window, which
//!    drifts at the difference of the rates (about 10 Hz): a dark band rolls through the picture.
//! 4. **Lag**: the camera tube keeps part of the last field (`lag`), so moving things smear.
//!
//! Samples are signal-normalised (Y' 0 at black, Cb and Cr 0 at grey), so gains and black
//! borders apply to every plane alike.

use mrvs_core::signal::{Frame, FrameFormat, Parity, Plane, Scan};
use mrvs_core::{CoreError, Rational};

/// What an [`Optical`] converter does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OpticalSpec {
    /// The monitor phosphor's decay time constant, ms.
    pub phosphor_ms: f64,
    /// How much of the beat flicker shows: 0 (none) to 1 (as the phosphor gives it).
    pub flicker: f64,
    /// The camera tube's lag: the share of the last field kept (0–0.9).
    pub lag: f64,
    /// The optics' −3 dB bandwidth across the picture, MHz on the BT.601 line.
    pub bandwidth_mhz: f64,
    /// The barrel distortion: how far the corners move in, as a fraction of the half-diagonal,
    /// with the middle of each side fixed (negative: pincushion).
    pub geometry: f64,
}

impl Default for OpticalSpec {
    fn default() -> Self {
        OpticalSpec {
            phosphor_ms: 10.0,
            flicker: 1.0,
            lag: 0.3,
            bandwidth_mhz: 2.5,
            geometry: 0.03,
        }
    }
}

/// The camera-on-monitor stage. Push frames in order with [`Optical::process`].
#[derive(Debug)]
pub struct Optical {
    format: FrameFormat,
    spec: OpticalSpec,
    /// Output and monitor field periods, s.
    t_out: f64,
    t_in: f64,
    /// Fields done so far.
    field: u64,
    /// The last output (rows of the last field of each parity), for the lag.
    last: Option<Frame>,
    /// Whether the last frame has a field done (so lag can read the other parity).
    has_last: bool,
}

/// One field of one plane: `rows` rows of `width`, row `i` being frame row `first + step·i`.
struct FieldRows {
    width: usize,
    rows: usize,
    first: usize,
    step: usize,
}

impl Optical {
    /// An optical stage for frames of `format` (the camera's standard) filming a monitor that
    /// shows `monitor_field_rate` fields per second.
    pub fn new(
        format: FrameFormat,
        monitor_field_rate: Rational,
        spec: &OpticalSpec,
    ) -> Result<Optical, CoreError> {
        format.validate()?;
        let rate = monitor_field_rate.to_f64();
        let positive = |x: f64| x > 0.0;
        if !positive(rate) || !positive(spec.phosphor_ms) || !positive(spec.bandwidth_mhz) {
            return Err(CoreError::Incompatible(
                "the optical converter needs a monitor rate, a phosphor decay and a bandwidth"
                    .into(),
            ));
        }
        let fields = match format.scan {
            Scan::Interlaced(_) => 2.0,
            Scan::Progressive => 1.0,
        };
        Ok(Optical {
            format,
            spec: *spec,
            t_out: 1.0 / (format.frame_rate.to_f64() * fields),
            t_in: 1.0 / rate,
            field: 0,
            last: None,
            has_last: false,
        })
    }

    /// Films one frame (its fields in time order).
    pub fn process(&mut self, mut frame: Frame) -> Frame {
        let parities: Vec<(usize, usize)> = match self.format.scan {
            Scan::Interlaced(order) => {
                let first = match order.first() {
                    Parity::Top => 0,
                    Parity::Bottom => 1,
                };
                vec![(first, 2), (1 - first, 2)]
            }
            Scan::Progressive => vec![(0, 1)],
        };
        let mut last = self.last.take().unwrap_or_else(|| frame.clone());
        for (first, step) in parities {
            for p in 0..3 {
                let plane = frame.plane(p);
                let (w, h) = (plane.width() as usize, plane.height() as usize);
                // Planes subsampled vertically keep the frame's field structure on their rows.
                let rows = h.saturating_sub(first).div_ceil(step);
                let f = FieldRows {
                    width: w,
                    rows,
                    first,
                    step,
                };
                let mut buf = self.warp(&frame, p, &f, h);
                self.soften(&mut buf, &f, w, h);
                self.flicker(&mut buf, &f, h);
                self.lag(&mut buf, &last, p, &f, h);
                let plane = frame.plane_mut(p);
                for i in 0..f.rows {
                    let y = f.first + f.step * i;
                    plane.row_mut(y).copy_from_slice(&buf[i * w..(i + 1) * w]);
                    last.plane_mut(p)
                        .row_mut(y)
                        .copy_from_slice(&buf[i * w..(i + 1) * w]);
                }
            }
            self.field += 1;
            self.has_last = true;
        }
        self.last = Some(last);
        frame
    }

    /// The picture's shape: width over height.
    fn aspect(&self) -> f64 {
        f64::from(self.format.width) * self.format.par.to_f64() / f64::from(self.format.height)
    }

    /// Step 1: the field's rows of plane `p`, through the barrel distortion.
    fn warp(&self, frame: &Frame, p: usize, f: &FieldRows, h: usize) -> Vec<f32> {
        let plane = frame.plane(p);
        let w = f.width;
        let mut out = vec![0.0f32; w * f.rows];
        let g = self.spec.geometry;
        if g == 0.0 {
            for i in 0..f.rows {
                out[i * w..(i + 1) * w].copy_from_slice(plane.row(f.first + f.step * i));
            }
            return out;
        }
        let a = self.aspect();
        // Squared radius 1 at the corners, round on the picture.
        let norm = a * a + 1.0;
        // The camera is framed on the monitor's width: the middle of each side stays put, and
        // `k` is set so the corners (r² = 1) move by `g`: (1 + k) / (1 + k·q) = 1 + g.
        let q = a * a / norm;
        let k = g / (1.0 - (1.0 + g) * q);
        let side = 1.0 + k * q;
        for i in 0..f.rows {
            let y = (f.first + f.step * i) as f64;
            let v = (y + 0.5) / h as f64 * 2.0 - 1.0;
            for x in 0..w {
                let u = (x as f64 + 0.5) / w as f64 * 2.0 - 1.0;
                let r2 = ((u * a).powi(2) + v * v) / norm;
                let s = (1.0 + k * r2) / side;
                let (us, vs) = (u * s, v * s);
                let xs = (us + 1.0) * 0.5 * w as f64 - 0.5;
                let ys = (vs + 1.0) * 0.5 * h as f64 - 0.5;
                out[i * w + x] = sample_field(plane, f, xs, ys);
            }
        }
        out
    }

    /// Step 2: the Gaussian spot, across and down (within the field).
    fn soften(&self, buf: &mut [f32], f: &FieldRows, w: usize, h: usize) {
        // σ across in luma samples at the BT.601 rate, as a fraction of the picture's width.
        let fs_luma = 13.5e6 * f64::from(self.format.width) / 720.0;
        let sigma_f = self.spec.bandwidth_mhz * 1e6 / core::f64::consts::LN_2.sqrt();
        let sigma_luma = fs_luma / (2.0 * core::f64::consts::PI * sigma_f);
        let frac_x = sigma_luma / f64::from(self.format.width);
        let sigma_x = frac_x * w as f64;
        // Round on the picture: the same size down, in this plane's field rows.
        let sigma_y = frac_x * self.aspect() * h as f64 / f.step as f64;
        let taps_x = gaussian(sigma_x);
        let taps_y = gaussian(sigma_y);
        if taps_x.len() > 1 {
            let mut row = vec![0.0f32; w];
            for i in 0..f.rows {
                let line = &mut buf[i * w..(i + 1) * w];
                convolve(line, &taps_x, &mut row);
                line.copy_from_slice(&row);
            }
        }
        if taps_y.len() > 1 && f.rows > 1 {
            let mut col = vec![0.0f32; f.rows];
            let mut tmp = vec![0.0f32; f.rows];
            for x in 0..w {
                for i in 0..f.rows {
                    col[i] = buf[i * w + x];
                }
                convolve(&col, &taps_y, &mut tmp);
                for i in 0..f.rows {
                    buf[i * w + x] = tmp[i];
                }
            }
        }
    }

    /// Step 3: each row's gain from the light the tube stored.
    fn flicker(&self, buf: &mut [f32], f: &FieldRows, h: usize) {
        if self.spec.flicker == 0.0 {
            return;
        }
        let w = f.width;
        for i in 0..f.rows {
            let y = f.first + f.step * i;
            let v = (y as f64 + 0.5) / h as f64;
            let g = self.gain(self.field, v);
            let gain = (1.0 + self.spec.flicker * (g - 1.0)) as f32;
            for s in &mut buf[i * w..(i + 1) * w] {
                *s *= gain;
            }
        }
    }

    /// The stored light of output field `n` at picture height `v` (0–1), over its mean.
    pub fn gain(&self, n: u64, v: f64) -> f64 {
        let tau = self.spec.phosphor_ms * 1e-3;
        let (t_in, t_out) = (self.t_in, self.t_out);
        // The camera reads the row at the end of its window; the monitor refreshed it at
        // k·T_in + v·T_in.
        let end = n as f64 * t_out + v * t_out + t_out;
        let start = end - t_out;
        let phase = (start - v * t_in).rem_euclid(t_in);
        stored_light(phase, t_out, t_in, tau) / (t_out * tau / t_in)
    }

    /// Step 4: the tube keeps part of the last field.
    fn lag(&self, buf: &mut [f32], last: &Frame, p: usize, f: &FieldRows, h: usize) {
        let k = self.spec.lag as f32;
        if k == 0.0 || !self.has_last {
            return;
        }
        let w = f.width;
        let plane = last.plane(p);
        for i in 0..f.rows {
            let y = f.first + f.step * i;
            let (a, b) = if f.step == 1 {
                (y, y)
            } else {
                // The other parity's rows either side (the last field written).
                let up = if y >= 1 { y - 1 } else { y + 1 };
                let down = if y + 1 < h { y + 1 } else { up };
                (up, down)
            };
            let (ra, rb) = (plane.row(a), plane.row(b));
            for x in 0..w {
                let prev = 0.5 * (ra[x] + rb[x]);
                let s = &mut buf[i * w + x];
                *s = (1.0 - k) * *s + k * prev;
            }
        }
    }
}

/// Bilinear sample of a plane at (`x`, `y`) in frame coordinates, from the field's own rows only;
/// 0 outside the picture.
fn sample_field(plane: &Plane, f: &FieldRows, x: f64, y: f64) -> f32 {
    let (w, h) = (f.width as f64, plane.height() as f64);
    if x < -0.5 || x > w - 0.5 || y < -0.5 || y > h - 0.5 {
        return 0.0;
    }
    let x = x.clamp(0.0, w - 1.0);
    // In field rows.
    let fy = ((y - f.first as f64) / f.step as f64).clamp(0.0, (f.rows - 1) as f64);
    let (x0, y0) = (x.floor() as usize, fy.floor() as usize);
    let (x1, y1) = ((x0 + 1).min(f.width - 1), (y0 + 1).min(f.rows - 1));
    let (dx, dy) = ((x - x0 as f64) as f32, (fy - y0 as f64) as f32);
    let row = |i: usize| plane.row(f.first + f.step * i);
    let (r0, r1) = (row(y0), row(y1));
    let top = r0[x0] * (1.0 - dx) + r0[x1] * dx;
    let bottom = r1[x0] * (1.0 - dx) + r1[x1] * dx;
    top * (1.0 - dy) + bottom * dy
}

/// Normalised Gaussian taps of `sigma` samples (one tap when it is negligible).
fn gaussian(sigma: f64) -> Vec<f32> {
    if sigma < 0.05 {
        return vec![1.0];
    }
    let half = (4.0 * sigma).ceil() as i64;
    let taps: Vec<f64> = (-half..=half)
        .map(|t| (-((t * t) as f64) / (2.0 * sigma * sigma)).exp())
        .collect();
    let sum: f64 = taps.iter().sum();
    taps.iter().map(|t| (t / sum) as f32).collect()
}

/// `out = input ∗ taps` (centred), the ends held.
fn convolve(input: &[f32], taps: &[f32], out: &mut [f32]) {
    let n = input.len() as i64;
    let half = (taps.len() / 2) as i64;
    for (i, o) in out.iter_mut().enumerate() {
        let mut acc = 0.0f32;
        for (k, t) in taps.iter().enumerate() {
            let j = (i as i64 + k as i64 - half).clamp(0, n - 1);
            acc += t * input[j as usize];
        }
        *o = acc;
    }
}

/// The light a phosphor refreshed every `period` (decaying with `tau`) gives over `len` seconds
/// starting `phase` after a refresh: the integral of Σ exp(−(t − t_k)/τ).
fn stored_light(phase: f64, len: f64, period: f64, tau: f64) -> f64 {
    // One period's sum of every earlier pulse at phase p is exp(−p/τ) / (1 − exp(−T/τ)).
    let scale = 1.0 / (1.0 - (-period / tau).exp());
    let piece = |p0: f64, p1: f64| tau * ((-p0 / tau).exp() - (-p1 / tau).exp()) * scale;
    let mut total = 0.0;
    let mut p = phase;
    let mut left = len;
    while left > 1e-15 {
        let step = left.min(period - p);
        total += piece(p, p + step);
        left -= step;
        p = 0.0;
    }
    total
}

#[cfg(test)]
mod tests {
    use mrvs_core::signal::{
        ChromaSiting, ColorModel, Colorimetry, FieldOrder, Range, Subsampling,
    };

    use super::*;

    fn format() -> FrameFormat {
        FrameFormat {
            width: 720,
            height: 480,
            color_model: ColorModel::YCbCr,
            subsampling: Subsampling::S444,
            siting: ChromaSiting::Left,
            bit_depth: 10,
            range: Range::Limited,
            colorimetry: Colorimetry::Bt601_525,
            scan: Scan::Interlaced(FieldOrder::Bff),
            frame_rate: Rational::NTSC_FRAME,
            par: Rational::new(10, 11),
        }
    }

    fn textured() -> Frame {
        let mut f = Frame::new(format()).unwrap();
        for p in 0..3 {
            let plane = f.plane_mut(p);
            for y in 0..480 {
                for (x, s) in plane.row_mut(y).iter_mut().enumerate() {
                    *s = (((x * 7 + y * 13 + p * 5) % 31) as f32) / 31.0 - 0.2;
                }
            }
        }
        f
    }

    #[test]
    fn nothing_on_changes_nothing() {
        let spec = OpticalSpec {
            phosphor_ms: 10.0,
            flicker: 0.0,
            lag: 0.0,
            bandwidth_mhz: 1e6,
            geometry: 0.0,
        };
        let mut o = Optical::new(format(), Rational::integer(50), &spec).unwrap();
        for _ in 0..3 {
            let f = textured();
            let out = o.process(f.clone());
            for p in 0..3 {
                for (a, b) in out.plane(p).data().iter().zip(f.plane(p).data()) {
                    assert!((a - b).abs() < 1e-4);
                }
            }
        }
    }

    #[test]
    fn flicker_averages_to_one_and_beats() {
        let o = Optical::new(format(), Rational::integer(50), &OpticalSpec::default()).unwrap();
        let gains: Vec<f64> = (0..600).map(|n| o.gain(n, 0.5)).collect();
        let mean = gains.iter().sum::<f64>() / gains.len() as f64;
        let (lo, hi) = gains
            .iter()
            .fold((f64::MAX, f64::MIN), |(a, b), &g| (a.min(g), b.max(g)));
        println!("gain {lo:.3}–{hi:.3}, mean {mean:.4}");
        assert!((mean - 1.0).abs() < 0.01, "{mean}");
        assert!(hi - lo > 0.2, "{lo} {hi}");
        // The same rates as the monitor's: every field gets the same light.
        let same = Optical::new(format(), Rational::NTSC_FIELD, &OpticalSpec::default()).unwrap();
        let g: Vec<f64> = (0..10).map(|n| same.gain(n, 0.3)).collect();
        assert!(g.iter().all(|x| (x - g[0]).abs() < 1e-9), "{g:?}");
    }

    #[test]
    fn barrel_keeps_the_centre_and_blacks_the_corners() {
        let spec = OpticalSpec {
            flicker: 0.0,
            lag: 0.0,
            bandwidth_mhz: 1e6,
            geometry: 0.05,
            ..OpticalSpec::default()
        };
        let mut o = Optical::new(format(), Rational::integer(50), &spec).unwrap();
        let mut f = Frame::new(format()).unwrap();
        for y in 0..480 {
            f.plane_mut(0).row_mut(y).fill(0.5);
        }
        let out = o.process(f);
        assert!((out.plane(0).row(240)[360] - 0.5).abs() < 1e-6);
        assert_eq!(out.plane(0).row(0)[0], 0.0);
        assert_eq!(out.plane(0).row(479)[719], 0.0);
        // The middle of the sides stays inside (the corners go first).
        assert!(out.plane(0).row(240)[2] > 0.4);
    }
}
