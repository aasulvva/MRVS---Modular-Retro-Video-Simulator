//! Golden snapshots: a module's output compared against a reference image with a perceptual
//! tolerance, so regressions fail but tiny legitimate changes don't.
//!
//! References are 16-bit greyscale PNGs, lossless and viewable: the planes (or channels) stacked
//! top to bottom, values mapped so −0.5 → 0 and 1.5 → 65535 (Cb/Cr shifted by +0.5 first; analog
//! channels in volts). A comparison passes when the luma (first plane) SSIM is at least
//! `min_ssim` and every plane's PSNR (peak 1.0) is at least `min_psnr_db`.
//!
//! On a mismatch the actual image and an amplified difference (mid-grey = equal) are written to
//! `target/golden/` and named in the panic. `MRVS_UPDATE_GOLDEN=1` writes the references instead.

use std::fs::File;
use std::io::{BufReader, BufWriter};
use std::path::{Path, PathBuf};

use mrvs_core::signal::{AnalogField, ColorModel, Frame};

/// How close a result must be to its reference.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tolerance {
    /// Lowest SSIM accepted on the first (luma) plane.
    pub min_ssim: f64,
    /// Lowest PSNR accepted on every plane, in dB with a peak of 1.0.
    pub min_psnr_db: f64,
}

impl Default for Tolerance {
    fn default() -> Self {
        Tolerance {
            min_ssim: 0.995,
            min_psnr_db: 45.0,
        }
    }
}

/// One plane of a snapshot: its size, samples and the offset that brings it into −0.5…1.5.
#[derive(Debug, Clone, PartialEq)]
pub struct SnapshotPlane {
    pub width: usize,
    pub height: usize,
    pub samples: Vec<f32>,
    /// Added before mapping −0.5…1.5 to the PNG range: 0.5 for Cb/Cr, else 0.
    pub offset: f32,
}

/// Something that can be stored as a golden image.
pub trait Snapshot {
    /// The planes to stack, top to bottom.
    fn snapshot_planes(&self) -> Vec<SnapshotPlane>;
}

impl Snapshot for Frame {
    fn snapshot_planes(&self) -> Vec<SnapshotPlane> {
        let ycbcr = self.format().color_model == ColorModel::YCbCr;
        self.planes()
            .iter()
            .enumerate()
            .map(|(i, p)| SnapshotPlane {
                width: p.width() as usize,
                height: p.height() as usize,
                samples: p.data().to_vec(),
                offset: if ycbcr && i > 0 { 0.5 } else { 0.0 },
            })
            .collect()
    }
}

impl Snapshot for AnalogField {
    fn snapshot_planes(&self) -> Vec<SnapshotPlane> {
        (0..self.format().channel_count())
            .map(|ch| SnapshotPlane {
                width: self.samples_per_line() as usize,
                height: self.line_count() as usize,
                samples: self.channel(ch).to_vec(),
                offset: 0.0,
            })
            .collect()
    }
}

const LO: f32 = -0.5;
const SPAN: f32 = 2.0;

fn encode(v: f32, offset: f32) -> u16 {
    (((v + offset - LO) / SPAN).clamp(0.0, 1.0) * 65535.0).round() as u16
}

fn decode(code: u16, offset: f32) -> f64 {
    f64::from(code) / 65535.0 * f64::from(SPAN) + f64::from(LO) - f64::from(offset)
}

/// The stacked image: width, height and codes (planes narrower than the widest are padded).
fn stack(planes: &[SnapshotPlane]) -> (usize, usize, Vec<u16>) {
    let width = planes.iter().map(|p| p.width).max().unwrap_or(0);
    let height = planes.iter().map(|p| p.height).sum();
    let mut codes = Vec::with_capacity(width * height);
    for p in planes {
        for row in p.samples.chunks(p.width) {
            codes.extend(row.iter().map(|v| encode(*v, p.offset)));
            codes.extend(std::iter::repeat_n(encode(0.0, p.offset), width - p.width));
        }
    }
    (width, height, codes)
}

fn write_png(path: &Path, width: usize, height: usize, codes: &[u16]) {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
    }
    let file = File::create(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut encoder = png::Encoder::new(BufWriter::new(file), width as u32, height as u32);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Sixteen);
    let bytes: Vec<u8> = codes.iter().flat_map(|c| c.to_be_bytes()).collect();
    encoder
        .write_header()
        .and_then(|mut w| w.write_image_data(&bytes))
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
}

fn read_png(path: &Path) -> Option<(usize, usize, Vec<u16>)> {
    let file = File::open(path).ok()?;
    let mut reader = png::Decoder::new(BufReader::new(file))
        .read_info()
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut buf = vec![0; reader.output_buffer_size().expect("image fits in memory")];
    let info = reader
        .next_frame(&mut buf)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    assert!(
        info.color_type == png::ColorType::Grayscale && info.bit_depth == png::BitDepth::Sixteen,
        "{}: not a 16-bit greyscale golden image",
        path.display()
    );
    let codes = buf[..info.buffer_size()]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| u16::from_be_bytes([b[0], b[1]]))
        .collect();
    Some((info.width as usize, info.height as usize, codes))
}

/// Where failed comparisons are written: `target/golden/`.
fn failure_dir() -> PathBuf {
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::current_exe().ok().and_then(|exe| {
                exe.ancestors()
                    .find(|p| p.file_name().is_some_and(|n| n == "target"))
                    .map(Path::to_path_buf)
            })
        })
        .unwrap_or_else(std::env::temp_dir);
    target.join("golden")
}

/// PSNR (peak 1.0) between two planes of decoded values.
fn psnr(a: &[f64], b: &[f64]) -> f64 {
    let mse = a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum::<f64>() / a.len() as f64;
    if mse == 0.0 {
        f64::INFINITY
    } else {
        -10.0 * mse.log10()
    }
}

/// Mean SSIM over 8×8 windows (stride 4), dynamic range 1.0.
fn ssim(a: &[f64], b: &[f64], width: usize, height: usize) -> f64 {
    const C1: f64 = 0.01 * 0.01;
    const C2: f64 = 0.03 * 0.03;
    const N: usize = 8;
    if width < N || height < N {
        return if a == b { 1.0 } else { 0.0 };
    }
    let (mut total, mut count) = (0.0, 0usize);
    for y0 in (0..=height - N).step_by(4) {
        for x0 in (0..=width - N).step_by(4) {
            let (mut sa, mut sb, mut saa, mut sbb, mut sab) = (0.0, 0.0, 0.0, 0.0, 0.0);
            for y in y0..y0 + N {
                for x in x0..x0 + N {
                    let (p, q) = (a[y * width + x], b[y * width + x]);
                    sa += p;
                    sb += q;
                    saa += p * p;
                    sbb += q * q;
                    sab += p * q;
                }
            }
            let n = (N * N) as f64;
            let (ma, mb) = (sa / n, sb / n);
            let (va, vb) = (saa / n - ma * ma, sbb / n - mb * mb);
            let cov = sab / n - ma * mb;
            total += ((2.0 * ma * mb + C1) * (2.0 * cov + C2))
                / ((ma * ma + mb * mb + C1) * (va + vb + C2));
            count += 1;
        }
    }
    total / count as f64
}

/// Compares `snapshot` with the reference `<dir>/<name>.png`; panics if it is missing or outside
/// `tolerance`. With `MRVS_UPDATE_GOLDEN=1`, (re)writes the reference instead.
pub fn assert_golden(dir: &Path, name: &str, snapshot: &impl Snapshot, tolerance: Tolerance) {
    let update = std::env::var_os("MRVS_UPDATE_GOLDEN").is_some();
    if let Err(message) = check_golden(dir, name, snapshot, tolerance, update) {
        panic!("{message}");
    }
}

/// [`assert_golden`] returning the failure message, with `update` in place of the environment
/// variable.
pub fn check_golden(
    dir: &Path,
    name: &str,
    snapshot: &impl Snapshot,
    tolerance: Tolerance,
    update: bool,
) -> Result<(), String> {
    let planes = snapshot.snapshot_planes();
    let (width, height, codes) = stack(&planes);
    let reference = dir.join(format!("{name}.png"));
    if update {
        write_png(&reference, width, height, &codes);
        return Ok(());
    }
    let Some((rw, rh, expected)) = read_png(&reference) else {
        return Err(format!(
            "no golden image {}: run with MRVS_UPDATE_GOLDEN=1 to create it",
            reference.display()
        ));
    };
    let mut problems = Vec::new();
    if (rw, rh) != (width, height) {
        problems.push(format!(
            "size {width}×{height}, reference {rw}×{rh} (the format changed?)"
        ));
    } else {
        let mut row = 0;
        for (i, p) in planes.iter().enumerate() {
            let take = |c: &[u16]| -> Vec<f64> {
                c[row * width..(row + p.height) * width]
                    .chunks(width)
                    .flat_map(|r| r[..p.width].iter().map(|c| decode(*c, p.offset)))
                    .collect()
            };
            let (a, b) = (take(&codes), take(&expected));
            row += p.height;
            let db = psnr(&a, &b);
            if db < tolerance.min_psnr_db {
                problems.push(format!(
                    "plane {i}: PSNR {db:.2} dB < {} dB",
                    tolerance.min_psnr_db
                ));
            }
            if i == 0 {
                let s = ssim(&a, &b, p.width, p.height);
                if s < tolerance.min_ssim {
                    problems.push(format!("plane 0: SSIM {s:.5} < {}", tolerance.min_ssim));
                }
            }
        }
    }
    if problems.is_empty() {
        return Ok(());
    }
    let out = failure_dir();
    let actual = out.join(format!("{name}.actual.png"));
    write_png(&actual, width, height, &codes);
    let mut message = format!(
        "{name} differs from {}:\n  {}\n  actual: {}",
        reference.display(),
        problems.join("\n  "),
        actual.display()
    );
    if (rw, rh) == (width, height) {
        let diff: Vec<u16> = codes
            .iter()
            .zip(&expected)
            .map(|(a, b)| {
                let d = (f64::from(*a) - f64::from(*b)) * 16.0 + 32768.0;
                d.clamp(0.0, 65535.0) as u16
            })
            .collect();
        let path = out.join(format!("{name}.diff.png"));
        write_png(&path, width, height, &diff);
        message.push_str(&format!(
            "\n  difference (×16, grey = equal): {}",
            path.display()
        ));
    }
    message.push_str("\n  if the change is intended, rerun with MRVS_UPDATE_GOLDEN=1");
    Err(message)
}
