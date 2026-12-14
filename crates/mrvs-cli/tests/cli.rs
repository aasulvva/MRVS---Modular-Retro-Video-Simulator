//! The `mrvs` binary end to end. Clips are made with `mrvs_io`, so no `ffmpeg` command is
//! needed. Acceptance (#7): every pipeline in `examples/` renders.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;

use ffmpeg_the_third as ffmpeg;
use mrvs_core::Rational;
use mrvs_core::signal::{
    ChromaSiting, ColorModel, Colorimetry, Frame, FrameFormat, Range, Scan, Subsampling,
};
use mrvs_io::{AudioSource, Container, EncoderSettings, Input, InputOverrides, VideoTrack, Writer};

const FRAMES: u64 = 50; // 2 s at 25 fps

fn examples() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples")
}

fn example(name: &str) -> PathBuf {
    examples().join(format!("{name}.json"))
}

fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("mrvs-cli")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn format(subsampling: Subsampling) -> FrameFormat {
    FrameFormat {
        width: 64,
        height: 48,
        color_model: ColorModel::YCbCr,
        subsampling,
        siting: ChromaSiting::Left,
        bit_depth: 8,
        range: Range::Limited,
        colorimetry: Colorimetry::Bt709,
        scan: Scan::Progressive,
        frame_rate: Rational::integer(25),
        par: Rational::ONE,
    }
}

/// A 2 s clip with moving content and a 2 s 440 Hz tone (PCM, 16 kHz).
fn make_clip(dir: &Path, subsampling: Subsampling) -> PathBuf {
    let rate = 16_000u32;
    let mut wav = Vec::new();
    let samples: Vec<i16> = (0..2 * rate)
        .map(|i| {
            ((i as f64 * 440.0 / f64::from(rate) * std::f64::consts::TAU).sin() * 8000.0) as i16
        })
        .collect();
    let data_len = (samples.len() * 2) as u32;
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&rate.to_le_bytes());
    wav.extend_from_slice(&(rate * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        wav.extend_from_slice(&s.to_le_bytes());
    }
    let wav_path = dir.join("tone.wav");
    std::fs::write(&wav_path, wav).unwrap();

    let format = format(subsampling);
    let path = dir.join(match subsampling {
        Subsampling::S422 => "clip422.mov",
        _ => "clip420.mkv",
    });
    let container = Container::from_path(&path).unwrap();
    let video = VideoTrack::Encode {
        format,
        settings: EncoderSettings::x264_lossless().option("preset", "ultrafast"),
    };
    let mut w =
        Writer::create(&path, container, video, Some(AudioSource::copy(&wav_path))).unwrap();
    for n in 0..FRAMES {
        let mut frame = Frame::new(format).unwrap();
        for p in 0..3 {
            let plane = frame.plane_mut(p);
            let width = plane.width() as usize;
            for (i, v) in plane.data_mut().iter_mut().enumerate() {
                let (x, y) = ((i % width) as f32, (i / width) as f32);
                *v = if p == 0 {
                    0.2 + 0.5 * ((x + 2.0 * n as f32) % 32.0) / 32.0 + 0.002 * y
                } else {
                    0.1 * ((x + y + n as f32) * 0.2).sin()
                };
            }
        }
        w.write_frame(&frame).unwrap();
    }
    w.finish().unwrap();
    path
}

/// The shared clips: (4:2:0 MKV, 4:2:2 MOV).
fn clips() -> &'static (PathBuf, PathBuf) {
    static CLIPS: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();
    CLIPS.get_or_init(|| {
        let dir = scratch("clips");
        (
            make_clip(&dir, Subsampling::S420),
            make_clip(&dir, Subsampling::S422),
        )
    })
}

fn mrvs(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_mrvs"))
        .args(args)
        .output()
        .expect("runs mrvs")
}

fn text(out: &Output) -> (String, String) {
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn ok(args: &[&str]) -> String {
    let out = mrvs(args);
    let (stdout, stderr) = text(&out);
    assert!(out.status.success(), "mrvs {args:?} failed:\n{stderr}");
    stdout
}

/// Runs a command that must fail with exit code 1; returns stderr.
fn fails(args: &[&str]) -> String {
    let out = mrvs(args);
    let (_, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(1), "mrvs {args:?}:\n{stderr}");
    // Warnings (a `--set` that doesn't apply, say) may come first.
    assert!(
        stderr
            .lines()
            .skip_while(|l| l.starts_with("warning: "))
            .any(|l| l.starts_with("error: ")),
        "{stderr}"
    );
    stderr
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

/// Video codec name and frame count, and the audio codec (if any).
fn probe(path: &Path) -> (String, u64, Option<String>) {
    mrvs_io::init().unwrap();
    let ictx = ffmpeg::format::input(path).unwrap();
    let name = |t| {
        ictx.streams().best(t).map(|s| {
            ffmpeg::decoder::find(s.parameters().id())
                .unwrap()
                .name()
                .to_string()
        })
    };
    let video = name(ffmpeg::media::Type::Video).unwrap();
    let audio = name(ffmpeg::media::Type::Audio);
    let mut input = Input::open(path, &InputOverrides::default()).unwrap();
    let mut frames = 0;
    while input.skip_frame().unwrap() {
        frames += 1;
    }
    (video, frames, audio)
}

/// The audio codec of a file that holds audio alone.
fn probe_audio(path: &Path) -> String {
    mrvs_io::init().unwrap();
    let ictx = ffmpeg::format::input(path).unwrap();
    let stream = ictx.streams().best(ffmpeg::media::Type::Audio).unwrap();
    ffmpeg::decoder::find(stream.parameters().id())
        .unwrap()
        .name()
        .to_string()
}

fn frames(path: &Path) -> Vec<Frame> {
    let mut input = Input::open(path, &InputOverrides::default()).unwrap();
    std::iter::from_fn(|| input.next_frame().unwrap()).collect()
}

#[test]
fn every_example_renders() {
    let (s420, s422) = clips();
    let dir = scratch("examples");
    let mut count = 0;
    for entry in std::fs::read_dir(examples()).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let name = path.file_stem().unwrap().to_str().unwrap().to_string();
        // The clips are 2 s at 25 fps; the NTSC example converts them to 29.97 fps.
        let (input, out, codec, want) = match name.as_str() {
            "archive-prores" => (Some(s422), dir.join("archive.mov"), "prores", FRAMES),
            "bars-x264" => (None, dir.join("bars.mkv"), "h264", FRAMES),
            // EBU bars and the EBU stereo ident, 576i: the tone goes to the file.
            "bars-tone-x264" => (None, dir.join("bars-tone.mkv"), "h264", FRAMES),
            // The same tone through an analog line with a ground loop's buzz.
            "bars-tone-ground-loop-x264" => (None, dir.join("ground-loop.mkv"), "h264", FRAMES),
            // 480i B/W composite, digitised: 29.97 fps.
            "bw-composite-x264" => (Some(s420), dir.join("bw.mkv"), "h264", 60),
            // 625 DVD (the clip is 25 fps) from a badly scratched disc, played: 25 fps.
            "dvd-scratched-x264" => (Some(s420), dir.join("dvd.mkv"), "h264", FRAMES),
            // The same through a recorder at SP, with the disc's own stream beside the picture.
            "dvd-sp-vob" => (Some(s420), dir.join("dvd-sp.mkv"), "h264", FRAMES),
            // 576i PAL composite, a second-generation home-video copy, digitised: 25 fps.
            // HDV 1080 (the clip is 25 fps: 50i) from a worn tape, through the deck: 25 fps.
            "hdv-dropout-x264" => (Some(s420), dir.join("hdv.mkv"), "h264", FRAMES),
            "home-video-vhs-x264" => (Some(s420), dir.join("home-video.mkv"), "h264", FRAMES),
            "lossless-x264" => (Some(s420), dir.join("lossless.mkv"), "h264", FRAMES),
            // 625 DV (the clip is 25 fps) from a worn tape, decoded: 25 fps.
            "minidv-worn-x264" => (Some(s420), dir.join("minidv.mkv"), "h264", FRAMES),
            "ntsc-480i-x264" => (Some(s420), dir.join("ntsc.mkv"), "h264", 60),
            // Every frame kept at 25 (the clip is already 25 fps), the audio conformed to it.
            "pal-speedup-x264" => (Some(s420), dir.join("speedup.mkv"), "h264", FRAMES),
            // 2 s of 576i converted to 29.97i.
            "pal-to-ntsc-x264" => (None, dir.join("standards.mkv"), "h264", 60),
            // 0.4 s of PAL-60 bars on an NTSC-4.43 set (the ADC's decoder), digitised: 12 frames.
            "pal60-on-ntsc443-set-x264" => (None, dir.join("pal60.mkv"), "h264", 12),
            // 0.4 s of PAL composite converted to NTSC-M composite, digitised: 12 frames.
            "pal-to-ntsc-analog-x264" => (None, dir.join("analog-standards.mkv"), "h264", 12),
            // 480i NTSC composite, a second-generation worn EP tape, digitised: 29.97 fps.
            "vhs-ep-worn-x264" => (Some(s420), dir.join("vhs-worn.mkv"), "h264", 60),
            // 576i SECAM composite through a VHS deck (MESECAM), digitised: 25 fps.
            "vhs-mesecam-x264" => (Some(s420), dir.join("vhs-mesecam.mkv"), "h264", FRAMES),
            // 576i PAL composite through a VHS deck, digitised: 25 fps.
            "vhs-sp-x264" => (Some(s420), dir.join("vhs.mkv"), "h264", FRAMES),
            // 576i PAL S-Video through an S-VHS deck, digitised: 25 fps.
            "svhs-sp-x264" => (Some(s420), dir.join("svhs.mkv"), "h264", FRAMES),
            // 576i PAL composite through a Video8 deck, digitised: 25 fps.
            "video8-sp-x264" => (Some(s420), dir.join("video8.mkv"), "h264", FRAMES),
            // 576i PAL S-Video through a Hi8 deck, digitised: 25 fps.
            "hi8-sp-x264" => (Some(s420), dir.join("hi8.mkv"), "h264", FRAMES),
            // 480i NTSC composite through a Betamax deck at Beta II, digitised: 29.97 fps.
            "betamax-beta2-x264" => (Some(s420), dir.join("betamax.mkv"), "h264", 60),
            // 480i NTSC S-Video through an ED Beta deck at Beta II, digitised: 29.97 fps.
            "ed-beta-beta2-x264" => (Some(s420), dir.join("ed-beta.mkv"), "h264", 60),
            // 576i PAL composite through U-matic Low Band, dubbed once over the dub link.
            "umatic-dub-x264" => (Some(s420), dir.join("umatic.mkv"), "h264", FRAMES),
            "web-x264" => (Some(s420), dir.join("web.mp4"), "h264", FRAMES),
            // A 625 Video CD (the clip is 25 fps), with the disc's own stream beside the picture.
            "vcd-mpg" => (Some(s420), dir.join("vcd.mkv"), "h264", FRAMES),
            other => panic!("add {other}.json to this test"),
        };
        // A second output for the format's raw stream; `-o` matches each file by extension.
        let raw = match name.as_str() {
            "dvd-sp-vob" => Some(dir.join("dvd-sp.vob")),
            "vcd-mpg" => Some(dir.join("vcd.mpg")),
            _ => None,
        };
        let mut args = vec!["render", s(&path), "-o", s(&out)];
        if let Some(raw) = &raw {
            args.extend(["-o", s(raw)]);
        }
        if let Some(input) = input {
            args.extend(["-i", s(input)]);
        }
        let stdout = ok(&args);
        // The count is the source's units: the standards converter makes more than it gets,
        // and the analog source counts fields.
        let units = match name.as_str() {
            "pal-to-ntsc-x264" => 50,
            "pal-to-ntsc-analog-x264" => 20,
            "bw-composite-x264"
            | "home-video-vhs-x264"
            | "vhs-ep-worn-x264"
            | "vhs-mesecam-x264"
            | "vhs-sp-x264"
            | "svhs-sp-x264"
            | "video8-sp-x264"
            | "hi8-sp-x264"
            | "betamax-beta2-x264"
            | "ed-beta-beta2-x264"
            | "umatic-dub-x264"
            | "pal60-on-ntsc443-set-x264" => 2 * want,
            _ => want,
        };
        let rendered = format!("Rendered {units} frames to ");
        assert!(stdout.starts_with(&rendered), "{stdout}");
        let (video, n, audio) = probe(&out);
        assert_eq!((video.as_str(), n), (codec, want), "{name}");
        // Files pass their audio through; of the test patterns, only bars and tone has any.
        let tone = name.starts_with("bars-tone");
        assert_eq!(audio.is_some(), input.is_some() || tone, "{name}: audio");
        // The audio the output receives is measured: the EBU tone at line-up, −18 dBFS.
        if tone {
            assert!(
                stdout.contains("Output audio: peak -18.0 dBFS") && stdout.contains("LUFS"),
                "{stdout}"
            );
        }
        if let Some(raw) = &raw {
            assert!(stdout.contains(s(raw)), "{stdout}");
            let (video, n, audio) = probe(raw);
            // The clip's audio is PCM, which neither disc carries: it is converted to AC-3 for
            // the VOB, to MP2 for the Video CD.
            let (codec, audio_codec) = if name == "vcd-mpg" {
                ("mpeg1video", "mp2")
            } else {
                ("mpeg2video", "ac3")
            };
            assert_eq!((video.as_str(), n), (codec, want), "{name}: raw stream");
            assert_eq!(audio.as_deref(), Some(audio_codec), "{name}: raw audio");
        }
        if name == "vcd-mpg" {
            // The Video CD's own sectors: a pack or an empty sector every 2324 bytes.
            let mpg = std::fs::read(raw.as_ref().unwrap()).unwrap();
            assert_eq!(mpg.len() % 2324, 0);
            assert!(
                mpg.chunks(2324)
                    .all(|p| p[..4] == [0, 0, 1, 0xBA] || p.iter().all(|&b| b == 0))
            );
        }
        assert!(ok(&["validate", s(&path)]).contains("valid"));
        count += 1;
    }
    assert_eq!(count, 27);
}

#[test]
fn examples_are_saved_canonically() {
    let registry = mrvs_frontend::registry();
    for name in [
        "archive-prores",
        "bars-tone-ground-loop-x264",
        "bars-tone-x264",
        "bars-x264",
        "betamax-beta2-x264",
        "bw-composite-x264",
        "dvd-scratched-x264",
        "dvd-sp-vob",
        "ed-beta-beta2-x264",
        "hdv-dropout-x264",
        "hi8-sp-x264",
        "lossless-x264",
        "minidv-worn-x264",
        "ntsc-480i-x264",
        "pal-speedup-x264",
        "pal-to-ntsc-analog-x264",
        "pal-to-ntsc-x264",
        "svhs-sp-x264",
        "umatic-dub-x264",
        "vcd-mpg",
        "vhs-ep-worn-x264",
        "vhs-mesecam-x264",
        "vhs-sp-x264",
        "video8-sp-x264",
        "web-x264",
    ] {
        let path = example(name);
        let json = std::fs::read_to_string(&path)
            .unwrap()
            .replace("\r\n", "\n");
        let options = mrvs_core::file::LoadOptions { lenient: false };
        let graph = mrvs_core::file::load(&json, &registry, &options)
            .unwrap()
            .graph;
        let saved = mrvs_core::file::save(&graph);
        if std::env::var_os("MRVS_UPDATE_EXAMPLES").is_some() {
            std::fs::write(&path, &saved).unwrap();
        } else {
            assert_eq!(saved, json, "{name}: rerun with MRVS_UPDATE_EXAMPLES=1");
        }
    }
}

#[test]
fn range_set_and_seed() {
    let (s420, _) = clips();
    let dir = scratch("range");
    let web = example("web-x264");

    let out = dir.join("part.mp4");
    ok(&[
        "render",
        s(&web),
        "-i",
        s(s420),
        "-o",
        s(&out),
        "--range",
        "0.5:1.5",
    ]);
    assert_eq!(probe(&out).1, 25);
    let out = dir.join("tail.mp4");
    ok(&[
        "render",
        s(&web),
        "-i",
        s(s420),
        "-o",
        s(&out),
        "--range",
        "0:01..",
    ]);
    assert_eq!(probe(&out).1, 25);

    // --set turns the web example into a lossless MKV: identical pixels.
    let out = dir.join("lossless.mkv");
    ok(&[
        "render",
        s(&web),
        "-i",
        s(s420),
        "-o",
        s(&out),
        "--preset",
        "Output=lossless",
        "--set",
        "1.audio=none",
        "--threads",
        "2",
    ]);
    let (video, n, audio) = probe(&out);
    assert_eq!((video.as_str(), n, audio), ("h264", FRAMES, None));
    assert_eq!(frames(&out), frames(s420));

    let inspect = ok(&[
        "inspect",
        s(&web),
        "--seed",
        "42",
        "--preset",
        "Output=small",
    ]);
    assert!(inspect.contains("(seed 42)"), "{inspect}");
    assert!(inspect.contains("codec = x265  *"), "{inspect}");
    assert!(inspect.contains("crf = 24  *"), "{inspect}");
}

/// Conversions the Video File Output makes are printed as warnings by render, validate and
/// inspect.
#[test]
fn conversions_are_reported() {
    let (s420, _) = clips();
    let dir = scratch("notices");
    let archive = example("archive-prores");
    let out = dir.join("archive.mov");
    let run = mrvs(&["render", s(&archive), "-i", s(s420), "-o", s(&out), "-y"]);
    let (_, stderr) = text(&run);
    assert!(run.status.success(), "{stderr}");
    let warning = "warning: Output: 4:2:0 converted to 4:2:2: ProRes 422 HQ can't store 4:2:0";
    assert!(stderr.contains(warning), "{stderr}");
    let validate = mrvs(&["validate", s(&archive), "-i", s(s420), "-o", s(&out)]);
    assert!(text(&validate).1.contains(warning), "{}", text(&validate).1);
    let inspect = ok(&["inspect", s(&archive), "-i", s(s420), "-o", s(&out)]);
    assert!(
        inspect.contains("Notices:\n  Output: 4:2:0 converted to 4:2:2"),
        "{inspect}"
    );
}

#[test]
fn outputs_are_not_overwritten_by_accident() {
    let (s420, _) = clips();
    let dir = scratch("overwrite");
    let web = example("web-x264");
    let out = dir.join("out.mp4");
    ok(&["render", s(&web), "-i", s(s420), "-o", s(&out)]);
    let err = fails(&["render", s(&web), "-i", s(s420), "-o", s(&out)]);
    assert!(err.contains("already exists; pass -y"), "{err}");
    ok(&["render", s(&web), "-i", s(s420), "-o", s(&out), "-y"]);
    let err = fails(&["render", s(&web), "-i", s(s420), "-o", s(s420), "-y"]);
    assert!(err.contains("is also the input"), "{err}");
}

#[test]
fn failures_explain_themselves() {
    let (s420, _) = clips();
    let dir = scratch("failures");
    let web = example("web-x264");
    let out = dir.join("out.mp4");
    let render = |extra: &[&str]| {
        let mut args = vec!["render", s(&web), "-i", s(s420), "-o", s(&out)];
        args.extend_from_slice(extra);
        fails(&args)
    };

    let err = render(&["--set", "Tape.preset=web"]);
    assert!(
        err.contains("no node \"Tape\" (nodes: 0 \"Source\", 1 \"Output\")"),
        "{err}"
    );
    let err = render(&["--set", "Output.quality=3"]);
    assert!(
        err.contains("has no parameter `quality` (parameters: path, container, audio, codec,"),
        "{err}"
    );
    let err = render(&["--preset", "Output=tiny"]);
    assert!(
        err.contains("has no preset `tiny` (presets: lossless, archive, high_quality, web, small)"),
        "{err}"
    );
    let err = render(&["--set", "Output.codec=x265"]);
    assert!(
        err.contains("High is an x264 profile, not an x265 one"),
        "{err}"
    );
    let err = render(&[
        "--set",
        "Output.codec=x265",
        "--set",
        "Output.profile=auto",
        "--set",
        "Output.tune=film",
    ]);
    assert!(
        err.contains("x265 has no `film` tune; it has none, grain, psnr, ssim"),
        "{err}"
    );
    assert!(
        err.starts_with("warning: --set Output.tune: `film` only applies when codec = x264"),
        "{err}"
    );
    // Bad arguments are usage errors (exit code 2, from the argument parser).
    let usage = mrvs(&[
        "render",
        s(&web),
        "-i",
        s(s420),
        "-o",
        s(&out),
        "--range",
        "2:1",
    ]);
    assert_eq!(usage.status.code(), Some(2));
    assert!(
        text(&usage)
            .1
            .contains("invalid range `2:1`: the end must come after the start")
    );
    let err = render(&["--range", "5.."]);
    assert!(err.contains("after the end of"), "{err}");
    let err = render(&["--preset", "Output=archive"]);
    assert!(err.contains("ProRes can't be written to .mp4"), "{err}");
    assert!(!out.exists());

    let missing = dir.join("missing.mov");
    let err = fails(&["render", s(&web), "-i", s(&missing), "-o", s(&out)]);
    assert!(err.contains("missing.mov"), "{err}");
    let err = fails(&["render", s(&web), "-o", s(&out)]);
    assert!(err.contains("no input file: pass -i"), "{err}");

    let bad = dir.join("bad.json");
    std::fs::write(&bad, "{ not json").unwrap();
    let err = fails(&["render", s(&bad), "-i", s(s420), "-o", s(&out)]);
    assert!(err.contains("bad.json"), "{err}");
    let err = fails(&["validate", s(&bad)]);
    assert!(err.contains("bad.json"), "{err}");

    // A connection to a port that doesn't exist: structurally invalid.
    let original = std::fs::read_to_string(&web).unwrap().replace("\r\n", "\n");
    let json = original.replace(
        "\"node\": 1,\n        \"port\": 0",
        "\"node\": 1,\n        \"port\": 3",
    );
    assert_ne!(json, original);
    let broken = dir.join("broken.json");
    std::fs::write(&broken, json).unwrap();
    let err = fails(&["validate", s(&broken)]);
    assert!(err.contains("has no input 3"), "{err}");
}

#[test]
fn inspect_shows_negotiated_formats() {
    let (s420, _) = clips();
    let web = example("web-x264");
    let text = ok(&["inspect", s(&web), "-i", s(s420), "-o", "out.mp4"]);
    assert!(
        text.contains("#0 \"Source\": Digital Video Source (input.digital_video)"),
        "{text}"
    );
    assert!(
        text.contains("\"Source\".video → \"Output\".video"),
        "{text}"
    );
    assert!(
        text.contains("[DIGITAL-VIDEO] 64×48 Y'CbCr 4:2:0 8-bit limited BT.709 25p PAR 1:1"),
        "{text}"
    );
    let text = ok(&["inspect", s(&web)]);
    assert!(text.contains("path = (not set)"), "{text}");
    assert!(
        text.contains("Formats not negotiated: node \"Source\": no input file"),
        "{text}"
    );
    assert!(text.contains("pass -i"), "{text}");
    // inspect and validate never write the output.
    assert!(!Path::new("out.mp4").exists());
    assert!(ok(&["validate", s(&web), "-i", s(s420), "-o", "out.mp4"]).ends_with(": valid\n"));
    assert!(!Path::new("out.mp4").exists());
}

#[test]
fn modules_lists_every_type() {
    let text = ok(&["modules"]);
    assert!(
        text.contains("input.digital_video  Digital Video Source"),
        "{text}"
    );
    assert!(
        text.contains(
            "          lossless  Lossless (x264 QP 0): Bit-exact H.264, for further processing \
             or comparison."
        ),
        "{text}"
    );
    assert!(
        text.contains("      crf (float 0…51) = 18  CRF\n"),
        "parameters are listed with their names: {text}"
    );
    // The audio converters' ports show their kinds (#94).
    let adc = ok(&["modules", "convert.audio_adc"]);
    assert!(
        adc.contains("[ANALOG-AUDIO]") && adc.contains("[DIGITAL-AUDIO]"),
        "{adc}"
    );
    // One type alone, and an unknown one.
    let one = ok(&["modules", "format.vhs"]);
    assert!(
        one.contains("format.vhs  VHS") && !one.contains("format.dvd"),
        "{one}"
    );
    assert!(
        fails(&["modules", "format.quadruplex"]).contains("no module type `format.quadruplex`")
    );
    let json: serde_json::Value = serde_json::from_str(&ok(&["modules", "--json"])).unwrap();
    let modules = json["modules"].as_array().unwrap();
    let ids: Vec<&str> = modules
        .iter()
        .map(|m| m["type_id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        [
            "input.analog_test_pattern",
            "input.analog_video",
            "input.digital_video",
            "input.test_pattern",
            "signal.audio_line",
            "signal.composite",
            "signal.rf",
            "signal.rgb",
            "signal.svideo",
            "signal.ypbpr",
            "convert.a2a",
            "convert.adc",
            "convert.standards_converter",
            "convert.audio_adc",
            "convert.audio_dac",
            "convert.dac",
            "format.betamax",
            "format.digital8",
            "format.dvcam",
            "format.dvcpro",
            "format.dvcpro_hd",
            "format.dvcpro50",
            "format.dvd",
            "format.ed_beta",
            "format.hdv",
            "format.hi8",
            "format.minidv",
            "format.svhs",
            "format.svcd",
            "format.umatic",
            "format.vhs",
            "format.vcd",
            "format.video8",
            "output.raw_digital",
            "output.video_file",
            "utility.audio_conform",
            "utility.crop_pad",
            "utility.resize",
            "utility.standards_converter",
            "utility.tbc"
        ]
    );
    assert!(text.contains("signal.composite  Composite"), "{text}");
    assert!(text.contains("signal.svideo  S-Video"), "{text}");
    assert!(text.contains("signal.ypbpr  YPbPr"), "{text}");
    assert!(text.contains("signal.rgb  RGB"), "{text}");
    assert!(text.contains("signal.rf  RF"), "{text}");
    assert!(text.contains("Converter"), "{text}");
    assert!(text.contains("convert.a2a  A2A"), "{text}");
    assert!(text.contains("convert.adc  ADC"), "{text}");
    assert!(text.contains("convert.dac  DAC"), "{text}");
    assert!(
        text.contains("convert.standards_converter  Analog Standards Converter"),
        "{text}"
    );
    assert!(
        text.contains("input.analog_video  Analog Video Source"),
        "{text}"
    );
    assert!(
        text.contains("pattern (one of smpte_bars, ebu_bars, multiburst,"),
        "{text}"
    );
    let output = modules
        .iter()
        .find(|m| m["type_id"] == "output.video_file")
        .unwrap();
    assert_eq!(output["inputs"][0]["kind"], "[DIGITAL-VIDEO]");
    assert_eq!(output["params"][0]["kind"], "path");
    assert_eq!(output["params"][0]["role"], "output");
    assert_eq!(output["params"][3]["id"], "codec");
    assert_eq!(output["params"][3]["default"], "x264");
    assert_eq!(
        output["params"][0]["extensions"],
        serde_json::json!(["mkv", "mp4", "mov", "mxf"])
    );
    assert!(
        text.contains("path (output file (.mkv, .mp4, .mov, .mxf))"),
        "{text}"
    );
    let raw = modules
        .iter()
        .find(|m| m["type_id"] == "output.raw_digital")
        .unwrap();
    assert_eq!(raw["inputs"][0]["kind"], "[RAW-VIDEO]");
    assert_eq!(raw["params"][0]["extensions"][1], "vob");
}

#[test]
fn several_outputs_each_get_a_file() {
    let (s420, _) = clips();
    let dir = scratch("several");
    let vob = example("dvd-sp-vob");
    let render = |outputs: &[&str], extra: &[&str]| {
        let mut args = vec!["render", s(&vob), "-i", s(s420), "--range", "..0.4", "-y"];
        for o in outputs {
            args.extend(["-o", o]);
        }
        args.extend_from_slice(extra);
        mrvs(&args)
    };
    let path = |name: &str| dir.join(name).to_str().unwrap().to_string();
    let (pic, disc) = (path("pic.mkv"), path("disc.vob"));
    // By extension, in either order: only the Raw Digital Output takes .vob.
    for outputs in [[&pic, &disc], [&disc, &pic]] {
        let out = render(&[outputs[0], outputs[1]], &[]);
        let (stdout, stderr) = text(&out);
        assert!(out.status.success(), "{stderr}");
        // The files in execution order, whatever the order of -o.
        assert!(
            stdout.contains(&format!("to {pic}, {disc} in ")),
            "{stdout}"
        );
        assert_eq!(probe(Path::new(&disc)).0, "mpeg2video");
        assert_eq!(probe(Path::new(&pic)).0, "h264");
    }
    // By label: both take .mkv, so one is named.
    let raw = path("raw.mkv");
    let named = format!("VOB={raw}");
    let out = render(&[&named, &pic], &[]);
    assert!(out.status.success(), "{}", text(&out).1);
    assert_eq!(probe(Path::new(&raw)).0, "mpeg2video");
    let err = |outputs: &[&str]| {
        let out = render(outputs, &[]);
        assert!(!out.status.success());
        text(&out).1
    };
    let e = err(&[&pic, &raw]);
    assert!(
        e.contains("it could go to \"Output\" or \"VOB\"; name one, as -o Output=")
            && e.contains(" or -o VOB="),
        "{e}"
    );
    let e = err(&[&path("x.avi"), &disc]);
    assert!(
        e.contains("no file output left takes .avi (\"Output\" (.mkv, .mp4, .mov, .mxf))"),
        "{e}"
    );
    let e = err(&[&format!("Source={pic}")]);
    assert!(e.contains("\"Source\" has no file output"), "{e}");
    let e = err(&[&pic, &disc, &path("third.mkv")]);
    assert!(
        e.contains("-o was given 3 times, but the pipeline has 2 file outputs"),
        "{e}"
    );
    let e = err(&[&format!("VOB={disc}"), &format!("VOB={raw}")]);
    assert!(e.contains("\"VOB\" is given more than one file"), "{e}");

    // A sidecar is one of the render's files: listed, and not overwritten without -y.
    let sidecar = path("disc.mka");
    let set = ["--set", "VOB.audio=sidecar"];
    let out = render(&[&pic, &disc], &set);
    let (stdout, stderr) = text(&out);
    assert!(out.status.success(), "{stderr}");
    assert!(stdout.contains(&format!("{disc}, {sidecar}")), "{stdout}");
    assert_eq!(probe_audio(Path::new(&sidecar)), "pcm_s16le");
    std::fs::remove_file(&pic).unwrap();
    std::fs::remove_file(&disc).unwrap();
    let mut args = vec!["render", s(&vob), "-i", s(s420), "-o", &pic, "-o", &disc];
    args.extend(set);
    let e = fails(&args);
    assert!(
        e.contains(&format!("{sidecar} already exists; pass -y")),
        "{e}"
    );
}

#[test]
fn parameter_hints_are_listed_and_checked() {
    let listing = ok(&["modules"]);
    assert!(
        listing.contains("          only when codec = prores"),
        "{listing}"
    );
    assert!(
        listing.contains(
            "options h264_high, h264_high10, h264_high422, h264_high444 only when codec = x264"
        ),
        "{listing}"
    );
    assert!(listing.contains("          typical 14–28"), "{listing}");
    assert!(listing.contains("          0: as it comes"), "{listing}");
    let json: serde_json::Value = serde_json::from_str(&ok(&["modules", "--json"])).unwrap();
    let output = json["modules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["type_id"] == "output.video_file")
        .unwrap();
    let param = |id: &str| {
        output["params"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(param("prores_qscale")["when"], "codec = prores");
    assert_eq!(
        param("prores_qscale")["special"]["label"],
        "from the profile"
    );
    assert_eq!(param("crf")["typical"], serde_json::json!([14.0, 28.0]));
    assert_eq!(param("codec")["key"], true);
    assert_eq!(param("profile")["options"][1]["when"], "codec = x264");

    // A --set that has no effect with the other values is allowed, with a warning.
    let bars = example("bars-x264");
    let out = mrvs(&[
        "validate",
        s(&bars),
        "-o",
        "out.mkv",
        "--set",
        "Output.prores_qscale=5",
        "--set",
        "Output.tune=psnr",
    ]);
    let (stdout, stderr) = text(&out);
    assert!(
        stderr.contains("`prores_qscale` only applies when codec = prores"),
        "{stderr}"
    );
    assert!(
        stderr.contains("`psnr` only applies when codec = x265"),
        "{stderr}"
    );
    assert!(out.status.success(), "{stdout}{stderr}");
}

/// docs/IMPAIRMENTS.md is what `mrvs guide` writes from the modules' help, with every still it
/// links there.
#[test]
fn the_impairment_guide_is_up_to_date() {
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs");
    let stills = docs.join("impairments");
    let written = ok(&["guide", "--stills", stills.to_str().unwrap()]);
    // A Windows checkout may have turned the line ends into CRLF.
    let committed = std::fs::read_to_string(docs.join("IMPAIRMENTS.md"))
        .unwrap()
        .replace("\r\n", "\n");
    assert!(
        written == committed,
        "docs/IMPAIRMENTS.md is out of date: run \
         `mrvs guide --stills docs/impairments > docs/IMPAIRMENTS.md`"
    );
    for line in written.lines().filter(|l| l.starts_with("![")) {
        let file = line
            .rsplit_once("](impairments/")
            .and_then(|(_, f)| f.strip_suffix(')'))
            .unwrap_or_else(|| panic!("a still outside docs/impairments: {line}"));
        assert!(stills.join(file).exists(), "{file} is missing");
    }
    // The guide covers the damage settings, and their presets.
    assert!(written.contains("### Head clog (`clog`)"), "{written}");
    assert!(written.contains("| 0.05 | about every 10 s |"), "{written}");
    assert!(
        written.contains("| Clogging head (`clogged_head`) |"),
        "{written}"
    );
}

#[test]
fn modules_show_the_guide() {
    let vhs = ok(&["modules", "format.vhs"]);
    assert!(
        vhs.contains("          looks like: Bursts of about half a second"),
        "{vhs}"
    );
    assert!(
        vhs.contains("          cause: Oxide shed from the tape"),
        "{vhs}"
    );
    assert!(vhs.contains("            0.05: about every 10 s"), "{vhs}");
    let json: serde_json::Value =
        serde_json::from_str(&ok(&["modules", "format.vhs", "--json"])).unwrap();
    let vhs = &json["modules"][0];
    let clog = vhs["params"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "clog")
        .unwrap();
    assert!(clog["looks_like"].as_str().unwrap().starts_with("Bursts"));
    assert_eq!(
        clog["guide"][1],
        serde_json::json!([0.05, "about every 10 s"])
    );
    assert!(
        vhs["presets"][0]["description"]
            .as_str()
            .unwrap()
            .ends_with('.')
    );
}

/// #142 part 2: `--set NODE.MACRO=LEVEL` sets a macro's parameters, by number or name, in
/// order with the other `--set`s; `mrvs modules` lists the macros.
#[test]
fn set_applies_a_macro_level() {
    let vhs = example("vhs-sp-x264");
    let params = |extra: &[&str]| {
        let mut args = vec!["inspect", s(&vhs)];
        args.extend_from_slice(extra);
        let text = ok(&args);
        let start = text.find("\"VHS\": VHS").expect("the VHS node");
        let block = &text[start..];
        let end = block[1..].find("  #").map_or(block.len(), |e| e + 1);
        block[..end].to_string()
    };
    let level = params(&["--set", "VHS.tape=5"]);
    assert!(level.contains("dropouts = 25  *\n"), "{level}");
    assert!(level.contains("noise = 3  *\n"), "{level}");
    assert_eq!(params(&["--set", "VHS.tape=shedding"]), level, "by name");
    let by_hand = params(&[
        "--set",
        "VHS.dropouts=25",
        "--set",
        "VHS.dropout_length=35",
        "--set",
        "VHS.edge_damage=4",
        "--set",
        "VHS.noise=3",
    ]);
    assert_eq!(by_hand, level, "the same as setting its parameters");
    // A later --set wins.
    let after = params(&["--set", "VHS.tape=5", "--set", "VHS.noise=1"]);
    assert!(
        after.contains("noise = 1\n") && after.contains("dropouts = 25  *\n"),
        "{after}"
    );

    let e = fails(&["inspect", s(&vhs), "--set", "VHS.tape=8"]);
    assert!(e.contains("no level 8"), "{e}");
    let e = fails(&["inspect", s(&vhs), "--set", "VHS.tape=dusty"]);
    assert!(e.contains("takes a level 0 … 7 or its name"), "{e}");
    let e = fails(&["inspect", s(&vhs), "--set", "VHS.tapes=1"]);
    assert!(e.contains("macros: tape, transport, heads"), "{e}");

    let listing = ok(&["modules", "format.vhs"]);
    assert!(
        listing.contains("macros (Simple mode; --set NODE.MACRO=LEVEL):"),
        "{listing}"
    );
    assert!(
        listing.contains("          tape  Tape condition: "),
        "{listing}"
    );
    assert!(listing.contains("              5 Shedding: "), "{listing}");
}
