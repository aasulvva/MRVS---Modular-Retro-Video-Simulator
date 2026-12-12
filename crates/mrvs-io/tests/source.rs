//! The full Digital Video Source: defaults that keep the file as it is, the SD and HD presets
//! read back by FFmpeg with the right tags, the subsampling options, aspect fitting and
//! frame-rate conversion over a render range.

mod common;

use std::path::{Path, PathBuf};

use common::{scratch, ycbcr};
use mrvs_core::Rational;
use mrvs_core::graph::{BuildOptions, Graph, RunOptions};
use mrvs_core::module::{ParamValue, Registry, TimeRange};
use mrvs_core::signal::{
    ColorModel, Colorimetry, FieldOrder, Frame, FrameFormat, Scan, SignalFormat, Subsampling,
};
use mrvs_io::{Container, EncoderSettings, Input, InputOverrides, VideoTrack, Writer};
use mrvs_video::generate::DIGITAL_RASTERS;

fn registry() -> Registry {
    let mut r = Registry::new();
    mrvs_io::modules::register(&mut r).unwrap();
    r
}

/// The level that marks frame `i`.
fn level(i: u64) -> f32 {
    0.1 + 0.01 * i as f32
}

/// The mean luma of a frame's middle rows, as a frame index.
fn index_of(frame: &Frame) -> u64 {
    let p = frame.plane(0);
    let h = p.height() as usize;
    let rows: Vec<f32> = (h / 2 - 2..h / 2 + 2)
        .flat_map(|y| p.row(y).to_vec())
        .collect();
    let mean = rows.iter().sum::<f32>() / rows.len() as f32;
    ((mean - 0.1) / 0.01).round() as u64
}

/// A lossless clip of `n` flat frames, each carrying its index.
fn clip(dir: &Path, name: &str, format: FrameFormat, n: u64) -> PathBuf {
    let path = dir.join(name);
    let video = VideoTrack::Encode {
        format,
        settings: EncoderSettings::x264_lossless().option("preset", "ultrafast"),
    };
    let mut w = Writer::create(&path, Container::Mkv, video, None).unwrap();
    for i in 0..n {
        let mut f = Frame::new(format).unwrap();
        f.plane_mut(0).data_mut().fill(level(i));
        w.write_frame(&f).unwrap();
    }
    w.finish().unwrap();
    path
}

fn read_all(path: &Path) -> (FrameFormat, Vec<Frame>) {
    let mut input = Input::open(path, &InputOverrides::default()).unwrap();
    let format = *input.format();
    let mut frames = Vec::new();
    while let Some(f) = input.next_frame().unwrap() {
        frames.push(f);
    }
    (format, frames)
}

fn graph(
    r: &Registry,
    input: &Path,
    output: &Path,
    preset: Option<&str>,
    params: &[(&str, ParamValue)],
) -> Graph {
    let path = |p: &Path| ParamValue::Path(p.to_str().unwrap().into());
    let mut values = vec![("path", path(input))];
    values.extend(params.iter().cloned());
    let mut g = Graph::new();
    let src = r
        .params_for("input.digital_video", preset, &values)
        .unwrap();
    let src = g.add_node("input.digital_video", "Source", src);
    let out = r
        .params_for(
            "output.video_file",
            Some("lossless"),
            &[("path", path(output))],
        )
        .unwrap();
    let out = g.add_node("output.video_file", "Output", out);
    g.connect(src, 0, out, 0).unwrap();
    g
}

/// Renders and returns (units reported, frames read back, their format).
fn render(
    r: &Registry,
    g: &Graph,
    out: &Path,
    range: Option<TimeRange>,
) -> (u64, FrameFormat, Vec<Frame>) {
    let pipeline = g
        .build_with(
            r,
            &BuildOptions {
                range,
                ..BuildOptions::default()
            },
        )
        .unwrap();
    let report = pipeline.run(&RunOptions::default()).unwrap();
    assert_eq!(report.source_units, report.sink_units);
    let (format, frames) = read_all(out);
    assert_eq!(frames.len() as u64, report.sink_units);
    (report.sink_units, format, frames)
}

fn e(id: &str) -> ParamValue {
    ParamValue::Enum(id.into())
}

/// The format `input.digital_video` negotiates with `params`, without running it.
fn negotiated(clip: &Path, params: &[(&str, ParamValue)]) -> FrameFormat {
    let r = registry();
    let mut values = vec![("path", ParamValue::Path(clip.to_str().unwrap().into()))];
    values.extend(params.iter().cloned());
    let p = r.params_for("input.digital_video", None, &values).unwrap();
    let mut module = (r.get("input.digital_video").unwrap().factory)(&p).unwrap();
    match module.configure(&[]).unwrap().as_slice() {
        [SignalFormat::DigitalVideo(f), SignalFormat::DigitalAudio(_)] => *f,
        other => panic!("{other:?}"),
    }
}

#[test]
fn defaults_keep_the_file_exactly() {
    let dir = scratch("source-defaults");
    let format = ycbcr(
        64,
        48,
        Subsampling::S420,
        8,
        Scan::Interlaced(FieldOrder::Tff),
    );
    let input = clip(&dir, "in.mkv", format, 10);
    let r = registry();
    let out = dir.join("out.mkv");
    let (n, read_format, frames) = render(&r, &graph(&r, &input, &out, None, &[]), &out, None);
    assert_eq!(n, 10);
    let (source_format, source) = read_all(&input);
    assert_eq!(read_format, source_format);
    assert_eq!(frames, source);
}

#[test]
fn presets_read_back_with_their_tags() {
    // #9's acceptance: each preset produces output FFmpeg (as ffprobe) agrees with.
    let dir = scratch("source-presets");
    let input = clip(
        &dir,
        "in.mkv",
        ycbcr(320, 180, Subsampling::S420, 8, Scan::Progressive),
        3,
    );
    let r = registry();
    for raster in DIGITAL_RASTERS {
        let out = dir.join(format!("{}.mkv", raster.id));
        let g = graph(&r, &input, &out, Some(raster.id), &[]);
        let (_, f, frames) = render(&r, &g, &out, None);
        let sd = raster.height < 720;
        let want = FrameFormat {
            width: raster.width,
            height: raster.height,
            color_model: ColorModel::YCbCr,
            subsampling: Subsampling::S444,
            scan: raster.scan,
            frame_rate: raster.frame_rate,
            colorimetry: raster.colorimetry,
            par: raster.par,
            ..f
        };
        assert_eq!(f, want, "{}", raster.id);
        assert_eq!(f.colorimetry == Colorimetry::Bt709, !sd, "{}", raster.id);
        // The picture is there: the middle of the last frame carries a source index.
        assert!(index_of(frames.last().unwrap()) <= 2, "{}", raster.id);
    }
}

#[test]
fn subsampling_and_colour_model_options() {
    let dir = scratch("source-formats");
    let input = clip(
        &dir,
        "in.mkv",
        ycbcr(64, 48, Subsampling::S420, 8, Scan::Progressive),
        3,
    );
    let r = registry();
    // Encodable ones are written and read back.
    for (id, sub) in [
        ("ycbcr422", Subsampling::S422),
        ("ycbcr420", Subsampling::S420),
    ] {
        let out = dir.join(format!("{id}.mkv"));
        let g = graph(&r, &input, &out, Some("576i"), &[("format", e(id))]);
        let (_, f, _) = render(&r, &g, &out, None);
        assert_eq!(f.subsampling, sub, "{id}");
        assert_eq!(f.scan, Scan::Interlaced(FieldOrder::Tff));
    }
    // 4:1:1, 4:1:0 and R'G'B' have no lossless encoder here: check what is negotiated.
    for (id, model, sub) in [
        ("ycbcr411", ColorModel::YCbCr, Subsampling::S411),
        ("ycbcr410", ColorModel::YCbCr, Subsampling::S410),
        ("rgb", ColorModel::Rgb, Subsampling::S444),
    ] {
        let f = negotiated(&input, &[("raster", e("480i")), ("format", e(id))]);
        assert_eq!((f.color_model, f.subsampling), (model, sub), "{id}");
        assert_eq!(f.to_string().split(' ').next(), Some("720×480"));
    }
}

#[test]
fn aspect_fits() {
    let dir = scratch("source-aspect");
    // A 16:9 square-pixel source.
    let input = clip(
        &dir,
        "in.mkv",
        ycbcr(320, 180, Subsampling::S444, 8, Scan::Progressive),
        2,
    );
    let r = registry();
    let black_rows = |f: &Frame| {
        let p = f.plane(0);
        (0..p.height() as usize)
            .filter(|&y| p.row(y)[360].abs() < 0.02)
            .count()
    };
    let cases = [
        ("pad", "auto", 576 - 432),
        ("14_9", "auto", 576 - 494),
        ("crop", "auto", 0),
        ("stretch", "auto", 0),
        ("pad", "16_9", 0),
    ];
    for (fit, aspect, black) in cases {
        let out = dir.join(format!("{fit}-{aspect}.mkv"));
        let g = graph(
            &r,
            &input,
            &out,
            Some("576p"),
            &[("fit", e(fit)), ("aspect", e(aspect))],
        );
        let (_, f, frames) = render(&r, &g, &out, None);
        let par = if aspect == "16_9" {
            Rational::new(16, 11)
        } else {
            Rational::new(12, 11)
        };
        assert_eq!(f.par, par, "{fit} {aspect}");
        assert_eq!(black_rows(&frames[0]), black, "{fit} {aspect}");
    }
    // The MPEG convention tags 4:3 at 576 lines as 16:15.
    let f = negotiated(
        &input,
        &[("raster", e("576p")), ("par_convention", e("mpeg"))],
    );
    assert_eq!(f.par, Rational::new(16, 15));
}

#[test]
fn rate_conversion_over_a_range() {
    let dir = scratch("source-rate");
    let input = clip(
        &dir,
        "in.mkv",
        ycbcr(64, 48, Subsampling::S420, 8, Scan::Progressive),
        50,
    );
    let r = registry();
    let out = dir.join("out.mkv");
    let g = graph(
        &r,
        &input,
        &out,
        None,
        &[
            ("raster", e("custom")),
            ("width", ParamValue::Int(64)),
            ("height", ParamValue::Int(48)),
            ("custom_rate", e("50")),
            ("custom_scan", e("progressive")),
        ],
    );
    // 0.5–1.5 s is source frames 13–37: 25 frames, 50 at 50 fps, each shown twice.
    let range = TimeRange {
        start: 0.5,
        end: Some(1.5),
    };
    let (n, f, frames) = render(&r, &g, &out, Some(range));
    assert_eq!(n, 50);
    assert_eq!(f.frame_rate, Rational::integer(50));
    let indices: Vec<u64> = frames.iter().map(index_of).collect();
    let want: Vec<u64> = (0..50).map(|j| 13 + j / 2).collect();
    assert_eq!(indices, want);

    // 2:3 pulldown from 23.976p to 29.97i: 4 film frames → 5 video frames.
    let film = FrameFormat {
        frame_rate: Rational::NTSC_FILM,
        ..ycbcr(64, 48, Subsampling::S420, 8, Scan::Progressive)
    };
    let input = clip(&dir, "film.mkv", film, 8);
    let out = dir.join("pulldown.mkv");
    let g = graph(
        &r,
        &input,
        &out,
        None,
        &[
            ("raster", e("custom")),
            ("width", ParamValue::Int(64)),
            ("height", ParamValue::Int(48)),
            ("custom_rate", e("29.97")),
            ("custom_scan", e("bff")),
            ("rate_conversion", e("pulldown")),
            ("anti_flicker", ParamValue::Float(0.0)),
        ],
    );
    let (n, f, frames) = render(&r, &g, &out, None);
    assert_eq!(n, 10);
    assert_eq!(f.scan, Scan::Interlaced(FieldOrder::Bff));
    // Fields in time order (bottom, then top) as film frame indices.
    let field = |f: &Frame, parity: usize| {
        let row = f.plane(0).row(24 + parity);
        ((row[32] - 0.1) / 0.01).round() as u64
    };
    let sequence: Vec<u64> = frames
        .iter()
        .flat_map(|f| [field(f, 1), field(f, 0)])
        .collect();
    assert_eq!(
        sequence,
        [0, 0, 1, 1, 1, 2, 2, 3, 3, 3, 4, 4, 5, 5, 5, 6, 6, 7, 7, 7]
    );
}

/// A lossless clip in `container` with a keyframe every 12 frames and B-frames, each frame
/// carrying its index.
fn gop_clip(dir: &Path, name: &str, container: Container, n: u64) -> PathBuf {
    let path = dir.join(name);
    let format = ycbcr(64, 48, Subsampling::S420, 8, Scan::Progressive);
    let video = VideoTrack::Encode {
        format,
        settings: EncoderSettings::x264_lossless()
            .option("preset", "ultrafast")
            .option("g", "12")
            .option("bf", "2"),
    };
    let mut w = Writer::create(&path, container, video, None).unwrap();
    for i in 0..n {
        let mut f = Frame::new(format).unwrap();
        f.plane_mut(0).data_mut().fill(level(i));
        w.write_frame(&f).unwrap();
    }
    w.finish().unwrap();
    path
}

/// Seeking lands on exactly the frame that skipping from the start reaches, keyframe or not, so
/// a render range far into a file is quick to start and has the same frames (#25).
#[test]
fn seeking_finds_the_frame_skipping_finds() {
    let dir = scratch("source-seek");
    for (name, container) in [("gop.mkv", Container::Mkv), ("gop.mp4", Container::Mp4)] {
        let clip = gop_clip(&dir, name, container, 80);
        let (_, all) = read_all(&clip);
        assert_eq!(all.len(), 80);
        for n in [0, 5, 11, 12, 13, 47, 60, 79] {
            let mut input = Input::open(&clip, &InputOverrides::default()).unwrap();
            assert!(input.seek_to_frame(n).unwrap(), "{name}: frame {n}");
            let frame = input.next_frame().unwrap().unwrap();
            assert_eq!(index_of(&frame), n, "{name}");
            assert_eq!(frame.plane(0).data(), all[n as usize].plane(0).data());
        }
        let mut input = Input::open(&clip, &InputOverrides::default()).unwrap();
        assert!(!input.seek_to_frame(90).unwrap(), "{name}: past the end");

        // A range from 2.5 s is frames 63 to 79 at 25 fps: past `SEEK_AFTER`, so it seeks.
        let r = registry();
        let out = dir.join(format!("range-{name}.mkv"));
        let g = graph(&r, &clip, &out, None, &[]);
        let range = TimeRange {
            start: 2.5,
            end: None,
        };
        let (n, _, frames) = render(&r, &g, &out, Some(range));
        assert_eq!(n, 17, "{name}");
        let indices: Vec<u64> = frames.iter().map(index_of).collect();
        assert_eq!(indices, (63..80).collect::<Vec<_>>(), "{name}");
    }
}

/// A source far larger than the target is shrunk by a whole factor as it is read (#210): the
/// frames are the shrinker's exactly, and the converted picture is the same picture, in place.
#[test]
fn large_sources_shrink_on_import() {
    use mrvs_video::digital::shrink::Shrinker;

    let dir = scratch("source-shrink");
    let format = ycbcr(1280, 720, Subsampling::S420, 8, Scan::Progressive);
    // Luma ramps across, Cb down (at its rows' positions, half a luma row below theirs).
    let luma = |x: f64| (0.1 + 0.8 * x / 1280.0) as f32;
    let cb = |y: f64| (0.4 * (y / 720.0 - 0.5)) as f32;
    let path = dir.join("ramp.mkv");
    let video = VideoTrack::Encode {
        format,
        settings: EncoderSettings::x264_lossless().option("preset", "ultrafast"),
    };
    let mut w = Writer::create(&path, Container::Mkv, video, None).unwrap();
    let mut frame = Frame::new(format).unwrap();
    for y in 0..720 {
        for (x, v) in frame.plane_mut(0).row_mut(y).iter_mut().enumerate() {
            *v = luma(x as f64);
        }
    }
    for y in 0..360 {
        frame.plane_mut(1).row_mut(y).fill(cb(2.0 * y as f64 + 0.5));
    }
    for _ in 0..2 {
        w.write_frame(&frame).unwrap();
    }
    w.finish().unwrap();

    let (src, frames) = read_all(&path);
    let mut input = Input::open(&path, &InputOverrides::default()).unwrap();
    input.set_shrink(2).unwrap();
    assert_eq!((input.format().width, input.format().height), (640, 360));
    let shrunk = input.next_frame().unwrap().unwrap();
    assert_eq!(shrunk, Shrinker::new(src, 2).unwrap().shrink(&frames[0]));

    // To 320×180 through the source module: shrunk to 640×360, then converted.
    let r = registry();
    let out = dir.join("out.mkv");
    let g = graph(
        &r,
        &path,
        &out,
        None,
        &[
            ("raster", e("custom")),
            ("width", ParamValue::Int(320)),
            ("height", ParamValue::Int(180)),
        ],
    );
    let (_, f, frames) = render(&r, &g, &out, None);
    assert_eq!((f.width, f.height, f.par), (320, 180, Rational::ONE));
    // Output sample j covers source samples 4j … 4j + 3.
    let at = |j: usize| (j as f64 + 0.5) * 4.0 - 0.5;
    for (j, &v) in frames[0]
        .plane(0)
        .row(90)
        .iter()
        .enumerate()
        .skip(4)
        .take(312)
    {
        assert!((v - luma(at(j))).abs() < 0.006, "luma {j}: {v}");
    }
    let cb_plane = frames[0].plane(1);
    for r in 4..86 {
        let v = cb_plane.row(r)[80];
        assert!((v - cb(at(2 * r) + 2.0)).abs() < 0.006, "Cb row {r}: {v}");
    }
}
