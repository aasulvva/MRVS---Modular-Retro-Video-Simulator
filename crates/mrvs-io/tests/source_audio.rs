//! The file sources' audio output (#95): the file's audio in blocks, one per unit of video, bit
//! for bit when nothing has to change, converted and downmixed when asked, and numbered as the
//! video is in a ranged or sped-up run.

mod common;

use std::path::{Path, PathBuf};

use common::{scratch, write_wav_pcm, ycbcr};
use mrvs_core::Rational;
use mrvs_core::graph::{Graph, NodeId};
use mrvs_core::module::{ParamValue, Registry, TimeRange};
use mrvs_core::signal::{
    Alignment, AnalogAudioFormat, AudioBlock, ChannelLayout, DigitalAudioFormat, Frame, Scan,
    Signal, SignalKind, Subsampling,
};
use mrvs_io::{AudioSource, Container, EncoderSettings, VideoTrack, Writer};
use mrvs_measure::{GraphCapture, capture_port};

fn registry() -> Registry {
    let mut r = mrvs_measure::test_registry();
    mrvs_io::modules::register(&mut r).unwrap();
    r
}

/// Two channels of pseudo-random `bits`-bit codes, interleaved: different on each side.
fn noise(len: usize, bits: u32) -> Vec<i32> {
    let mut x = 0x1234_5678u32;
    let half = 1i64 << (bits - 1);
    (0..2 * len)
        .map(|_| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((i64::from(x) % (2 * half)) - half) as i32
        })
        .collect()
}

/// A clip of `frames` frames at `fps`, with `wav` copied in as its audio (or none).
fn clip(dir: &Path, name: &str, fps: Rational, frames: u64, wav: Option<&Path>) -> PathBuf {
    let path = dir.join(name);
    let format = mrvs_core::signal::FrameFormat {
        frame_rate: fps,
        ..ycbcr(64, 48, Subsampling::S420, 8, Scan::Progressive)
    };
    let video = VideoTrack::Encode {
        format,
        settings: EncoderSettings::new(mrvs_io::VideoCodec::X264).option("preset", "ultrafast"),
    };
    let container = if name.ends_with(".mp4") {
        Container::Mp4
    } else {
        Container::Mkv
    };
    let mut w = Writer::create(&path, container, video, wav.map(AudioSource::copy)).unwrap();
    for _ in 0..frames {
        w.write_frame(&Frame::new(format).unwrap()).unwrap();
    }
    w.finish().unwrap();
    path
}

/// A source of `type_id` reading `file`, with `params`.
fn source(
    r: &Registry,
    type_id: &str,
    file: &Path,
    params: &[(&str, ParamValue)],
) -> (Graph, NodeId) {
    let mut values = vec![("path", ParamValue::Path(file.to_str().unwrap().into()))];
    values.extend(params.iter().cloned());
    let mut g = Graph::new();
    let node = g.add_node(
        type_id,
        "Source",
        r.params_for(type_id, None, &values).unwrap(),
    );
    (g, node)
}

fn blocks(c: &GraphCapture) -> Vec<&AudioBlock<DigitalAudioFormat>> {
    c.digital_audio()
}

fn e(id: &str) -> ParamValue {
    ParamValue::Enum(id.into())
}

/// 16- and 24-bit PCM at 48 kHz comes through bit for bit, a block per frame.
#[test]
fn pcm_comes_through_bit_exact() {
    let dir = scratch("source-audio-pcm");
    let r = registry();
    for bits in [16u32, 24] {
        let codes = noise(48_000 * 2, bits);
        let wav = dir.join(format!("noise{bits}.wav"));
        write_wav_pcm(&wav, 48_000, 2, bits as u16, &codes);
        let file = clip(
            &dir,
            &format!("pcm{bits}.mkv"),
            Rational::integer(25),
            50,
            Some(&wav),
        );
        let (g, node) = source(&r, "input.digital_video", &file, &[]);
        let c = capture_port(&r, g, node, 1, SignalKind::DigitalAudio, None);
        let b = blocks(&c);
        assert_eq!(b.len(), 50, "{bits}-bit");
        let format = *b[0].format();
        assert_eq!(format.bits, bits as u8);
        assert_eq!(format.clock.block_rate, Rational::integer(25));
        let scale = (1i64 << (bits - 1)) as f32;
        for (k, block) in b.iter().enumerate() {
            assert_eq!(
                (block.block_index(), block.first_sample()),
                (k as u64, 1920 * k as u64)
            );
            for c in 0..2 {
                for (i, v) in block.channel(c).iter().enumerate() {
                    let code = codes[2 * (1920 * k + i) + c];
                    assert_eq!(
                        *v,
                        code as f32 / scale,
                        "{bits}-bit block {k} ch {c} sample {i}"
                    );
                }
            }
        }
    }
}

/// 44.1 kHz mono comes out as 48 kHz stereo, both sides the same tone; mono asked for, one channel.
#[test]
fn rate_and_channels_are_converted() {
    let dir = scratch("source-audio-convert");
    let r = registry();
    let tone: Vec<i32> = (0..44_100 * 2)
        .map(|n| (12_000.0 * (std::f64::consts::TAU * 1000.0 * n as f64 / 44_100.0).sin()) as i32)
        .collect();
    let wav = dir.join("tone.wav");
    write_wav_pcm(&wav, 44_100, 1, 16, &tone);
    let file = clip(&dir, "tone.mkv", Rational::integer(25), 50, Some(&wav));
    let (g, node) = source(&r, "input.digital_video", &file, &[]);
    let c = capture_port(&r, g, node, 1, SignalKind::DigitalAudio, None);
    let b = blocks(&c);
    assert_eq!(b[0].format().clock.sample_rate, 48_000);
    assert_eq!(b[0].len(), 1920);
    // The middle second against the ideal tone at 48 kHz.
    let (mut err, mut sig) = (0.0f64, 0.0f64);
    for block in &b[12..37] {
        assert_eq!(block.channel(0), block.channel(1));
        for (i, v) in block.channel(0).iter().enumerate() {
            let t = (block.first_sample() + i as u64) as f64 / 48_000.0;
            let want = 12_000.0 / 32_768.0 * (std::f64::consts::TAU * 1000.0 * t).sin();
            err += (f64::from(*v) - want).powi(2);
            sig += want * want;
        }
    }
    let snr = 10.0 * (sig / err).log10();
    assert!(snr > 80.0, "{snr} dB");

    let (g, node) = source(
        &r,
        "input.digital_video",
        &file,
        &[("audio_channels", e("mono")), ("audio_rate", e("source"))],
    );
    let c = capture_port(&r, g, node, 1, SignalKind::DigitalAudio, None);
    let b = blocks(&c);
    let clock = b[0].format().clock;
    assert_eq!(
        (clock.sample_rate, clock.layout),
        (44_100, ChannelLayout::Mono)
    );
    assert_eq!(b[1].channel(0)[5], tone[1764 + 5] as f32 / 32_768.0);
}

/// A ranged run's blocks are numbered, and hold the samples, as in the whole run; the analog
/// source's blocks are its fields'.
#[test]
fn blocks_keep_their_place() {
    let dir = scratch("source-audio-range");
    let r = registry();
    let codes = noise(48_000 * 3, 16);
    let wav = dir.join("noise.wav");
    write_wav_pcm(&wav, 48_000, 2, 16, &codes);
    let file = clip(&dir, "clip.mkv", Rational::integer(25), 75, Some(&wav));
    let range = Some(TimeRange {
        start: 1.0,
        end: Some(2.0),
    });
    let (g, node) = source(&r, "input.digital_video", &file, &[]);
    let c = capture_port(&r, g, node, 1, SignalKind::DigitalAudio, range);
    let b = blocks(&c);
    assert_eq!(b.len(), 25);
    assert_eq!((b[0].block_index(), b[0].first_sample()), (25, 48_000));
    assert_eq!(
        b[0].channel(1)[7],
        codes[2 * (48_000 + 7) + 1] as f32 / 32_768.0
    );

    let (g, node) = source(&r, "input.analog_video", &file, &[("raster", e("576i"))]);
    let c = capture_port(&r, g, node, 1, SignalKind::AnalogAudio, range);
    let b = c.analog_audio();
    assert_eq!(b.len(), 50);
    assert_eq!(b[0].format().clock.block_rate, Rational::integer(50));
    assert_eq!((b[0].block_index(), b[0].first_sample()), (50, 48_000));
    assert_eq!(b[3].len(), 960);
    assert_eq!(
        b[3].channel(0)[0],
        volts(codes[2 * (48_000 + 3 * 960)], Alignment::Consumer)
    );
}

/// 16-bit code `code` in volts at `alignment`, as an Audio DAC puts it out.
fn volts(code: i32, alignment: Alignment) -> f32 {
    (f64::from(code as f32 / 32_768.0) * alignment.full_scale_peak_volts()) as f32
}

/// The analog source's audio is the player's line output: the file's samples in volts at its
/// alignment (Consumer unless set), tagged with it, as an Audio DAC would make them.
#[test]
fn analog_source_audio_is_in_volts_at_its_alignment() {
    let dir = scratch("source-audio-analog");
    let r = registry();
    let codes = noise(48_000, 16);
    let wav = dir.join("noise.wav");
    write_wav_pcm(&wav, 48_000, 2, 16, &codes);
    let file = clip(&dir, "clip.mkv", Rational::integer(25), 25, Some(&wav));
    for (setting, alignment) in [
        (None, Alignment::Consumer),
        (Some("ebu_r68"), Alignment::EbuR68),
    ] {
        let mut params = vec![("raster", e("576i"))];
        params.extend(setting.map(|id| ("audio_alignment", e(id))));
        let (g, node) = source(&r, "input.analog_video", &file, &params);
        let c = capture_port(&r, g, node, 1, SignalKind::AnalogAudio, None);
        let b = c.analog_audio();
        assert_eq!(b.len(), 50, "{alignment:?}");
        let format: AnalogAudioFormat = *b[0].format();
        assert_eq!(format.alignment, Some(alignment));
        assert_eq!(format.clock.block_rate, Rational::integer(50));
        let samples: Vec<f32> = b.iter().flat_map(|b| b.channel(1).to_vec()).collect();
        assert_eq!(samples.len(), 48_000);
        for (i, s) in samples.iter().enumerate() {
            assert_eq!(
                *s,
                volts(codes[2 * i + 1], alignment),
                "{alignment:?} sample {i}"
            );
        }
    }
}

/// Sped up 24 → 25, every frame is kept and the audio is cut at the film's rate (2000 samples a
/// frame), ready to be conformed.
#[test]
fn speed_keeps_every_frame_and_the_audio_timing() {
    let dir = scratch("source-audio-speed");
    let r = registry();
    let codes = noise(48_000 * 2, 16);
    let wav = dir.join("noise.wav");
    write_wav_pcm(&wav, 48_000, 2, 16, &codes);
    let file = clip(&dir, "film.mkv", Rational::integer(24), 48, Some(&wav));
    let params = [("raster", e("576i")), ("rate_conversion", e("speed"))];
    let (g, node) = source(&r, "input.digital_video", &file, &params);
    let video = capture_port(&r, g.clone(), node, 0, SignalKind::DigitalVideo, None);
    assert_eq!(video.units.len(), 48);
    let c = capture_port(&r, g, node, 1, SignalKind::DigitalAudio, None);
    let b = blocks(&c);
    assert_eq!(b.len(), 48);
    assert_eq!(b[0].format().clock.block_rate, Rational::integer(24));
    assert_eq!((b[7].first_sample(), b[7].len()), (14_000, 2000));
    // A range is in the output's time: from 1 s at 25 fps is frame 25.
    let range = Some(TimeRange {
        start: 1.0,
        end: None,
    });
    let (g, node) = source(&r, "input.digital_video", &file, &params);
    let c = capture_port(&r, g, node, 1, SignalKind::DigitalAudio, range);
    let b = blocks(&c);
    assert_eq!(b.len(), 23);
    assert_eq!((b[0].block_index(), b[0].first_sample()), (25, 50_000));
}

/// A file without audio gives silence (and says so) when the audio is taken, nothing when not.
#[test]
fn no_audio_is_silence_with_a_notice() {
    let dir = scratch("source-audio-none");
    let r = registry();
    let file = clip(&dir, "silent.mkv", Rational::integer(25), 10, None);
    let (g, node) = source(&r, "input.digital_video", &file, &[]);
    let c = capture_port(&r, g.clone(), node, 1, SignalKind::DigitalAudio, None);
    let b = blocks(&c);
    assert_eq!(b.len(), 10);
    assert!(b.iter().all(|b| b.channel(0).iter().all(|v| *v == 0.0)));
    // Only the video taken: no audio units, no notice.
    let video = capture_port(&r, g, node, 0, SignalKind::DigitalVideo, None);
    assert!(
        video
            .units
            .iter()
            .all(|u| matches!(**u, Signal::DigitalVideo(_)))
    );
    let mut module = (r.get("input.digital_video").unwrap().factory)(
        &r.params_for(
            "input.digital_video",
            None,
            &[("path", ParamValue::Path(file.to_str().unwrap().into()))],
        )
        .unwrap(),
    )
    .unwrap();
    module.connect(&mrvs_core::module::Connections {
        inputs: vec![],
        outputs: vec![true, true],
    });
    module.configure(&[]).unwrap();
    assert!(
        module.notices()[0].contains("has no audio"),
        "{:?}",
        module.notices()
    );
}

/// AAC decodes, its beep where it was put.
#[test]
fn aac_decodes_in_time() {
    let dir = scratch("source-audio-aac");
    let r = registry();
    let mut codes = vec![0i32; 48_000 * 2 * 2];
    for i in 0..480 {
        let v = (16_000.0 * (std::f64::consts::TAU * 1000.0 * i as f64 / 48_000.0).sin()) as i32;
        codes[2 * (48_000 + i)] = v;
        codes[2 * (48_000 + i) + 1] = v;
    }
    let wav = dir.join("beep.wav");
    write_wav_pcm(&wav, 48_000, 2, 16, &codes);
    let file = clip(&dir, "beep.mp4", Rational::integer(25), 50, Some(&wav));
    let (g, node) = source(&r, "input.digital_video", &file, &[]);
    let c = capture_port(&r, g, node, 1, SignalKind::DigitalAudio, None);
    let b = blocks(&c);
    assert_eq!(b[0].format().bits, 24);
    let onset = b
        .iter()
        .flat_map(|b| {
            let first = b.first_sample();
            b.channel(0)
                .iter()
                .enumerate()
                .map(move |(i, v)| (first + i as u64, *v))
        })
        .find(|(_, v)| v.abs() > 0.1)
        .map(|(n, _)| n)
        .expect("the beep");
    // The first peak above 0.1 comes a few samples into the beep.
    assert!((48_000..48_000 + 48).contains(&onset), "{onset}");
}
