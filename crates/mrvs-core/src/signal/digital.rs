//! `[DIGITAL-VIDEO]`: uncompressed frames.
//!
//! Samples are signal-normalised `f32`: Y' and R'G'B' are 0.0 at black and 1.0 at nominal
//! white, and Cb/Cr run from −0.5 to +0.5. Values outside those ranges (below black, above
//! white) are kept; [`Range`] only matters when converting to and from integer codes.

use std::fmt;

use crate::Rational;
use crate::error::{CoreError, invalid};

/// R'G'B' or Y'CbCr.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColorModel {
    Rgb,
    YCbCr,
}

/// Chroma subsampling, written as the usual J:a:b notation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Subsampling {
    S444,
    S422,
    S420,
    /// DV NTSC, DVCPRO.
    S411,
    S410,
    /// HDCAM (relative to its 1440-sample luma).
    S311,
}

impl Subsampling {
    /// Horizontal and vertical chroma decimation factors.
    pub const fn factors(self) -> (u32, u32) {
        match self {
            Subsampling::S444 => (1, 1),
            Subsampling::S422 => (2, 1),
            Subsampling::S420 => (2, 2),
            Subsampling::S411 => (4, 1),
            Subsampling::S410 => (4, 2),
            Subsampling::S311 => (3, 1),
        }
    }
}

/// Where subsampled chroma samples sit relative to luma.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChromaSiting {
    /// Horizontally co-sited with the first luma sample; vertically between lines (BT.601, MPEG-2,
    /// H.264 default). The usual choice.
    Left,
    /// Centred between luma samples both ways (MPEG-1, JPEG).
    Center,
    /// Co-sited both ways (BT.2020-style).
    TopLeft,
    /// DV 625-line 4:2:0: horizontally co-sited, with Cr and Cb on alternate lines.
    DvPal420,
}

/// Integer code range used on import and export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Range {
    /// "Video" range: 8-bit Y 16–235, Cb/Cr 16–240.
    Limited,
    /// Full range: 0–255.
    Full,
}

/// Colour primaries, transfer and Y'CbCr matrix, bundled as the standards define them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Colorimetry {
    /// BT.601 525-line (SMPTE 170M primaries).
    Bt601_525,
    /// BT.601 625-line (EBU primaries).
    Bt601_625,
    Bt709,
}

impl Colorimetry {
    /// Luma coefficients (Kr, Kb). Kg = 1 − Kr − Kb.
    pub const fn luma_coefficients(self) -> (f64, f64) {
        match self {
            Colorimetry::Bt601_525 | Colorimetry::Bt601_625 => (0.299, 0.114),
            Colorimetry::Bt709 => (0.2126, 0.0722),
        }
    }
}

/// Which field comes first in time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FieldOrder {
    /// Top field first (most HD, PAL DVD).
    Tff,
    /// Bottom field first (DV).
    Bff,
}

impl FieldOrder {
    pub const fn first(self) -> Parity {
        match self {
            FieldOrder::Tff => Parity::Top,
            FieldOrder::Bff => Parity::Bottom,
        }
    }
}

/// Progressive or interlaced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scan {
    Progressive,
    Interlaced(FieldOrder),
}

/// A field of an interlaced frame: the top field holds rows 0, 2, 4… and the bottom 1, 3, 5….
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Parity {
    Top,
    Bottom,
}

impl Parity {
    /// The field's first row in the frame: 0 for the top field, 1 for the bottom.
    pub const fn offset(self) -> usize {
        match self {
            Parity::Top => 0,
            Parity::Bottom => 1,
        }
    }
}

/// What a plane holds, which decides its integer code mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlaneKind {
    /// Y' (0 = black, 1 = white).
    Luma,
    /// Cb or Cr (−0.5 … +0.5).
    Chroma,
    /// R', G' or B' (0 = black, 1 = white).
    Rgb,
}

/// The format of a `[DIGITAL-VIDEO]` frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FrameFormat {
    pub width: u32,
    pub height: u32,
    pub color_model: ColorModel,
    pub subsampling: Subsampling,
    pub siting: ChromaSiting,
    /// Bit depth of the material (8–16); used for integer import/export and by codecs.
    pub bit_depth: u8,
    pub range: Range,
    pub colorimetry: Colorimetry,
    pub scan: Scan,
    pub frame_rate: Rational,
    /// Pixel aspect ratio (for example 10/11 for 4:3 BT.601 525).
    pub par: Rational,
}

/// A short human-readable description, for example
/// `720×480 Y'CbCr 4:1:1 8-bit limited BT.601-525 59.94i BFF PAR 10:11`.
impl FrameFormat {
    /// The rate as video names it: frames per second when progressive (`25`, `23.976`), fields
    /// per second when interlaced (`50`, `59.94`, as in 576i50 or 1080i59.94). Up to three
    /// decimals, without trailing zeros.
    pub fn rate_text(&self) -> String {
        let rate = match self.scan {
            Scan::Progressive => self.frame_rate.to_f64(),
            Scan::Interlaced(_) => 2.0 * self.frame_rate.to_f64(),
        };
        let rate = format!("{rate:.3}");
        rate.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

impl fmt::Display for FrameFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}×{} ", self.width, self.height)?;
        match self.color_model {
            ColorModel::Rgb => write!(f, "R'G'B'")?,
            ColorModel::YCbCr => {
                let sub = match self.subsampling {
                    Subsampling::S444 => "4:4:4",
                    Subsampling::S422 => "4:2:2",
                    Subsampling::S420 => "4:2:0",
                    Subsampling::S411 => "4:1:1",
                    Subsampling::S410 => "4:1:0",
                    Subsampling::S311 => "3:1:1",
                };
                write!(f, "Y'CbCr {sub}")?;
                match self.siting {
                    ChromaSiting::Left => {}
                    ChromaSiting::Center => write!(f, " (centred chroma)")?,
                    ChromaSiting::TopLeft => write!(f, " (top-left chroma)")?,
                    ChromaSiting::DvPal420 => write!(f, " (DV 625 chroma)")?,
                }
            }
        }
        let range = match self.range {
            Range::Limited => "limited",
            Range::Full => "full",
        };
        let colorimetry = match self.colorimetry {
            Colorimetry::Bt601_525 => "BT.601-525",
            Colorimetry::Bt601_625 => "BT.601-625",
            Colorimetry::Bt709 => "BT.709",
        };
        write!(f, " {}-bit {range} {colorimetry} ", self.bit_depth)?;
        let rate = self.rate_text();
        match self.scan {
            Scan::Progressive => write!(f, "{rate}p")?,
            Scan::Interlaced(FieldOrder::Tff) => write!(f, "{rate}i TFF")?,
            Scan::Interlaced(FieldOrder::Bff) => write!(f, "{rate}i BFF")?,
        }
        write!(f, " PAR {}:{}", self.par.num(), self.par.den())
    }
}

impl FrameFormat {
    /// Number of planes (always 3: Y'/Cb/Cr or R'/G'/B').
    pub const PLANES: usize = 3;

    /// Checks that the parameters are consistent.
    pub fn validate(&self) -> Result<(), CoreError> {
        let (h, v) = self.subsampling.factors();
        if self.width == 0 || self.height == 0 {
            return Err(invalid("frame size must be non-zero"));
        }
        if self.color_model == ColorModel::Rgb && self.subsampling != Subsampling::S444 {
            return Err(invalid("R'G'B' frames cannot be chroma subsampled"));
        }
        if self.siting == ChromaSiting::DvPal420 && self.subsampling != Subsampling::S420 {
            return Err(invalid("DV 4:2:0 siting needs 4:2:0 subsampling"));
        }
        if !self.width.is_multiple_of(h) {
            return Err(invalid(format!(
                "width {} is not a multiple of {h} ({:?})",
                self.width, self.subsampling
            )));
        }
        let rows_multiple = match self.scan {
            Scan::Progressive => v,
            // Each field needs whole chroma rows.
            Scan::Interlaced(_) => 2 * v,
        };
        if !self.height.is_multiple_of(rows_multiple) {
            return Err(invalid(format!(
                "height {} is not a multiple of {rows_multiple} ({:?}, {:?})",
                self.height, self.subsampling, self.scan
            )));
        }
        if !(8..=16).contains(&self.bit_depth) {
            return Err(invalid(format!(
                "bit depth {} is outside 8–16",
                self.bit_depth
            )));
        }
        if self.frame_rate.num() <= 0 || self.par.num() <= 0 {
            return Err(invalid(
                "frame rate and pixel aspect ratio must be positive",
            ));
        }
        Ok(())
    }

    /// What plane `i` holds.
    pub const fn plane_kind(&self, i: usize) -> PlaneKind {
        match (self.color_model, i) {
            (ColorModel::Rgb, _) => PlaneKind::Rgb,
            (ColorModel::YCbCr, 0) => PlaneKind::Luma,
            (ColorModel::YCbCr, _) => PlaneKind::Chroma,
        }
    }

    /// Width and height of plane `i`.
    pub const fn plane_dims(&self, i: usize) -> (u32, u32) {
        if i == 0 || matches!(self.color_model, ColorModel::Rgb) {
            (self.width, self.height)
        } else {
            let (h, v) = self.subsampling.factors();
            (self.width / h, self.height / v)
        }
    }
}

/// One plane of samples, stored row by row with no padding.
#[derive(Debug, Clone, PartialEq)]
pub struct Plane {
    width: u32,
    height: u32,
    data: Vec<f32>,
}

impl Plane {
    /// A plane filled with 0.0 (black for Y'/R'G'B', neutral for Cb/Cr).
    pub fn new(width: u32, height: u32) -> Self {
        Plane {
            width,
            height,
            data: vec![0.0; width as usize * height as usize],
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn data(&self) -> &[f32] {
        &self.data
    }

    pub fn data_mut(&mut self) -> &mut [f32] {
        &mut self.data
    }

    pub fn row(&self, y: usize) -> &[f32] {
        let w = self.width as usize;
        &self.data[y * w..(y + 1) * w]
    }

    pub fn row_mut(&mut self, y: usize) -> &mut [f32] {
        let w = self.width as usize;
        &mut self.data[y * w..(y + 1) * w]
    }

    /// Replaces the samples with integer `codes` (one per sample, row by row).
    pub fn import_u16(&mut self, codes: &[u16], kind: PlaneKind, bit_depth: u8, range: Range) {
        assert_eq!(
            codes.len(),
            self.data.len(),
            "code count must match the plane size"
        );
        let map = CodeMap::new(kind, bit_depth, range);
        for (d, &c) in self.data.iter_mut().zip(codes) {
            *d = map.to_value(c);
        }
    }

    /// Converts to integer codes, rounding and clamping to the legal code range.
    pub fn export_u16(&self, kind: PlaneKind, bit_depth: u8, range: Range) -> Vec<u16> {
        let map = CodeMap::new(kind, bit_depth, range);
        self.data.iter().map(|&v| map.to_code(v)).collect()
    }

    /// Like [`Plane::export_u16`], with an ordered dither: an 8×8 Bayer pattern of offsets
    /// within ±½ code is added before rounding, so precision below the code step survives as a
    /// fine, fixed pattern instead of banding. Values that are already whole codes come out
    /// unchanged. For quantising to fewer bits than the samples hold (10 → 8 bits, say).
    pub fn export_u16_dithered(&self, kind: PlaneKind, bit_depth: u8, range: Range) -> Vec<u16> {
        const BAYER: [[u8; 8]; 8] = [
            [0, 32, 8, 40, 2, 34, 10, 42],
            [48, 16, 56, 24, 50, 18, 58, 26],
            [12, 44, 4, 36, 14, 46, 6, 38],
            [60, 28, 52, 20, 62, 30, 54, 22],
            [3, 35, 11, 43, 1, 33, 9, 41],
            [51, 19, 59, 27, 49, 17, 57, 25],
            [15, 47, 7, 39, 13, 45, 5, 37],
            [63, 31, 55, 23, 61, 29, 53, 21],
        ];
        let map = CodeMap::new(kind, bit_depth, range);
        let w = self.width as usize;
        self.data
            .iter()
            .enumerate()
            .map(|(i, &v)| {
                let t = BAYER[(i / w) % 8][(i % w) % 8];
                map.to_code_offset(v, (f32::from(t) + 0.5) / 64.0 - 0.5)
            })
            .collect()
    }

    /// 8-bit version of [`Plane::import_u16`].
    pub fn import_u8(&mut self, codes: &[u8], kind: PlaneKind, range: Range) {
        let wide: Vec<u16> = codes.iter().map(|&c| u16::from(c)).collect();
        self.import_u16(&wide, kind, 8, range);
    }

    /// 8-bit version of [`Plane::export_u16`].
    pub fn export_u8(&self, kind: PlaneKind, range: Range) -> Vec<u8> {
        // Codes are clamped to ≤ 255 for 8-bit, so the narrowing is lossless.
        self.export_u16(kind, 8, range)
            .into_iter()
            .map(|c| c as u8)
            .collect()
    }
}

/// Linear mapping between normalised values and integer codes (BT.601 / BT.709 quantisation),
/// as [`Plane::import_u16`] and [`Plane::export_u16`] use it.
#[derive(Debug, Clone)]
pub struct CodeMap {
    offset: f32,
    scale: f32,
    min: f32,
    max: f32,
}

impl CodeMap {
    /// The mapping for samples of `kind`, `bit_depth` bits deep, in `range`.
    pub fn new(kind: PlaneKind, bit_depth: u8, range: Range) -> Self {
        assert!((8..=16).contains(&bit_depth), "bit depth must be 8–16");
        let s = f32::from(1u16 << (bit_depth - 8)); // 1 for 8-bit, 4 for 10-bit, …
        let full_max = ((1u32 << bit_depth) - 1) as f32;
        let (offset, scale) = match (range, kind) {
            (Range::Limited, PlaneKind::Luma | PlaneKind::Rgb) => (16.0 * s, 219.0 * s),
            (Range::Limited, PlaneKind::Chroma) => (128.0 * s, 224.0 * s),
            (Range::Full, PlaneKind::Luma | PlaneKind::Rgb) => (0.0, full_max),
            (Range::Full, PlaneKind::Chroma) => ((1u32 << (bit_depth - 1)) as f32, full_max),
        };
        // Limited range: the lowest and highest codes (0 and 255 in 8-bit) are reserved for
        // timing references, so legal codes are 1–254 (8-bit) and 4–1019 (10-bit).
        let (min, max) = match range {
            Range::Limited => (s, 255.0 * s - 1.0),
            Range::Full => (0.0, full_max),
        };
        CodeMap {
            offset,
            scale,
            min,
            max,
        }
    }

    /// The normalised value of `code`.
    pub fn to_value(&self, code: u16) -> f32 {
        (f32::from(code) - self.offset) / self.scale
    }

    fn to_code(&self, value: f32) -> u16 {
        self.to_code_offset(value, 0.0)
    }

    /// The code for `value` with `dither` (in codes) added before rounding.
    fn to_code_offset(&self, value: f32, dither: f32) -> u16 {
        let code = (value * self.scale + self.offset + dither).round();
        if code.is_nan() {
            return self.min as u16;
        }
        code.clamp(self.min, self.max) as u16
    }
}

/// A `[DIGITAL-VIDEO]` frame: a format and its three planes.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    format: FrameFormat,
    planes: [Plane; 3],
}

impl Frame {
    /// A black frame.
    pub fn new(format: FrameFormat) -> Result<Self, CoreError> {
        format.validate()?;
        let plane = |i| {
            let (w, h) = format.plane_dims(i);
            Plane::new(w, h)
        };
        Ok(Frame {
            format,
            planes: [plane(0), plane(1), plane(2)],
        })
    }

    pub fn format(&self) -> &FrameFormat {
        &self.format
    }

    pub fn plane(&self, i: usize) -> &Plane {
        &self.planes[i]
    }

    pub fn plane_mut(&mut self, i: usize) -> &mut Plane {
        &mut self.planes[i]
    }

    pub fn planes(&self) -> &[Plane; 3] {
        &self.planes
    }

    /// All three planes, for processing them together.
    pub fn planes_mut(&mut self) -> &mut [Plane; 3] {
        &mut self.planes
    }

    /// The same samples under another format with the same plane sizes (a relabel: colorimetry,
    /// PAR, bit depth, siting and so on).
    pub fn with_format(self, format: FrameFormat) -> Result<Self, CoreError> {
        format.validate()?;
        for (i, plane) in self.planes.iter().enumerate() {
            if (plane.width, plane.height) != format.plane_dims(i) {
                return Err(invalid(format!(
                    "plane {i} is {}×{}, the format needs {:?}",
                    plane.width,
                    plane.height,
                    format.plane_dims(i)
                )));
            }
        }
        Ok(Frame {
            format,
            planes: self.planes,
        })
    }

    /// A view of one field (every other row of each plane).
    pub fn field(&self, parity: Parity) -> FieldView<'_> {
        FieldView {
            frame: self,
            parity,
        }
    }

    /// The two fields in the order they were captured, or `None` for progressive frames.
    pub fn fields_in_temporal_order(&self) -> Option<[FieldView<'_>; 2]> {
        let Scan::Interlaced(order) = self.format.scan else {
            return None;
        };
        let first = order.first();
        let second = if first == Parity::Top {
            Parity::Bottom
        } else {
            Parity::Top
        };
        Some([self.field(first), self.field(second)])
    }

    /// Copies the frame into its two fields (top, bottom).
    pub fn split_fields(&self) -> [Field; 2] {
        [Parity::Top, Parity::Bottom].map(|parity| {
            let view = self.field(parity);
            let planes = [0, 1, 2].map(|p| {
                let src = &self.planes[p];
                let mut dst = Plane::new(src.width, view.rows(p) as u32);
                for i in 0..view.rows(p) {
                    dst.row_mut(i).copy_from_slice(view.row(p, i));
                }
                dst
            });
            Field { parity, planes }
        })
    }

    /// Interleaves two fields into a frame of `format`.
    pub fn weave(format: FrameFormat, top: &Field, bottom: &Field) -> Result<Self, CoreError> {
        let mut frame = Frame::new(format)?;
        if top.parity != Parity::Top || bottom.parity != Parity::Bottom {
            return Err(invalid("weave needs a top and a bottom field"));
        }
        for (p, plane) in frame.planes.iter_mut().enumerate() {
            for field in [top, bottom] {
                let src = &field.planes[p];
                if src.width != plane.width || src.height * 2 != plane.height {
                    return Err(invalid("field plane size does not match the frame format"));
                }
                for i in 0..src.height as usize {
                    plane
                        .row_mut(2 * i + field.parity.offset())
                        .copy_from_slice(src.row(i));
                }
            }
        }
        Ok(frame)
    }
}

/// A borrowed view of one field of a [`Frame`].
#[derive(Debug, Clone, Copy)]
pub struct FieldView<'a> {
    frame: &'a Frame,
    parity: Parity,
}

impl<'a> FieldView<'a> {
    pub fn parity(&self) -> Parity {
        self.parity
    }

    /// Rows of plane `p` in this field.
    pub fn rows(&self, p: usize) -> usize {
        let h = self.frame.planes[p].height as usize;
        (h + 1 - self.parity.offset()) / 2
    }

    /// Row `i` of plane `p` in this field (frame row `2i` for top, `2i + 1` for bottom).
    pub fn row(&self, p: usize, i: usize) -> &'a [f32] {
        self.frame.planes[p].row(2 * i + self.parity.offset())
    }
}

/// An owned field: half-height planes of one parity, produced by [`Frame::split_fields`].
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub parity: Parity,
    pub planes: [Plane; 3],
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dv_ntsc() -> FrameFormat {
        FrameFormat {
            width: 720,
            height: 480,
            color_model: ColorModel::YCbCr,
            subsampling: Subsampling::S411,
            siting: ChromaSiting::Left,
            bit_depth: 8,
            range: Range::Limited,
            colorimetry: Colorimetry::Bt601_525,
            scan: Scan::Interlaced(FieldOrder::Bff),
            frame_rate: Rational::NTSC_FRAME,
            par: Rational::new(10, 11),
        }
    }

    /// Interlaced material is named by its field rate (576i50, 480i59.94), progressive by its
    /// frame rate.
    #[test]
    fn interlaced_rates_are_field_rates() {
        let pal = FrameFormat {
            width: 720,
            height: 576,
            frame_rate: Rational::new(25, 1),
            scan: Scan::Interlaced(FieldOrder::Bff),
            ..dv_ntsc()
        };
        assert_eq!(pal.rate_text(), "50");
        assert_eq!(dv_ntsc().rate_text(), "59.94");
        let film = FrameFormat {
            scan: Scan::Progressive,
            frame_rate: Rational::NTSC_FILM,
            ..dv_ntsc()
        };
        assert_eq!(film.rate_text(), "23.976");
        assert_eq!(
            crate::signal::SignalFormat::DigitalVideo(pal).short(),
            "720×576 50i 4:1:1 8-bit"
        );
    }

    #[test]
    fn display_is_short_and_complete() {
        assert_eq!(
            dv_ntsc().to_string(),
            "720×480 Y'CbCr 4:1:1 8-bit limited BT.601-525 59.94i BFF PAR 10:11"
        );
        let hd = FrameFormat {
            width: 1920,
            height: 1080,
            color_model: ColorModel::Rgb,
            subsampling: Subsampling::S444,
            bit_depth: 10,
            range: Range::Full,
            colorimetry: Colorimetry::Bt709,
            scan: Scan::Progressive,
            frame_rate: Rational::NTSC_FILM,
            par: Rational::ONE,
            ..dv_ntsc()
        };
        assert_eq!(
            hd.to_string(),
            "1920×1080 R'G'B' 10-bit full BT.709 23.976p PAR 1:1"
        );
        let pal = FrameFormat {
            siting: ChromaSiting::DvPal420,
            subsampling: Subsampling::S420,
            frame_rate: Rational::integer(25),
            scan: Scan::Interlaced(FieldOrder::Tff),
            ..dv_ntsc()
        };
        assert_eq!(
            crate::signal::SignalFormat::DigitalVideo(pal).to_string(),
            "[DIGITAL-VIDEO] 720×480 Y'CbCr 4:2:0 (DV 625 chroma) 8-bit limited BT.601-525 50i TFF \
             PAR 10:11"
        );
    }

    #[test]
    fn dither_keeps_fine_levels_on_average() {
        // Flat 10-bit levels quantised to 8 bits: rounding is off by up to half a step (two
        // 10-bit codes); the dither's mean over its 8×8 tile is within an eighth of a code.
        for level in 400..408u16 {
            let mut plane = Plane::new(64, 64);
            plane.import_u16(&[level; 64 * 64], PlaneKind::Luma, 10, Range::Limited);
            let mean = |codes: Vec<u16>| {
                codes.iter().map(|&c| f64::from(c) * 4.0).sum::<f64>() / codes.len() as f64
            };
            let dithered = mean(plane.export_u16_dithered(PlaneKind::Luma, 8, Range::Limited));
            let rounded = mean(plane.export_u16(PlaneKind::Luma, 8, Range::Limited));
            let l = f64::from(level);
            assert!(
                (dithered - l).abs() <= 0.125,
                "{level}: dithered {dithered}"
            );
            if level % 4 != 0 {
                assert!((rounded - l).abs() >= 1.0, "{level}: rounded {rounded}");
            }
        }
        // Whole codes stay whole.
        let mut exact = Plane::new(16, 16);
        let c8: Vec<u16> = (0..256).map(|i| 16 + (i % 200) as u16).collect();
        exact.import_u16(&c8, PlaneKind::Chroma, 8, Range::Limited);
        assert_eq!(
            exact.export_u16_dithered(PlaneKind::Chroma, 8, Range::Limited),
            c8
        );
    }

    #[test]
    fn validate_formats() {
        assert!(dv_ntsc().validate().is_ok());
        let f = FrameFormat {
            subsampling: Subsampling::S420,
            height: 575,
            ..dv_ntsc()
        };
        assert!(f.validate().is_err(), "odd height with 4:2:0");
        // Interlaced 4:2:0 needs whole chroma rows per field: height multiple of 4.
        let f = FrameFormat {
            subsampling: Subsampling::S420,
            height: 478,
            ..dv_ntsc()
        };
        assert!(f.validate().is_err());
        let f = FrameFormat {
            color_model: ColorModel::Rgb,
            subsampling: Subsampling::S422,
            ..dv_ntsc()
        };
        assert!(f.validate().is_err(), "RGB with subsampling");
        let f = FrameFormat {
            siting: ChromaSiting::DvPal420,
            ..dv_ntsc()
        };
        assert!(f.validate().is_err(), "DV PAL siting with 4:1:1");
    }

    #[test]
    fn plane_dims() {
        let f = dv_ntsc();
        assert_eq!(f.plane_dims(0), (720, 480));
        assert_eq!(f.plane_dims(1), (180, 480));
        let f = FrameFormat {
            subsampling: Subsampling::S420,
            ..f
        };
        assert_eq!(f.plane_dims(2), (360, 240));
        assert_eq!(f.plane_kind(0), PlaneKind::Luma);
        assert_eq!(f.plane_kind(1), PlaneKind::Chroma);
    }

    fn round_trip(kind: PlaneKind, bits: u8, range: Range) {
        let s = 1u32 << (bits - 8);
        let codes: Vec<u16> = match range {
            Range::Limited => (s..=255 * s - 1).map(|c| c as u16).collect(),
            Range::Full => (0..(1u32 << bits)).map(|c| c as u16).collect(),
        };
        let mut plane = Plane::new(codes.len() as u32, 1);
        plane.import_u16(&codes, kind, bits, range);
        assert_eq!(
            plane.export_u16(kind, bits, range),
            codes,
            "{kind:?} {bits}-bit {range:?}"
        );
    }

    #[test]
    fn integer_codes_round_trip() {
        for kind in [PlaneKind::Luma, PlaneKind::Chroma, PlaneKind::Rgb] {
            for bits in [8, 10] {
                for range in [Range::Limited, Range::Full] {
                    round_trip(kind, bits, range);
                }
            }
        }
    }

    #[test]
    fn code_values_and_clamping() {
        let mut p = Plane::new(4, 1);
        p.import_u8(&[16, 235, 128, 240], PlaneKind::Luma, Range::Limited);
        assert_eq!(&p.data()[..2], &[0.0, 1.0]);
        p.import_u8(&[16, 240, 128, 128], PlaneKind::Chroma, Range::Limited);
        assert_eq!(&p.data()[..3], &[-0.5, 0.5, 0.0]);
        // Below black and above white survive as floats, and clamp to legal codes on export.
        p.data_mut().copy_from_slice(&[-0.2, 1.2, f32::NAN, 0.5]);
        assert_eq!(
            p.export_u8(PlaneKind::Luma, Range::Limited),
            vec![1, 254, 1, 126]
        );
        assert_eq!(
            p.export_u16(PlaneKind::Luma, 10, Range::Limited),
            vec![4, 1019, 4, 502]
        );
    }

    fn numbered_frame(scan: Scan) -> Frame {
        let format = FrameFormat {
            width: 8,
            height: 8,
            scan,
            ..dv_ntsc()
        };
        let mut frame = Frame::new(format).unwrap();
        for p in 0..3 {
            let plane = frame.plane_mut(p);
            for y in 0..plane.height() as usize {
                plane.row_mut(y).fill(y as f32);
            }
        }
        frame
    }

    #[test]
    fn field_views() {
        let frame = numbered_frame(Scan::Interlaced(FieldOrder::Bff));
        let bottom = frame.field(Parity::Bottom);
        assert_eq!(bottom.rows(0), 4);
        assert_eq!(bottom.row(0, 0)[0], 1.0);
        assert_eq!(bottom.row(0, 3)[0], 7.0);
        assert_eq!(frame.field(Parity::Top).row(1, 2)[0], 4.0);

        let [first, second] = frame.fields_in_temporal_order().unwrap();
        assert_eq!(
            (first.parity(), second.parity()),
            (Parity::Bottom, Parity::Top)
        );
        let tff = numbered_frame(Scan::Interlaced(FieldOrder::Tff));
        assert_eq!(
            tff.fields_in_temporal_order().unwrap()[0].parity(),
            Parity::Top
        );
        assert!(
            numbered_frame(Scan::Progressive)
                .fields_in_temporal_order()
                .is_none()
        );
    }

    #[test]
    fn split_and_weave_round_trip() {
        let frame = numbered_frame(Scan::Interlaced(FieldOrder::Tff));
        let [top, bottom] = frame.split_fields();
        assert_eq!(top.planes[0].height(), 4);
        assert_eq!(bottom.planes[0].row(1)[0], 3.0);
        let woven = Frame::weave(*frame.format(), &top, &bottom).unwrap();
        assert_eq!(woven, frame);
        assert!(Frame::weave(*frame.format(), &bottom, &top).is_err());
    }
}
