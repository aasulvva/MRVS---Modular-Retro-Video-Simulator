//! `output.raw_digital` (#128): the source's audio in the file or in a `.mka` sidecar, in sync,
//! copied untouched where asked, and repackaging that keeps every coded picture. The format
//! modules live in `mrvs-digital` (whose tests check the `.dv` and `.vob` files themselves), so
//! here a test module encodes MPEG-2 with [`RawEncoder`] to feed the output.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::{decode_audio, scratch, ycbcr};
use ffmpeg_the_third as ffmpeg;
use mrvs_core::graph::{BuildOptions, Graph, RunOptions};
use mrvs_core::module::{
    Category, Context, Module, ModuleDescriptor, ModuleError, Outputs, ParamValue, Params,
    PortSpec, Ports, Registry, TimeRange,
};
use mrvs_core::signal::Subsampling;
use mrvs_core::signal::{CodecId, Frame, FrameFormat, Scan, Signal, SignalFormat, SignalKind};
use mrvs_io::modules::raw_output::TYPE_ID as RAW_OUT;
use mrvs_io::{
    AudioSource, Container, EncoderSettings, Input, InputOverrides, RawEncoder, VideoCodec,
    VideoTrack, Writer,
};

const ENCODE: &str = "test.mpeg2_encode";
const RATE: u32 = 16_000;

/// `[DIGITAL-VIDEO]` → MPEG-2 `[RAW-VIDEO]`, as a DVD's encoder would (GOPs of 12, B-frames).
struct Mpeg2Encode {
    encoder: Option<RawEncoder>,
}

fn encode_descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: ENCODE,
        name: "MPEG-2 encode (test)",
        category: Category::Format,
        description: "Encodes frames as MPEG-2 packets.",
        params: vec![],
        presets: vec![],
        macros: Vec::new(),
        factory: |_: &Params| -> Result<Box<dyn Module>, ModuleError> {
            Ok(Box::new(Mpeg2Encode { encoder: None }))
        },
    }
}

impl Mpeg2Encode {
    fn emit(packets: Vec<mrvs_core::signal::RawPacket>, out: &mut Outputs) {
        for p in packets {
            out.push(0, Signal::RawVideo(p));
        }
    }
}

impl Module for Mpeg2Encode {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("video", SignalKind::DigitalVideo)],
            outputs: vec![PortSpec::new("stream", SignalKind::RawVideo)],
        }
    }

    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let [SignalFormat::DigitalVideo(format)] = inputs else {
            return Err(ModuleError::InvalidInput(
                "one [DIGITAL-VIDEO] input".into(),
            ));
        };
        let options: Vec<(String, String)> = [("b", "4000000"), ("g", "12"), ("bf", "2")]
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let encoder = RawEncoder::new(CodecId::Mpeg2Video, format, &options)?;
        let info = encoder.info().clone();
        self.encoder = Some(encoder);
        Ok(vec![SignalFormat::RawVideo(info)])
    }

    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        _: &Context,
    ) -> Result<(), ModuleError> {
        let Signal::DigitalVideo(frame) = &*input else {
            return Err(ModuleError::InvalidInput("a frame".into()));
        };
        let packets = self.encoder.as_mut().expect("configured").encode(frame)?;
        Mpeg2Encode::emit(packets, out);
        Ok(())
    }

    fn finish(&mut self, out: &mut Outputs, _: &Context) -> Result<(), ModuleError> {
        let packets = self.encoder.as_mut().expect("configured").finish()?;
        Mpeg2Encode::emit(packets, out);
        Ok(())
    }
}

fn registry() -> Registry {
    let mut r = Registry::new();
    mrvs_io::modules::register(&mut r).unwrap();
    r.register(encode_descriptor()).unwrap();
    r
}

fn grey(format: FrameFormat, level: f32) -> Frame {
    let mut f = Frame::new(format).unwrap();
    f.plane_mut(0).data_mut().fill(level);
    f
}

/// A 6 s 25 fps source with two white frames and a beep every 2 s (at 0, 2 and 4 s), its audio
/// in `container` (MP2 in .m2t, AAC in .mp4, PCM in .mkv), or none.
fn clip(dir: &Path, container: Container, audio: bool) -> PathBuf {
    let mut samples = vec![0i16; (RATE * 6) as usize];
    for k in 0..3 {
        let start = (k * 2 * RATE) as usize;
        for i in 0..(RATE / 200) as usize {
            let phase = 2.0 * std::f64::consts::PI * 1000.0 * i as f64 / f64::from(RATE);
            samples[start + i] = (phase.sin() * 16_000.0) as i16;
        }
    }
    let wav = dir.join("beeps.wav");
    common::write_wav(&wav, RATE, &samples);
    let format = ycbcr(352, 288, Subsampling::S420, 8, Scan::Progressive);
    let name = if audio { "clip" } else { "silent" };
    let path = dir.join(format!("{name}.{}", container.extension()));
    let video = VideoTrack::Encode {
        format,
        settings: EncoderSettings::new(VideoCodec::X264).option("preset", "ultrafast"),
    };
    let mut w = Writer::create(
        &path,
        container,
        video,
        audio.then(|| AudioSource::copy(&wav)),
    )
    .unwrap();
    for i in 0..150u64 {
        let light = i % 50 < 2;
        w.write_frame(&grey(format, if light { 0.9 } else { 0.1 }))
            .unwrap();
    }
    w.finish().unwrap();
    path
}

/// Source → MPEG-2 encode → one Raw Digital Output per `(path, audio)`.
fn render(source: &Path, outputs: &[(&Path, &str, &str)], range: Option<TimeRange>) {
    let r = registry();
    let path = |p: &Path| ParamValue::Path(p.to_str().unwrap().into());
    let e = |s: &str| ParamValue::Enum(s.into());
    let mut g = Graph::new();
    let src = g.add_node(
        "input.digital_video",
        "Source",
        r.params_for("input.digital_video", None, &[("path", path(source))])
            .unwrap(),
    );
    let enc = g.add_node(ENCODE, "Encode", r.params_for(ENCODE, None, &[]).unwrap());
    g.connect(src, 0, enc, 0).unwrap();
    for (i, (out, container, audio)) in outputs.iter().enumerate() {
        let params = r
            .params_for(
                RAW_OUT,
                None,
                &[
                    ("path", path(out)),
                    ("container", e(container)),
                    ("audio", e(audio)),
                ],
            )
            .unwrap();
        let node = g.add_node(RAW_OUT, &format!("Raw {i}"), params);
        g.connect(enc, 0, node, 0).unwrap();
    }
    let pipeline = g
        .build_with(
            &r,
            &BuildOptions {
                range,
                ..BuildOptions::default()
            },
        )
        .unwrap();
    pipeline.run(&RunOptions::default()).unwrap();
}

/// An audio packet's payload and pts in seconds.
type Packet = (Vec<u8>, f64);

/// The best audio stream's codec name and packets, or `None`.
fn audio_packets(path: &Path) -> Option<(String, Vec<Packet>)> {
    mrvs_io::init().unwrap();
    let mut ictx = ffmpeg::format::input(path).unwrap();
    let stream = ictx.streams().best(ffmpeg::media::Type::Audio)?;
    let (index, tb) = (stream.index(), stream.time_base());
    let codec = ffmpeg::decoder::find(stream.parameters().id())
        .unwrap()
        .name()
        .to_string();
    let mut packets = Vec::new();
    let mut packet = ffmpeg::Packet::empty();
    while packet.read(&mut ictx).is_ok() {
        if packet.stream() == index {
            let t = packet.pts().map_or(0.0, |p| f64::from(tb) * p as f64);
            packets.push((packet.data().unwrap_or_default().to_vec(), t));
        }
    }
    Some((codec, packets))
}

/// Flash onsets in `video` and beep onsets in `audio` (by default the same file), each in
/// seconds from the video's first frame.
fn onsets(video: &Path, audio: Option<&Path>) -> (Vec<f64>, Vec<f64>) {
    let mut input = Input::open(video, &InputOverrides::default()).unwrap();
    let start = input.start_time().unwrap_or(0.0);
    let fps = input.format().frame_rate.to_f64();
    let (mut flashes, mut j, mut was_light) = (Vec::new(), 0u64, false);
    while let Some(frame) = input.next_frame().unwrap() {
        let d = frame.plane(0).data();
        let light = d.iter().sum::<f32>() / d.len() as f32 > 0.5;
        if light && !was_light {
            flashes.push(j as f64 / fps);
        }
        was_light = light;
        j += 1;
    }
    // A sidecar's timestamps count from the video's first frame already.
    let (a, origin) = match audio {
        Some(path) => (decode_audio(path), 0.0),
        None => (decode_audio(video), start),
    };
    let (mut beeps, mut last) = (Vec::new(), f64::NEG_INFINITY);
    for (i, s) in a.samples.iter().enumerate() {
        let t = a.start - origin + i as f64 / f64::from(a.rate);
        if s.abs() > 0.1 && t - last > 0.5 {
            beeps.push(t);
            last = t;
        }
    }
    (flashes, beeps)
}

fn assert_in_sync(what: &str, (flashes, beeps): (Vec<f64>, Vec<f64>), first: f64) {
    // The flashes at 2 and 4 s of the source.
    assert_eq!(flashes.len(), 2, "{what}: flashes {flashes:?}");
    assert_eq!(beeps.len(), 2, "{what}: beeps {beeps:?}");
    for ((v, a), source) in flashes.iter().zip(&beeps).zip([2.0, 4.0]) {
        assert!((v - (source - first)).abs() < 1e-6, "{what}: flash at {v}");
        assert!((v - a).abs() < 0.04, "{what}: flash {v} s, beep {a} s");
    }
}

#[test]
fn audio_passes_into_a_vob_in_sync() {
    // Acceptance: MP2 is copied into the VOB untouched, AAC is converted to AC-3, and both stay
    // in sync through a range that skips the first second.
    let dir = scratch("raw-out-vob");
    let range = Some(TimeRange {
        start: 1.0,
        end: None,
    });
    for (container, codec) in [(Container::MpegTs, "mp2"), (Container::Mp4, "ac3")] {
        let source = clip(&dir, container, true);
        let out = dir.join(format!("from-{}.vob", container.extension()));
        render(&source, &[(&out, "native", "file")], range);
        let (got, _) = audio_packets(&out).expect("audio in the VOB");
        assert_eq!(got, codec, "{container:?}");
        assert_in_sync(&format!("{container:?}"), onsets(&out, None), 1.0);
        let vob = std::fs::read(&out).unwrap();
        assert_eq!(vob.len() % 2048, 0, "whole sectors");
        assert!(
            !dir.join(format!("from-{}.mka", container.extension()))
                .exists()
        );
    }
}

#[test]
fn a_sidecar_holds_the_source_packets_unchanged() {
    // Acceptance: the .mka holds the source's AAC packets as they are, over the rendered range,
    // and lines up with the video file.
    let dir = scratch("raw-out-sidecar");
    let source = clip(&dir, Container::Mp4, true);
    let out = dir.join("disc.vob");
    let range = Some(TimeRange {
        start: 1.0,
        end: Some(5.0),
    });
    render(&source, &[(&out, "native", "sidecar")], range);
    assert!(audio_packets(&out).is_none(), "no audio in the VOB");
    let mka = dir.join("disc.mka");
    let (codec, side) = audio_packets(&mka).expect("a sidecar");
    let (source_codec, all) = audio_packets(&source).unwrap();
    assert_eq!((codec.as_str(), source_codec.as_str()), ("aac", "aac"));
    // A contiguous run of the source's packets, byte for byte, from the first one at or after
    // the range's start (the source video starts at 0).
    let first = all.iter().position(|(_, t)| *t >= 1.0 - 1e-9).unwrap();
    for (k, (data, t)) in side.iter().enumerate() {
        assert_eq!(*data, all[first + k].0, "packet {k}");
        assert!(
            (t - (all[first + k].1 - 1.0)).abs() < 1e-3,
            "packet {k} at {t}"
        );
    }
    assert!(
        side[0].1.abs() < 0.03,
        "starts with the video: {}",
        side[0].1
    );
    let end = side.last().unwrap().1;
    assert!((3.9..4.0).contains(&end), "cut where the video ends: {end}");
    assert_in_sync("sidecar", onsets(&out, Some(&mka)), 1.0);
}

#[test]
fn audio_goes_beside_what_cant_carry_it() {
    let dir = scratch("raw-out-beside");
    // An .m2v takes no audio, so "in the file" writes a sidecar (the source's PCM, copied).
    let pcm = clip(&dir, Container::Mkv, true);
    let m2v = dir.join("video.m2v");
    render(&pcm, &[(&m2v, "native", "file")], None);
    let (codec, _) = audio_packets(&dir.join("video.mka")).expect("a sidecar");
    assert_eq!(codec, "pcm_s16le");
    // Acceptance: never converted, AAC can't go in a VOB, so it goes to a sidecar, not AC-3;
    // MP2 can, so it's copied in.
    let aac = clip(&dir, Container::Mp4, true);
    let vob = dir.join("aac.vob");
    render(&aac, &[(&vob, "native", "never_convert")], None);
    assert!(audio_packets(&vob).is_none());
    assert_eq!(audio_packets(&dir.join("aac.mka")).unwrap().0, "aac");
    let mp2 = clip(&dir, Container::MpegTs, true);
    let vob = dir.join("mp2.vob");
    render(&mp2, &[(&vob, "native", "never_convert")], None);
    assert_eq!(audio_packets(&vob).unwrap().0, "mp2");
    assert!(!dir.join("mp2.mka").exists());
    // None writes video only; a source without audio writes no sidecar.
    let none = dir.join("none.vob");
    render(&mp2, &[(&none, "native", "none")], None);
    assert!(audio_packets(&none).is_none());
    let silent = clip(&dir, Container::Mkv, false);
    let quiet = dir.join("quiet.vob");
    render(&silent, &[(&quiet, "native", "sidecar")], None);
    assert!(quiet.exists());
    assert!(!dir.join("quiet.mka").exists());
}

#[test]
fn repackaging_keeps_every_picture() {
    // Acceptance: the same packets in Matroska decode to the same pictures as the VOB, with the
    // source audio copied untouched beside them.
    let dir = scratch("raw-out-mkv");
    let source = clip(&dir, Container::Mp4, true);
    let (vob, mkv, named) = (
        dir.join("disc.vob"),
        dir.join("disc.mkv"),
        dir.join("forced.bin"),
    );
    render(
        &source,
        &[
            (&vob, "native", "none"),
            (&mkv, "native", "file"),
            (&named, "mkv", "none"),
        ],
        None,
    );
    let read = |p: &Path| {
        let mut input = Input::open(p, &InputOverrides::default()).unwrap();
        let mut frames = Vec::new();
        while let Some(f) = input.next_frame().unwrap() {
            frames.push(f);
        }
        frames
    };
    let (a, b) = (read(&vob), read(&mkv));
    assert_eq!(a.len(), 150);
    assert_eq!(a.len(), b.len());
    for (i, (a, b)) in a.iter().zip(&b).enumerate() {
        for p in 0..3 {
            assert_eq!(a.plane(p).data(), b.plane(p).data(), "frame {i} plane {p}");
        }
    }
    let (codec, packets) = audio_packets(&mkv).unwrap();
    let (_, all) = audio_packets(&source).unwrap();
    assert_eq!(codec, "aac");
    // Every source packet from the video's start on (AAC's priming packet is before it).
    let from_start: Vec<_> = all.iter().filter(|(_, t)| *t >= 0.0).collect();
    assert_eq!(packets.len(), from_start.len());
    assert!(packets.iter().zip(from_start).all(|(x, y)| *x == *y));
    // The `container` parameter wins over the extension.
    assert_eq!(read(&named).len(), 150);
    let mut head = [0u8; 4];
    std::io::Read::read_exact(&mut std::fs::File::open(&named).unwrap(), &mut head).unwrap();
    assert_eq!(head, [0x1A, 0x45, 0xDF, 0xA3], "an EBML header");
}

#[test]
fn bad_outputs_fail_before_writing() {
    let dir = scratch("raw-out-refuse");
    let (loud, silent) = (
        clip(&dir, Container::Mkv, true),
        clip(&dir, Container::Mkv, false),
    );
    let r = registry();
    let path = |p: &Path| ParamValue::Path(p.to_str().unwrap().into());
    let e = |s: &str| ParamValue::Enum(s.into());
    let pipeline = |source: &Path, out: &Path, container: &str, audio: &str| {
        let mut g = Graph::new();
        let src = g.add_node(
            "input.digital_video",
            "Source",
            r.params_for("input.digital_video", None, &[("path", path(source))])
                .unwrap(),
        );
        let enc = g.add_node(ENCODE, "Encode", r.params_for(ENCODE, None, &[]).unwrap());
        let params = r
            .params_for(
                RAW_OUT,
                None,
                &[
                    ("path", path(out)),
                    ("container", e(container)),
                    ("audio", e(audio)),
                ],
            )
            .unwrap();
        let o = g.add_node(RAW_OUT, "Raw", params);
        g.connect(src, 0, enc, 0).unwrap();
        g.connect(enc, 0, o, 0).unwrap();
        g.build(&r)
    };
    let build =
        |out: &Path, container: &str, audio: &str| match pipeline(&loud, out, container, audio) {
            Ok(_) => panic!("{} was accepted", out.display()),
            Err(e) => e.to_string(),
        };
    let mov = dir.join("x.mov");
    assert_eq!(
        build(&mov, "native", "file"),
        "node \"Raw\": unsupported: MPEG-2 video can't be written to .mov; use vob, mpg, m2t, \
         mxf, mkv, m2v"
    );
    let mka = dir.join("x.mka");
    assert!(build(&mka, "vob", "sidecar").contains("would also be the audio sidecar's name"));
    assert!(build(Path::new(""), "native", "file").contains("no output file"));
    // The files a render will write: the sidecar only when there is audio to put in it.
    let vob = dir.join("x.vob");
    let files = |source: &Path, audio: &str| {
        pipeline(source, &vob, "native", audio)
            .unwrap()
            .output_files()
    };
    assert_eq!(files(&loud, "sidecar"), [vob.clone(), mka.clone()]);
    assert_eq!(files(&loud, "never_convert"), [vob.clone(), mka.clone()]);
    assert_eq!(files(&loud, "file"), std::slice::from_ref(&vob));
    assert_eq!(files(&silent, "sidecar"), std::slice::from_ref(&vob));
    assert!(!mov.exists() && !mka.exists());
}
