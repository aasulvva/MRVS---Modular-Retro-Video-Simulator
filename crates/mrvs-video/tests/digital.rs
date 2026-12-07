//! `[DIGITAL-VIDEO]` conversion measured end to end: chroma filter responses on the chroma multiburst,
//! anti-aliasing when downscaling, and field-accurate frame-rate conversion and interlacing.

use mrvs_core::Rational;
use mrvs_core::signal::{
    ChromaSiting, ColorModel, Colorimetry, FieldOrder, Frame, FrameFormat, Plane, Range, Scan,
    Subsampling,
};
use mrvs_measure::Line;
use mrvs_measure::measure::{fit_tone, multiburst_response};
use mrvs_video::digital::aspect::{Placement, Rect};
use mrvs_video::digital::chroma::{Decimator, Upsampler};
use mrvs_video::digital::scale::{Rows, ScaleSpec, Scaler};
use mrvs_video::digital::{Converter, RateMode, Scaling, Spec};
use mrvs_video::generate::{DigitalRaster, render_frame};
use mrvs_video::pattern::{Channel, Pattern};

fn chroma_response(raster: &str, frame: &Frame) -> Vec<(f64, f64)> {
    let r = DigitalRaster::find(raster).unwrap();
    let g = r.geometry();
    let lines: Vec<Line> = (100..140)
        .map(|row| Line::from_frame(frame, 1, row, g.width_us))
        .collect();
    multiburst_response(&g, Channel::Chroma, &lines)
}

#[test]
fn chroma_subsampling_responses() {
    for raster in ["576p", "1080p25"] {
        let r = DigitalRaster::find(raster).unwrap();
        let src = render_frame(&Pattern::Multiburst(Channel::Chroma), &r, false, 8, 0).unwrap();
        let reference = chroma_response(raster, &src);
        for sub in [Subsampling::S422, Subsampling::S411] {
            let d = Decimator::new(*src.format(), sub, ChromaSiting::Left).unwrap();
            let round = Upsampler::new(d.output())
                .run(&d.run(&src).unwrap())
                .unwrap();
            let response = chroma_response(raster, &round);
            let (h, _) = sub.factors();
            // The decimated chroma's Nyquist frequency, and the filter's passband edge.
            let nyquist = r.fs_mhz / f64::from(h) / 2.0;
            for (&(mhz, db), &(_, ref_db)) in response.iter().zip(&reference) {
                let loss = db - ref_db;
                if mhz <= 0.8 * nyquist {
                    assert!(loss.abs() < 0.1, "{raster} {sub:?} {mhz} MHz: {loss:.3} dB");
                } else if mhz >= 1.15 * nyquist {
                    assert!(loss < -30.0, "{raster} {sub:?} {mhz} MHz: {loss:.3} dB");
                }
            }
        }
    }
}

/// A plane holding a horizontal sinusoid of `cycles` per pixel.
fn sine_plane(width: u32, cycles: f64) -> Plane {
    let mut p = Plane::new(width, 4);
    for y in 0..4 {
        for (x, v) in p.row_mut(y).iter_mut().enumerate() {
            *v = (std::f64::consts::TAU * cycles * x as f64).sin() as f32 * 0.5;
        }
    }
    p
}

/// The amplitude of `cycles` per pixel in row 1 of `p`, away from the edges.
fn amplitude(p: &Plane, cycles: f64) -> f64 {
    let w = p.width() as usize;
    let line = Line::new(p.row(1).to_vec(), 1.0, 0.0);
    fit_tone(&line, (w / 8) as f64, (7 * w / 8) as f64, cycles).amplitude / 0.5
}

#[test]
fn downscaling_filters_what_the_new_raster_cannot_hold() {
    // Halving the width: 0.1 cycles/pixel becomes 0.2 at the output and passes; 0.4 is above
    // the new Nyquist frequency and would alias to 0.2 (1 − 0.8).
    let scale = |scaling, cycles| {
        let src = sine_plane(800, cycles);
        let s = Scaler::new(&ScaleSpec {
            src_size: (800, 4),
            src_rows: Rows::All,
            dst_size: (400, 4),
            dst_rows: Rows::All,
            placement: Placement {
                src: Rect::full(800, 4),
                dst: Rect::full(400, 4),
            },
            scaling,
            anti_flicker: 0.0,
        });
        let mut dst = Plane::new(400, 4);
        s.run(&src, &mut dst, 1.0, false);
        dst
    };
    for scaling in [Scaling::Bilinear, Scaling::Bicubic] {
        let pass = amplitude(&scale(scaling, 0.1), 0.2);
        assert!(pass > 0.6, "{scaling:?} passband: {pass}");
        let alias = amplitude(&scale(scaling, 0.4), 0.2);
        assert!(alias < 0.12, "{scaling:?} alias: {alias}");
    }
    // Point sampling doesn't filter: the alias comes through at full strength.
    let alias = amplitude(&scale(Scaling::Nearest, 0.4), 0.2);
    assert!(alias > 0.9, "nearest alias: {alias}");
}

fn flat_format(width: u32, height: u32, scan: Scan, rate: Rational) -> FrameFormat {
    FrameFormat {
        width,
        height,
        color_model: ColorModel::YCbCr,
        subsampling: Subsampling::S444,
        siting: ChromaSiting::Left,
        bit_depth: 8,
        range: Range::Limited,
        colorimetry: Colorimetry::Bt601_525,
        scan,
        frame_rate: rate,
        par: Rational::new(10, 11),
    }
}

/// A frame whose top-field rows have luma `top` and bottom-field rows `bottom`.
fn fields(format: FrameFormat, top: f32, bottom: f32) -> Frame {
    let mut f = Frame::new(format).unwrap();
    for y in 0..format.height as usize {
        f.plane_mut(0)
            .row_mut(y)
            .fill(if y % 2 == 0 { top } else { bottom });
    }
    f
}

fn convert(source: FrameFormat, spec: &Spec, frames: Vec<Frame>) -> Vec<Frame> {
    let mut c = Converter::new(source, spec).unwrap();
    let mut out = Vec::new();
    for f in frames {
        c.push(f).unwrap();
        while let Some(o) = c.pop().unwrap() {
            out.push(o);
        }
    }
    c.finish();
    while let Some(o) = c.pop().unwrap() {
        out.push(o);
    }
    out
}

/// The luma of a row's middle sample.
fn level(f: &Frame, row: usize) -> f32 {
    f.plane(0).row(row)[f.format().width as usize / 2]
}

#[test]
fn film_to_ntsc_by_2_3_pulldown() {
    // Ten film frames, each a flat field of its own level: frame k is 0.1 · (k + 1).
    let film = flat_format(720, 480, Scan::Progressive, Rational::NTSC_FILM);
    let frames: Vec<Frame> = (0..8)
        .map(|k| fields(film, 0.1 * (k + 1) as f32, 0.1 * (k + 1) as f32))
        .collect();
    let spec = Spec {
        scan: Scan::Interlaced(FieldOrder::Bff),
        frame_rate: Rational::NTSC_FRAME,
        rate: RateMode::PerField,
        anti_flicker: 0.5,
        ..Spec::keep(&film)
    };
    let out = convert(film, &spec, frames);
    assert_eq!(out.len(), 10);
    // Fields in time order (BFF: bottom then top), as film frame numbers.
    let film_frame = |v: f32| (v / 0.1).round() as i32 - 1;
    let sequence: Vec<i32> = out
        .iter()
        .flat_map(|f| [film_frame(level(f, 241)), film_frame(level(f, 240))])
        .collect();
    assert_eq!(
        sequence,
        [0, 0, 1, 1, 1, 2, 2, 3, 3, 3, 4, 4, 5, 5, 5, 6, 6, 7, 7, 7]
    );
}

#[test]
fn interlaced_downconversion_keeps_fields_in_time_order() {
    // 1080i50 TFF with distinct levels per field → 576i50, TFF and BFF.
    let hd = FrameFormat {
        width: 1920,
        height: 1080,
        colorimetry: Colorimetry::Bt709,
        par: Rational::ONE,
        ..flat_format(
            1920,
            1080,
            Scan::Interlaced(FieldOrder::Tff),
            Rational::integer(25),
        )
    };
    let frames: Vec<Frame> = (0..3)
        .map(|k| fields(hd, 0.2 + 0.2 * k as f32, 0.3 + 0.2 * k as f32))
        .collect();
    for order in [FieldOrder::Tff, FieldOrder::Bff] {
        let spec = Spec {
            width: 720,
            height: 576,
            scan: Scan::Interlaced(order),
            par: Rational::new(16, 11),
            colorimetry: Colorimetry::Bt601_625,
            ..Spec::keep(&hd)
        };
        let out = convert(hd, &spec, frames.clone());
        assert_eq!(out.len(), 3);
        for (k, f) in out.iter().enumerate() {
            // The output's first field carries the source's first (top) field, whichever rows
            // it lands on. The colorimetry change leaves flat grey luma alone.
            let (first, second) = match order {
                FieldOrder::Tff => (level(f, 288), level(f, 289)),
                FieldOrder::Bff => (level(f, 289), level(f, 288)),
            };
            let (a, b) = (0.2 + 0.2 * k as f32, 0.3 + 0.2 * k as f32);
            assert!(
                (first - a).abs() < 1e-5,
                "{order:?} frame {k}: first {first} vs {a}"
            );
            assert!(
                (second - b).abs() < 1e-5,
                "{order:?} frame {k}: second {second} vs {b}"
            );
        }
    }
}

#[test]
fn blending_mixes_neighbouring_frames() {
    let src = flat_format(720, 480, Scan::Progressive, Rational::integer(50));
    let frames: Vec<Frame> = (0..4)
        .map(|k| fields(src, 0.2 * k as f32, 0.2 * k as f32))
        .collect();
    let spec = Spec {
        frame_rate: Rational::integer(25),
        rate: RateMode::Blend,
        ..Spec::keep(&src)
    };
    let out = convert(src, &spec, frames);
    assert_eq!(out.len(), 2);
    // Output frame m sits midway between source frames 2m and 2m + 1.
    assert!((level(&out[0], 100) - 0.1).abs() < 1e-6);
    assert!((level(&out[1], 100) - 0.5).abs() < 1e-6);
}
