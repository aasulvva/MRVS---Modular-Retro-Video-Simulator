//! Audio pass-through: A/V sync through a 25 → 29.97 conversion over 10 minutes (acceptance),
//! and the audio codec each container gets.

mod common;

use std::path::Path;

use common::{decode_audio, scratch, ycbcr};
use mrvs_core::Rational;
use mrvs_core::signal::{
    ChromaSiting, CodecId, Colorimetry, FieldOrder, Frame, FrameFormat, Scan, Subsampling,
};
use mrvs_io::{
    AudioSource, Container, EncoderSettings, Input, InputOverrides, Pitch, RawEncoder, VideoCodec,
    VideoTrack, Writer,
};

const RATE: u32 = 16_000;
const SECONDS: u32 = 600;
const PERIOD: u32 = 2; // a flash and a beep every 2 s
const SOURCE_FPS: u64 = 25;

fn x264() -> EncoderSettings {
    EncoderSettings::new(VideoCodec::X264)
        .option("preset", "ultrafast")
        .option("crf", "23")
}

fn grey(format: FrameFormat, level: f32) -> Frame {
    let mut f = Frame::new(format).unwrap();
    f.plane_mut(0).data_mut().fill(level);
    f
}

/// A 10-minute 25 fps source: two white frames and a 5 ms 1 kHz beep every 2 s.
fn make_source(dir: &Path) -> std::path::PathBuf {
    let n = (RATE * SECONDS) as usize;
    let mut audio = vec![0i16; n];
    for k in 0..SECONDS / PERIOD {
        let start = (k * PERIOD * RATE) as usize;
        for i in 0..(RATE / 200) as usize {
            let phase = 2.0 * std::f64::consts::PI * 1000.0 * i as f64 / f64::from(RATE);
            audio[start + i] = (phase.sin() * 16_000.0) as i16;
        }
    }
    let wav = dir.join("beeps.wav");
    common::write_wav(&wav, RATE, &audio);

    let format = ycbcr(64, 48, Subsampling::S420, 8, Scan::Progressive);
    let (dark, light) = (grey(format, 0.1), grey(format, 0.9));
    let path = dir.join("source.mkv");
    let mut w = Writer::create(
        &path,
        Container::Mkv,
        VideoTrack::Encode {
            format,
            settings: x264(),
        },
        Some(AudioSource::copy(&wav)),
    )
    .unwrap();
    let period = PERIOD as u64 * SOURCE_FPS;
    for i in 0..SECONDS as u64 * SOURCE_FPS {
        w.write_frame(if i % period < 2 { &light } else { &dark })
            .unwrap();
    }
    w.finish().unwrap();
    path
}

/// Flash and beep onset times, in seconds on the file's timeline.
fn onsets(path: &Path) -> (Vec<f64>, Vec<f64>) {
    let mut input = Input::open(path, &InputOverrides::default()).unwrap();
    let start = input.start_time().unwrap_or(0.0);
    let fps = input.format().frame_rate.to_f64();
    let mut video = Vec::new();
    let (mut j, mut was_light) = (0u64, false);
    while let Some(frame) = input.next_frame().unwrap() {
        let d = frame.plane(0).data();
        let light = d.iter().sum::<f32>() / d.len() as f32 > 0.5;
        if light && !was_light {
            video.push(start + j as f64 / fps);
        }
        was_light = light;
        j += 1;
    }
    let a = decode_audio(path);
    let mut audio = Vec::new();
    let mut last = f64::NEG_INFINITY;
    for (i, s) in a.samples.iter().enumerate() {
        let t = a.start + i as f64 / f64::from(a.rate);
        if s.abs() > 0.1 && t - last > 0.5 {
            audio.push(t);
            last = t;
        }
    }
    (video, audio)
}

fn check_sync(name: &str, path: &Path, expected: usize) {
    let (video, audio) = onsets(path);
    assert_eq!(video.len(), expected, "{name}: flashes");
    assert_eq!(audio.len(), expected, "{name}: beeps");
    let frame = 1001.0 / 30000.0;
    let worst = video
        .iter()
        .zip(&audio)
        .map(|(v, a)| (v - a).abs())
        .fold(0.0, f64::max);
    assert!(
        worst < frame,
        "{name}: A/V offset reaches {:.1} ms (one frame is {:.1} ms)",
        worst * 1e3,
        frame * 1e3
    );
    // The last flash is still near the start of a 10-minute file's end, not drifting.
    let (v, a) = (video[expected - 1], audio[expected - 1]);
    println!(
        "{name}: worst offset {:.2} ms, last flash {v:.3} s / beep {a:.3} s",
        worst * 1e3
    );
}

/// Acceptance: a 25 → 29.97 conversion keeps A/V sync within one frame over 10 minutes, for a
/// duration-preserving conversion (audio copied) and for a speed-up conform (audio resampled
/// or time-stretched).
#[test]
fn av_sync_25_to_29_97_over_10_minutes() {
    let dir = scratch("av-sync");
    let source = make_source(&dir);
    let flashes = (SECONDS / PERIOD) as usize;
    let ntsc = ycbcr(64, 48, Subsampling::S420, 8, Scan::Progressive);
    let ntsc = FrameFormat {
        frame_rate: Rational::NTSC_FRAME,
        ..ntsc
    };
    let speed = Rational::NTSC_FRAME.to_f64() / SOURCE_FPS as f64;

    // (a) Duration-preserving: output frame j shows source frame ⌊j·25/29.97⌋.
    for (name, container) in [
        ("copy.mkv", Container::Mkv),
        ("copy-aac.mp4", Container::Mp4),
    ] {
        let out = dir.join(name);
        let mut input = Input::open(&source, &InputOverrides::default()).unwrap();
        let mut w = Writer::create(
            &out,
            container,
            VideoTrack::Encode {
                format: ntsc,
                settings: x264(),
            },
            Some(AudioSource::copy(&source)),
        )
        .unwrap();
        let mut current = input.next_frame().unwrap().unwrap();
        let mut index = 0u64;
        for j in 0u64.. {
            let want = j * 25 * 1001 / 30000;
            while index < want {
                match input.next_frame().unwrap() {
                    Some(f) => current = f,
                    None => break,
                }
                index += 1;
            }
            if index < want {
                break;
            }
            let mut f = Frame::new(ntsc).unwrap();
            f.plane_mut(0)
                .data_mut()
                .copy_from_slice(current.plane(0).data());
            w.write_frame(&f).unwrap();
        }
        w.finish().unwrap();
        check_sync(name, &out, flashes);
        if container == Container::Mp4 {
            assert_eq!(decode_audio(&out).codec, "aac");
        }
    }

    // (b), (c) Conform: every frame kept and played at 29.97; audio sped up to match.
    for (name, pitch) in [
        ("shift.mkv", Pitch::Shift),
        ("stretch.mkv", Pitch::Preserve),
    ] {
        let out = dir.join(name);
        let mut input = Input::open(&source, &InputOverrides::default()).unwrap();
        let mut w = Writer::create(
            &out,
            Container::Mkv,
            VideoTrack::Encode {
                format: ntsc,
                settings: x264(),
            },
            Some(AudioSource::conform(&source, speed, pitch)),
        )
        .unwrap();
        while let Some(frame) = input.next_frame().unwrap() {
            let mut f = Frame::new(ntsc).unwrap();
            f.plane_mut(0)
                .data_mut()
                .copy_from_slice(frame.plane(0).data());
            w.write_frame(&f).unwrap();
        }
        w.finish().unwrap();
        check_sync(name, &out, flashes);
        let audio = decode_audio(&out);
        assert_eq!((audio.codec.as_str(), audio.rate), ("pcm_s16le", RATE));
    }
}

/// Containers with fixed audio formats get them: DV 48 kHz stereo PCM, VOB AC-3, MPEG-TS MP2,
/// MXF 24-bit PCM at 48 kHz; MOV and MKV take the source's PCM as it is.
#[test]
fn containers_get_their_audio_codecs() {
    let dir = scratch("audio-codecs");
    let wav = dir.join("tone.wav");
    let tone: Vec<i16> = (0..RATE * 2)
        .map(|i| ((f64::from(i) * 0.3).sin() * 8000.0) as i16)
        .collect();
    common::write_wav(&wav, RATE, &tone);

    let dv = FrameFormat {
        colorimetry: Colorimetry::Bt601_625,
        siting: ChromaSiting::DvPal420,
        par: Rational::new(59, 54),
        ..ycbcr(
            720,
            576,
            Subsampling::S420,
            8,
            Scan::Interlaced(FieldOrder::Bff),
        )
    };
    let mpeg2 = FrameFormat {
        siting: ChromaSiting::Left,
        ..dv
    };
    type Case<'a> = (
        Container,
        CodecId,
        FrameFormat,
        &'a str,
        u32,
        &'a [(&'a str, &'a str)],
    );
    let cases: [Case; 4] = [
        (
            Container::Dv,
            CodecId::DvVideo,
            dv,
            "pcm_s16le",
            48_000,
            &[],
        ),
        (
            Container::Vob,
            CodecId::Mpeg2Video,
            mpeg2,
            "ac3",
            48_000,
            &[("b", "6M")],
        ),
        (
            Container::MpegTs,
            CodecId::Mpeg2Video,
            mpeg2,
            "mp2",
            RATE,
            &[("b", "6M")],
        ),
        (
            Container::Mxf,
            CodecId::Mpeg2Video,
            mpeg2,
            "pcm_s24le",
            48_000,
            &[("b", "6M")],
        ),
    ];
    for (container, codec, format, audio_codec, rate, options) in cases {
        let options: Vec<(String, String)> = options
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let mut enc = RawEncoder::new(codec, &format, &options).unwrap();
        let path = dir.join(format!("out.{}", container.extension()));
        let mut w = Writer::create(
            &path,
            container,
            VideoTrack::Raw(enc.info().clone()),
            Some(AudioSource::copy(&wav)),
        )
        .unwrap();
        let frame = Frame::new(format).unwrap();
        for _ in 0..25 {
            for p in enc.encode(&frame).unwrap() {
                w.write_packet(&p).unwrap();
            }
        }
        for p in enc.finish().unwrap() {
            w.write_packet(&p).unwrap();
        }
        w.finish().unwrap();
        let audio = decode_audio(&path);
        assert_eq!(
            (audio.codec.as_str(), audio.rate),
            (audio_codec, rate),
            "{container:?}"
        );
        // One second of video: about one second of audio, cut at the end of the video.
        let secs = audio.samples.len() as f64 / f64::from(audio.rate);
        assert!(
            (0.9..1.2).contains(&secs),
            "{container:?}: {secs} s of audio"
        );
    }
    for container in [Container::Mov, Container::Mkv] {
        let path = dir.join(format!("pcm.{}", container.extension()));
        let format = ycbcr(64, 48, Subsampling::S420, 8, Scan::Progressive);
        let mut w = Writer::create(
            &path,
            container,
            VideoTrack::Encode {
                format,
                settings: x264(),
            },
            Some(AudioSource::copy(&wav)),
        )
        .unwrap();
        for _ in 0..25 {
            w.write_frame(&Frame::new(format).unwrap()).unwrap();
        }
        w.finish().unwrap();
        let audio = decode_audio(&path);
        assert_eq!((audio.codec.as_str(), audio.rate), ("pcm_s16le", RATE));
        // Copied packets are cut whole: the last one starts before the end of the video.
        let n = audio.samples.len();
        assert!(
            (16_000..16_000 + 4096).contains(&n),
            "{container:?}: {n} samples"
        );
    }
}
