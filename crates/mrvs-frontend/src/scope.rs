//! The preview's scopes (#25): a waveform monitor, a vectorscope and a full-raster view, worked
//! out from a previewed frame or from an `[ANALOG-VIDEO]` target's raw fields. Nothing here draws: the
//! results are histograms, images and the lines to put over them, in their own coordinates.
//!
//! - **Waveform:** a `[DIGITAL-VIDEO]` frame's luma, or an R'G'B' or Y'CbCr parade, 0–100%; an
//!   `[ANALOG-VIDEO]` signal's volts over the whole line (sync, burst and blanking included), as stored
//!   (line-locked, sample 0 at 0H), on an IRE (525) or mV (625, HD) graticule.
//! - **Vectorscope:** on the U/V plane, in units of the black-to-white span (so a 75% bar sits
//!   where a studio scope puts it), whatever the source:
//!   - a frame's Cb/Cr through `pbpr_to_uv`;
//!   - composite or S-Video chroma demodulated against the exact subcarrier phase, each line
//!     locked to its own burst (as a TV's decoder is), so timing errors off a tape don't smear
//!     it; PAL as received (±V: alternate lines mirrored) or with the V-switch undone (+V);
//!   - analog Y'PbPr or R'G'B' from the volts.
//!
//!   SECAM's colour is FM and monochrome has none: they have no vector display.
//! - **Full raster:** every sample of every line as grey (sync tip black, white white), the
//!   fields woven, stacked or one alone, with the deck's dropouts tinted red.

use mrvs_core::signal::{AnalogField, AnalogFormat, Frame, SignalForm};
use mrvs_core::standards::{ColorSystem, Levels, LineStandard};
use mrvs_video::colour::{Matrix, pbpr_to_uv};
use mrvs_video::encode::{burst_angle_deg, v_switch};
use mrvs_video::raster::Raster;
use rayon::prelude::*;

use crate::preview::Pixels;

/// Value bins of a waveform trace.
pub const WAVEFORM_HEIGHT: usize = 256;
/// Most time bins of a waveform trace.
pub const WAVEFORM_WIDTH: usize = 1024;
/// Bins across the vectorscope.
pub const VECTOR_SIZE: usize = 256;
/// The vectorscope's half-width at gain 1, in U/V units: room for 100% bars (red is 0.63).
pub const VECTOR_RANGE: f64 = 0.7;
/// Widest full-raster image by default, samples; wider lines are averaged down.
pub const RASTER_MAX_WIDTH: usize = 4096;

/// A 2D histogram: how many samples landed in each bin, row 0 at the top.
#[derive(Debug, Clone, PartialEq)]
pub struct Trace {
    pub width: usize,
    pub height: usize,
    pub counts: Vec<u32>,
}

impl Trace {
    fn new(width: usize, height: usize) -> Trace {
        Trace {
            width,
            height,
            counts: vec![0; width * height],
        }
    }

    fn add(&mut self, other: &Trace) {
        for (a, b) in self.counts.iter_mut().zip(&other.counts) {
            *a += b;
        }
    }

    #[inline]
    fn hit(&mut self, x: usize, y: usize) {
        if x < self.width && y < self.height {
            self.counts[y * self.width + x] += 1;
        }
    }

    pub fn total(&self) -> u64 {
        self.counts.iter().map(|&c| u64::from(c)).sum()
    }

    /// The bin with the most samples, as (x, y).
    pub fn peak(&self) -> (usize, usize) {
        let i = self
            .counts
            .iter()
            .enumerate()
            .max_by_key(|(_, c)| **c)
            .map_or(0, |(i, _)| i);
        (i % self.width, i / self.width)
    }

    /// Brightness 0–1 per bin, logarithmic, so a few samples still show (a phosphor's look).
    pub fn intensity(&self) -> Vec<f32> {
        let max = self.counts.iter().copied().max().unwrap_or(0).max(1);
        let scale = 1.0 / (1.0 + max as f32).ln();
        self.counts
            .iter()
            .map(|&c| (1.0 + c as f32).ln() * scale)
            .collect()
    }
}

/// What a scope is looking at.
#[derive(Debug, Clone, Copy)]
pub enum Source<'a> {
    /// A `[DIGITAL-VIDEO]` frame.
    Frame(&'a Frame),
    /// An `[ANALOG-VIDEO]` frame's fields (one, or both in order).
    Fields(&'a [&'a AnalogField]),
}

/// A horizontal line over a scope: where (0 top, 1 bottom), its label, and whether it's a main one.
#[derive(Debug, Clone, PartialEq)]
pub struct Graticule {
    pub y: f32,
    pub label: String,
    pub major: bool,
}

// ---------------------------------------------------------------------------------------------
// Waveform

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WaveformMode {
    /// A frame's luma, or one analog channel ([`WaveformSettings::channel`]).
    #[default]
    Luma,
    /// R', G', B' side by side (a frame), or every analog channel side by side.
    Parade,
    /// Y', Cb, Cr side by side (a frame; Cb and Cr centred).
    YCbCr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WaveformSettings {
    pub mode: WaveformMode,
    /// The analog channel in [`WaveformMode::Luma`] (0: CVBS, Y, R or Y').
    pub channel: usize,
    /// Only this line: a frame's row, or an analog frame line (1-based).
    pub line: Option<u32>,
}

/// A waveform: the trace, its graticule, and the names of the parade's columns (one per column
/// band, left to right).
#[derive(Debug, Clone, PartialEq)]
pub struct Waveform {
    pub trace: Trace,
    pub graticule: Vec<Graticule>,
    pub columns: Vec<&'static str>,
}

pub fn waveform(source: Source<'_>, settings: &WaveformSettings) -> Result<Waveform, String> {
    match source {
        Source::Frame(frame) => Ok(frame_waveform(frame, settings)),
        Source::Fields(fields) => analog_waveform(fields, settings),
    }
}

/// Digital values from −10% to 110% over the trace's height.
const DIGITAL_LO: f64 = -0.1;
const DIGITAL_HI: f64 = 1.1;

fn value_bin(v: f64, lo: f64, hi: f64) -> usize {
    let t = (hi - v) / (hi - lo);
    (t * WAVEFORM_HEIGHT as f64).clamp(0.0, (WAVEFORM_HEIGHT - 1) as f64) as usize
}

fn frame_waveform(frame: &Frame, settings: &WaveformSettings) -> Waveform {
    let f = frame.format();
    let (w, h) = (f.width as usize, f.height as usize);
    let pixels = Pixels::new(frame);
    let (columns, names): (usize, Vec<&'static str>) = match settings.mode {
        WaveformMode::Luma => (1, vec!["Y'"]),
        WaveformMode::Parade => (3, vec!["R'", "G'", "B'"]),
        WaveformMode::YCbCr => (3, vec!["Y'", "Cb", "Cr"]),
    };
    let band = (w.min(WAVEFORM_WIDTH) / columns).max(1);
    let width = band * columns;
    let rows: Vec<usize> = match settings.line {
        Some(row) if (row as usize) < h => vec![row as usize],
        Some(_) => Vec::new(),
        None => (0..h).collect(),
    };
    let trace = rows
        .par_iter()
        .fold(
            || Trace::new(width, WAVEFORM_HEIGHT),
            |mut t, &y| {
                for x in 0..w {
                    let bx = x * band / w;
                    match settings.mode {
                        WaveformMode::Luma => {
                            let luma = pixels.ypbpr(x, y)[0];
                            t.hit(bx, value_bin(luma, DIGITAL_LO, DIGITAL_HI));
                        }
                        WaveformMode::Parade => {
                            for (c, v) in pixels.rgb(x, y).into_iter().enumerate() {
                                t.hit(c * band + bx, value_bin(v, DIGITAL_LO, DIGITAL_HI));
                            }
                        }
                        WaveformMode::YCbCr => {
                            let [luma, pb, pr] = pixels.ypbpr(x, y);
                            for (c, v) in [luma, pb + 0.5, pr + 0.5].into_iter().enumerate() {
                                t.hit(c * band + bx, value_bin(v, DIGITAL_LO, DIGITAL_HI));
                            }
                        }
                    }
                }
                t
            },
        )
        .reduce(
            || Trace::new(width, WAVEFORM_HEIGHT),
            |mut a, b| {
                a.add(&b);
                a
            },
        );
    let graticule = (0..=10)
        .map(|k| {
            let v = f64::from(k) / 10.0;
            Graticule {
                y: ((DIGITAL_HI - v) / (DIGITAL_HI - DIGITAL_LO)) as f32,
                label: format!("{}%", k * 10),
                major: k % 5 == 0,
            }
        })
        .collect();
    Waveform {
        trace,
        graticule,
        columns: names,
    }
}

/// The volts an analog waveform spans: a little below the sync tip to well above white (100%
/// yellow on composite reaches about 1.3 times white).
fn analog_span(levels: &Levels) -> (f64, f64) {
    let span = levels.white_v - levels.black_v;
    (levels.sync_tip_v - 0.1 * span, levels.white_v + 0.45 * span)
}

/// The analog graticule: IRE on 525 lines' NTSC-family levels, else mV.
fn analog_graticule(levels: &Levels, lo: f64, hi: f64) -> Vec<Graticule> {
    let y = |v: f64| ((hi - v) / (hi - lo)) as f32;
    let ire = (levels.ire_v - 1.0 / 140.0).abs() < 1e-9;
    let mut lines = Vec::new();
    if ire {
        for k in (-40..=120).step_by(20) {
            let v = f64::from(k) * levels.ire_v;
            lines.push(Graticule {
                y: y(v),
                label: format!("{k} IRE"),
                major: k == 0 || k == 100 || k == -40,
            });
        }
        if levels.black_v > 0.0 {
            lines.push(Graticule {
                y: y(levels.black_v),
                label: "7.5".into(),
                major: false,
            });
        }
    } else {
        let tip = (levels.sync_tip_v * 1000.0).round() as i32;
        let mut mv = (tip / 100) * 100;
        while f64::from(mv) / 1000.0 <= hi {
            let v = f64::from(mv) / 1000.0;
            if v >= lo {
                lines.push(Graticule {
                    y: y(v),
                    label: format!("{mv} mV"),
                    major: mv == 0 || mv == tip || (v - levels.white_v).abs() < 1e-3,
                });
            }
            mv += 100;
        }
    }
    lines
}

fn analog_waveform(
    fields: &[&AnalogField],
    settings: &WaveformSettings,
) -> Result<Waveform, String> {
    let first = fields.first().ok_or("no fields yet")?;
    let format = *first.format();
    if format.form == SignalForm::Rf {
        return Err("an RF signal has no waveform to show: preview the receiver after it".into());
    }
    let raster = Raster::new(format).map_err(|e| e.to_string())?;
    let names = format.form.channel_names();
    let channels: Vec<usize> = match settings.mode {
        WaveformMode::Luma => vec![settings.channel.min(names.len() - 1)],
        _ => (0..names.len()).collect(),
    };
    let spl = first.samples_per_line() as usize;
    let band = (spl.min(WAVEFORM_WIDTH) / channels.len()).max(1);
    let width = band * channels.len();
    let (lo, hi) = analog_span(&format.levels);
    let lines: Vec<(&AnalogField, u32)> = fields
        .iter()
        .flat_map(|f| (0..f.line_count()).map(move |n| (*f, n)))
        .filter(|(f, n)| {
            settings
                .line
                .is_none_or(|l| raster.frame_line(f.field_in_frame(), *n) == l)
        })
        .collect();
    let trace = lines
        .par_iter()
        .fold(
            || Trace::new(width, WAVEFORM_HEIGHT),
            |mut t, &(f, n)| {
                for (c, &ch) in channels.iter().enumerate() {
                    for (i, v) in f.line(ch, n).iter().enumerate() {
                        t.hit(c * band + i * band / spl, value_bin(f64::from(*v), lo, hi));
                    }
                }
                t
            },
        )
        .reduce(
            || Trace::new(width, WAVEFORM_HEIGHT),
            |mut a, b| {
                a.add(&b);
                a
            },
        );
    Ok(Waveform {
        trace,
        graticule: analog_graticule(&format.levels, lo, hi),
        columns: channels.iter().map(|&c| names[c]).collect(),
    })
}

// ---------------------------------------------------------------------------------------------
// Vectorscope

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Bars {
    #[default]
    Percent75,
    Percent100,
}

impl Bars {
    pub fn amplitude(self) -> f64 {
        match self {
            Bars::Percent75 => 0.75,
            Bars::Percent100 => 1.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct VectorSettings {
    pub bars: Bars,
    /// PAL as received, alternate lines mirrored about U (±V); else the V-switch is undone (+V).
    pub pal_both: bool,
    /// Magnification: 1, 2, 5…
    pub gain: f64,
    /// Only this line: a frame's row, or an analog frame line (1-based).
    pub line: Option<u32>,
}

/// A colour bar's target, or the burst's, on the U/V plane.
#[derive(Debug, Clone, PartialEq)]
pub struct VectorTarget {
    pub label: &'static str,
    pub u: f64,
    pub v: f64,
}

/// A vectorscope: the trace over ±`range` in U (x) and V (y, +V up), the bar targets and the
/// burst.
#[derive(Debug, Clone, PartialEq)]
pub struct Vectors {
    pub trace: Trace,
    pub range: f64,
    pub targets: Vec<VectorTarget>,
    pub burst: Vec<VectorTarget>,
}

impl Vectors {
    /// Where (u, v) falls, in 0–1 trace coordinates (y down).
    pub fn position(&self, u: f64, v: f64) -> (f64, f64) {
        (0.5 + u / (2.0 * self.range), 0.5 - v / (2.0 * self.range))
    }

    /// The (u, v) of trace bin (x, y), its centre.
    pub fn uv_of(&self, x: usize, y: usize) -> (f64, f64) {
        let fx = (x as f64 + 0.5) / self.trace.width as f64;
        let fy = (y as f64 + 0.5) / self.trace.height as f64;
        ((fx - 0.5) * 2.0 * self.range, (0.5 - fy) * 2.0 * self.range)
    }
}

/// The six bars (yellow, cyan, green, magenta, red, blue) at `bars`, through `matrix`, on the
/// U/V plane; mirrored about U too for PAL ±V.
pub fn bar_targets(matrix: Matrix, bars: Bars, mirrored: bool) -> Vec<VectorTarget> {
    let a = bars.amplitude();
    let colours: [(&str, [f64; 3]); 6] = [
        ("Yl", [a, a, 0.0]),
        ("Cy", [0.0, a, a]),
        ("G", [0.0, a, 0.0]),
        ("Mg", [a, 0.0, a]),
        ("R", [a, 0.0, 0.0]),
        ("B", [0.0, 0.0, a]),
    ];
    let mut out = Vec::new();
    for (label, rgb) in colours {
        let [_, pb, pr] = matrix.to_ypbpr(rgb);
        let (u, v) = pbpr_to_uv(pb, pr);
        out.push(VectorTarget { label, u, v });
        if mirrored {
            out.push(VectorTarget { label, u, v: -v });
        }
    }
    out
}

pub fn vectorscope(source: Source<'_>, settings: &VectorSettings) -> Result<Vectors, String> {
    let gain = if settings.gain > 0.0 {
        settings.gain
    } else {
        1.0
    };
    let range = VECTOR_RANGE / gain;
    match source {
        Source::Frame(frame) => {
            let matrix = Matrix::of(frame.format().colorimetry);
            Ok(Vectors {
                trace: frame_vectors(frame, settings.line, range),
                range,
                targets: bar_targets(matrix, settings.bars, false),
                burst: Vec::new(),
            })
        }
        Source::Fields(fields) => analog_vectors(fields, settings, range),
    }
}

fn uv_bin(u: f64, v: f64, range: f64) -> (usize, usize) {
    let n = VECTOR_SIZE as f64;
    let x = (0.5 + u / (2.0 * range)) * n;
    let y = (0.5 - v / (2.0 * range)) * n;
    (
        if x < 0.0 { usize::MAX } else { x as usize },
        if y < 0.0 { usize::MAX } else { y as usize },
    )
}

fn frame_vectors(frame: &Frame, line: Option<u32>, range: f64) -> Trace {
    let f = frame.format();
    let pixels = Pixels::new(frame);
    let (w, h) = (f.width as usize, f.height as usize);
    let empty = || Trace::new(VECTOR_SIZE, VECTOR_SIZE);
    let merge = |mut a: Trace, b: Trace| {
        a.add(&b);
        a
    };
    let plot = |t: &mut Trace, pb: f64, pr: f64| {
        let (u, v) = pbpr_to_uv(pb, pr);
        let (bx, by) = uv_bin(u, v, range);
        t.hit(bx, by);
    };
    if pixels.rgb {
        let rows: Vec<usize> = match line {
            Some(row) => (row as usize..h.min(row as usize + 1)).collect(),
            None => (0..h).collect(),
        };
        return rows
            .par_iter()
            .fold(empty, |mut t, &y| {
                for x in 0..w {
                    let [_, pb, pr] = pixels.ypbpr(x, y);
                    plot(&mut t, pb, pr);
                }
                t
            })
            .reduce(empty, merge);
    }
    // Y'CbCr: each chroma sample once, straight from its planes.
    let [_, cb, cr] = frame.planes();
    let rows: Vec<usize> = match line {
        Some(row) if (row as usize) < h => vec![pixels.chroma_row(row as usize)],
        Some(_) => Vec::new(),
        None => (0..cb.height() as usize).collect(),
    };
    rows.par_iter()
        .fold(empty, |mut t, &cy| {
            for (pb, pr) in cb.row(cy).iter().zip(cr.row(cy)) {
                plot(&mut t, f64::from(*pb), f64::from(*pr));
            }
            t
        })
        .reduce(empty, merge)
}

/// How composite or S-Video chroma is read: the channel and the system's subcarrier.
struct Qam {
    system: ColorSystem,
    channel: usize,
    cycles_per_line: f64,
    burst_v: f64,
}

fn analog_vectors(
    fields: &[&AnalogField],
    settings: &VectorSettings,
    range: f64,
) -> Result<Vectors, String> {
    let first = fields.first().ok_or("no fields yet")?;
    let format = *first.format();
    let raster = Raster::new(format).map_err(|e| e.to_string())?;
    let levels = format.levels;
    let span = levels.white_v - levels.black_v;
    let hd = format.line_standard.is_hd();
    let component_matrix = if hd { Matrix::BT709 } else { Matrix::BT601 };
    let qam = match format.form {
        SignalForm::Composite | SignalForm::SVideo => {
            let system = format
                .color_system
                .ok_or("this signal has no colour system")?;
            if system == ColorSystem::Secam {
                return Err("SECAM's colour is FM: it has no vector display".into());
            }
            let cycles_per_line = system
                .cycles_per_line()
                .ok_or("a monochrome signal has no colour to show")?;
            let burst = system.burst().ok_or("this system has no burst")?;
            Some(Qam {
                system,
                channel: usize::from(format.form == SignalForm::SVideo),
                cycles_per_line,
                burst_v: burst.amplitude_pp_v / 2.0,
            })
        }
        SignalForm::YPbPr | SignalForm::Rgb => None,
        SignalForm::Rf => {
            return Err(
                "an RF signal has no vectors to show: preview the receiver after it".into(),
            );
        }
    };
    let lines: Vec<(&AnalogField, u32)> = fields
        .iter()
        .flat_map(|f| (0..f.line_count()).map(move |n| (*f, n)))
        .filter(|(f, n)| {
            let l = raster.frame_line(f.field_in_frame(), *n);
            settings.line.is_none_or(|want| want == l) && raster.active(l).is_some()
        })
        .collect();
    let spl = first.samples_per_line();
    let trace = lines
        .par_iter()
        .fold(
            || Trace::new(VECTOR_SIZE, VECTOR_SIZE),
            |mut t, &(f, n)| {
                let active = raster
                    .active(raster.frame_line(f.field_in_frame(), n))
                    .expect("filtered");
                let a = (active.from_us * raster.fs_mhz()).ceil() as usize;
                let b = ((active.to_us * raster.fs_mhz()) as usize).min(spl as usize);
                let mut plot = |u: f64, v: f64| {
                    let (bx, by) = uv_bin(u, v, range);
                    t.hit(bx, by);
                };
                match &qam {
                    Some(q) => {
                        demodulate_line(&raster, q, f, n, a..b, settings.pal_both, span, &mut plot)
                    }
                    None => {
                        for i in a..b {
                            let s = |ch: usize| f64::from(f.line(ch, n)[i]);
                            let (pb, pr) = match format.form {
                                SignalForm::YPbPr => {
                                    let k = 2.0 * levels.chroma_peak_v.max(1e-6);
                                    (s(1) / k, s(2) / k)
                                }
                                _ => {
                                    let norm = |v: f64| (v - levels.black_v) / span;
                                    let [_, pb, pr] = component_matrix.to_ypbpr([
                                        norm(s(0)),
                                        norm(s(1)),
                                        norm(s(2)),
                                    ]);
                                    (pb, pr)
                                }
                            };
                            let (u, v) = pbpr_to_uv(pb, pr);
                            plot(u, v);
                        }
                    }
                }
                t
            },
        )
        .reduce(
            || Trace::new(VECTOR_SIZE, VECTOR_SIZE),
            |mut a, b| {
                a.add(&b);
                a
            },
        );
    let (matrix, mirrored, burst) = match &qam {
        Some(q) => {
            let radius = q.burst_v / span;
            let at = |label, deg: f64| VectorTarget {
                label,
                u: radius * deg.to_radians().cos(),
                v: radius * deg.to_radians().sin(),
            };
            let pal = q.system.is_pal();
            let burst = if pal && settings.pal_both {
                vec![
                    at("Burst", burst_angle_deg(q.system, 0).unwrap_or(135.0)),
                    at("Burst", burst_angle_deg(q.system, 1).unwrap_or(225.0)),
                ]
            } else {
                // The V-switch undone, PAL's burst is at 135° on every line.
                vec![at("Burst", burst_angle_deg(q.system, 0).unwrap_or(180.0))]
            };
            (Matrix::BT601, pal && settings.pal_both, burst)
        }
        None => (component_matrix, false, Vec::new()),
    };
    Ok(Vectors {
        trace,
        range,
        targets: bar_targets(matrix, settings.bars, mirrored),
        burst,
    })
}

/// One line's chroma, product-demodulated against the subcarrier, a subcarrier cycle's box
/// filter, rotated so the line's burst sits at its nominal angle, then (+V) the PAL switch
/// undone. Lines whose burst is under a third of nominal (dropouts, a killed colour) are
/// skipped: a decoder wouldn't lock to them either.
#[allow(clippy::too_many_arguments)]
fn demodulate_line(
    raster: &Raster,
    q: &Qam,
    field: &AnalogField,
    n: u32,
    active: std::ops::Range<usize>,
    pal_both: bool,
    span: f64,
    plot: &mut impl FnMut(f64, f64),
) {
    let spl = field.samples_per_line();
    let x = field.line(q.channel, n);
    let abs = field.absolute_line(n);
    let Some(phase0) = q.system.subcarrier_phase_at(abs, 0, spl) else {
        return;
    };
    let step = q.cycles_per_line / f64::from(spl);
    let turns = |i: usize| (phase0 + i as f64 * step).fract() * std::f64::consts::TAU;
    // The burst: its middle half, clear of the envelope's edges.
    let burst = raster.burst_samples();
    let quarter = (burst.end - burst.start) / 4;
    let (mut bu, mut bv, mut norm) = (0.0, 0.0, 0.0);
    for i in (burst.start + quarter)..(burst.end - quarter) {
        let (s, c) = turns(i as usize).sin_cos();
        let v = f64::from(x[i as usize]);
        bu += v * s;
        bv += v * c;
        norm += s * s;
    }
    if norm <= 0.0 {
        return;
    }
    // x = A·sin(φ + θ): Σx·sinφ / Σsin²φ ≈ A·cosθ, and likewise A·sinθ.
    let (bu, bv) = (bu / norm, bv / norm);
    if bu.hypot(bv) < q.burst_v / 3.0 {
        return;
    }
    let nominal = burst_angle_deg(q.system, abs).unwrap_or(180.0).to_radians();
    let (rs, rc) = (nominal - bv.atan2(bu)).sin_cos();
    let switch = if pal_both {
        1.0
    } else {
        v_switch(q.system, abs)
    };
    // Box filter over one subcarrier cycle.
    let len = (f64::from(spl) / q.cycles_per_line).round().max(1.0) as usize;
    let from = active.start.saturating_sub(len / 2);
    let to = (active.end + len / 2).min(x.len());
    let products: Vec<(f64, f64)> = (from..to)
        .map(|i| {
            let (s, c) = turns(i).sin_cos();
            let v = 2.0 * f64::from(x[i]);
            (v * s, v * c)
        })
        .collect();
    let (mut su, mut sv) = (0.0, 0.0);
    for (k, &(pu, pv)) in products.iter().enumerate() {
        su += pu;
        sv += pv;
        if k >= len {
            su -= products[k - len].0;
            sv -= products[k - len].1;
        }
        if k + 1 < len {
            continue;
        }
        let centre = from + k + 1 - len + len / 2;
        if !(active.start..active.end).contains(&centre) {
            continue;
        }
        let (u, v) = (su / len as f64, sv / len as f64);
        let (u, v) = (u * rc - v * rs, u * rs + v * rc);
        plot(u / span, switch * v / span);
    }
}

// ---------------------------------------------------------------------------------------------
// Full raster

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Arrangement {
    /// Both fields, line by line as on the screen.
    #[default]
    Woven,
    /// The first field above the second.
    Stacked,
    /// One field.
    Field(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RasterSettings {
    pub arrangement: Arrangement,
    pub channel: usize,
    /// Tint the samples the deck flagged as dropouts.
    pub dropouts: bool,
    /// The widest image wanted (a texture's limit); 0 for [`RASTER_MAX_WIDTH`].
    pub max_width: usize,
}

/// The full raster as an RGBA image, one row per line, and where each row comes from.
#[derive(Debug, Clone, PartialEq)]
pub struct RasterImage {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
    /// Each row's (index into the fields given, line in that field).
    pub rows: Vec<(usize, u32)>,
    /// Samples per image column.
    pub step: usize,
    pub channel: usize,
}

/// What's under the pointer on the full raster.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Probe {
    /// The frame line (1-based).
    pub line: u32,
    pub us: f64,
    pub volts: f64,
    pub dropout: bool,
}

pub fn raster(fields: &[&AnalogField], settings: &RasterSettings) -> Result<RasterImage, String> {
    let first = fields.first().ok_or("no fields yet")?;
    let format = *first.format();
    let channel = settings.channel.min(format.form.channel_count() - 1);
    let spl = first.samples_per_line() as usize;
    let max = match settings.max_width {
        0 => RASTER_MAX_WIDTH,
        w => w,
    };
    let step = spl.div_ceil(max);
    let width = spl.div_ceil(step);
    let lines = |k: usize| (0..fields[k].line_count()).map(move |n| (k, n));
    let rows: Vec<(usize, u32)> = match settings.arrangement {
        Arrangement::Field(k) => lines(k.min(fields.len() - 1)).collect(),
        Arrangement::Stacked => (0..fields.len()).flat_map(lines).collect(),
        Arrangement::Woven => {
            let mut rows: Vec<(usize, u32)> = (0..fields.len()).flat_map(lines).collect();
            rows.sort_by_key(|&(k, n)| 2 * n as usize + fields[k].field_in_frame());
            rows
        }
    };
    let levels = format.levels;
    let (lo, hi) = (levels.sync_tip_v, levels.white_v);
    let mut rgba = vec![0u8; width * rows.len() * 4];
    rgba.par_chunks_mut(width * 4)
        .zip(&rows)
        .for_each(|(out, &(k, n))| {
            let f = fields[k];
            let x = f.line(channel, n);
            let dropped: Vec<(usize, usize)> = if settings.dropouts {
                f.dropouts()
                    .iter()
                    .filter(|d| d.line == n)
                    .map(|d| (d.start as usize, d.end as usize))
                    .collect()
            } else {
                Vec::new()
            };
            for (c, px) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let samples = &x[c * step..((c + 1) * step).min(x.len())];
                let v = samples.iter().map(|&s| f64::from(s)).sum::<f64>() / samples.len() as f64;
                let g = ((v - lo) / (hi - lo)).clamp(0.0, 1.0);
                let grey = (g * 255.0).round() as u8;
                let i = c * step;
                if dropped.iter().any(|&(a, b)| i + step > a && i < b) {
                    px.copy_from_slice(&[
                        255,
                        (f64::from(grey) * 0.35) as u8,
                        (f64::from(grey) * 0.35) as u8,
                        255,
                    ]);
                } else {
                    px.copy_from_slice(&[grey, grey, grey, 255]);
                }
            }
        });
    Ok(RasterImage {
        width,
        height: rows.len(),
        rgba,
        rows,
        step,
        channel,
    })
}

impl RasterImage {
    /// The line, time and voltage at image pixel (x, y), from the fields it was made of.
    pub fn probe(&self, fields: &[&AnalogField], x: usize, y: usize) -> Option<Probe> {
        let &(k, n) = self.rows.get(y)?;
        let f = fields.get(k)?;
        let raster = Raster::new(*f.format()).ok()?;
        let i = (x * self.step).min(f.samples_per_line() as usize - 1);
        Some(Probe {
            line: raster.frame_line(f.field_in_frame(), n),
            us: i as f64 / raster.fs_mhz(),
            volts: f64::from(f.line(self.channel, n)[i]),
            dropout: f
                .dropouts()
                .iter()
                .any(|d| d.line == n && (d.start as usize..d.end as usize).contains(&i)),
        })
    }

    /// The image row of frame line `line`, if it's in the image.
    pub fn row_of(&self, fields: &[&AnalogField], line: u32) -> Option<usize> {
        let raster = Raster::new(*fields.first()?.format()).ok()?;
        self.rows
            .iter()
            .position(|&(k, n)| raster.frame_line(fields[k].field_in_frame(), n) == line)
    }
}

/// The first active row the preview's ADC keeps: 525-line pictures of 480 rows start 4 rows into
/// the 486 (as DV and DVD store them); everything else keeps them all.
fn first_row(raster: &Raster, picture_height: u32) -> u32 {
    if raster.format().line_standard == LineStandard::Sd525 && picture_height == 480 {
        4
    } else {
        0
    }
}

/// The frame line (1-based) that row `row` of the preview's picture (`picture_height` rows,
/// decoded by its ADC from a signal of `format`) comes from.
pub fn frame_line_of_row(format: &AnalogFormat, picture_height: u32, row: u32) -> Option<u32> {
    let raster = Raster::new(*format).ok()?;
    let want = row + first_row(&raster, picture_height);
    let total = format.line_standard.total_lines();
    (1..=total).find(|&l| raster.active(l).is_some_and(|a| a.row == want))
}

/// The row of the preview's picture that frame line `line` is on, if it is in the picture.
pub fn row_of_frame_line(format: &AnalogFormat, picture_height: u32, line: u32) -> Option<u32> {
    let raster = Raster::new(*format).ok()?;
    let row = raster
        .active(line)?
        .row
        .checked_sub(first_row(&raster, picture_height))?;
    (row < picture_height).then_some(row)
}
