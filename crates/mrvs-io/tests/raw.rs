//! Packet access to the format codecs: DV and MPEG-2 encode, decode, conceal damage and mux.

mod common;

use common::{psnr, scratch, smooth_frame, ycbcr};
use mrvs_core::Rational;
use mrvs_core::signal::{
    ChromaSiting, CodecId, Colorimetry, FieldOrder, Frame, FrameFormat, RawPacket, Scan,
    Subsampling,
};
use mrvs_io::{
    Container, Input, InputOverrides, IoError, RawDecodeOptions, RawDecoder, RawEncoder,
    VideoTrack, Writer,
};

fn dv_ntsc() -> FrameFormat {
    FrameFormat {
        colorimetry: Colorimetry::Bt601_525,
        frame_rate: Rational::NTSC_FRAME,
        par: Rational::new(10, 11),
        ..ycbcr(
            720,
            480,
            Subsampling::S411,
            8,
            Scan::Interlaced(FieldOrder::Bff),
        )
    }
}

fn dv_pal() -> FrameFormat {
    FrameFormat {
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
    }
}

fn mpeg2(subsampling: Subsampling) -> FrameFormat {
    FrameFormat {
        colorimetry: Colorimetry::Bt601_625,
        par: Rational::new(16, 15),
        ..ycbcr(720, 576, subsampling, 8, Scan::Interlaced(FieldOrder::Tff))
    }
}

fn opts(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn encode(
    codec: CodecId,
    format: FrameFormat,
    options: &[(String, String)],
    n: u64,
) -> (RawEncoder, Vec<Frame>, Vec<RawPacket>) {
    let mut enc = RawEncoder::new(codec, &format, options).unwrap();
    let frames: Vec<Frame> = (0..n).map(|i| smooth_frame(format, i)).collect();
    let mut packets = Vec::new();
    for f in &frames {
        packets.extend(enc.encode(f).unwrap());
    }
    packets.extend(enc.finish().unwrap());
    (enc, frames, packets)
}

fn decode(dec: &mut RawDecoder, packets: &[RawPacket]) -> Vec<Frame> {
    let mut out = Vec::new();
    for p in packets {
        out.extend(dec.decode(p).unwrap());
    }
    out.extend(dec.flush().unwrap());
    out
}

#[test]
fn dv_packets_have_the_dif_frame_size() {
    for (format, size) in [(dv_ntsc(), 120_000), (dv_pal(), 144_000)] {
        let (enc, frames, packets) = encode(CodecId::DvVideo, format, &[], 4);
        assert_eq!(packets.len(), 4);
        assert!(packets.iter().all(|p| p.data.len() == size && p.keyframe));
        assert_eq!(enc.info().coded_format, format);
        let mut dec = RawDecoder::new(enc.info(), &RawDecodeOptions::default()).unwrap();
        let decoded = decode(&mut dec, &packets);
        assert_eq!(decoded.len(), 4);
        for (a, b) in frames.iter().zip(&decoded) {
            assert_eq!(b.format(), &format);
            let p = psnr(a, b);
            assert!(p > 30.0, "DV {}: PSNR {p:.1}", format.height);
        }
    }
}

#[test]
fn mpeg2_encodes_and_decodes() {
    for (sub, rate) in [(Subsampling::S420, "8M"), (Subsampling::S422, "20M")] {
        let options = opts(&[("b", rate), ("g", "6"), ("bf", "2")]);
        let (enc, frames, packets) = encode(CodecId::Mpeg2Video, mpeg2(sub), &options, 12);
        let info = enc.info();
        assert_eq!(packets.len(), 12);
        assert!(info.extradata.is_empty(), "sequence headers stay in-band");
        assert!(info.bitrate.is_some());
        assert_eq!(info.time_base, Rational::new(1, 25));
        let mut dec = RawDecoder::new(info, &RawDecodeOptions::default()).unwrap();
        let decoded = decode(&mut dec, &packets);
        assert_eq!(decoded.len(), 12, "{sub:?}");
        for (a, b) in frames.iter().zip(&decoded) {
            let p = psnr(a, b);
            assert!(p > 30.0, "MPEG-2 {sub:?}: PSNR {p:.1}");
        }
    }
}

#[test]
fn damaged_mpeg2_is_concealed_or_reported() {
    let options = opts(&[("b", "8M"), ("g", "12"), ("bf", "0")]);
    let (enc, _, mut packets) = encode(CodecId::Mpeg2Video, mpeg2(Subsampling::S420), &options, 6);
    // Smash the middle of a P-frame's slices.
    let data = &mut packets[3].data;
    let mid = data.len() / 2;
    data[mid..mid + 256].fill(0xFF);

    let mut dec = RawDecoder::new(enc.info(), &RawDecodeOptions::default()).unwrap();
    let decoded = decode(&mut dec, &packets);
    assert_eq!(decoded.len(), 6, "every frame still comes out");

    let strict = RawDecodeOptions { strict: true };
    let mut dec = RawDecoder::new(enc.info(), &strict).unwrap();
    let mut result = Ok(Vec::new());
    for p in &packets {
        result = dec.decode(p);
        if result.is_err() {
            break;
        }
    }
    let result = result.and_then(|_| dec.flush());
    assert!(result.is_err(), "strict decoding reports the damage");
}

#[test]
fn intra_dct_is_not_an_ffmpeg_codec() {
    let err = RawEncoder::new(CodecId::MrvsIntraDct, &mpeg2(Subsampling::S422), &[])
        .err()
        .unwrap();
    assert!(matches!(err, IoError::Unsupported(_)));
}

fn mux_and_read(
    name: &str,
    container: Container,
    codec: CodecId,
    format: FrameFormat,
    options: &[(String, String)],
) {
    let (enc, _, packets) = encode(codec, format, options, 8);
    let path = scratch(name).join(format!("out.{}", container.extension()));
    let mut w =
        Writer::create(&path, container, VideoTrack::Raw(enc.info().clone()), None).unwrap();
    for p in &packets {
        w.write_packet(p).unwrap();
    }
    w.finish().unwrap();
    let mut input = Input::open(&path, &InputOverrides::default()).unwrap();
    let f = *input.format();
    assert_eq!(
        (f.width, f.height, f.subsampling, f.scan, f.frame_rate),
        (
            format.width,
            format.height,
            format.subsampling,
            format.scan,
            format.frame_rate
        ),
        "{name}"
    );
    let mut n = 0;
    while input.next_frame().unwrap().is_some() {
        n += 1;
    }
    assert_eq!(n, 8, "{name}");
}

#[test]
fn raw_packets_mux_into_their_containers() {
    mux_and_read("raw-dv", Container::Dv, CodecId::DvVideo, dv_ntsc(), &[]);
    mux_and_read(
        "raw-dv-mov",
        Container::Mov,
        CodecId::DvVideo,
        dv_pal(),
        &[],
    );
    let options = opts(&[("b", "8M"), ("g", "6"), ("bf", "2")]);
    for (name, container) in [
        ("raw-vob", Container::Vob),
        ("raw-mpg", Container::Mpg),
        ("raw-m2t", Container::MpegTs),
        ("raw-mxf", Container::Mxf),
    ] {
        mux_and_read(
            name,
            container,
            CodecId::Mpeg2Video,
            mpeg2(Subsampling::S420),
            &options,
        );
    }
    let mpeg1 = FrameFormat {
        scan: Scan::Progressive,
        siting: ChromaSiting::Center,
        ..ycbcr(352, 288, Subsampling::S420, 8, Scan::Progressive)
    };
    mux_and_read(
        "raw-mpeg1",
        Container::Mpg,
        CodecId::Mpeg1Video,
        mpeg1,
        &opts(&[("b", "1150k")]),
    );
}
