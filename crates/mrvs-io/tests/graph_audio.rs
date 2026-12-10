//! The video file output's audio input (#95): the graph's audio written with the container's
//! codec, PCM bit for bit, in sync to the sample over a long run, starting with a ranged
//! render's first frame; `file` and `none` leave it out, and container limits are refused
//! before anything is written.

mod common;

use std::path::{Path, PathBuf};

use common::{decode_audio, scratch, write_wav_pcm, ycbcr};
use mrvs_core::Rational;
use mrvs_core::graph::{BuildOptions, Graph, RunOptions};
use mrvs_core::module::{ParamValue, Registry, TimeRange};
use mrvs_core::signal::{AudioClock, ChannelLayout, Frame, Scan, Subsampling};
use mrvs_io::{
    AudioReader, AudioSettings, AudioSource, Container, EncoderSettings, Input, InputOverrides,
    VideoTrack, Writer,
};

fn registry() -> Registry {
    let mut r = Registry::new();
    mrvs_io::modules::register(&mut r).unwrap();
    mrvs_video::modules::register(&mut r).unwrap();
    r
}

/// Two channels of pseudo-random `bits`-bit codes, interleaved: different on each side.
fn noise(len: usize, bits: u32) -> Vec<i32> {
    let mut x = 0x2468_ace1u32;
    let half = 1i64 << (bits - 1);
    (0..2 * len)
        .map(|_| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((i64::from(x) % (2 * half)) - half) as i32
        })
        .collect()
}

/// A clip of `frames` frames at `fps`, with `wav` copied in as its audio.
fn clip(dir: &Path, name: &str, fps: Rational, frames: u64, wav: &Path) -> PathBuf {
    let path = dir.join(name);
    let format = mrvs_core::signal::FrameFormat {
        frame_rate: fps,
        ..ycbcr(32, 32, Subsampling::S420, 8, Scan::Progressive)
    };
    let video = VideoTrack::Encode {
        format,
        settings: EncoderSettings::new(mrvs_io::VideoCodec::X264).option("preset", "ultrafast"),
    };
    let mut w = Writer::create(&path, Container::Mkv, video, Some(AudioSource::copy(wav))).unwrap();
    for _ in 0..frames {
        w.write_frame(&Frame::new(format).unwrap()).unwrap();
    }
    w.finish().unwrap();
    path
}

fn e(id: &str) -> ParamValue {
    ParamValue::Enum(id.into())
}

fn path(p: &Path) -> ParamValue {
    ParamValue::Path(p.to_str().unwrap().into())
}

/// Source → output, the audio wired unless `wired` is false.
fn graph(
    r: &Registry,
    input: &Path,
    output: &Path,
    source: &[(&str, ParamValue)],
    out: &[(&str, ParamValue)],
    wired: bool,
) -> Graph {
    let mut g = Graph::new();
    let mut values = vec![("path", path(input))];
    values.extend(source.iter().cloned());
    let src = g.add_node(
        "input.digital_video",
        "Source",
        r.params_for("input.digital_video", None, &values).unwrap(),
    );
    let mut values = vec![("path", path(output)), ("speed", e("ultrafast"))];
    values.extend(out.iter().cloned());
    let dst = g.add_node(
        "output.video_file",
        "Output",
        r.params_for("output.video_file", None, &values).unwrap(),
    );
    g.connect(src, 0, dst, 0).unwrap();
    if wired {
        g.connect(src, 1, dst, 1).unwrap();
    }
    g
}

fn render(g: &Graph, r: &Registry, range: Option<TimeRange>) {
    let options = BuildOptions {
        range,
        ..BuildOptions::default()
    };
    g.build_with(r, &options)
        .unwrap()
        .run(&RunOptions::default())
        .unwrap();
}

/// Every sample of a file's audio, per channel, as MRVS reads it (exact for 16- and 24-bit PCM).
fn read_audio(file: &Path, layout: ChannelLayout) -> (u32, Vec<Vec<f32>>) {
    let settings = AudioSettings {
        layout,
        rate: None,
        ..AudioSettings::default()
    };
    let n = decode_audio(file).samples.len();
    let mut reader = AudioReader::open(file, &settings).unwrap().expect("audio");
    let rate = reader.rate();
    let mut channels = vec![vec![0.0f32; n]; layout.channels()];
    let mut out: Vec<&mut [f32]> = channels.iter_mut().map(Vec::as_mut_slice).collect();
    reader.read(0, &mut out).unwrap();
    (rate, channels)
}

fn frame_count(file: &Path) -> u64 {
    let mut input = Input::open(file, &InputOverrides::default()).unwrap();
    let mut n = 0;
    while input.next_frame().unwrap().is_some() {
        n += 1;
    }
    n
}

/// 16- and 24-bit PCM, source → graph → MKV and MOV, comes out bit for bit, one or two passes.
#[test]
fn pcm_through_the_graph_is_bit_exact() {
    let dir = scratch("graph-audio-pcm");
    let r = registry();
    for bits in [16u32, 24] {
        let codes = noise(48_000 * 2, bits);
        let wav = dir.join(format!("noise{bits}.wav"));
        write_wav_pcm(&wav, 48_000, 2, bits as u16, &codes);
        let input = clip(
            &dir,
            &format!("in{bits}.mkv"),
            Rational::integer(25),
            50,
            &wav,
        );
        for (ext, two_pass) in [("mkv", false), ("mov", false), ("mkv", true)] {
            let output = dir.join(format!("out{bits}-{two_pass}.{ext}"));
            let out = if two_pass {
                vec![
                    ("rate_control", e("bitrate")),
                    ("two_pass", ParamValue::Bool(true)),
                ]
            } else {
                vec![]
            };
            render(&graph(&r, &input, &output, &[], &out, true), &r, None);
            let what = format!("{bits}-bit .{ext} two-pass {two_pass}");
            let decoded = decode_audio(&output);
            assert_eq!(decoded.codec, format!("pcm_s{bits}le"), "{what}");
            assert!(
                decoded.start.abs() < 1e-9,
                "{what}: starts at {}",
                decoded.start
            );
            let (rate, channels) = read_audio(&output, ChannelLayout::Stereo);
            assert_eq!(rate, 48_000);
            assert_eq!(channels[0].len(), 96_000, "{what}");
            let scale = (1i64 << (bits - 1)) as f32;
            for (c, channel) in channels.iter().enumerate() {
                for (i, v) in channel.iter().enumerate() {
                    assert_eq!(
                        *v,
                        codes[2 * i + c] as f32 / scale,
                        "{what}: ch {c} sample {i}"
                    );
                }
            }
            assert_eq!(frame_count(&output), 50, "{what}");
        }
    }
}

/// MP4 gets AAC, as long as the video; MXF takes 48 kHz only, and says what to set.
#[test]
fn lossy_and_limited_containers() {
    let dir = scratch("graph-audio-containers");
    let r = registry();
    let wav = dir.join("noise.wav");
    write_wav_pcm(&wav, 44_100, 2, 16, &noise(44_100 * 2, 8));
    let input = clip(&dir, "in.mkv", Rational::integer(25), 50, &wav);

    let mp4 = dir.join("out.mp4");
    render(&graph(&r, &input, &mp4, &[], &[], true), &r, None);
    let decoded = decode_audio(&mp4);
    assert_eq!(decoded.codec, "aac");
    assert_eq!(decoded.rate, 48_000);
    // AAC's last frame is padded: within one frame (1024 samples) of the video's 2 s.
    let len = decoded.samples.len() as i64;
    assert!((len - 96_000).abs() <= 1024, "{len} samples");

    let mxf = dir.join("out.mxf");
    let prores = [("codec", e("prores"))];
    let g = graph(
        &r,
        &input,
        &mxf,
        &[("audio_rate", e("source"))],
        &prores,
        true,
    );
    let err = g.build(&r).unwrap_err().to_string();
    assert!(err.contains("48000"), "{err}");
    assert!(!mxf.exists());
    render(&graph(&r, &input, &mxf, &[], &prores, true), &r, None);
    assert_eq!(decode_audio(&mxf).codec, "pcm_s24le");
}

/// `file` writes the source file's audio even with the input wired, `none` none; unwired, the
/// output uses the source file's.
#[test]
fn file_and_none_leave_the_input_out() {
    let dir = scratch("graph-audio-file");
    let r = registry();
    let wav = dir.join("noise.wav");
    write_wav_pcm(&wav, 48_000, 2, 16, &noise(48_000, 16));
    let input = clip(&dir, "in.mkv", Rational::integer(25), 25, &wav);
    let mono = [("audio_channels", e("mono"))];
    let channels = |file: &Path| {
        let ictx = ffmpeg_the_third::format::input(file).unwrap();
        ictx.streams()
            .best(ffmpeg_the_third::media::Type::Audio)
            .map(|s| s.parameters().ch_layout().channels())
    };

    let wired = dir.join("wired.mkv");
    render(&graph(&r, &input, &wired, &mono, &[], true), &r, None);
    assert_eq!(channels(&wired), Some(1));

    let file = dir.join("file.mkv");
    let g = graph(&r, &input, &file, &mono, &[("audio", e("file"))], true);
    let pipeline = g.build(&r).unwrap();
    let notices = pipeline.notices();
    assert!(
        notices.iter().any(|n| n.text.contains("isn't written")),
        "{notices:?}"
    );
    pipeline.run(&RunOptions::default()).unwrap();
    assert_eq!(channels(&file), Some(2));

    let none = dir.join("none.mkv");
    render(
        &graph(&r, &input, &none, &mono, &[("audio", e("none"))], true),
        &r,
        None,
    );
    assert_eq!(channels(&none), None);

    let unwired = dir.join("unwired.mkv");
    render(&graph(&r, &input, &unwired, &mono, &[], false), &r, None);
    assert_eq!(channels(&unwired), Some(2));
}

/// A ranged render's audio starts with its first frame: sample 0 out is the range start's.
#[test]
fn ranged_audio_starts_at_the_range() {
    let dir = scratch("graph-audio-range");
    let r = registry();
    let codes = noise(48_000 * 3, 16);
    let wav = dir.join("noise.wav");
    write_wav_pcm(&wav, 48_000, 2, 16, &codes);
    let input = clip(&dir, "in.mkv", Rational::integer(25), 75, &wav);
    let output = dir.join("out.mkv");
    let range = TimeRange {
        start: 1.0,
        end: Some(2.0),
    };
    render(&graph(&r, &input, &output, &[], &[], true), &r, Some(range));
    let (_, channels) = read_audio(&output, ChannelLayout::Stereo);
    assert_eq!(channels[0].len(), 48_000);
    for (i, v) in channels[0].iter().enumerate().step_by(97) {
        assert_eq!(*v, codes[2 * (48_000 + i)] as f32 / 32768.0, "sample {i}");
    }
    assert_eq!(frame_count(&output), 25);
}

/// #95's acceptance: over ten minutes at 29.97 (frames of 1601 or 1602 samples), clicks at
/// known samples come out at the same samples, and the audio is exactly as long as the video.
#[test]
fn sync_holds_over_ten_minutes() {
    let dir = scratch("graph-audio-sync");
    let r = registry();
    let fps = Rational::NTSC_FRAME;
    let frames: u64 = 10 * 60 * 30_000 / 1001;
    let samples = (frames * 48_000 * 1001).div_ceil(30_000) as usize;
    // A click at the first sample of every 300th frame, one sample later each time.
    let clicks: Vec<usize> = (0..frames)
        .step_by(300)
        .enumerate()
        .map(|(n, k)| (k * 48_000 * 1001 / 30_000) as usize + n % 7)
        .collect();
    let mut codes = vec![0i32; 2 * samples];
    for &c in &clicks {
        codes[2 * c] = 20_000;
        codes[2 * c + 1] = -20_000;
    }
    let wav = dir.join("clicks.wav");
    write_wav_pcm(&wav, 48_000, 2, 16, &codes);
    let input = clip(&dir, "in.mkv", fps, frames, &wav);
    let output = dir.join("out.mkv");
    render(&graph(&r, &input, &output, &[], &[], true), &r, None);
    let (_, channels) = read_audio(&output, ChannelLayout::Stereo);
    // The video's length in samples, rounded as the blocks are.
    let expected = (frames as u128 * 48_000 * 1001 + 15_000) / 30_000;
    assert_eq!(channels[0].len() as u128, expected);
    let found: Vec<usize> = channels[0]
        .iter()
        .enumerate()
        .filter(|(_, v)| **v != 0.0)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(found, clicks);
    assert_eq!(frame_count(&output), frames);
}

/// Film sped up to 25 frames/s: the source's audio, cut at 24, is refused by the output until a
/// conform re-cuts it to 25; then the file's audio is exactly as long as its video, the tone
/// 4 % higher (resampled) or where it was (stretched).
#[test]
fn speed_up_through_a_conform() {
    let dir = scratch("graph-audio-conform");
    let r = registry();
    let codes: Vec<i32> = (0..96_000)
        .flat_map(|n| {
            let v = (16_000.0 * libm::sin(core::f64::consts::TAU * 1000.0 * n as f64 / 48_000.0))
                .round() as i32;
            [v, v]
        })
        .collect();
    let wav = dir.join("tone.wav");
    write_wav_pcm(&wav, 48_000, 2, 16, &codes);
    let input = clip(&dir, "film.mkv", Rational::integer(24), 48, &wav);
    let source = [("raster", e("576i")), ("rate_conversion", e("speed"))];
    let output = dir.join("direct.mkv");
    let direct = graph(&r, &input, &output, &source, &[], true);
    let Err(err) = direct.build(&r) else {
        panic!("the output took audio at 24 with video at 25")
    };
    let err = err.to_string();
    assert!(err.contains("Audio Conform"), "{err}");
    for (method, want) in [("resample", 1000.0 * 25.0 / 24.0), ("stretch", 1000.0)] {
        let output = dir.join(format!("{method}.mkv"));
        let mut g = graph(&r, &input, &output, &source, &[], false);
        let conform = g.add_node(
            "utility.audio_conform",
            "Conform",
            r.params_for(
                "utility.audio_conform",
                None,
                &[("rate", e("25")), ("method", e(method))],
            )
            .unwrap(),
        );
        let ids: Vec<_> = g.nodes().map(|(id, _)| id).collect();
        let (src, dst) = (ids[0], ids[1]);
        g.connect(src, 1, conform, 0).unwrap();
        g.connect(conform, 0, dst, 1).unwrap();
        render(&g, &r, None);
        assert_eq!(frame_count(&output), 48, "{method}");
        let (rate, channels) = read_audio(&output, ChannelLayout::Stereo);
        assert_eq!(rate, 48_000);
        // 48 frames at 25/s: 1.92 s.
        assert_eq!(channels[0].len(), 92_160, "{method}");
        let x = &channels[0];
        let crossings: Vec<f64> = (2000..90_000)
            .filter(|&n| x[n - 1] < 0.0 && x[n] >= 0.0)
            .map(|n| {
                let (a, b) = (f64::from(x[n - 1]), f64::from(x[n]));
                (n - 1) as f64 + a / (a - b)
            })
            .collect();
        let f = (crossings.len() - 1) as f64 * 48_000.0
            / (crossings[crossings.len() - 1] - crossings[0]);
        assert!((f - want).abs() < 0.5, "{method}: {f} Hz");
    }
}

/// An analog chain's audio (a block per field) joins into a block per frame at the output, as
/// long as the video, on 625 and 525 lines (800 or 801 samples a field, 1601 or 1602 a frame),
/// and the pattern's beeps land with its flashes.
#[test]
fn field_blocks_join_into_frames() {
    let r = registry();
    for (standard, system, frames) in [("625", "pal", 55u64), ("525", "ntsc_m", 66)] {
        let dir = scratch(&format!("graph-audio-fields-{standard}"));
        let output = dir.join("out.mkv");
        let mut g = Graph::new();
        let fps = if standard == "625" {
            25.0
        } else {
            30_000.0 / 1001.0
        };
        let src = g.add_node(
            "input.analog_test_pattern",
            "Pattern",
            r.params_for(
                "input.analog_test_pattern",
                None,
                &[
                    ("standard", e(standard)),
                    ("system", e(system)),
                    ("pattern", e("flash")),
                    ("tone", e("beep")),
                    ("audio_channels", e("mono")),
                    (
                        "duration_s",
                        ParamValue::Float((frames as f64 - 0.25) / fps),
                    ),
                ],
            )
            .unwrap(),
        );
        let adc = g.add_node(
            "convert.adc",
            "ADC",
            r.params_for("convert.adc", None, &[]).unwrap(),
        );
        let audio_adc = g.add_node(
            "convert.audio_adc",
            "Audio ADC",
            r.params_for("convert.audio_adc", None, &[("bits", e("24"))])
                .unwrap(),
        );
        let dst = g.add_node(
            "output.video_file",
            "Output",
            r.params_for(
                "output.video_file",
                None,
                &[("path", path(&output)), ("speed", e("ultrafast"))],
            )
            .unwrap(),
        );
        g.connect(src, 0, adc, 0).unwrap();
        g.connect(adc, 0, dst, 0).unwrap();
        g.connect(src, 1, audio_adc, 0).unwrap();
        g.connect(audio_adc, 0, dst, 1).unwrap();
        render(&g, &r, None);
        let (rate, channels) = read_audio(&output, ChannelLayout::Mono);
        assert_eq!(rate, 48_000);
        let n = frame_count(&output);
        assert_eq!(n, frames, "{standard}");
        let samples = (n as f64 * 48_000.0 / fps).round() as usize;
        assert_eq!(channels[0].len(), samples, "{standard}");
        // PAL's flashes fall on whole seconds (fields 50 and 100).
        if standard != "625" {
            continue;
        }
        let offset =
            mrvs_measure::audio::av_offset(&channels[0], 48_000.0, &[1.0, 2.0], 1000.0, 0.02, 0.05)
                .expect("the beeps");
        assert!(offset.abs() < 1e-5, "{standard}: {offset}");
    }
}

/// A flash-and-beep pattern on `standard` (625 or 525), 24-bit mono at 48 kHz, through a
/// standards converter (`convert`) or straight to an MKV: analog (the analog converter, then the
/// ADCs) or digital (the digital converter). The file (in a folder of its own for each `test`,
/// as tests run at once) and its frame rate.
fn flash_and_beep(
    test: &str,
    r: &Registry,
    analog: bool,
    standard: &str,
    convert: bool,
    range: Option<TimeRange>,
) -> (PathBuf, Rational) {
    let name = format!(
        "graph-audio-{test}-{}-{standard}-{convert}-{}",
        if analog { "analog" } else { "digital" },
        range.is_some()
    );
    let output = scratch(&name).join("out.mkv");
    let mut g = Graph::new();
    let tone = [
        ("pattern", e("flash")),
        ("tone", e("beep")),
        ("flash_period_s", ParamValue::Float(0.2)),
        ("audio_channels", e("mono")),
        ("duration_s", ParamValue::Float(0.52)),
    ];
    let (pattern, values, converter) = if analog {
        let system = if standard == "625" { "pal" } else { "ntsc_m" };
        let mut v = vec![("standard", e(standard)), ("system", e(system))];
        v.extend(tone.iter().cloned());
        (
            "input.analog_test_pattern",
            v,
            "convert.standards_converter",
        )
    } else {
        let raster = if standard == "625" { "576i" } else { "480i" };
        let mut v = vec![("raster", e(raster)), ("audio_bits", e("24"))];
        v.extend(tone.iter().cloned());
        ("input.test_pattern", v, "utility.standards_converter")
    };
    let src = g.add_node(
        pattern,
        "Pattern",
        r.params_for(pattern, None, &values).unwrap(),
    );
    let dst = g.add_node(
        "output.video_file",
        "Output",
        r.params_for(
            "output.video_file",
            None,
            &[("path", path(&output)), ("speed", e("ultrafast"))],
        )
        .unwrap(),
    );
    // The video and audio ends to carry on from.
    let (mut video, mut audio) = ((src, 0), (src, 1));
    if convert {
        let c = g.add_node(
            converter,
            "Converter",
            r.params_for(converter, None, &[]).unwrap(),
        );
        g.connect(src, 0, c, 0).unwrap();
        g.connect(src, 1, c, 1).unwrap();
        (video, audio) = ((c, 0), (c, 1));
    }
    if analog {
        let adc = g.add_node(
            "convert.adc",
            "ADC",
            r.params_for("convert.adc", None, &[]).unwrap(),
        );
        let audio_adc = g.add_node(
            "convert.audio_adc",
            "Audio ADC",
            // Undithered: the dither follows the blocks, which the converter re-cuts.
            r.params_for(
                "convert.audio_adc",
                None,
                &[("bits", e("24")), ("dither", ParamValue::Bool(false))],
            )
            .unwrap(),
        );
        g.connect(video.0, video.1, adc, 0).unwrap();
        g.connect(audio.0, audio.1, audio_adc, 0).unwrap();
        (video, audio) = ((adc, 0), (audio_adc, 0));
    }
    g.connect(video.0, video.1, dst, 0).unwrap();
    g.connect(audio.0, audio.1, dst, 1).unwrap();
    render(&g, r, range);
    let rate = match (standard == "625") != convert {
        true => Rational::integer(25),
        false => Rational::NTSC_FRAME,
    };
    (output, rate)
}

/// #199's acceptance: audio through each standards converter, both ways, is as long as the video
/// to the sample, keeps every sample (the converted file's audio is the straight render's, then
/// silence to the end of the last frame), and its beeps land on the source's flashes.
#[test]
fn audio_through_the_standards_converters() {
    let r = registry();
    for analog in [false, true] {
        for standard in ["625", "525"] {
            let case = format!("{} {standard}", if analog { "analog" } else { "digital" });
            let (straight, _) = flash_and_beep("convert", &r, analog, standard, false, None);
            let (file, fps) = flash_and_beep("convert", &r, analog, standard, true, None);
            let (_, direct) = read_audio(&straight, ChannelLayout::Mono);
            let (rate, converted) = read_audio(&file, ChannelLayout::Mono);
            assert_eq!(rate, 48_000);
            let n = frame_count(&file);
            let clock = AudioClock::new(48_000, ChannelLayout::Mono, fps);
            assert_eq!(converted[0].len() as u64, clock.first_sample(n), "{case}");
            let common = converted[0].len().min(direct[0].len());
            assert!(common > 20_000, "{case}: {common}");
            assert_eq!(converted[0][..common], direct[0][..common], "{case}");
            assert!(converted[0][common..].iter().all(|&x| x == 0.0), "{case}");
            // The flashes (every 0.2 s from the start, on whole units), and the beep fills one.
            let (unit, units_per_s) = match (analog, standard) {
                (true, "625") => (0.02, 50.0),
                (true, _) => (1001.0 / 60_000.0, 60_000.0 / 1001.0),
                (false, "625") => (0.04, 25.0),
                (false, _) => (1001.0 / 30_000.0, 30_000.0 / 1001.0),
            };
            let flashes: Vec<f64> = [1.0, 2.0]
                .iter()
                .map(|m: &f64| (m * 0.2 * units_per_s - 1e-6).ceil() / units_per_s)
                .collect();
            let offset = mrvs_measure::audio::av_offset(
                &converted[0],
                48_000.0,
                &flashes,
                1000.0,
                unit,
                0.05,
            )
            .expect("the beeps");
            assert!(offset.abs() < 1e-5, "{case}: {offset}");
        }
    }
}

/// A ranged render through the digital converter: the audio starts with the range's first frame
/// and is as long as the converted video.
#[test]
fn ranged_audio_through_a_converter() {
    let r = registry();
    let range = TimeRange {
        start: 0.2,
        end: Some(0.5),
    };
    let (straight, _) = flash_and_beep("convert-ranged", &r, false, "625", false, None);
    let (file, fps) = flash_and_beep("convert-ranged", &r, false, "625", true, Some(range));
    let (_, direct) = read_audio(&straight, ChannelLayout::Mono);
    let (_, converted) = read_audio(&file, ChannelLayout::Mono);
    let n = frame_count(&file);
    let clock = AudioClock::new(48_000, ChannelLayout::Mono, fps);
    let first = range.first_unit(fps);
    assert_eq!(
        converted[0].len() as u64,
        clock.first_sample(first + n) - clock.first_sample(first)
    );
    // From 0.2 s in the source, sample for sample.
    let from = 9_600;
    let common = converted[0].len().min(direct[0].len() - from);
    assert_eq!(converted[0][..common], direct[0][from..from + common]);
}
