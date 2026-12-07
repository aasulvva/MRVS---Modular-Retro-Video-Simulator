//! Helpers shared by the integration tests: synthetic frames and audio, scratch files, and
//! measurements. Inputs are made by MRVS itself, so the tests need no `ffmpeg` command.
#![allow(dead_code)]

use std::path::PathBuf;

use ffmpeg_the_third as ffmpeg;
use mrvs_core::Rational;
use mrvs_core::signal::{
    ChromaSiting, ColorModel, Colorimetry, Frame, FrameFormat, Range, Scan, Subsampling,
};

/// A fresh scratch directory under `target/`.
pub fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("mrvs-io")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub fn ycbcr(
    width: u32,
    height: u32,
    subsampling: Subsampling,
    bit_depth: u8,
    scan: Scan,
) -> FrameFormat {
    FrameFormat {
        width,
        height,
        color_model: ColorModel::YCbCr,
        subsampling,
        siting: ChromaSiting::Left,
        bit_depth,
        range: Range::Limited,
        colorimetry: Colorimetry::Bt709,
        scan,
        frame_rate: Rational::integer(25),
        par: Rational::ONE,
    }
}

/// Pseudo-random legal codes (worst case for a codec; exact for a lossless one).
pub fn noise_frame(format: FrameFormat, n: u64) -> Frame {
    let mut frame = Frame::new(format).unwrap();
    let s = 1u64 << (format.bit_depth - 8);
    let mut state = n.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    for p in 0..3 {
        let kind = format.plane_kind(p);
        let (lo, hi) = match (format.range, kind) {
            (Range::Full, _) => (0, 255 * s + s - 1),
            (Range::Limited, mrvs_core::signal::PlaneKind::Chroma) => (16 * s, 240 * s),
            (Range::Limited, _) => (16 * s, 235 * s),
        };
        let plane = frame.plane_mut(p);
        let codes: Vec<u16> = (0..plane.data().len())
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (lo + state % (hi - lo + 1)) as u16
            })
            .collect();
        plane.import_u16(&codes, kind, format.bit_depth, format.range);
    }
    frame
}

/// Moving gradients and a bar: easy for a lossy codec.
pub fn smooth_frame(format: FrameFormat, n: u64) -> Frame {
    let mut frame = Frame::new(format).unwrap();
    let t = n as f32;
    for p in 0..3 {
        let plane = frame.plane_mut(p);
        let (w, h) = (plane.width() as usize, plane.height() as usize);
        let sx = format.width as f32 / w as f32;
        for y in 0..h {
            let row = plane.row_mut(y);
            for (x, v) in row.iter_mut().enumerate() {
                let xf = x as f32 * sx;
                *v = match (p, format.color_model) {
                    (0, ColorModel::YCbCr) | (_, ColorModel::Rgb) => {
                        let bar = if ((xf + 3.0 * t) as usize / 16).is_multiple_of(4) {
                            0.3
                        } else {
                            0.0
                        };
                        0.15 + 0.4 * (xf / format.width as f32) + 0.1 * (y as f32 / h as f32) + bar
                    }
                    (1, _) => 0.2 * ((xf + t) * 0.05).sin(),
                    _ => 0.15 * ((y as f32 + t) * 0.07).cos(),
                };
            }
        }
    }
    frame
}

/// PSNR in dB (signal-normalised units: black 0, white 1), over all three planes.
pub fn psnr(a: &Frame, b: &Frame) -> f64 {
    let (mut err, mut n) = (0.0f64, 0usize);
    for p in 0..3 {
        for (x, y) in a.plane(p).data().iter().zip(b.plane(p).data()) {
            let d = f64::from(x - y);
            err += d * d;
            n += 1;
        }
    }
    10.0 * (n as f64 / err.max(1e-20)).log10()
}

/// Writes a mono 16-bit PCM WAV file.
pub fn write_wav(path: &std::path::Path, rate: u32, samples: &[i16]) {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, out).unwrap();
}

/// Writes a PCM WAV file of `channels` interleaved channels at 16 or 24 bits (`samples` are the
/// integer codes).
pub fn write_wav_pcm(path: &std::path::Path, rate: u32, channels: u16, bits: u16, samples: &[i32]) {
    let bytes = usize::from(bits / 8);
    let data_len = (samples.len() * bytes) as u32;
    let block = u32::from(channels) * u32::from(bits / 8);
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * block).to_le_bytes());
    out.extend_from_slice(&(block as u16).to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&s.to_le_bytes()[..bytes]);
    }
    std::fs::write(path, out).unwrap();
}

/// Decoded audio: the stream's first timestamp in seconds, the rate, and the first channel.
pub struct Audio {
    pub start: f64,
    pub rate: u32,
    pub samples: Vec<f32>,
    pub codec: String,
}

/// Decodes a file's best audio stream (any sample format) to f32.
pub fn decode_audio(path: &std::path::Path) -> Audio {
    mrvs_io::init().unwrap();
    let mut ictx = ffmpeg::format::input(path).unwrap();
    let stream = ictx
        .streams()
        .best(ffmpeg::media::Type::Audio)
        .expect("audio");
    let index = stream.index();
    let tb = stream.time_base();
    let params = stream.parameters();
    let codec = ffmpeg::decoder::find(params.id())
        .unwrap()
        .name()
        .to_string();
    let mut decoder = ffmpeg::codec::Context::from_parameters(params)
        .unwrap()
        .decoder()
        .audio()
        .unwrap();
    let mut start = None;
    let mut samples = Vec::new();
    let mut take = |frame: &ffmpeg::frame::Audio, start: &mut Option<f64>| {
        if start.is_none() {
            *start = frame.pts().map(|p| f64::from(tb) * p as f64);
        }
        let n = frame.samples();
        let ch = if frame.is_planar() {
            1
        } else {
            frame.ch_layout().channels() as usize
        };
        use ffmpeg::format::Sample;
        let bytes = frame.data(0);
        let (size, read): (usize, fn(&[u8]) -> f32) = match frame.format() {
            Sample::I16(_) => (2, |b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32768.0),
            Sample::I32(_) => (4, |b| {
                i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0
            }),
            Sample::F32(_) => (4, |b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])),
            other => panic!("unhandled sample format {other:?}"),
        };
        samples.extend((0..n).map(|i| read(&bytes[i * ch * size..])));
    };
    let mut packet = ffmpeg::Packet::empty();
    loop {
        let more = packet.read(&mut ictx).is_ok();
        if more {
            if packet.stream() != index {
                continue;
            }
            decoder.send_packet(&packet).unwrap();
        } else {
            decoder.send_eof().unwrap();
        }
        let mut frame = ffmpeg::frame::Audio::empty();
        while decoder.receive_frame(&mut frame).is_ok() {
            take(&frame, &mut start);
        }
        if !more {
            break;
        }
    }
    Audio {
        start: start.unwrap_or(0.0),
        rate: decoder.rate(),
        samples,
        codec,
    }
}
