//! The Video File Output's encode ([`VideoFileWriter`]): acceptance for #23. Per codec, 480i
//! BFF and 1080i TFF inputs give files whose field order, profile, pixel format, colour tags
//! and SAR match the settings; woven and field-coded x265 decode to the same frames; chroma the
//! profile can't store is converted per field; two passes hit the bitrate; audio as PCM or AAC.

mod common;

use std::path::{Path, PathBuf};

use common::{decode_audio, psnr, scratch, smooth_frame, write_wav, ycbcr};
use ffmpeg::codec::field_order::FieldOrder as FfFieldOrder;
use ffmpeg::color;
use ffmpeg::format::Pixel;
use ffmpeg_the_third as ffmpeg;
use mrvs_core::Rational;
use mrvs_core::signal::{Colorimetry, FieldOrder, Frame, FrameFormat, Parity, Scan, Subsampling};
use mrvs_io::{
    AudioCodec, AudioSource, Container, Input, InputOverrides, InterlaceCoding, Profile,
    RateControl, Speed, VideoCodec, VideoFileWriter, VideoSettings, check_video_file,
};

const BFF: Scan = Scan::Interlaced(FieldOrder::Bff);
const TFF: Scan = Scan::Interlaced(FieldOrder::Tff);

fn sd_480i(subsampling: Subsampling, bit_depth: u8) -> FrameFormat {
    FrameFormat {
        colorimetry: Colorimetry::Bt601_525,
        frame_rate: Rational::NTSC_FRAME,
        par: Rational::new(10, 11),
        ..ycbcr(720, 480, subsampling, bit_depth, BFF)
    }
}

fn hd_1080i(subsampling: Subsampling, bit_depth: u8) -> FrameFormat {
    FrameFormat {
        colorimetry: Colorimetry::Bt709,
        frame_rate: Rational::new(25, 1),
        ..ycbcr(1920, 1080, subsampling, bit_depth, TFF)
    }
}

/// Superfast, not ultrafast: x264's profile is a ceiling, and ultrafast switches off the tools
/// that make a stream High (it writes Constrained Baseline).
fn fast(codec: VideoCodec) -> VideoSettings {
    VideoSettings {
        speed: Speed::Superfast,
        rate: RateControl::Crf(12.0),
        ..VideoSettings::new(codec)
    }
}

fn encode(
    path: &Path,
    container: Container,
    settings: &VideoSettings,
    frames: &[Frame],
    audio: Option<AudioSource>,
) {
    let format = *frames[0].format();
    let mut w = VideoFileWriter::create(path, container, &format, settings, audio)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    for f in frames {
        w.write_frame(f).unwrap();
    }
    w.finish().unwrap();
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

/// What ffprobe would say about the video stream.
#[derive(Debug, PartialEq)]
struct Probe {
    codec: String,
    profile: i32,
    pix: Pixel,
    width: u32,
    height: u32,
    field_order: FfFieldOrder,
    primaries: color::Primaries,
    transfer: color::TransferCharacteristic,
    matrix: color::Space,
    range: color::Range,
    sar: (i32, i32),
}

fn probe(path: &Path) -> Probe {
    mrvs_io::init().unwrap();
    let ictx = ffmpeg::format::input(path).unwrap();
    let stream = ictx.streams().best(ffmpeg::media::Type::Video).unwrap();
    let params = stream.parameters();
    let codec = ffmpeg::decoder::find(params.id())
        .unwrap()
        .name()
        .to_string();
    let profile = params.profile();
    let field_order = params.field_order();
    // As ffprobe: the stream's (container) SAR when it has one, else the codec's.
    let sar = match stream.sample_aspect_ratio() {
        r if r.numerator() > 0 => r,
        _ => params.sample_aspect_ratio(),
    };
    let decoder = ffmpeg::codec::Context::from_parameters(params)
        .unwrap()
        .decoder()
        .video()
        .unwrap();
    Probe {
        codec,
        profile,
        pix: decoder.format(),
        width: decoder.width(),
        height: decoder.height(),
        field_order,
        primaries: decoder.color_primaries(),
        transfer: decoder.color_transfer_characteristic(),
        matrix: decoder.color_space(),
        range: decoder.color_range(),
        sar: (sar.numerator(), sar.denominator()),
    }
}

/// H.264 and HEVC profile ids.
const H264_HIGH: i32 = 100;
const HEVC_MAIN: i32 = 1;
const HEVC_REXT: i32 = 4;
const PRORES_HQ: i32 = 3;

/// Acceptance: per codec, 480i BFF and 1080i TFF in → the file's field order, profile, pixel
/// format and colour tags match, and it reads back in the source format.
#[test]
fn every_codec_tags_480i_bff_and_1080i_tff() {
    let dir = scratch("tags");
    let x265_fields = VideoSettings {
        interlace: InterlaceCoding::Fields,
        ..fast(VideoCodec::X265)
    };
    let prores = VideoSettings {
        profile: Profile::ProResHq,
        ..fast(VideoCodec::ProRes)
    };
    // Name, settings, container, input subsampling and depth; codec, profile and pixel format.
    type Case = (
        &'static str,
        VideoSettings,
        Container,
        Subsampling,
        u8,
        &'static str,
        i32,
        Pixel,
    );
    let cases: [Case; 4] = [
        (
            "x264",
            fast(VideoCodec::X264),
            Container::Mkv,
            Subsampling::S420,
            8,
            "h264",
            H264_HIGH,
            Pixel::YUV420P,
        ),
        (
            "x265-woven",
            fast(VideoCodec::X265),
            Container::Mp4,
            Subsampling::S422,
            10,
            "hevc",
            HEVC_REXT,
            Pixel::YUV422P10LE,
        ),
        (
            "x265-fields",
            x265_fields,
            Container::Mkv,
            Subsampling::S420,
            8,
            "hevc",
            HEVC_MAIN,
            Pixel::YUV420P,
        ),
        (
            "prores",
            prores,
            Container::Mov,
            Subsampling::S422,
            10,
            "prores",
            PRORES_HQ,
            Pixel::YUV422P10LE,
        ),
    ];
    for (name, settings, container, sub, depth, codec, profile, pix) in cases {
        for format in [sd_480i(sub, depth), hd_1080i(sub, depth)] {
            let frames: Vec<Frame> = (0..4).map(|n| smooth_frame(format, n)).collect();
            let path = dir.join(format!(
                "{name}-{}.{}",
                format.height,
                container.extension()
            ));
            encode(&path, container, &settings, &frames, None);
            let p = probe(&path);
            let field_pictures = name == "x265-fields";
            let (primaries, transfer, matrix, sar) = match format.colorimetry {
                Colorimetry::Bt601_525 => (
                    color::Primaries::SMPTE170M,
                    color::TransferCharacteristic::SMPTE170M,
                    color::Space::SMPTE170M,
                    (10, 11),
                ),
                _ => (
                    color::Primaries::BT709,
                    color::TransferCharacteristic::BT709,
                    color::Space::BT709,
                    (1, 1),
                ),
            };
            let expected = Probe {
                codec: codec.into(),
                profile,
                pix,
                width: format.width,
                height: if field_pictures {
                    format.height / 2
                } else {
                    format.height
                },
                field_order: match format.scan {
                    TFF => FfFieldOrder::TT,
                    _ => FfFieldOrder::BB,
                },
                primaries,
                transfer,
                matrix,
                range: color::Range::MPEG,
                sar,
            };
            // x264 and ProRes code fields (a parser may report the coded order, TB/BT).
            let mut got = p;
            got.field_order = match got.field_order {
                FfFieldOrder::TB => FfFieldOrder::BB,
                FfFieldOrder::BT => FfFieldOrder::TT,
                f => f,
            };
            assert_eq!(got, expected, "{name} {}", format.height);
            let (read, back) = read_all(&path);
            assert_eq!(read, format, "{name} {}", format.height);
            assert_eq!(back.len(), frames.len(), "{name} {}", format.height);
            for (n, (a, b)) in frames.iter().zip(&back).enumerate() {
                let q = psnr(a, b);
                assert!(q > 38.0, "{name} {} frame {n}: {q:.1} dB", format.height);
            }
        }
    }
}

/// Acceptance: woven and field-coded x265 decode to the same pictures (within codec loss) with
/// the same field order.
#[test]
fn x265_woven_and_field_coded_decode_alike() {
    let dir = scratch("x265-woven-fields");
    let format = sd_480i(Subsampling::S420, 8);
    let frames: Vec<Frame> = (0..6).map(|n| smooth_frame(format, n)).collect();
    let mut decoded = Vec::new();
    for interlace in [InterlaceCoding::Woven, InterlaceCoding::Fields] {
        let path = dir.join(format!("{interlace:?}.mkv"));
        let settings = VideoSettings {
            interlace,
            rate: RateControl::Crf(4.0),
            ..fast(VideoCodec::X265)
        };
        encode(&path, Container::Mkv, &settings, &frames, None);
        let (read, back) = read_all(&path);
        assert_eq!(read.scan, BFF, "{interlace:?}");
        assert_eq!(read, format, "{interlace:?}");
        decoded.push(back);
    }
    assert_eq!(decoded[0].len(), frames.len());
    assert_eq!(decoded[1].len(), frames.len());
    for n in 0..frames.len() {
        let q = psnr(&decoded[0][n], &decoded[1][n]);
        assert!(q > 40.0, "frame {n}: woven vs fields {q:.1} dB");
        assert!(psnr(&frames[n], &decoded[1][n]) > 40.0, "frame {n}");
    }
}

/// A frame whose chroma differs between the fields: Cb +0.3 / Cr −0.2 on the top field's rows,
/// the opposite on the bottom's, so any mixing of the fields shows.
fn two_tone(format: FrameFormat) -> Frame {
    let mut frame = smooth_frame(format, 0);
    for (p, sign) in [(1, 1.0f32), (2, -1.0)] {
        let plane = frame.plane_mut(p);
        let level = if p == 1 { 0.3 } else { 0.2 };
        // Interlaced chroma rows alternate fields like luma rows (each field is subsampled on
        // its own).
        for y in 0..plane.height() as usize {
            let v = if y % 2 == 0 { level } else { -level };
            plane.row_mut(y).fill(sign * v);
        }
    }
    frame
}

/// The mean of a field's rows of plane `p`.
fn field_mean(frame: &Frame, p: usize, parity: Parity) -> f32 {
    let view = frame.field(parity);
    let rows = view.rows(p);
    let mut sum = 0.0;
    let mut n = 0;
    for i in 0..rows {
        for &v in view.row(p, i) {
            sum += v;
            n += 1;
        }
    }
    sum / n as f32
}

/// Subsampling the profile can't store is converted, per field for interlaced material, and
/// reported.
#[test]
fn chroma_is_converted_per_field() {
    let dir = scratch("convert");
    let lossless = |profile| VideoSettings {
        profile,
        rate: RateControl::Lossless,
        ..fast(VideoCodec::X264)
    };
    let prores = VideoSettings {
        profile: Profile::ProResHq,
        ..fast(VideoCodec::ProRes)
    };
    let cases = [
        // 4:1:1 (DV NTSC) → High 4:2:2; 4:1:0 → 4:2:0; 4:2:2 → High (4:2:0); 4:2:0 → ProRes 422;
        // 4:4:4 → ProRes 422.
        (
            "411",
            Subsampling::S411,
            lossless(Profile::Auto),
            Container::Mkv,
            Subsampling::S422,
        ),
        (
            "410",
            Subsampling::S410,
            lossless(Profile::Auto),
            Container::Mkv,
            Subsampling::S420,
        ),
        (
            "422-high",
            Subsampling::S422,
            lossless(Profile::H264High),
            Container::Mkv,
            Subsampling::S420,
        ),
        (
            "420-prores",
            Subsampling::S420,
            prores.clone(),
            Container::Mov,
            Subsampling::S422,
        ),
        (
            "444-prores",
            Subsampling::S444,
            prores,
            Container::Mov,
            Subsampling::S422,
        ),
    ];
    for (name, from, settings, container, to) in cases {
        let format = sd_480i(from, 8);
        let resolved = check_video_file(container, &format, &settings, None).unwrap();
        assert_eq!(resolved.format.subsampling, to, "{name}");
        assert!(
            resolved.notices[0].contains("per field"),
            "{name}: {:?}",
            resolved.notices
        );
        let frame = two_tone(format);
        let path = dir.join(format!("{name}.{}", container.extension()));
        encode(&path, container, &settings, &[frame.clone(), frame], None);
        let (read, back) = read_all(&path);
        assert_eq!(read.subsampling, to, "{name}");
        for (p, level) in [(1, 0.3f32), (2, -0.2)] {
            let top = field_mean(&back[0], p, Parity::Top);
            let bottom = field_mean(&back[0], p, Parity::Bottom);
            assert!(
                (top - level).abs() < 0.02 && (bottom + level).abs() < 0.02,
                "{name} plane {p}: top {top:.3}, bottom {bottom:.3}"
            );
        }
    }
}

fn bitrate_kbps(path: &Path, seconds: f64) -> f64 {
    let ictx = ffmpeg::format::input(path).unwrap();
    let index = ictx
        .streams()
        .best(ffmpeg::media::Type::Video)
        .unwrap()
        .index();
    let mut ictx = ictx;
    let mut bytes = 0usize;
    let mut packet = ffmpeg::Packet::empty();
    while packet.read(&mut ictx).is_ok() {
        if packet.stream() == index {
            bytes += packet.size();
        }
    }
    bytes as f64 * 8.0 / seconds / 1000.0
}

/// Two passes land close to the target bitrate, and leave no temporary files.
#[test]
fn two_pass_hits_the_bitrate() {
    let dir = scratch("two-pass");
    let format = FrameFormat {
        frame_rate: Rational::integer(25),
        ..ycbcr(320, 240, Subsampling::S420, 8, Scan::Progressive)
    };
    let frames: Vec<Frame> = (0..100).map(|n| smooth_frame(format, n)).collect();
    let seconds = frames.len() as f64 / 25.0;
    let before = temp_files();
    for codec in [VideoCodec::X264, VideoCodec::X265] {
        let path = dir.join(format!("{codec:?}.mkv"));
        let settings = VideoSettings {
            rate: RateControl::Bitrate {
                kbps: 300,
                two_pass: true,
                maxrate: None,
                bufsize: None,
            },
            speed: Speed::Veryfast,
            ..VideoSettings::new(codec)
        };
        encode(&path, Container::Mkv, &settings, &frames, None);
        let kbps = bitrate_kbps(&path, seconds);
        assert!(
            (kbps - 300.0).abs() < 30.0,
            "{codec:?}: {kbps:.0} kbit/s for a 300 kbit/s target"
        );
        let (_, back) = read_all(&path);
        assert_eq!(back.len(), frames.len());
    }
    let left: Vec<PathBuf> = temp_files()
        .into_iter()
        .filter(|p| !before.contains(p))
        .collect();
    assert!(left.is_empty(), "left behind: {left:?}");
}

fn temp_files() -> Vec<PathBuf> {
    let pid = format!("-{}-", std::process::id());
    std::fs::read_dir(std::env::temp_dir())
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            let name = p.file_name().unwrap().to_string_lossy();
            name.starts_with("mrvs-") && name.contains(&pid)
        })
        .collect()
}

/// Audio: copied when the container takes it, else PCM or AAC as chosen; a container that
/// can't take the choice is refused before anything is written.
#[test]
fn audio_as_pcm_or_aac() {
    let dir = scratch("audio-choice");
    let format = ycbcr(64, 48, Subsampling::S420, 8, Scan::Progressive);
    // The source: a short clip with 16-bit PCM audio in MKV.
    let wav = dir.join("tone.wav");
    let tone: Vec<i16> = (0..48_000)
        .map(|i| ((i as f32 * 0.05).sin() * 8000.0) as i16)
        .collect();
    write_wav(&wav, 48_000, &tone);
    let frames: Vec<Frame> = (0..25).map(|n| smooth_frame(format, n)).collect();
    let settings = fast(VideoCodec::X264);
    for (container, codec, expected) in [
        (Container::Mov, AudioCodec::Auto, "pcm_s16le"),
        (Container::Mov, AudioCodec::Aac, "aac"),
        (Container::Mkv, AudioCodec::Pcm, "pcm_s16le"),
        (Container::Mp4, AudioCodec::Auto, "aac"),
        (Container::Mp4, AudioCodec::Aac, "aac"),
    ] {
        let path = dir.join(format!("{codec:?}.{}", container.extension()));
        let audio = AudioSource::copy(&wav).codec(codec);
        encode(&path, container, &settings, &frames, Some(audio));
        assert_eq!(
            decode_audio(&path).codec,
            expected,
            "{container:?} {codec:?}"
        );
    }
    let audio = AudioSource::copy(&wav).codec(AudioCodec::Pcm);
    let err = check_video_file(Container::Mp4, &format, &settings, Some(&audio)).unwrap_err();
    assert!(
        err.to_string().contains("PCM audio can't go in .mp4"),
        "{err}"
    );
}

/// A 10-bit source coded at 8 bits is dithered: a flat level between two 8-bit codes reads back
/// at its value on average instead of rounding to one of them.
#[test]
fn depth_reduction_is_dithered() {
    let dir = scratch("dither");
    let format = ycbcr(64, 64, Subsampling::S420, 10, Scan::Progressive);
    let mut frame = Frame::new(format).unwrap();
    // 10-bit code 401: a quarter of the way from 8-bit 100 to 101.
    let luma = vec![401u16; 64 * 64];
    frame
        .plane_mut(0)
        .import_u16(&luma, mrvs_core::signal::PlaneKind::Luma, 10, format.range);
    for dither in [true, false] {
        let settings = VideoSettings {
            profile: Profile::H264High,
            rate: RateControl::Lossless,
            dither,
            ..fast(VideoCodec::X264)
        };
        let path = dir.join(format!("dither-{dither}.mkv"));
        encode(&path, Container::Mkv, &settings, &[frame.clone()], None);
        let (read, back) = read_all(&path);
        assert_eq!(read.bit_depth, 8);
        let mean: f64 = back[0]
            .plane(0)
            .data()
            .iter()
            .map(|&v| f64::from(v))
            .sum::<f64>()
            / (64.0 * 64.0);
        let code10 = mean * 219.0 * 4.0 + 64.0;
        if dither {
            assert!((code10 - 401.0).abs() < 0.15, "dithered mean {code10:.2}");
        } else {
            assert!((code10 - 400.0).abs() < 0.01, "rounded mean {code10:.2}");
        }
    }
}
