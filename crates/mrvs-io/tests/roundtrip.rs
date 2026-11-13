//! Decoding and encoding: the bit-exact lossless round trip (acceptance), the delivery
//! encoders, metadata, pixel-format fallbacks and error cases.

mod common;

use common::{noise_frame, psnr, scratch, smooth_frame, ycbcr};
use ffmpeg_the_third as ffmpeg;
use mrvs_core::Rational;
use mrvs_core::signal::{
    ChromaSiting, ColorModel, Colorimetry, FieldOrder, Frame, FrameFormat, Range, Scan, Subsampling,
};
use mrvs_io::{
    Container, EncoderSettings, Input, InputOverrides, InterlaceCoding, IoError, VideoCodec,
    VideoTrack, Writer,
};

fn write(
    path: &std::path::Path,
    container: Container,
    settings: EncoderSettings,
    frames: &[Frame],
) {
    let format = *frames[0].format();
    let mut w = Writer::create(
        path,
        container,
        VideoTrack::Encode { format, settings },
        None,
    )
    .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    for f in frames {
        w.write_frame(f).unwrap();
    }
    w.finish().unwrap();
}

fn read_all(input: &mut Input) -> Vec<Frame> {
    let mut frames = Vec::new();
    while let Some(f) = input.next_frame().unwrap() {
        frames.push(f);
    }
    frames
}

/// H.264 profile_idc of a file's video stream.
fn h264_profile(path: &std::path::Path) -> i32 {
    let ictx = ffmpeg::format::input(path).unwrap();
    let stream = ictx.streams().best(ffmpeg::media::Type::Video).unwrap();
    stream.parameters().profile()
}

const HIGH_444_PREDICTIVE: i32 = 244;

/// Acceptance: input → [DIGITAL] → x264 lossless (High 4:4:4 Predictive) → [DIGITAL] is
/// bit-exact, and the metadata survives.
#[test]
fn x264_lossless_round_trip_is_bit_exact() {
    let dir = scratch("lossless");
    let cases = [
        // 4:2:0 8-bit progressive, BT.601 625, 16:15 PAR, full range
        FrameFormat {
            colorimetry: Colorimetry::Bt601_625,
            par: Rational::new(16, 15),
            range: Range::Full,
            ..ycbcr(96, 64, Subsampling::S420, 8, Scan::Progressive)
        },
        // 4:2:2 10-bit interlaced TFF, BT.709, 29.97
        FrameFormat {
            frame_rate: Rational::NTSC_FRAME,
            ..ycbcr(
                96,
                64,
                Subsampling::S422,
                10,
                Scan::Interlaced(FieldOrder::Tff),
            )
        },
    ];
    for (i, format) in cases.into_iter().enumerate() {
        let source: Vec<Frame> = (0..12).map(|n| noise_frame(format, n)).collect();
        let a_path = dir.join(format!("a{i}.mkv"));
        write(
            &a_path,
            Container::Mkv,
            EncoderSettings::x264_lossless(),
            &source,
        );
        assert_eq!(h264_profile(&a_path), HIGH_444_PREDICTIVE);

        let mut input = Input::open(&a_path, &InputOverrides::default()).unwrap();
        assert_eq!(input.format(), &format, "metadata read back");
        assert_eq!(input.expected_frames(), Some(12));
        let a = read_all(&mut input);
        assert_eq!(a.len(), source.len());
        assert!(
            a == source,
            "case {i}: decoded frames differ from the source"
        );

        let b_path = dir.join(format!("b{i}.mkv"));
        write(
            &b_path,
            Container::Mkv,
            EncoderSettings::x264_lossless(),
            &a,
        );
        let mut input = Input::open(&b_path, &InputOverrides::default()).unwrap();
        assert_eq!(input.format(), &format);
        assert!(
            read_all(&mut input) == a,
            "case {i}: second generation differs"
        );
    }
}

/// x264 at CRF 0 is lossless too for 8-bit material.
#[test]
fn x264_crf0_is_lossless_for_8_bit() {
    let dir = scratch("crf0");
    let format = ycbcr(64, 48, Subsampling::S420, 8, Scan::Progressive);
    let source: Vec<Frame> = (0..5).map(|n| noise_frame(format, n)).collect();
    let path = dir.join("crf0.mp4");
    write(
        &path,
        Container::Mp4,
        EncoderSettings::new(VideoCodec::X264).option("crf", "0"),
        &source,
    );
    assert_eq!(h264_profile(&path), HIGH_444_PREDICTIVE);
    let mut input = Input::open(&path, &InputOverrides::default()).unwrap();
    assert!(read_all(&mut input) == source);
}

fn lossy_round_trip(
    name: &str,
    container: Container,
    settings: EncoderSettings,
    format: FrameFormat,
) -> FrameFormat {
    let dir = scratch(name);
    let source: Vec<Frame> = (0..10).map(|n| smooth_frame(format, n)).collect();
    let path = dir.join(format!("out.{}", container.extension()));
    write(&path, container, settings, &source);
    let mut input = Input::open(&path, &InputOverrides::default()).unwrap();
    let read_format = *input.format();
    let frames = read_all(&mut input);
    assert_eq!(frames.len(), source.len(), "{name}");
    for (n, (a, b)) in source.iter().zip(&frames).enumerate() {
        let p = psnr(a, b);
        assert!(p > 40.0, "{name} frame {n}: PSNR {p:.1} dB");
    }
    read_format
}

#[test]
fn x265_main422_10_woven() {
    let format = ycbcr(
        128,
        96,
        Subsampling::S422,
        10,
        Scan::Interlaced(FieldOrder::Tff),
    );
    let settings = EncoderSettings::new(VideoCodec::X265)
        .option("preset", "ultrafast")
        .option("crf", "12")
        .option("x265-params", "log-level=error");
    let got = lossy_round_trip("x265", Container::Mkv, settings.clone(), format);
    assert_eq!(got, format);
    // Field coding isn't offered for HEVC.
    let err = Writer::create(
        scratch("x265-fields").join("f.mkv"),
        Container::Mkv,
        VideoTrack::Encode {
            format,
            settings: settings.interlace(InterlaceCoding::Fields),
        },
        None,
    )
    .unwrap_err();
    assert!(matches!(err, IoError::Unsupported(_)), "{err}");
}

#[test]
fn prores_422_hq_interlaced() {
    let format = FrameFormat {
        colorimetry: Colorimetry::Bt601_625,
        par: Rational::new(59, 54),
        ..ycbcr(
            128,
            96,
            Subsampling::S422,
            10,
            Scan::Interlaced(FieldOrder::Bff),
        )
    };
    let settings = EncoderSettings::new(VideoCodec::ProRes).option("profile", "hq");
    let got = lossy_round_trip("prores", Container::Mov, settings, format);
    assert_eq!(got, format);
}

#[test]
fn x264_interlaced_bff_in_mp4_and_ts() {
    let format = FrameFormat {
        colorimetry: Colorimetry::Bt601_525,
        frame_rate: Rational::NTSC_FRAME,
        par: Rational::new(10, 11),
        ..ycbcr(
            128,
            96,
            Subsampling::S420,
            8,
            Scan::Interlaced(FieldOrder::Bff),
        )
    };
    for container in [Container::Mp4, Container::MpegTs] {
        let settings = EncoderSettings::new(VideoCodec::X264).option("crf", "10");
        let got = lossy_round_trip("x264-bff", container, settings, format);
        assert_eq!(got, format, "{container:?}");
    }
}

#[test]
fn incompatible_container_is_explained() {
    let format = ycbcr(64, 48, Subsampling::S422, 10, Scan::Progressive);
    let err = Writer::create(
        scratch("incompatible").join("x.mp4"),
        Container::Mp4,
        VideoTrack::Encode {
            format,
            settings: EncoderSettings::new(VideoCodec::ProRes),
        },
        None,
    )
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "unsupported: ProRes can't be written to .mp4; use mov, mkv, mxf"
    );
    // A layout the codec can't store.
    let rgb = FrameFormat {
        color_model: ColorModel::Rgb,
        subsampling: Subsampling::S444,
        ..format
    };
    let err = Writer::create(
        scratch("incompatible-rgb").join("x.mov"),
        Container::Mov,
        VideoTrack::Encode {
            format: rgb,
            settings: EncoderSettings::new(VideoCodec::ProRes),
        },
        None,
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("prores_ks can't store Rgb"),
        "{err}"
    );
}

#[test]
fn files_without_video() {
    let dir = scratch("no-video");
    let wav = dir.join("tone.wav");
    common::write_wav(&wav, 8000, &[0; 800]);
    let err = Input::open(&wav, &InputOverrides::default()).unwrap_err();
    assert!(matches!(err, IoError::NoVideoStream(_)), "{err}");
    let txt = dir.join("notes.txt");
    std::fs::write(&txt, "not a video").unwrap();
    let err = Input::open(&txt, &InputOverrides::default()).unwrap_err();
    assert!(matches!(err, IoError::NoVideoStream(_)), "{err}");
    assert!(Input::open(dir.join("missing.mkv"), &InputOverrides::default()).is_err());
}

#[test]
fn overrides_replace_stream_metadata() {
    let dir = scratch("overrides");
    let format = ycbcr(64, 48, Subsampling::S420, 8, Scan::Progressive);
    let path = dir.join("o.mkv");
    let frames: Vec<Frame> = (0..3).map(|n| noise_frame(format, n)).collect();
    write(
        &path,
        Container::Mkv,
        EncoderSettings::x264_lossless(),
        &frames,
    );
    let overrides = InputOverrides {
        colorimetry: Some(Colorimetry::Bt601_525),
        range: Some(Range::Full),
        scan: Some(Scan::Interlaced(FieldOrder::Bff)),
        siting: Some(ChromaSiting::Center),
        par: Some(Rational::new(10, 11)),
        frame_rate: Some(Rational::NTSC_FRAME),
    };
    let input = Input::open(&path, &overrides).unwrap();
    let f = input.format();
    assert_eq!(f.colorimetry, Colorimetry::Bt601_525);
    assert_eq!(f.range, Range::Full);
    assert_eq!(f.scan, Scan::Interlaced(FieldOrder::Bff));
    assert_eq!(f.siting, ChromaSiting::Center);
    assert_eq!(f.par, Rational::new(10, 11));
    assert_eq!(f.frame_rate, Rational::NTSC_FRAME);
}

/// Writes raw (uncompressed) video in pixel format `pix` with FFmpeg directly.
fn write_rawvideo(
    path: &std::path::Path,
    pix: ffmpeg::format::Pixel,
    frames: &[ffmpeg::frame::Video],
) {
    mrvs_io::init().unwrap();
    let (w, h) = (frames[0].width(), frames[0].height());
    let mut octx = ffmpeg::format::output_as(path, "nut").unwrap();
    let codec = ffmpeg::encoder::find(ffmpeg::codec::Id::RAWVIDEO).unwrap();
    let mut ctx = ffmpeg::codec::Context::new_with_codec(codec)
        .encoder()
        .video()
        .unwrap();
    ctx.set_width(w);
    ctx.set_height(h);
    ctx.set_format(pix);
    ctx.set_time_base(ffmpeg::Rational::new(1, 25));
    let mut enc = ctx.open_as(codec).unwrap();
    let mut stream = octx.add_stream(codec).unwrap();
    stream.copy_parameters_from_context(&enc);
    stream.set_time_base(ffmpeg::Rational::new(1, 25));
    octx.write_header().unwrap();
    let tb = octx.stream(0).unwrap().time_base();
    let write = |enc: &mut ffmpeg::encoder::video::Encoder, octx: &mut _| {
        let mut p = ffmpeg::Packet::empty();
        while enc.receive_packet(&mut p).is_ok() {
            p.rescale_ts(ffmpeg::Rational::new(1, 25), tb);
            p.set_stream(0);
            p.write_interleaved(octx).unwrap();
        }
    };
    for (i, f) in frames.iter().enumerate() {
        let mut f = f.clone();
        f.set_pts(Some(i as i64));
        enc.send_frame(&f).unwrap();
        write(&mut enc, &mut octx);
    }
    enc.send_eof().unwrap();
    write(&mut enc, &mut octx);
    octx.write_trailer().unwrap();
}

#[test]
fn nv12_and_rgb24_go_through_swscale() {
    let dir = scratch("swscale");
    let (w, h) = (32u32, 16u32);
    // NV12: Y plane, then interleaved U/V at half resolution.
    let mut nv12 = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::NV12, w, h);
    let ys = nv12.stride(0);
    for y in 0..h as usize {
        for x in 0..w as usize {
            nv12.data_mut(0)[y * ys + x] = (16 + (x * 7 + y * 3) % 200) as u8;
        }
    }
    let cs = nv12.stride(1);
    for y in 0..(h / 2) as usize {
        for x in 0..(w / 2) as usize {
            nv12.data_mut(1)[y * cs + 2 * x] = (60 + x * 3) as u8; // U
            nv12.data_mut(1)[y * cs + 2 * x + 1] = (200 - y * 5) as u8; // V
        }
    }
    let path = dir.join("nv12.nut");
    write_rawvideo(
        &path,
        ffmpeg::format::Pixel::NV12,
        &[nv12.clone(), nv12.clone()],
    );
    let mut input = Input::open(&path, &InputOverrides::default()).unwrap();
    let f = *input.format();
    assert_eq!(
        (f.subsampling, f.bit_depth, f.range),
        (Subsampling::S420, 8, Range::Limited)
    );
    let frame = input.next_frame().unwrap().unwrap();
    let cb = frame
        .plane(1)
        .export_u8(mrvs_core::signal::PlaneKind::Chroma, f.range);
    let cr = frame
        .plane(2)
        .export_u8(mrvs_core::signal::PlaneKind::Chroma, f.range);
    let luma = frame
        .plane(0)
        .export_u8(mrvs_core::signal::PlaneKind::Luma, f.range);
    assert_eq!(luma[3 * 32 + 5], 16 + 5 * 7 + 3 * 3);
    assert_eq!(cb[2 * 16 + 4], 60 + 12);
    assert_eq!(cr[2 * 16 + 4], 200 - 10);
    assert_eq!(read_all(&mut input).len(), 1);

    // Packed RGB → planar R'G'B', full range.
    let mut rgb = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::RGB24, w, h);
    let rs = rgb.stride(0);
    for y in 0..h as usize {
        for x in 0..w as usize {
            let px = &mut rgb.data_mut(0)[y * rs + 3 * x..y * rs + 3 * x + 3];
            px.copy_from_slice(&[(x * 8) as u8, (y * 16) as u8, 255 - (x * 8) as u8]);
        }
    }
    let path = dir.join("rgb.nut");
    write_rawvideo(&path, ffmpeg::format::Pixel::RGB24, &[rgb]);
    let mut input = Input::open(&path, &InputOverrides::default()).unwrap();
    let f = *input.format();
    assert_eq!(
        (f.color_model, f.range, f.bit_depth),
        (ColorModel::Rgb, Range::Full, 8)
    );
    let frame = input.next_frame().unwrap().unwrap();
    let k = mrvs_core::signal::PlaneKind::Rgb;
    assert_eq!(frame.plane(0).export_u8(k, Range::Full)[7 * 32 + 9], 72);
    assert_eq!(frame.plane(1).export_u8(k, Range::Full)[7 * 32 + 9], 112);
    assert_eq!(
        frame.plane(2).export_u8(k, Range::Full)[7 * 32 + 9],
        255 - 72
    );
}
