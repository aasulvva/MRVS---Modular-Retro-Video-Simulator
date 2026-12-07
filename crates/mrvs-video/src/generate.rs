//! Rendering patterns: `[DIGITAL-VIDEO]` frames on a digital raster, and complete `[ANALOG-VIDEO]` fields
//! (sync, blanking, burst and picture) on an SD analog raster.

use mrvs_core::CoreError;
use mrvs_core::Rational;
use mrvs_core::graph::NodeId;
use mrvs_core::module::Seeder;
use mrvs_core::signal::{
    AnalogField, AnalogFormat, ChromaSiting, ColorModel, Colorimetry, FieldOrder, Frame,
    FrameFormat, Range, Scan, SignalForm, Subsampling,
};
use mrvs_core::standards::ColorSystem;
use mrvs_dsp::math::sin_cos_turns;

use crate::colour::{Matrix, pbpr_to_uv};
use crate::composite::{Encoder, EncoderSpec};
use crate::encode::{modulate, v_switch};
use crate::pattern::{Family, Geometry, LineBuf, Pattern, Point};
use crate::raster::Raster;
use crate::rf::{Modulator, ModulatorSpec};

/// A digital picture raster: the frame format a `[DIGITAL-VIDEO]` pattern is drawn in, and the sample
/// clock that maps its pixels to time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DigitalRaster {
    pub id: &'static str,
    pub label: &'static str,
    pub width: u32,
    pub height: u32,
    pub scan: Scan,
    pub frame_rate: Rational,
    pub par: Rational,
    pub colorimetry: Colorimetry,
    pub family: Family,
    /// Luma sample rate in MHz (13.5 for SD, 74.25 or 148.5 (/1.001) for HD).
    pub fs_mhz: f64,
}

const fn raster(
    id: &'static str,
    label: &'static str,
    (width, height): (u32, u32),
    scan: Scan,
    frame_rate: Rational,
    fs_mhz: f64,
) -> DigitalRaster {
    let (par, colorimetry, family) = match height {
        480 => (Rational::new(10, 11), Colorimetry::Bt601_525, Family::Sd525),
        576 => (Rational::new(12, 11), Colorimetry::Bt601_625, Family::Sd625),
        _ => (Rational::ONE, Colorimetry::Bt709, Family::Hd),
    };
    DigitalRaster {
        id,
        label,
        width,
        height,
        scan,
        frame_rate,
        par,
        colorimetry,
        family,
        fs_mhz,
    }
}

const P: Scan = Scan::Progressive;
const TFF: Scan = Scan::Interlaced(FieldOrder::Tff);
const BFF: Scan = Scan::Interlaced(FieldOrder::Bff);
const HD: f64 = 74.25;
const HD1001: f64 = 74.25 / 1.001;

/// The digital rasters the `[DIGITAL-VIDEO]` pattern source offers.
pub const DIGITAL_RASTERS: &[DigitalRaster] = &[
    raster(
        "480i",
        "720×480 59.94i",
        (720, 480),
        BFF,
        Rational::NTSC_FRAME,
        13.5,
    ),
    raster(
        "480p",
        "720×480 59.94p",
        (720, 480),
        P,
        Rational::NTSC_FIELD,
        13.5,
    ),
    raster(
        "576i",
        "720×576 50i",
        (720, 576),
        TFF,
        Rational::integer(25),
        13.5,
    ),
    raster(
        "576p",
        "720×576 50p",
        (720, 576),
        P,
        Rational::integer(50),
        13.5,
    ),
    raster(
        "720p50",
        "1280×720 50p",
        (1280, 720),
        P,
        Rational::integer(50),
        HD,
    ),
    raster(
        "720p59.94",
        "1280×720 59.94p",
        (1280, 720),
        P,
        Rational::NTSC_FIELD,
        HD1001,
    ),
    raster(
        "1080i50",
        "1920×1080 50i",
        (1920, 1080),
        TFF,
        Rational::integer(25),
        HD,
    ),
    raster(
        "1080i59.94",
        "1920×1080 59.94i",
        (1920, 1080),
        TFF,
        Rational::NTSC_FRAME,
        HD1001,
    ),
    raster(
        "1080p23.976",
        "1920×1080 23.976p",
        (1920, 1080),
        P,
        Rational::NTSC_FILM,
        HD1001,
    ),
    raster(
        "1080p25",
        "1920×1080 25p",
        (1920, 1080),
        P,
        Rational::integer(25),
        HD,
    ),
    raster(
        "1080p29.97",
        "1920×1080 29.97p",
        (1920, 1080),
        P,
        Rational::NTSC_FRAME,
        HD1001,
    ),
    raster(
        "1080p50",
        "1920×1080 50p",
        (1920, 1080),
        P,
        Rational::integer(50),
        2.0 * HD,
    ),
    raster(
        "1080p59.94",
        "1920×1080 59.94p",
        (1920, 1080),
        P,
        Rational::NTSC_FIELD,
        2.0 * HD1001,
    ),
];

impl DigitalRaster {
    pub fn find(id: &str) -> Option<DigitalRaster> {
        DIGITAL_RASTERS.iter().copied().find(|r| r.id == id)
    }

    /// The frame format: 4:4:4 Y'CbCr (limited range) or R'G'B' (full range).
    pub fn format(&self, rgb: bool, bit_depth: u8) -> FrameFormat {
        FrameFormat {
            width: self.width,
            height: self.height,
            color_model: if rgb {
                ColorModel::Rgb
            } else {
                ColorModel::YCbCr
            },
            subsampling: Subsampling::S444,
            siting: ChromaSiting::Left,
            bit_depth,
            range: if rgb { Range::Full } else { Range::Limited },
            colorimetry: self.colorimetry,
            scan: self.scan,
            frame_rate: self.frame_rate,
            par: self.par,
        }
    }

    /// What patterns are drawn on.
    pub fn geometry(&self) -> Geometry {
        Geometry {
            family: self.family,
            width_us: f64::from(self.width) / self.fs_mhz,
            rows: self.height,
            matrix: Matrix::of(self.colorimetry),
            composite: false,
        }
    }

    /// The time of pixel `x`'s centre, in µs from the start of the active line.
    pub fn time_us(&self, x: u32) -> f64 {
        (f64::from(x) + 0.5) / self.fs_mhz
    }

    /// When row `row` of frame `frame` was captured, in fields (frames, if progressive).
    pub fn row_time(&self, frame: u64, row: u32) -> f64 {
        match self.scan {
            Scan::Progressive => frame as f64,
            Scan::Interlaced(order) => {
                let top = row.is_multiple_of(2);
                let first = matches!(
                    (order, top),
                    (FieldOrder::Tff, true) | (FieldOrder::Bff, false)
                );
                2.0 * frame as f64 + if first { 0.0 } else { 1.0 }
            }
        }
    }
}

/// Renders frame `frame` of `pattern` on `raster`.
pub fn render_frame(
    pattern: &Pattern,
    raster: &DigitalRaster,
    rgb: bool,
    bit_depth: u8,
    frame: u64,
) -> Result<Frame, CoreError> {
    let format = raster.format(rgb, bit_depth);
    let mut out = Frame::new(format)?;
    let g = raster.geometry();
    let mut buf = LineBuf::default();
    let dt = 1.0 / raster.fs_mhz;
    for row in 0..raster.height {
        buf.resize(raster.width as usize);
        let point = Point {
            v: (f64::from(row) + 0.5) / f64::from(raster.height),
            time: raster.row_time(frame, row),
        };
        pattern.render(&g, &point, raster.time_us(0), dt, &mut buf);
        let r = row as usize;
        if rgb {
            for x in 0..buf.len() {
                let c = g.matrix.to_rgb([
                    f64::from(buf.y[x]),
                    f64::from(buf.pb[x]),
                    f64::from(buf.pr[x]),
                ]);
                for (p, v) in c.iter().enumerate() {
                    out.plane_mut(p).row_mut(r)[x] = *v as f32;
                }
            }
        } else {
            out.plane_mut(0).row_mut(r).copy_from_slice(&buf.y);
            out.plane_mut(1).row_mut(r).copy_from_slice(&buf.pb);
            out.plane_mut(2).row_mut(r).copy_from_slice(&buf.pr);
        }
    }
    Ok(out)
}

/// Checks that `format` can carry a test pattern: an SD raster.
pub fn check_analog(format: &AnalogFormat) -> Result<(), CoreError> {
    Raster::new(*format)?;
    if format.line_standard.is_hd() {
        return Err(CoreError::Incompatible(
            "analog test patterns are SD only; render an HD digital pattern and convert it \
             with a DAC (#14)"
                .into(),
        ));
    }
    Ok(())
}

/// The geometry patterns are drawn on for `raster`.
pub fn analog_geometry(raster: &Raster) -> Geometry {
    Geometry {
        family: Family::of(raster.format().line_standard),
        width_us: raster.active_width_us(),
        rows: raster.rows(),
        matrix: Matrix::BT601,
        composite: raster.format().form.is_encoded(),
    }
}

/// SECAM can't be drawn line by line like the QAM systems (FM needs filtering), so the pattern
/// is drawn as YPbPr and put through the SECAM encoder at its default settings. Subcarrier-locked
/// pattern content (QAM only) isn't drawn.
fn render_secam(
    pattern: &Pattern,
    format: &AnalogFormat,
    field_index: u64,
) -> Result<AnalogField, CoreError> {
    let component = AnalogFormat {
        sample_rate: format.sample_rate,
        ..AnalogFormat::component(format.line_standard, SignalForm::YPbPr, 1)
    };
    let picture = render_field(pattern, &component, field_index)?;
    let spec = EncoderSpec {
        system: Some(ColorSystem::Secam),
        ..EncoderSpec::new(format.form)
    };
    let encoder = Encoder::new(component, &spec)?;
    if encoder.format() != *format {
        return Err(CoreError::Incompatible(format!(
            "SECAM test signals are {:?}, not {format:?}",
            encoder.format()
        )));
    }
    // No noise, so the seeder is never used.
    encoder.process(&picture, &Seeder::new(0, NodeId(0)))
}

/// RF is drawn as composite and put through the modulator at its default settings (the
/// colour system's usual RF system, 70 dBµV, with the sound carrier).
fn render_rf(
    pattern: &Pattern,
    format: &AnalogFormat,
    field_index: u64,
) -> Result<AnalogField, CoreError> {
    let composite = AnalogFormat {
        form: SignalForm::Composite,
        ..*format
    };
    let modulator = Modulator::new(composite, &ModulatorSpec::default())?;
    if modulator.format() != *format {
        return Err(CoreError::Incompatible(format!(
            "RF test signals are {:?}, not {format:?}",
            modulator.format()
        )));
    }
    modulator.process(
        &render_field(pattern, &composite, field_index)?,
        &Seeder::new(0, NodeId(0)),
    )
}

/// Renders field `field_index` (frame, if progressive) of `pattern` as a complete analog
/// signal: sync, blanking, burst and picture, in volts.
pub fn render_field(
    pattern: &Pattern,
    format: &AnalogFormat,
    field_index: u64,
) -> Result<AnalogField, CoreError> {
    check_analog(format)?;
    if format.form == SignalForm::Rf {
        return render_rf(pattern, format, field_index);
    }
    if format.color_system == Some(ColorSystem::Secam) && format.form.is_encoded() {
        return render_secam(pattern, format, field_index);
    }
    let raster = Raster::new(*format)?;
    let g = analog_geometry(&raster);
    let levels = format.levels;
    let span = levels.white_v - levels.black_v;
    let system = format.color_system;
    // B/W: luma and sync only.
    let mono = system.is_some_and(ColorSystem::is_monochrome);
    let mut field = AnalogField::new(*format, field_index)?;
    let spl = raster.samples_per_line();
    let fim = field.field_in_frame();
    raster.write_sync(&mut field);
    let mut buf = LineBuf::default();
    let dt = 1.0 / raster.fs_mhz();

    for n in 0..field.line_count() {
        let line = raster.frame_line(fim, n);
        let abs = field.absolute_line(n);
        let switch = system.map_or(1.0, |s| v_switch(s, abs));
        let phase = |i: u32| -> (f64, f64) {
            let turns = system
                .and_then(|s| s.subcarrier_phase_at(abs, i, spl))
                .unwrap_or(0.0);
            let (s, c) = sin_cos_turns(turns as f32);
            (f64::from(s), f64::from(c))
        };

        // Picture.
        if let Some(active) = raster.active(line) {
            let range = raster.gate_samples(&active);
            buf.resize(range.len());
            let point = Point {
                v: (f64::from(active.row) + 0.5) / f64::from(active.rows),
                time: field_index as f64,
            };
            let t0 = raster.time_us(range.start) - raster.active_start_us();
            pattern.render(&g, &point, t0, dt, &mut buf);
            for (k, i) in range.clone().enumerate() {
                let gate = raster.gate(&active, raster.time_us(i));
                if gate == 0.0 {
                    continue;
                }
                let (y, pb, pr) = (
                    f64::from(buf.y[k]),
                    f64::from(buf.pb[k]),
                    f64::from(buf.pr[k]),
                );
                let ix = i as usize;
                let mut put = |ch: usize, volts: f64| {
                    field.line_mut(ch, n)[ix] += (gate * volts) as f32;
                };
                match format.form {
                    SignalForm::Composite | SignalForm::SVideo => {
                        let (mut u, mut v) = pbpr_to_uv(pb, pr);
                        if buf.has_sc {
                            u += f64::from(buf.sc_u[k]);
                            v += f64::from(buf.sc_v[k]);
                        }
                        let chroma = if mono {
                            0.0
                        } else {
                            span * modulate(u, v, phase(i), switch)
                        };
                        let luma = levels.black_v + span * y;
                        if format.form == SignalForm::Composite {
                            put(0, luma + chroma);
                        } else {
                            put(0, luma);
                            put(1, chroma);
                        }
                    }
                    SignalForm::YPbPr => {
                        put(0, levels.black_v + span * y);
                        put(1, levels.colour_difference_to_volts(pb));
                        put(2, levels.colour_difference_to_volts(pr));
                    }
                    SignalForm::Rgb => {
                        let rgb = Matrix::BT601.to_rgb([y, pb, pr]);
                        for (ch, c) in rgb.iter().enumerate() {
                            put(ch, levels.black_v + span * c);
                        }
                    }
                    SignalForm::Rf => unreachable!("rendered as composite and modulated"),
                }
            }
        }
    }
    let burst_channel = match format.form {
        SignalForm::SVideo => 1,
        _ => 0,
    };
    raster.write_burst(&mut field, burst_channel, 1.0);
    Ok(field)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::standards::{LineStandard, SampleRate};

    fn mean(x: &[f32]) -> f64 {
        x.iter().map(|v| f64::from(*v)).sum::<f64>() / x.len() as f64
    }

    #[test]
    fn digital_rasters_are_consistent() {
        for r in DIGITAL_RASTERS {
            r.format(false, 10).validate().unwrap();
            assert_eq!(DigitalRaster::find(r.id), Some(*r));
        }
        let r = DigitalRaster::find("480i").unwrap();
        assert!((r.geometry().width_us - 53.333).abs() < 1e-3);
        // BFF: odd rows are the first field.
        assert_eq!((r.row_time(3, 1), r.row_time(3, 0)), (6.0, 7.0));
    }

    #[test]
    fn digital_bars_in_both_models() {
        let r = DigitalRaster::find("576i").unwrap();
        let ycc = render_frame(&Pattern::EbuBars, &r, false, 10, 0).unwrap();
        let rgb = render_frame(&Pattern::EbuBars, &r, true, 10, 0).unwrap();
        // The second bar (75% yellow) at x = 135: R' = G' = 0.75, B' = 0.
        let px = |f: &Frame, p: usize| f.plane(p).row(100)[135];
        assert!((px(&rgb, 0) - 0.75).abs() < 1e-5 && px(&rgb, 2).abs() < 1e-5);
        assert!((px(&ycc, 0) - 0.6645).abs() < 1e-4);
        assert_eq!(ycc.format().colorimetry, Colorimetry::Bt601_625);
    }

    #[test]
    fn analog_levels_and_sync() {
        let fmt = AnalogFormat::composite(ColorSystem::NtscM, 4);
        let flat = Pattern::Flat {
            y: 1.0,
            pb: 0.0,
            pr: 0.0,
        };
        let f = render_field(&flat, &fmt, 0).unwrap();
        let spl = f.samples_per_line() as usize;
        // Line 40 (field line 39): sync tip −40 IRE, white 100 IRE, burst 40 IRE p-p.
        let line = f.line(0, 39);
        let ire = |v: f32| f64::from(v) * 140.0;
        assert!((ire(line[spl / 300]) + 40.0).abs() < 0.01);
        let mid = &line[spl / 2 - 50..spl / 2 + 50];
        assert!((ire(mean(mid) as f32) - 100.0).abs() < 0.01);
        let burst = &line[(5.6 * 54.0) as usize..(7.6 * 54.0) as usize];
        let (lo, hi) = burst
            .iter()
            .fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(*v), b.max(*v)));
        assert!((ire(hi - lo) - 40.0).abs() < 0.2, "{}", ire(hi - lo));
        // Vertical interval: no burst on line 5, broad pulse in its middle.
        let l5 = f.line(0, 4);
        assert!(ire(l5[spl / 4]) < -39.0);
        // Black with setup is 7.5 IRE.
        let black = Pattern::Flat {
            y: 0.0,
            pb: 0.0,
            pr: 0.0,
        };
        let f = render_field(&black, &fmt, 0).unwrap();
        assert!((ire(mean(&f.line(0, 39)[spl / 2..spl / 2 + 100]) as f32) - 7.5).abs() < 0.01);
    }

    #[test]
    fn component_rgb_and_separate_sync() {
        let fmt = AnalogFormat {
            sync: mrvs_core::signal::SyncType::Separate,
            ..AnalogFormat::component(LineStandard::Sd625, SignalForm::Rgb, 2)
        };
        let f = render_field(&Pattern::EbuBars, &fmt, 0).unwrap();
        assert_eq!(f.format().channel_count(), 4);
        let spl = f.samples_per_line() as usize;
        // Sync only on channel 3; the white bar is 700 mV on R, G and B.
        let line = 100;
        assert!(f.line(3, line)[spl / 200] < -0.29);
        assert!(f.line(0, line)[spl / 200].abs() < 1e-6);
        let x = ((12.05 - 1.65 + 3.0) * 27.0) as usize;
        for ch in 0..3 {
            assert!((f.line(ch, line)[x] - 0.7).abs() < 1e-4);
        }
    }

    #[test]
    fn refused_formats() {
        // SECAM is drawn (through the encoder), but not at 13.5 MHz.
        let secam = AnalogFormat::composite(ColorSystem::Secam, 4);
        assert!(render_field(&Pattern::EbuBars, &secam, 0).is_ok());
        let slow = AnalogFormat::composite(ColorSystem::Secam, 1);
        assert!(render_field(&Pattern::EbuBars, &slow, 0).is_err());
        let hd = LineStandard::Hd720 {
            rate: mrvs_core::standards::HdRate::R50,
        };
        let fmt = AnalogFormat {
            sample_rate: SampleRate::for_standard(hd, 1),
            ..AnalogFormat::component(hd, SignalForm::YPbPr, 1)
        };
        assert!(render_field(&Pattern::EbuBars, &fmt, 0).is_err());
    }
}
