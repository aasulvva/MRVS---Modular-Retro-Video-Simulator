//! Decoding a file's audio into samples for the graph (#95): [`AudioReader`] reads an audio
//! stream, downmixes it to mono or stereo, converts its rate and quantises it to its bits, with
//! sample 0 at the start of the file's video, as the passthrough times it.
//!
//! Everything after FFmpeg's decoder is MRVS's own code (the sample formats, the downmix,
//! [`RateConverter`]), so 16- and 24-bit PCM at the working rate come through bit for bit and the
//! rest is the same on every machine.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use ffmpeg::format::Sample;
use ffmpeg::{Channel, media};
use ffmpeg_the_third as ffmpeg;
use mrvs_core::signal::ChannelLayout;
use mrvs_core::signal::audio::SAMPLE_RATES;
use mrvs_dsp::resample::RateConverter;

use crate::error::{Context, Result, unsupported};

/// −3 dB, for a centre or surround channel folded into the front pair (ITU-R BS.775).
const MINUS_3DB: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// What to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioSettings {
    /// Which audio stream: 0 is FFmpeg's best, `n` the file's `n`-th audio stream.
    pub stream: usize,
    pub layout: ChannelLayout,
    /// The rate to convert to; `None` keeps the stream's.
    pub rate: Option<u32>,
}

impl Default for AudioSettings {
    fn default() -> Self {
        AudioSettings {
            stream: 0,
            layout: ChannelLayout::Stereo,
            rate: Some(48_000),
        }
    }
}

/// A file's audio as samples, read in order: decoded with FFmpeg, then downmixed, rate-converted
/// and quantised in Rust.
pub struct AudioReader {
    path: PathBuf,
    ictx: ffmpeg::format::context::Input,
    decoder: ffmpeg::decoder::Audio,
    index: usize,
    time_base: f64,
    /// The video's first frame, in seconds of the file's time.
    video_start: f64,
    rate: u32,
    bits: u8,
    /// Each output channel's gain from each stream channel.
    gains: Vec<Vec<f32>>,
    converters: Vec<RateConverter>,
    /// Converted samples by channel; `pending[c][0]` is sample `pending_start`.
    pending: Vec<VecDeque<f32>>,
    /// `None` until the first frame shows where the audio starts.
    pending_start: Option<i64>,
    eof: bool,
    scratch: Vec<Vec<f32>>,
}

impl AudioReader {
    /// Opens `path`'s audio; `Ok(None)` if it has none.
    pub fn open(path: &Path, settings: &AudioSettings) -> Result<Option<AudioReader>> {
        crate::init().context(|| "initialising FFmpeg".into())?;
        let ictx = ffmpeg::format::input(path)
            .context(|| format!("opening {} for its audio", path.display()))?;
        let stream = if settings.stream == 0 {
            ictx.streams().best(media::Type::Audio)
        } else {
            let n = settings.stream;
            let stream = ictx
                .streams()
                .filter(|s| s.parameters().medium() == media::Type::Audio)
                .nth(n - 1);
            if stream.is_none() {
                let count = ictx
                    .streams()
                    .filter(|s| s.parameters().medium() == media::Type::Audio)
                    .count();
                return Err(unsupported(format!(
                    "{} has {count} audio stream{}, not {n}",
                    path.display(),
                    if count == 1 { "" } else { "s" }
                )));
            }
            stream
        };
        let Some(stream) = stream else {
            return Ok(None);
        };
        let video_start = ictx
            .streams()
            .best(media::Type::Video)
            .filter(|v| v.start_time() != ffmpeg::ffi::AV_NOPTS_VALUE)
            .map_or(0.0, |v| f64::from(v.time_base()) * v.start_time() as f64);
        let index = stream.index();
        let time_base = f64::from(stream.time_base());
        let decoder = ffmpeg::codec::Context::from_parameters(stream.parameters())
            .and_then(|c| c.decoder().audio())
            .context(|| format!("opening the audio decoder of {}", path.display()))?;
        let source_rate = decoder.rate();
        let rate = settings.rate.unwrap_or(source_rate);
        if !(SAMPLE_RATES.0..=SAMPLE_RATES.1).contains(&rate) {
            return Err(unsupported(format!(
                "{} Hz audio is outside {}–{} Hz",
                rate, SAMPLE_RATES.0, SAMPLE_RATES.1
            )));
        }
        let bits = match decoder.format() {
            Sample::U8(_) => 8,
            Sample::I16(_) => 16,
            _ => 24,
        };
        let gains = gains(&decoder.ch_layout(), settings.layout);
        let channels = settings.layout.channels();
        Ok(Some(AudioReader {
            path: path.to_path_buf(),
            ictx,
            decoder,
            index,
            time_base,
            video_start,
            rate,
            bits,
            gains,
            converters: (0..channels)
                .map(|_| RateConverter::new(source_rate, rate))
                .collect(),
            pending: vec![VecDeque::new(); channels],
            pending_start: None,
            eof: false,
            scratch: Vec::new(),
        }))
    }

    /// The rate samples come at.
    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// The bits samples are quantised to: 16 from 16-bit (and 8 from 8-bit) audio, else 24.
    pub fn bits(&self) -> u8 {
        self.bits
    }

    /// Fills `out` (one slice per channel, all the same length) with the samples from `start`,
    /// counted at [`AudioReader::rate`] from the video's first frame: silence where the audio
    /// hasn't started or has ended. Calls must not go back before an earlier call's start.
    pub fn read(&mut self, start: u64, out: &mut [&mut [f32]]) -> Result<()> {
        let len = out.first().map_or(0, |c| c.len()) as i64;
        let (start, end) = (start as i64, start as i64 + len);
        while !self.eof && self.pending_end().is_none_or(|e| e < end) {
            self.decode_more()?;
        }
        let Some(first) = self.pending_start else {
            out.iter_mut().for_each(|c| c.fill(0.0));
            return Ok(());
        };
        for (c, o) in out.iter_mut().enumerate() {
            let q = &self.pending[c];
            for (i, v) in o.iter_mut().enumerate() {
                let k = start + i as i64 - first;
                *v = if k >= 0 {
                    q.get(k as usize).copied().unwrap_or(0.0)
                } else {
                    0.0
                };
            }
        }
        // Nothing before `start` is read again.
        let drop = (start - first).clamp(0, self.pending[0].len() as i64);
        for q in &mut self.pending {
            q.drain(..drop as usize);
        }
        self.pending_start = Some(first + drop);
        Ok(())
    }

    fn pending_end(&self) -> Option<i64> {
        Some(self.pending_start? + self.pending[0].len() as i64)
    }

    /// Decodes until at least one frame has come out, or the stream has ended.
    fn decode_more(&mut self) -> Result<()> {
        let mut frame = ffmpeg::frame::Audio::empty();
        loop {
            if self.decoder.receive_frame(&mut frame).is_ok() {
                return self.take(&frame);
            }
            let mut packet = ffmpeg::Packet::empty();
            if packet.read(&mut self.ictx).is_ok() {
                if packet.stream() == self.index {
                    self.decoder
                        .send_packet(&packet)
                        .context(|| format!("decoding the audio of {}", self.path.display()))?;
                }
                continue;
            }
            // The end: drain the decoder, then the converters.
            let _ = self.decoder.send_eof();
            while self.decoder.receive_frame(&mut frame).is_ok() {
                self.take(&frame)?;
            }
            let mut tail = Vec::new();
            for (c, conv) in self.converters.iter_mut().enumerate() {
                tail.clear();
                conv.finish(&mut tail);
                quantise(&mut tail, self.bits);
                self.pending[c].extend(&tail);
            }
            self.eof = true;
            return Ok(());
        }
    }

    /// Downmixes, converts and queues one decoded frame.
    fn take(&mut self, frame: &ffmpeg::frame::Audio) -> Result<()> {
        if self.pending_start.is_none() {
            let pts = frame.pts().map_or(0.0, |p| p as f64 * self.time_base);
            let at = libm::round((pts - self.video_start) * f64::from(self.rate)) as i64;
            self.pending_start = Some(at);
        }
        let n = frame.samples();
        let inputs = samples(frame, &self.path)?;
        self.scratch.resize(self.gains.len(), Vec::new());
        for (c, row) in self.gains.iter().enumerate() {
            let mixed = &mut self.scratch[c];
            mixed.clear();
            mixed.resize(n, 0.0);
            for (g, input) in row.iter().zip(&inputs) {
                if *g == 1.0 {
                    mixed.iter_mut().zip(input).for_each(|(m, v)| *m += v);
                } else if *g != 0.0 {
                    mixed.iter_mut().zip(input).for_each(|(m, v)| *m += g * v);
                }
            }
            let mut converted = Vec::with_capacity(n + 8);
            self.converters[c].process(mixed, &mut converted);
            quantise(&mut converted, self.bits);
            self.pending[c].extend(&converted);
        }
        Ok(())
    }
}

/// A frame's samples as `f32` (±1.0 full scale), one `Vec` per channel. Integer formats convert
/// exactly (an `i32` holding 24-bit audio fits a float's mantissa).
fn samples(frame: &ffmpeg::frame::Audio, path: &Path) -> Result<Vec<Vec<f32>>> {
    let n = frame.samples();
    let channels = frame.ch_layout().channels() as usize;
    let (size, read): (usize, fn(&[u8]) -> f32) = match frame.format() {
        Sample::U8(_) => (1, |b| (f32::from(b[0]) - 128.0) / 128.0),
        Sample::I16(_) => (2, |b| {
            f32::from(i16::from_le_bytes([b[0], b[1]])) / 32_768.0
        }),
        Sample::I32(_) => (4, |b| {
            i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0
        }),
        Sample::F32(_) => (4, |b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])),
        Sample::F64(_) => (8, |b| {
            f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]) as f32
        }),
        other => {
            return Err(unsupported(format!(
                "the audio of {} decodes to {other:?} samples",
                path.display()
            )));
        }
    };
    Ok((0..channels)
        .map(|c| {
            if frame.is_planar() {
                let bytes = crate::ffi::audio_plane(frame, c, n * size);
                (0..n).map(|i| read(&bytes[i * size..])).collect()
            } else {
                let bytes = crate::ffi::audio_plane(frame, 0, n * channels * size);
                (0..n)
                    .map(|i| read(&bytes[(i * channels + c) * size..]))
                    .collect()
            }
        })
        .collect())
}

/// Rounds samples to `bits` (two's complement: full scale is one step short of +1).
fn quantise(samples: &mut [f32], bits: u8) {
    let scale = (1u32 << (bits - 1)) as f32;
    for v in samples {
        *v = (*v * scale).round().clamp(-scale, scale - 1.0) / scale;
    }
}

/// Each output channel's gain from each of `layout`'s channels: fronts as they are, the centre
/// and surrounds at −3 dB (ITU-R BS.775), the LFE left out; mono is the mean of left and
/// right. A mono stream goes to both sides of a stereo output unchanged.
fn gains(layout: &ffmpeg::ChannelLayout, out: ChannelLayout) -> Vec<Vec<f32>> {
    let n = layout.channels();
    let stereo: Vec<(f32, f32)> = if n == 1 {
        vec![(1.0, 1.0)]
    } else {
        let named = if layout.order() == ffmpeg::ChannelOrder::Unspecified {
            ffmpeg::ChannelLayout::default_for_channels(n)
        } else {
            layout.clone()
        };
        (0..n).map(|i| side(named.channel_from_index(i))).collect()
    };
    match out {
        ChannelLayout::Stereo => vec![
            stereo.iter().map(|g| g.0).collect(),
            stereo.iter().map(|g| g.1).collect(),
        ],
        ChannelLayout::Mono => vec![
            stereo
                .iter()
                .map(|g| if n == 1 { 1.0 } else { 0.5 * (g.0 + g.1) })
                .collect(),
        ],
    }
}

/// A channel's (left, right) gains in a stereo downmix.
fn side(channel: Channel) -> (f32, f32) {
    use Channel::*;
    match channel {
        FrontLeft | StereoLeft => (1.0, 0.0),
        FrontRight | StereoRight => (0.0, 1.0),
        LowFrequency | LowFrequency2 => (0.0, 0.0),
        BackLeft | SideLeft | FrontLeftOfCenter | WideLeft | SurroundDirectLeft | TopFrontLeft
        | TopBackLeft | TopSideLeft | BottomFrontLeft => (MINUS_3DB, 0.0),
        BackRight | SideRight | FrontRightOfCenter | WideRight | SurroundDirectRight
        | TopFrontRight | TopBackRight | TopSideRight | BottomFrontRight => (0.0, MINUS_3DB),
        BackCenter | TopBackCenter => (0.5, 0.5),
        _ => (MINUS_3DB, MINUS_3DB),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantising_keeps_samples_on_the_grid() {
        let mut v = vec![0.5, -1.0, 1.0, 0.1234567, 3.0 / 32_768.0];
        quantise(&mut v, 16);
        assert_eq!(v[..3], [0.5, -1.0, 32_767.0 / 32_768.0]);
        assert_eq!(v[3], (0.1234567f32 * 32_768.0).round() / 32_768.0);
        assert_eq!(v[4], 3.0 / 32_768.0);
    }

    #[test]
    fn downmixes() {
        let five_one = ffmpeg::ChannelLayout::default_for_channels(6);
        let g = gains(&five_one, ChannelLayout::Stereo);
        // L R C LFE (back or side) L R.
        assert_eq!(g[0], [1.0, 0.0, MINUS_3DB, 0.0, MINUS_3DB, 0.0]);
        assert_eq!(g[1], [0.0, 1.0, MINUS_3DB, 0.0, 0.0, MINUS_3DB]);
        let stereo = ffmpeg::ChannelLayout::default_for_channels(2);
        assert_eq!(gains(&stereo, ChannelLayout::Mono), [[0.5, 0.5]]);
        assert_eq!(
            gains(&stereo, ChannelLayout::Stereo),
            [[1.0, 0.0], [0.0, 1.0]]
        );
        let mono = ffmpeg::ChannelLayout::default_for_channels(1);
        assert_eq!(gains(&mono, ChannelLayout::Stereo), [[1.0], [1.0]]);
        assert_eq!(gains(&mono, ChannelLayout::Mono), [[1.0]]);
    }
}
