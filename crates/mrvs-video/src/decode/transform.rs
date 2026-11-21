//! Transform PAL: chroma separated in the frequency domain, in 2D (within a field) or 3D
//! (across eight fields).
//!
//! Adapted from ld-decode's Transform PAL filters (`transformpal2d.cpp`, `transformpal3d.cpp`,
//! now maintained in decode-orc), GPL-3.0-or-later: © 2018 William Andrew Steer, © 2018–2026
//! Simon Inns, © 2019–2021 Adam Sampson. They follow Jim Easterbrook's pyctools-pal; see
//! <http://www.jim-easterbrook.me.uk/pal/> for the algorithm.
//!
//! The composite signal is resampled to 4fsc, so the subcarrier advances exactly a quarter
//! cycle per sample, and cut into overlapping tiles under a raised-cosine window: 32 samples ×
//! 16 field lines in 2D; 16 samples × 32 frame rows × 8 fields in 3D (each field on its own
//! rows, the others blank). Modulated chroma's spectrum is symmetric about the U carrier in
//! every axis (and V's, an alias of it), and luma's isn't, so each bin between 0.5 and 1.5 fsc
//! is kept only when its magnitude is close to its reflection's. The inverse transforms, added
//! up, are the chroma; luma is the input minus it.
//!
//! Unlike ld-decode, the reflection centre isn't fixed: it is computed from the colour system's
//! subcarrier and V switch, and a system whose carrier doesn't sit on whole bins (anything but
//! PAL, PAL-M and PAL-N) has no Transform PAL.

use std::collections::VecDeque;

use mrvs_core::signal::{AnalogField, AnalogFormat};
use mrvs_core::standards::{ColorSystem, LineStandard};
use mrvs_dsp::fft::{TileFft, TileScratch};
use mrvs_dsp::resample::Interpolator;
use mrvs_dsp::response::Complex;
use rayon::prelude::*;

use crate::encode::v_switch;
use crate::raster::Raster;

/// Transform PAL in two or three dimensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransformDims {
    /// Within each field: 32 samples × 16 lines.
    TwoD,
    /// Across eight fields: 16 samples × 32 frame rows × 8 fields.
    ThreeD,
}

impl TransformDims {
    /// The tile, `[fields, rows, samples]`.
    pub const fn tile(self) -> [usize; 3] {
        match self {
            TransformDims::TwoD => [1, 16, 32],
            TransformDims::ThreeD => [8, 32, 16],
        }
    }

    /// Fields of delay before a field's chroma is complete.
    pub const fn latency(self) -> usize {
        self.tile()[0] - 1
    }
}

/// How far from a whole bin the carrier may be.
const BIN_TOLERANCE: f64 = 0.1;

/// How far a line's picture may be from its nominal place, µs (a line's timing offset: a
/// VCR's wow, skew and tension add up to a few µs). The picture of a line further off loses its
/// chroma beyond this.
const MAX_SHIFT_US: f64 = 8.0;

/// `x` wrapped to [0, 1).
fn wrap(x: f64) -> f64 {
    x - libm::floor(x)
}

/// `x` wrapped to [−½, ½).
fn wrap_half(x: f64) -> f64 {
    x - libm::floor(x + 0.5)
}

/// The absolute line of line `n` of field `z` of a stream starting with a first field.
fn absolute_line(standard: LineStandard, z: u64, n: u32) -> u64 {
    let total = u64::from(standard.total_lines());
    let before = if standard.is_interlaced() {
        (z / 2) * total + (z % 2) * u64::from(standard.lines_per_field()[0])
    } else {
        z * total
    };
    before + u64::from(n)
}

/// Each picture row of field-in-frame `fim`, with its field line, in row order.
fn rows_of(raster: &Raster, fim: usize) -> Vec<(u32, u32)> {
    let count = raster.format().line_standard.lines_per_field()[fim];
    let mut rows: Vec<(u32, u32)> = (0..count)
        .filter_map(|n| Some((raster.active(raster.frame_line(fim, n))?.row, n)))
        .collect();
    rows.sort_unstable();
    rows
}

/// The U carrier's bin `[z, y, x]` in a tile of `dims` on `raster`, if Transform PAL works on
/// its colour system: the carrier on whole bins, and V's carrier reflecting onto itself (or its
/// interlace alias) about the same centre.
pub fn carrier_bin(raster: &Raster, dims: TransformDims) -> Option<[usize; 3]> {
    let format = raster.format();
    let system = format.color_system?;
    if !system.is_pal() || system.burst().is_none() {
        return None;
    }
    let standard = format.line_standard;
    let [zt, yt, xt] = dims.tile();
    let interlaced = standard.is_interlaced();
    let first = rows_of(raster, 0);
    let (&(r0, n0), &(r2, n2)) = (first.first()?, first.get(1)?);
    // Subcarrier phase and V-switch phase (0 or ½), in cycles, at 0H of a line.
    let at = |z: u64, n: u32| -> (f64, f64) {
        let abs = absolute_line(standard, z, n);
        let phase = system.subcarrier_phase(abs).expect("a QAM system");
        let switch = if v_switch(system, abs) < 0.0 {
            0.5
        } else {
            0.0
        };
        (phase, switch)
    };
    let near = |x: f64, len: usize| -> Option<usize> {
        let bins = x * len as f64;
        let whole = libm::round(bins);
        ((bins - whole).abs() < BIN_TOLERANCE)
            .then(|| (whole as i64).rem_euclid(len as i64) as usize)
    };
    let (p0, w0) = at(0, n0);
    let (p2, w2) = at(0, n2);
    if dims == TransformDims::TwoD {
        // Along the field's lines: one step per line; V alternates, which puts its carrier half
        // a tile away, so it always reflects onto itself.
        let y = near(wrap(p2 - p0), yt)?;
        return Some([0, y, xt / 4]);
    }
    // 3D: per frame row and per field. Interlaced fields fill alternate rows, so steps are only
    // defined up to adding ½ to both (the alias); fit through a row of the next field.
    let (row_step, field_step, v_row, v_field) = if interlaced {
        let step = r2 - r0;
        debug_assert_eq!(step, 2);
        let next = rows_of(raster, 1);
        let &(_, n1) = next.iter().find(|(r, _)| *r == r0 + 1)?;
        let (p1, w1) = at(1, n1);
        let s_r = wrap(p2 - p0) / 2.0;
        let w_r = wrap(w2 - w0) / 2.0;
        (s_r, wrap(p1 - p0 - s_r), w_r, wrap(w1 - w0 - w_r))
    } else {
        let (p1, w1) = at(1, n0);
        (wrap(p2 - p0), wrap(p1 - p0), wrap(w2 - w0), wrap(w1 - w0))
    };
    // The fit must also hold two fields on.
    let (p4, _) = at(2, n0);
    if (wrap_half(p4 - p0 - 2.0 * field_step) * zt as f64).abs() > BIN_TOLERANCE {
        return None;
    }
    let y = near(row_step, yt)?;
    let z = near(field_step, zt)?;
    // V's carrier is U's moved by the switch; reflecting about U's must land on V or its alias.
    let dy = near(v_row, yt)?;
    let dz = near(v_field, zt)?;
    let (ay, az) = ((2 * dy) % yt, (2 * dz) % zt);
    let alias = interlaced && ay == yt / 2 && az == zt / 2;
    if !((ay == 0 && az == 0) || alias) {
        return None;
    }
    Some([z, y, xt / 4])
}

/// The raised-cosine window: 50% overlapped copies sum to one.
fn window(len: usize) -> Vec<f64> {
    (0..len)
        .map(|i| 0.5 - 0.5 * libm::cos(std::f64::consts::TAU * (i as f64 + 0.5) / len as f64))
        .collect()
}

/// One line, resampled to 4fsc.
#[derive(Debug)]
struct HeldLine {
    n: u32,
    tau: f32,
    samples: Vec<f32>,
}

/// One field: its lines by field row (`None`: no picture), and the chroma added up so far.
#[derive(Debug)]
struct Held {
    parity: usize,
    rows: Vec<Option<HeldLine>>,
    chroma: Vec<Vec<f64>>,
    line_count: u32,
    samples_per_line: u32,
}

/// The Transform PAL filter, fed fields in order.
pub(super) struct TransformPal {
    dims: TransformDims,
    raster: Raster,
    fft: TileFft,
    window: Vec<f64>,
    centre: [usize; 3],
    threshold_sq: f64,
    interpolator: Interpolator,
    /// Output rate over input rate (4fsc / fs).
    ratio: f64,
    /// The active picture's start, in input samples.
    start: f64,
    /// The active picture's width in 4fsc samples.
    width: usize,
    /// A tile's width, 4fsc samples.
    margin: usize,
    /// How far a line's picture may move (by its timing offset), 4fsc samples.
    slack: usize,
    /// Where the nominal active picture starts in a held line: `margin + slack`.
    pad: usize,
    blank: f32,
    interlaced: bool,
    /// Rows a field fills: field rows (2D), frame rows (3D).
    tile_rows: usize,
    field_rows: usize,
    /// Held fields; the first is field `first`.
    held: VecDeque<Held>,
    first: i64,
    /// The next field to arrive.
    next: i64,
    /// The next 3D tile layer to compute (it starts at this field).
    next_layer: i64,
    /// Fields whose chroma is complete, at the input rate (`None`: lines without picture).
    done: VecDeque<Vec<Option<Vec<f32>>>>,
}

impl TransformPal {
    /// `None` when the colour system has no Transform PAL.
    pub fn new(raster: Raster, dims: TransformDims, threshold: f64) -> Option<TransformPal> {
        let centre = carrier_bin(&raster, dims)?;
        let format: AnalogFormat = *raster.format();
        let system: ColorSystem = format.color_system?;
        let tile = dims.tile();
        let fs = raster.fs_mhz();
        let fsc = system.fsc()?.to_f64() / 1e6;
        let ratio = 4.0 * fsc / fs;
        let start = raster.active_start_us() * fs;
        let width = libm::ceil(raster.active_width_us() * 4.0 * fsc) as usize;
        let interlaced = format.line_standard.is_interlaced();
        let rows = raster.rows() as usize;
        let field_rows = if interlaced { rows.div_ceil(2) } else { rows };
        let window: Vec<f64> = {
            let [wz, wy, wx] = [window(tile[0]), window(tile[1]), window(tile[2])];
            let mut w = Vec::with_capacity(tile.iter().product());
            for z in &wz {
                for y in &wy {
                    w.extend(wx.iter().map(|x| z * y * x));
                }
            }
            w
        };
        Some(TransformPal {
            dims,
            fft: TileFft::new(tile),
            window,
            centre,
            threshold_sq: threshold * threshold,
            interpolator: Interpolator::new(),
            ratio,
            start,
            width,
            margin: tile[2],
            slack: libm::ceil(MAX_SHIFT_US * 4.0 * fsc) as usize,
            pad: tile[2] + libm::ceil(MAX_SHIFT_US * 4.0 * fsc) as usize,
            blank: format.levels.blanking_v as f32,
            interlaced,
            tile_rows: match dims {
                TransformDims::TwoD => field_rows,
                TransformDims::ThreeD => rows,
            },
            field_rows,
            held: VecDeque::new(),
            first: 0,
            next: 0,
            next_layer: -(tile[0] as i64 / 2),
            done: VecDeque::new(),
            raster,
        })
    }

    pub fn dims(&self) -> TransformDims {
        self.dims
    }

    pub fn latency(&self) -> usize {
        self.dims.latency()
    }

    /// Takes the next field.
    pub fn push(&mut self, field: &AnalogField) {
        let held = self.hold(field);
        self.held.push_back(held);
        self.next += 1;
        match self.dims {
            TransformDims::TwoD => {
                self.layer(self.next - 1);
                self.release(self.next);
            }
            TransformDims::ThreeD => {
                let zt = self.dims.tile()[0] as i64;
                // A layer starting at s needs fields s..s+8.
                while self.next_layer + zt <= self.next {
                    self.layer(self.next_layer);
                    self.next_layer += zt / 2;
                    self.release(self.next_layer);
                }
            }
        }
    }

    /// At the end of the stream: completes the fields still held (with blank fields after).
    pub fn finish(&mut self) {
        if self.dims == TransformDims::ThreeD {
            while self.next_layer < self.next {
                self.layer(self.next_layer);
                self.next_layer += self.dims.tile()[0] as i64 / 2;
            }
        }
        self.release(self.next);
    }

    /// The oldest completed field's chroma, by field line, at the input rate.
    pub fn take(&mut self) -> Option<Vec<Option<Vec<f32>>>> {
        self.done.pop_front()
    }

    /// Resamples `field`'s picture lines to 4fsc.
    fn hold(&self, field: &AnalogField) -> Held {
        let fim = field.field_in_frame();
        let len = self.len();
        let offsets = field.timing_offsets();
        let lines: Vec<(usize, u32)> = (0..field.line_count())
            .filter_map(|n| {
                let a = self.raster.active(self.raster.frame_line(fim, n))?;
                Some((a.row as usize, n))
            })
            .collect();
        let parity = lines.first().map_or(0, |(r, _)| r % 2);
        let resampled: Vec<(usize, HeldLine)> = lines
            .par_iter()
            .map(|&(row, n)| {
                let tau = offsets[n as usize];
                let mut samples = vec![0.0f32; len];
                // A line late by τ is read τ earlier: the transform sees it where it really is.
                let from = self.start - self.pad as f64 / self.ratio - f64::from(tau);
                self.interpolator
                    .resample(field.line(0, n), self.ratio, from, &mut samples);
                let k = if self.interlaced { row / 2 } else { row };
                (k, HeldLine { n, tau, samples })
            })
            .collect();
        let mut rows: Vec<Option<HeldLine>> = (0..self.field_rows).map(|_| None).collect();
        for (k, line) in resampled {
            if k < rows.len() {
                rows[k] = Some(line);
            }
        }
        Held {
            parity,
            chroma: vec![vec![0.0; len]; self.field_rows],
            rows,
            line_count: field.line_count(),
            samples_per_line: field.samples_per_line(),
        }
    }

    /// A held line's length, 4fsc samples: the active picture with room either side for it to
    /// move, and a tile beyond that.
    fn len(&self) -> usize {
        self.width + 2 * self.pad
    }

    /// Where the picture of a line late by `tau` (input samples) starts in its held samples:
    /// the transform sees the line where it really is, so its picture moves with its timing.
    fn picture_start(&self, tau: f32) -> f64 {
        let shift = f64::from(tau) * self.ratio;
        self.pad as f64 + shift.clamp(-(self.slack as f64), self.slack as f64)
    }

    /// The held samples (start, end) that the pictures of the lines in fields `s..s + n` cover.
    fn span(&self, s: i64, n: usize) -> Option<(usize, usize)> {
        let (lo, hi) = (s..s + n as i64)
            .filter_map(|seq| self.field(seq))
            .flat_map(|f| f.rows.iter().flatten())
            .map(|line| self.picture_start(line.tau))
            .fold((f64::MAX, f64::MIN), |(lo, hi), x| (lo.min(x), hi.max(x)));
        (lo <= hi).then(|| {
            (
                libm::floor(lo) as usize,
                (libm::ceil(hi) as usize + self.width + 1).min(self.len() - self.margin),
            )
        })
    }

    /// The held field `seq`, if it is held.
    fn field(&self, seq: i64) -> Option<&Held> {
        usize::try_from(seq - self.first)
            .ok()
            .and_then(|i| self.held.get(i))
    }

    /// The field row behind tile row `r` of field `f` (`None`: blank there).
    fn row_of(&self, f: &Held, r: i64) -> Option<usize> {
        if r < 0 || r >= self.tile_rows as i64 {
            return None;
        }
        let r = r as usize;
        match (self.dims, self.interlaced) {
            (TransformDims::ThreeD, true) => (r % 2 == f.parity).then_some(r / 2),
            _ => Some(r),
        }
    }

    /// Computes every tile of the layer starting at field `s` (2D: field `s` alone) and adds
    /// it into the fields' chroma.
    fn layer(&mut self, s: i64) {
        let [zt, yt, xt] = self.dims.tile();
        let (half_y, half_x) = (yt as i64 / 2, xt as i64 / 2);
        let Some((lo, hi)) = self.span(s, zt) else {
            return;
        };
        let tile_ys: Vec<i64> = (0..)
            .map(|i| -half_y + i * half_y)
            .take_while(|ty| *ty < self.tile_rows as i64)
            .collect();
        // Each tile row is computed on its own (in parallel), then added in order, so the sums
        // don't depend on the thread count.
        let strips: Vec<Vec<f64>> = tile_ys
            .par_iter()
            .map_init(
                || {
                    (
                        TileScratch::default(),
                        vec![0.0f64; self.fft.len()],
                        vec![Complex::default(); self.fft.spectrum_len()],
                        vec![Complex::default(); self.fft.spectrum_len()],
                    )
                },
                |(scratch, real, spectrum, kept), &ty| {
                    let len = self.len();
                    let mut strip = vec![0.0f64; zt * yt * len];
                    // Overlapping tiles from half a tile before the pictures to past their end,
                    // so the windows add up to one over them.
                    let mut tx = lo as i64 - half_x;
                    while tx < hi as i64 {
                        self.tile(s, ty, tx, real);
                        self.fft.forward(real, spectrum, scratch);
                        self.filter(spectrum, kept);
                        self.fft.inverse(kept, real, scratch);
                        for (plane, out) in real.chunks_exact(xt).zip(strip.chunks_exact_mut(len)) {
                            for (o, v) in out[tx as usize..][..xt].iter_mut().zip(plane) {
                                *o += v;
                            }
                        }
                        tx += half_x;
                    }
                    strip
                },
            )
            .collect();
        let scale = 1.0 / self.fft.len() as f64;
        let len = self.len();
        for (ty, strip) in tile_ys.iter().zip(strips) {
            for z in 0..zt {
                let seq = s + z as i64;
                let Some(index) = usize::try_from(seq - self.first).ok() else {
                    continue;
                };
                if index >= self.held.len() {
                    continue;
                }
                for y in 0..yt {
                    let Some(k) = self.row_of(&self.held[index], ty + y as i64) else {
                        continue;
                    };
                    let Some(tau) = self.held[index]
                        .rows
                        .get(k)
                        .and_then(|l| Some(l.as_ref()?.tau))
                    else {
                        continue;
                    };
                    // Only the line's active picture, where it really is, gets chroma.
                    let a = libm::floor(self.picture_start(tau)) as usize;
                    let b = (a + self.width + 1).min(len);
                    let from = &strip[(z * yt + y) * len..][..len];
                    let f = &mut self.held[index];
                    for (o, v) in f.chroma[k][a..b].iter_mut().zip(&from[a..b]) {
                        *o += v * scale;
                    }
                }
            }
        }
    }

    /// Fills `real` with the windowed tile at layer `s`, tile row `ty`, sample `tx`.
    fn tile(&self, s: i64, ty: i64, tx: i64, real: &mut [f64]) {
        let [zt, yt, xt] = self.dims.tile();
        let blank = f64::from(self.blank);
        for z in 0..zt {
            let f = self.field(s + z as i64);
            for y in 0..yt {
                let at = (z * yt + y) * xt;
                let row = &mut real[at..at + xt];
                let w = &self.window[at..at + xt];
                let line = f.and_then(|f| {
                    let k = self.row_of(f, ty + y as i64)?;
                    f.rows.get(k)?.as_ref()
                });
                match line {
                    Some(line) => {
                        let from = tx as usize;
                        for ((o, x), w) in row.iter_mut().zip(&line.samples[from..]).zip(w) {
                            *o = f64::from(*x) * w;
                        }
                    }
                    None => {
                        for (o, w) in row.iter_mut().zip(w) {
                            *o = blank * w;
                        }
                    }
                }
            }
        }
    }

    /// Keeps the bins in 0.5–1.5 fsc whose magnitude is close to their reflection's about the
    /// U carrier (ld-decode's `applyFilter`).
    fn filter(&self, input: &[Complex<f64>], kept: &mut [Complex<f64>]) {
        let [zt, yt, xt] = self.dims.tile();
        let xb = self.fft.x_bins();
        let [cz, cy, _] = self.centre;
        kept.fill(Complex::default());
        for z in 0..zt {
            let zr = (2 * cz + zt - z) % zt;
            for y in 0..yt {
                let yr = (2 * cy + 2 * yt - y) % yt;
                for x in xt / 8..=xt / 4 {
                    let xr = xt / 2 - x;
                    let i = (z * yt + y) * xb + x;
                    let j = (zr * yt + yr) * xb + xr;
                    if i == j {
                        // The carrier itself.
                        kept[i] = input[i];
                        continue;
                    }
                    let (m, mr) = (input[i].norm_sqr(), input[j].norm_sqr());
                    if m >= mr * self.threshold_sq && mr >= m * self.threshold_sq {
                        kept[i] = input[i];
                        kept[j] = input[j];
                    }
                }
            }
        }
    }

    /// Moves the fields before `until` out: resampled back to the input rate.
    fn release(&mut self, until: i64) {
        while self.first < until.min(self.next) {
            let f = self.held.pop_front().expect("held");
            self.first += 1;
            self.done.push_back(self.back(&f));
        }
    }

    /// A field's chroma at the input rate.
    fn back(&self, f: &Held) -> Vec<Option<Vec<f32>>> {
        let spl = f.samples_per_line as usize;
        let mut out: Vec<Option<Vec<f32>>> = (0..f.line_count).map(|_| None).collect();
        let lines: Vec<(u32, Vec<f32>)> = f
            .rows
            .par_iter()
            .zip(&f.chroma)
            .filter_map(|(line, chroma)| {
                let line = line.as_ref()?;
                let c4: Vec<f32> = chroma.iter().map(|v| *v as f32).collect();
                let mut c = vec![0.0f32; spl];
                let a = (libm::floor(self.start) as usize).min(spl);
                let b =
                    (libm::ceil(self.start + self.width as f64 / self.ratio) as usize + 1).min(spl);
                let from =
                    (a as f64 + f64::from(line.tau) - self.start) * self.ratio + self.pad as f64;
                self.interpolator
                    .resample(&c4, 1.0 / self.ratio, from, &mut c[a..b]);
                Some((line.n, c))
            })
            .collect();
        for (n, c) in lines {
            out[n as usize] = Some(c);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::signal::{SignalForm, SyncType};
    use mrvs_core::standards::{Levels, SampleRate};

    fn raster(system: ColorSystem, standard: LineStandard) -> Raster {
        let format = AnalogFormat {
            line_standard: standard,
            color_system: Some(system),
            form: SignalForm::Composite,
            sync: SyncType::Embedded,
            sample_rate: SampleRate::for_standard(standard, 2),
            levels: Levels::for_system(system),
        };
        Raster::new(format).expect("a valid format")
    }

    #[test]
    fn carrier_geometry_comes_from_the_system() {
        use ColorSystem::*;
        for dims in [TransformDims::TwoD, TransformDims::ThreeD] {
            for system in [Pal, PalM, PalN] {
                let r = raster(system, system.line_standard());
                assert!(carrier_bin(&r, dims).is_some(), "{system:?} {dims:?}");
            }
            for system in [NtscM, NtscJ, Pal60, Ntsc443, Ntsc50] {
                let r = raster(system, system.line_standard());
                assert_eq!(carrier_bin(&r, dims), None, "{system:?} {dims:?}");
            }
        }
        let pal = raster(Pal, LineStandard::Sd625);
        assert_eq!(carrier_bin(&pal, TransformDims::TwoD), Some([0, 12, 8]));
    }

    /// Pure modulated chroma (smooth U and V on the system's real subcarrier and V switch)
    /// passes a tile unchanged; a luma grating in the chroma band doesn't.
    #[test]
    fn chroma_passes_and_luma_does_not() {
        for system in [ColorSystem::Pal, ColorSystem::PalM, ColorSystem::PalN] {
            for dims in [TransformDims::TwoD, TransformDims::ThreeD] {
                let r = raster(system, system.line_standard());
                let t = TransformPal::new(r.clone(), dims, 0.4).expect("PAL");
                let [zt, yt, xt] = dims.tile();
                let standard = system.line_standard();
                let rows: Vec<Vec<(u32, u32)>> = (0..2).map(|fim| rows_of(&r, fim)).collect();
                // Tile row y of field z: its field line, or None (the other field's row).
                let line = |z: usize, y: usize| -> Option<u32> {
                    let fim = if standard.is_interlaced() { z % 2 } else { 0 };
                    let rows = &rows[fim];
                    match dims {
                        TransformDims::TwoD => Some(rows[40 + y].1),
                        TransformDims::ThreeD => {
                            let row = 80 + y as u32;
                            rows.iter().find(|(r, _)| *r == row).map(|(_, n)| *n)
                        }
                    }
                };
                let make = |f: &dyn Fn(usize, usize, usize, u64) -> f64| -> Vec<f64> {
                    let mut v = vec![0.0; t.fft.len()];
                    for z in 0..zt {
                        for y in 0..yt {
                            for x in 0..xt {
                                v[(z * yt + y) * xt + x] = match line(z, y) {
                                    Some(n) => f(z, y, x, absolute_line(standard, z as u64, n)),
                                    None => 0.0,
                                };
                            }
                        }
                    }
                    v
                };
                let chroma = make(&|z, y, x, abs| {
                    let phase = system.subcarrier_phase(abs).unwrap() + x as f64 / 4.0;
                    let (s, c) = libm::sincos(std::f64::consts::TAU * phase);
                    let u = 0.2 + 0.1 * libm::sin(0.3 * x as f64 + 0.2 * y as f64 + 0.5 * z as f64);
                    let v = -0.15 + 0.1 * libm::cos(0.25 * x as f64 - 0.15 * y as f64);
                    u * s + v * c * v_switch(system, abs)
                });
                // A diagonal luma grating at 1.25 fsc, 1/16 cycle per tile row (off U's vertical
                // frequency, where luma and chroma can't be told apart).
                let luma = make(&|_, y, x, _| {
                    0.3 * libm::cos(std::f64::consts::TAU * (0.3125 * x as f64 + 0.0625 * y as f64))
                });
                let through = |input: &[f64]| -> Vec<f64> {
                    let mut real: Vec<f64> =
                        input.iter().zip(&t.window).map(|(a, w)| a * w).collect();
                    let mut spectrum = vec![Complex::default(); t.fft.spectrum_len()];
                    let mut kept = spectrum.clone();
                    let mut scratch = TileScratch::default();
                    t.fft.forward(&mut real, &mut spectrum, &mut scratch);
                    t.filter(&spectrum, &mut kept);
                    t.fft.inverse(&mut kept, &mut real, &mut scratch);
                    real.iter().map(|v| v / t.fft.len() as f64).collect()
                };
                let energy = |v: &[f64]| v.iter().map(|a| a * a).sum::<f64>();
                let windowed: Vec<f64> = chroma.iter().zip(&t.window).map(|(a, w)| a * w).collect();
                let out = through(&chroma);
                let err: Vec<f64> = out.iter().zip(&windowed).map(|(a, b)| a - b).collect();
                let db = 10.0 * libm::log10(energy(&err) / energy(&windowed));
                assert!(db < -30.0, "{system:?} {dims:?}: chroma error {db:.1} dB");
                let luma_w: Vec<f64> = luma.iter().zip(&t.window).map(|(a, w)| a * w).collect();
                let left = 10.0 * libm::log10(energy(&through(&luma)) / energy(&luma_w));
                assert!(left < -20.0, "{system:?} {dims:?}: luma left {left:.1} dB");
            }
        }
    }

    #[test]
    fn the_window_overlaps_to_one() {
        for len in [8, 16, 32] {
            let w = window(len);
            for i in 0..len / 2 {
                assert!((w[i] + w[i + len / 2] - 1.0).abs() < 1e-12);
            }
        }
    }
}
