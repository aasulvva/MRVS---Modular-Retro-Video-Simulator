//! `[DIGITAL-VIDEO]` → `[ANALOG-VIDEO]` component output, measured: DAC pixels at high and low bandwidth,
//! 240p timing, pure-analog bandwidths, field order, levels and sync, aspect on the line, and the
//! DAC's non-idealities, and B/W rendering (#64).

use mrvs_core::Rational;
use mrvs_core::signal::{
    AnalogField, AnalogFormat, ChromaSiting, ColorModel, Colorimetry, FieldOrder, Frame,
    FrameFormat, Range, Scan, SignalForm, Subsampling, SyncType,
};
use mrvs_core::standards::{HdRate, HdScan, LineStandard};
use mrvs_dsp::math::db;
use mrvs_measure::Line;
use mrvs_measure::measure::fit_tone;
use mrvs_video::analog_out::{AnalogRenderer, AnalogSpec, Dac, Horizontal, Lowpass, Shape};
use mrvs_video::colour::{Matrix, Monochrome};
use mrvs_video::digital::Fit;
use mrvs_video::digital::aspect::{ASPECT_4_3, ASPECT_16_9};
use mrvs_video::raster::Raster;

const I1080: LineStandard = LineStandard::Hd1080 {
    rate: HdRate::R25,
    scan: HdScan::Interlaced,
};

fn format(standard: LineStandard, form: SignalForm, m: u32) -> AnalogFormat {
    AnalogFormat::component(standard, form, m)
}

fn source(width: u32, height: u32, scan: Scan, rate: Rational, par: Rational) -> FrameFormat {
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
        par,
    }
}

/// A frame whose samples are `f(plane, x, y)`.
fn frame(format: FrameFormat, f: impl Fn(usize, usize, usize) -> f32) -> Frame {
    let mut fr = Frame::new(format).unwrap();
    for p in 0..3 {
        let plane = fr.plane_mut(p);
        for y in 0..plane.height() as usize {
            for (x, v) in plane.row_mut(y).iter_mut().enumerate() {
                *v = f(p, x, y);
            }
        }
    }
    fr
}

fn render(spec: &AnalogSpec, src: FrameFormat, frames: Vec<Frame>) -> Vec<AnalogField> {
    let mut r = AnalogRenderer::new(src, spec).unwrap();
    let mut out = Vec::new();
    for f in frames {
        r.push(f).unwrap();
        out.extend(std::iter::from_fn(|| r.pop()));
    }
    r.finish().unwrap();
    out.extend(std::iter::from_fn(|| r.pop()));
    out
}

/// Field line index carrying active row `row`, if this field has it.
fn line_of(raster: &Raster, field: &AnalogField, row: u32) -> Option<u32> {
    (0..field.line_count()).find(|&n| {
        raster
            .active(raster.frame_line(field.field_in_frame(), n))
            .is_some_and(|a| a.row == row)
    })
}

/// A field line in signal units (0 black, 1 white).
fn units(field: &AnalogField, ch: usize, n: u32) -> Line {
    let fs = field.format().sample_rate.hz().to_f64() / 1e6;
    let v: Vec<f32> = field.line(ch, n).iter().map(|v| v / 0.7).collect();
    Line::new(v, fs, 0.0)
}

fn at(line: &Line, t_us: f64) -> f64 {
    f64::from(line.samples[line.position(t_us).round() as usize])
}

const DOT_320: f64 = 53.693_175 / 8.0;

fn dac_320(bandwidth: f64) -> (AnalogSpec, FrameFormat) {
    let fmt = format(LineStandard::P240_DEFAULT, SignalForm::YPbPr, 8);
    let spec = AnalogSpec {
        horizontal: Horizontal::Dac(Dac {
            width: 320,
            height: None,
            dot_clock_mhz: DOT_320,
            h_offset_us: 0.0,
            bits: 0,
            level_error: 0.0,
            glitch_pvs: 0.0,
        }),
        bandwidth_mhz: [bandwidth, bandwidth, bandwidth],
        ..AnalogSpec::new(fmt)
    };
    let src = source(
        320,
        240,
        Scan::Progressive,
        LineStandard::P240_DEFAULT.frame_rate(),
        Rational::ONE,
    );
    (spec, src)
}

/// The time of pixel `k`'s centre on a 320-pixel DAC line.
fn pixel_centre(k: u32) -> f64 {
    let centre = (122.0 + 360.0) / 13.5;
    centre - 160.0 / DOT_320 + (f64::from(k) + 0.5) / DOT_320
}

#[test]
fn dac_checkerboard_at_high_and_low_bandwidth() {
    // #10's acceptance: a 320-wide checkerboard shows clean pixels at a high bandwidth and the
    // expected blend at 2 MHz.
    let checker = |_: (), src| {
        frame(
            src,
            |p, x, y| if p == 0 { ((x + y) % 2) as f32 } else { 0.0 },
        )
    };
    let f0 = DOT_320 / 2.0;
    for (bw, clean) in [(20.0, true), (2.0, false)] {
        let (spec, src) = dac_320(bw);
        let raster = Raster::new(spec.format).unwrap();
        let fields = render(&spec, src, vec![checker((), src)]);
        let field = &fields[0];
        let n = line_of(&raster, field, 120).unwrap();
        let line = units(field, 0, n);
        let centres: Vec<f64> = (40..280).map(|k| at(&line, pixel_centre(k))).collect();
        let (lo, hi) = centres
            .iter()
            .fold((f64::MAX, f64::MIN), |(a, b), v| (a.min(*v), b.max(*v)));
        // The fundamental of a held 0/1 square wave is 2/π, times the filter's response.
        let fit = fit_tone(&line, pixel_centre(40), pixel_centre(280), f0);
        let want = 2.0 / std::f64::consts::PI * Lowpass::new(Shape::Gaussian, bw).response(f0);
        assert!(
            (db(fit.amplitude) - db(want)).abs() < 0.3,
            "{bw} MHz: fundamental {} vs {want}",
            fit.amplitude
        );
        if clean {
            assert!(
                lo.abs() < 0.02 && (hi - 1.0).abs() < 0.02,
                "{bw} MHz: {lo}..{hi}"
            );
        } else {
            assert!(
                hi - lo < 0.6 && lo > 0.2 && hi < 0.8,
                "{bw} MHz: {lo}..{hi}"
            );
        }
    }
}

#[test]
fn p240_has_262_lines_and_a_stable_parity() {
    let (spec, src) = dac_320(5.0);
    let grey = frame(src, |p, _, _| if p == 0 { 0.5 } else { 0.0 });
    let fields = render(&spec, src, vec![grey.clone(), grey.clone(), grey]);
    assert_eq!(fields.len(), 3);
    for (k, f) in fields.iter().enumerate() {
        assert_eq!((f.line_count(), f.field_in_frame()), (262, 0));
        assert_eq!(f.field_index(), k as u64);
        // Every unit is the same field: same sync, same picture.
        assert_eq!(f.channel(0), fields[0].channel(0));
    }
    let rate = spec.format.line_standard.field_rate().to_f64();
    assert!((rate - 60.0545).abs() < 1e-3, "{rate}");
}

/// The measured response of each channel to tones put straight on the picture raster.
fn tone_response(fmt: AnalogFormat, f_mhz: f64) -> [f64; 3] {
    let spec = AnalogSpec::new(fmt);
    let raster = Raster::new(fmt).unwrap();
    let src = source(
        720,
        480,
        Scan::Progressive,
        Rational::integer(25),
        Rational::ONE,
    );
    let r = AnalogRenderer::new(src, &spec).unwrap();
    let pic = r.picture();
    let fs = fmt.sample_rate.hz().to_f64() / 1e6;
    let tone = frame(pic, |p, x, _| {
        let s = (std::f64::consts::TAU * f_mhz * x as f64 / fs).sin() as f32 * 0.25;
        if p == 0 { 0.5 + s } else { s }
    });
    let field = r.render_field(&tone, 0).unwrap();
    let n = (100..102)
        .find_map(|row| line_of(&raster, &field, row))
        .unwrap();
    let a0 = raster.active_start_us();
    let w = raster.active_width_us();
    [0, 1, 2].map(|ch| {
        let fit = fit_tone(&units(&field, ch, n), a0 + 0.2 * w, a0 + 0.8 * w, f_mhz);
        db(fit.amplitude / 0.25)
    })
}

#[test]
fn pure_analog_bandwidths() {
    // SD: 5.5 MHz Y, 2.75 MHz Pb/Pr. HD 1080i: 30 and 15 MHz.
    let sd = format(LineStandard::Sd525, SignalForm::YPbPr, 4);
    let hd = format(I1080, SignalForm::YPbPr, 2);
    for (fmt, y, c) in [(sd, 5.5, 2.75), (hd, 30.0, 15.0)] {
        let at_y = tone_response(fmt, y);
        let at_c = tone_response(fmt, c);
        assert!(
            (at_y[0] + 3.0).abs() < 0.2,
            "{:?} Y {at_y:?}",
            fmt.line_standard
        );
        assert!(
            (at_c[1] + 3.0).abs() < 0.2 && (at_c[2] + 3.0).abs() < 0.2,
            "{at_c:?}"
        );
        // Low frequencies pass.
        let low = tone_response(fmt, c / 5.0);
        assert!(low.iter().all(|d| d.abs() < 0.2), "{low:?}");
    }
}

#[test]
fn fields_keep_their_order_and_parity() {
    // The source's first field (in time) has luma 0.3, the second 0.6.
    for (standard, m, order) in [
        (LineStandard::Sd525, 4, FieldOrder::Bff),
        (LineStandard::Sd625, 4, FieldOrder::Tff),
        (I1080, 2, FieldOrder::Tff),
    ] {
        let fmt = format(standard, SignalForm::YPbPr, m);
        let raster = Raster::new(fmt).unwrap();
        let spec = AnalogSpec {
            fit: Some(Fit::Stretch),
            ..AnalogSpec::new(fmt)
        };
        let probe = AnalogRenderer::new(
            source(
                720,
                480,
                Scan::Progressive,
                Rational::integer(25),
                Rational::ONE,
            ),
            &spec,
        )
        .unwrap();
        let pic = probe.picture();
        assert_eq!(pic.scan, Scan::Interlaced(order), "{standard:?}");
        let first_rows = if order == FieldOrder::Tff { 0 } else { 1 };
        let src = frame(pic, |p, _, y| match p {
            0 if y % 2 == first_rows => 0.3,
            0 => 0.6,
            _ => 0.0,
        });
        let fields = render(&spec, pic, vec![src]);
        assert_eq!(fields.len(), 2);
        let lines: Vec<u32> = fields.iter().map(|f| f.line_count()).collect();
        let total = standard.total_lines();
        assert_eq!(lines, [total.div_ceil(2), total / 2], "{standard:?}");
        let mid = raster.active_start_us() + raster.active_width_us() / 2.0;
        for (k, want) in [(0, 0.3), (1, 0.6)] {
            let f = &fields[k];
            let row = (100..110)
                .find(|&r| line_of(&raster, f, r).is_some())
                .unwrap();
            let v = at(&units(f, 0, line_of(&raster, f, row).unwrap()), mid);
            assert!((v - want).abs() < 1e-3, "{standard:?} field {k}: {v}");
        }
    }
}

#[test]
fn levels_and_sync_channels() {
    // HD YPbPr: tri-level sync on all three channels; Y 700 mV, Pb/Pr ±350 mV.
    let fmt = format(I1080, SignalForm::YPbPr, 2);
    let raster = Raster::new(fmt).unwrap();
    let r = AnalogRenderer::new(
        source(
            720,
            480,
            Scan::Progressive,
            Rational::integer(25),
            Rational::ONE,
        ),
        &AnalogSpec::new(fmt),
    )
    .unwrap();
    let flat = frame(r.picture(), |p, _, _| [1.0, 0.5, -0.5][p]);
    let field = r.render_field(&flat, 0).unwrap();
    let n = line_of(&raster, &field, 200).unwrap();
    let fs = fmt.sample_rate.hz().to_f64() / 1e6;
    let mid = ((raster.active_start_us() + raster.active_width_us() / 2.0) * fs) as usize;
    let pos = (22.0 / 74.25 * fs) as usize; // inside the positive half of the tri-level pulse
    for (ch, v) in [(0, 0.7), (1, 0.35), (2, -0.35)] {
        assert!((field.line(ch, n)[mid] - v).abs() < 1e-4, "ch {ch}");
        assert!((field.line(ch, n)[pos] - 0.3).abs() < 1e-4, "ch {ch} sync");
    }

    // RGB: separate sync on the fourth channel; sync on green on G only.
    for (sync, channels) in [
        (SyncType::Separate, vec![3]),
        (SyncType::SyncOnGreen, vec![1]),
    ] {
        let fmt = AnalogFormat {
            sync,
            ..format(LineStandard::Sd625, SignalForm::Rgb, 4)
        };
        let r = AnalogRenderer::new(
            source(
                720,
                576,
                Scan::Progressive,
                Rational::integer(25),
                Rational::ONE,
            ),
            &AnalogSpec::new(fmt),
        )
        .unwrap();
        let white = frame(r.picture(), |_, _, _| 1.0);
        let field = r.render_field(&white, 0).unwrap();
        let tip = (2.0 * 54.0) as usize;
        for ch in 0..fmt.channel_count() {
            let v = field.line(ch, 100)[tip];
            let want = if channels.contains(&ch) { -0.3 } else { 0.0 };
            assert!((v - want).abs() < 1e-4, "{sync:?} ch {ch}: {v}");
        }
        assert!((field.line(0, 100)[64 * 27] - 0.7).abs() < 1e-4);
    }
}

/// The 50% points of the picture on a line (white on black), in µs.
fn edges(line: &Line) -> (f64, f64) {
    let s = &line.samples;
    let first = s.iter().position(|v| *v > 0.5).unwrap();
    let last = s.iter().rposition(|v| *v > 0.5).unwrap();
    // Interpolate each crossing.
    let cross = |a: usize, b: usize| {
        let (va, vb) = (f64::from(s[a]), f64::from(s[b]));
        a as f64 + (0.5 - va) / (vb - va) * (b as f64 - a as f64)
    };
    let fs = 1.0 / (line.time_us(1) - line.time_us(0));
    (cross(first - 1, first) / fs, cross(last, last + 1) / fs)
}

#[test]
fn aspect_on_the_line() {
    let white = |src| frame(src, |p, _, _| if p == 0 { 1.0 } else { 0.0 });
    // A 4:3 picture on 525 lines spans the ITU 704 samples: 9.63 µs to 61.78 µs.
    let fmt = format(LineStandard::Sd525, SignalForm::YPbPr, 4);
    let raster = Raster::new(fmt).unwrap();
    let src = source(
        640,
        480,
        Scan::Progressive,
        Rational::NTSC_FIELD,
        Rational::ONE,
    );
    let fields = render(&AnalogSpec::new(fmt), src, vec![white(src), white(src)]);
    let (a, b) = edges(&units(
        &fields[0],
        0,
        line_of(&raster, &fields[0], 201).unwrap(),
    ));
    assert!(
        (a - 130.0 / 13.5).abs() < 0.02 && (b - 834.0 / 13.5).abs() < 0.02,
        "{a} {b}"
    );

    // 16:9 on 625 lines: letterboxed to 432 lines at 4:3, full height at 16:9 (anamorphic).
    let fmt = format(LineStandard::Sd625, SignalForm::YPbPr, 4);
    let raster = Raster::new(fmt).unwrap();
    let wide = source(
        1280,
        720,
        Scan::Progressive,
        Rational::integer(50),
        Rational::ONE,
    );
    for (aspect, want) in [(ASPECT_4_3, 432), (ASPECT_16_9, 576)] {
        let spec = AnalogSpec {
            aspect,
            ..AnalogSpec::new(fmt)
        };
        let fields = render(&spec, wide, vec![white(wide), white(wide)]);
        let mid = raster.active_start_us() + raster.active_width_us() / 2.0;
        let picture = fields[..2]
            .iter()
            .flat_map(|f| (0..f.line_count()).map(move |n| at(&units(f, 0, n), mid)))
            .filter(|v| *v > 0.5)
            .count();
        assert!(
            (picture as i64 - want).abs() <= 1,
            "{aspect:?}: {picture} lines"
        );
    }

    // A 4:3 source on 1080 lines is pillarboxed to 1440 T.
    let fmt = format(I1080, SignalForm::YPbPr, 2);
    let raster = Raster::new(fmt).unwrap();
    let src = source(
        720,
        576,
        Scan::Progressive,
        Rational::integer(25),
        Rational::new(12, 11),
    );
    let fields = render(&AnalogSpec::new(fmt), src, vec![white(src)]);
    let (a, b) = edges(&units(
        &fields[0],
        0,
        line_of(&raster, &fields[0], 200).unwrap(),
    ));
    let t = 1.0 / 74.25;
    assert!(((b - a) / t - 1440.0).abs() < 2.0, "{}", (b - a) / t);
    assert!(((a + b) / 2.0 / t - (192.0 + 960.0)).abs() < 1.0);
}

#[test]
fn dac_non_idealities() {
    let (spec, src) = dac_320(20.0);
    let raster = Raster::new(spec.format).unwrap();
    let Horizontal::Dac(dac) = spec.horizontal else {
        unreachable!()
    };
    let with = |d: Dac| AnalogSpec {
        horizontal: Horizontal::Dac(d),
        ..spec
    };
    let centres = |spec: &AnalogSpec, f: Frame| -> Vec<f64> {
        let fields = render(spec, src, vec![f]);
        let n = line_of(&raster, &fields[0], 120).unwrap();
        let line = units(&fields[0], 0, n);
        (0..320).map(|k| at(&line, pixel_centre(k))).collect()
    };
    // 3 bits: a ramp comes out in 8 levels.
    let ramp = frame(src, |p, x, _| if p == 0 { x as f32 / 319.0 } else { 0.0 });
    let c = centres(&with(Dac { bits: 3, ..dac }), ramp);
    let mut levels: Vec<i64> = c.iter().map(|v| (v * 1000.0).round() as i64).collect();
    levels.dedup();
    assert_eq!(levels.len(), 8, "{levels:?}");

    // A 5% level error makes white 5% hot.
    let white = frame(src, |p, _, _| if p == 0 { 1.0 } else { 0.0 });
    let c = centres(
        &with(Dac {
            level_error: 0.05,
            ..dac
        }),
        white,
    );
    assert!((c[160] - 1.05).abs() < 1e-3, "{}", c[160]);

    // Glitches: 127 → 128 toggles all 8 bits, 128 → 129 one; the extra energy scales with that.
    let codes = frame(src, |p, x, _| {
        let code = match x {
            0..100 => 127.0,
            100..200 => 128.0,
            _ => 129.0,
        };
        if p == 0 { code / 255.0 } else { 0.0 }
    });
    let glitchy = with(Dac {
        bits: 8,
        glitch_pvs: 500.0,
        ..dac
    });
    let clean = with(Dac { bits: 8, ..dac });
    let line = |spec: &AnalogSpec| {
        let fields = render(spec, src, vec![codes.clone()]);
        units(&fields[0], 0, line_of(&raster, &fields[0], 120).unwrap())
    };
    let (g, c) = (line(&glitchy), line(&clean));
    let energy = |k: u32| {
        let t = pixel_centre(k) - 0.5 / DOT_320;
        g.range(t - 0.5, t + 0.5)
            .map(|i| f64::from(g.samples[i] - c.samples[i]))
            .sum::<f64>()
            .abs()
    };
    let (big, small, none) = (energy(100), energy(200), energy(150));
    assert!(none < 1e-6, "{none}");
    assert!((big / small - 8.0).abs() < 0.1, "{big} / {small}");
}

/// B/W (#64): a red | blue picture comes out as luma only (YPbPr with Pb = Pr = 0, or RGB with
/// R = G = B), at the level the B/W response gives each colour.
#[test]
fn black_and_white() {
    let src = source(
        720,
        480,
        Scan::Interlaced(FieldOrder::Bff),
        Rational::new(30_000, 1001),
        Rational::new(10, 11),
    );
    let (red, blue) = ([1.0, 0.0, 0.0], [0.0, 0.0, 1.0]);
    let m = Matrix::BT601;
    let picture = frame(src, |p, x, _| {
        m.to_ypbpr(if x < 360 { red } else { blue })[p] as f32
    });
    let ortho = Monochrome::spectral(Monochrome::ORTHOCHROMATIC).unwrap();
    let pan = Monochrome::spectral(Monochrome::PANCHROMATIC).unwrap();
    for form in [SignalForm::YPbPr, SignalForm::Rgb] {
        for mono in [Monochrome::Luma, ortho, pan] {
            let what = format!("{form:?} {mono:?}");
            let spec = AnalogSpec {
                monochrome: Some(mono),
                ..AnalogSpec::new(format(LineStandard::Sd525, form, 4))
            };
            let fields = render(&spec, src, vec![picture.clone()]);
            let field = &fields[0];
            let raster = Raster::new(*field.format()).unwrap();
            let w = raster.active_width_us();
            let n = line_of(&raster, field, 240)
                .or(line_of(&raster, field, 241))
                .unwrap();
            let mean = |ch, a: f64, b: f64| Line::from_field(field, ch, n).mean(a * w, b * w);
            for (colour, (a, b)) in [(red, (0.15, 0.35)), (blue, (0.65, 0.85))] {
                let want = mono.luma(colour, m);
                let got = mean(0, a, b);
                assert!((got - want).abs() < 0.005, "{what}: {got} vs {want}");
                if form == SignalForm::Rgb {
                    for ch in 1..3 {
                        assert!((mean(ch, a, b) - got).abs() < 1e-6, "{what}: R ≠ G ≠ B");
                    }
                }
            }
            if form == SignalForm::YPbPr {
                for f in &fields {
                    for n in 0..f.line_count() {
                        assert!(
                            f.line(1, n).iter().chain(f.line(2, n)).all(|v| *v == 0.0),
                            "{what}: colour on line {n}"
                        );
                    }
                }
            }
        }
    }
    // Orthochromatic is blind to red and lighter on blue than luma.
    assert_eq!(ortho.luma(red, m), 0.0);
    assert!(ortho.luma(blue, m) > Monochrome::Luma.luma(blue, m));
}

#[test]
fn deterministic_checksum() {
    let (spec, src) = dac_320(4.0);
    let checker = frame(src, |p, x, y| [((x / 3 + y / 5) % 2) as f32, 0.2, -0.1][p]);
    let mut all: Vec<f32> = render(&spec, src, vec![checker])[0].channel(0).to_vec();
    let fmt = format(LineStandard::Sd625, SignalForm::Rgb, 4);
    let sd = source(
        720,
        576,
        Scan::Interlaced(FieldOrder::Tff),
        Rational::integer(25),
        Rational::new(12, 11),
    );
    let bars = frame(sd, |p, x, _| ((x / 90 + p) % 3) as f32 * 0.4);
    for f in render(&AnalogSpec::new(fmt), sd, vec![bars]) {
        for ch in 0..3 {
            all.extend_from_slice(f.channel(ch));
        }
    }
    let sum = mrvs_dsp::math::checksum(&all);
    println!("analog output checksum: {sum:#018x}");
    assert_eq!(sum, CHECKSUM, "analog output changed: {sum:#018x}");
}

const CHECKSUM: u64 = 0x970a_c919_e842_73f1;
