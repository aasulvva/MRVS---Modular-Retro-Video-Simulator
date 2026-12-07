//! The graph's audio into a file: `[DIGITAL-AUDIO]` blocks encoded with the container's codec
//! (the table [`AudioCodec`] picks from, as for re-encoded passthrough audio). PCM is quantised
//! here, so 16- and 24-bit blocks come out bit-exact; lossy codecs get planar float frames of
//! their frame size. Timestamps count samples from the first block, so the audio starts with
//! the video and can't drift from it.

use ffmpeg::format::Sample;
use ffmpeg::format::sample::Type;
use ffmpeg::{ChannelLayout, ChannelLayoutMask};
use ffmpeg_the_third as ffmpeg;
use mrvs_core::signal::DigitalAudioFormat;

use crate::audio::{AudioCodec, transcode_target};
use crate::error::{Context, IoError, Result, is_again, unsupported};
use crate::info;
use crate::mux::Container;

/// What graph audio of a format is written as in a container.
struct Plan {
    codec: &'static str,
    bit_rate: usize,
}

fn plan(container: Container, codec: AudioCodec, format: &DigitalAudioFormat) -> Result<Plan> {
    codec.check(container)?;
    let bytes = if format.bits <= 16 { 2 } else { 4 };
    let target = transcode_target(container, codec, bytes);
    let rate = format.clock.sample_rate;
    let channels = format.clock.channels() as u32;
    if let Some(want) = target.rate
        && want != rate
    {
        return Err(unsupported(format!(
            ".{} takes {want} Hz audio, not {rate} Hz: set the source's audio rate to {want}",
            container.extension()
        )));
    }
    let (min, max) = target.channels;
    if !(min..=max).contains(&channels) {
        return Err(unsupported(format!(
            ".{} takes {min} to {max} audio channels, not {channels}",
            container.extension()
        )));
    }
    let encoder = info::require_encoder(target.codec)?;
    let audio = encoder
        .audio()
        .ok_or_else(|| unsupported(format!("{} isn't an audio encoder", target.codec)))?;
    if let Some(mut rates) = audio.rates()
        && !rates.any(|r| r as u32 == rate)
    {
        return Err(unsupported(format!(
            "{} doesn't take {rate} Hz audio: set the source's audio rate to 48000",
            target.codec
        )));
    }
    Ok(Plan {
        codec: target.codec,
        bit_rate: target.bit_rate_per_channel * channels as usize,
    })
}

/// Checks, without creating anything, that the graph's audio of `format` can be written to
/// `container` with `codec`: the container's rate and channel limits, and that FFmpeg has the
/// encoder.
pub fn check_graph_audio(
    container: Container,
    codec: AudioCodec,
    format: &DigitalAudioFormat,
) -> Result<()> {
    plan(container, codec, format).map(|_| ())
}

/// An output stream fed with the graph's audio blocks.
pub(crate) struct GraphAudioTrack {
    encoder: ffmpeg::encoder::audio::Encoder,
    rate: u32,
    channels: usize,
    sample: Sample,
    mask: ChannelLayoutMask,
    /// Samples per frame the encoder needs (`None`: any number).
    frame_size: Option<usize>,
    /// Samples not yet encoded, per channel.
    pending: Vec<Vec<f32>>,
    /// Timestamp of the next sample to encode, in 1/rate.
    next_pts: i64,
    out_index: usize,
    out_tb: ffmpeg::Rational,
}

impl GraphAudioTrack {
    /// Opens the encoder and adds the output stream to `octx` (before the header is written).
    pub(crate) fn open(
        format: &DigitalAudioFormat,
        codec: AudioCodec,
        container: Container,
        octx: &mut ffmpeg::format::context::Output,
    ) -> Result<GraphAudioTrack> {
        let plan = plan(container, codec, format)?;
        let codec = info::require_encoder(plan.codec)?;
        let audio_codec = codec
            .audio()
            .ok_or_else(|| unsupported(format!("{} isn't an audio encoder", plan.codec)))?;
        let sample = audio_codec
            .formats()
            .and_then(|mut f| f.next())
            .ok_or_else(|| unsupported(format!("{} lists no sample formats", plan.codec)))?;
        let rate = format.clock.sample_rate;
        let channels = format.clock.channels();
        let mask = if channels == 1 {
            ChannelLayoutMask::MONO
        } else {
            ChannelLayoutMask::STEREO
        };
        let mut ctx = ffmpeg::codec::Context::new_with_codec(codec)
            .encoder()
            .audio()
            .context(|| format!("creating the {} encoder", plan.codec))?;
        ctx.set_rate(rate as i32);
        ctx.set_format(sample);
        ctx.set_ch_layout(ChannelLayout::default_for_channels(channels as u32));
        ctx.set_time_base(ffmpeg::Rational::new(1, rate as i32));
        if plan.bit_rate > 0 {
            ctx.set_bit_rate(plan.bit_rate);
        }
        if octx
            .format()
            .flags()
            .contains(ffmpeg::format::Flags::GLOBAL_HEADER)
        {
            ctx.set_flags(ffmpeg::codec::flag::Flags::GLOBAL_HEADER);
        }
        let encoder = ctx
            .open_as(codec)
            .context(|| format!("opening the {} encoder", plan.codec))?;
        let variable = codec
            .capabilities()
            .contains(ffmpeg::codec::capabilities::Capabilities::VARIABLE_FRAME_SIZE);
        let frame_size =
            (!variable && encoder.frame_size() > 0).then(|| encoder.frame_size() as usize);
        let mut out = octx
            .add_stream(ffmpeg::encoder::find(ffmpeg::codec::Id::None))
            .context(|| "adding the audio stream".into())?;
        out.copy_parameters_from_context(&encoder);
        out.set_time_base(ffmpeg::Rational::new(1, rate as i32));
        let out_index = out.index();
        Ok(GraphAudioTrack {
            encoder,
            rate,
            channels,
            sample,
            mask,
            frame_size,
            pending: vec![Vec::new(); channels],
            next_pts: 0,
            out_index,
            out_tb: ffmpeg::Rational::new(1, rate as i32),
        })
    }

    /// Reads the output stream's final time base, once the header is written.
    pub(crate) fn started(&mut self, octx: &ffmpeg::format::context::Output) {
        if let Some(stream) = octx.stream(self.out_index) {
            self.out_tb = stream.time_base();
        }
    }

    /// Encodes the next block (one slice per channel) and writes what the encoder gives back.
    pub(crate) fn write(
        &mut self,
        octx: &mut ffmpeg::format::context::Output,
        channels: &[&[f32]],
    ) -> Result<()> {
        if channels.len() != self.channels {
            return Err(unsupported(format!(
                "a block of {} audio channels came to a track of {}",
                channels.len(),
                self.channels
            )));
        }
        for (pending, channel) in self.pending.iter_mut().zip(channels) {
            pending.extend_from_slice(channel);
        }
        match self.frame_size {
            Some(step) => {
                while self.pending[0].len() >= step {
                    self.encode(step)?;
                }
            }
            None => self.encode(self.pending[0].len())?,
        }
        self.write_packets(octx)
    }

    /// Encodes what's left and flushes the encoder.
    pub(crate) fn finish(&mut self, octx: &mut ffmpeg::format::context::Output) -> Result<()> {
        self.encode(self.pending[0].len())?;
        self.encoder
            .send_eof()
            .context(|| "flushing the audio encoder".into())?;
        self.write_packets(octx)
    }

    /// Encodes the first `n` pending samples as one frame (none: nothing).
    fn encode(&mut self, n: usize) -> Result<()> {
        if n == 0 {
            return Ok(());
        }
        let mut frame = ffmpeg::frame::Audio::new(self.sample, n, self.mask);
        frame.set_rate(self.rate);
        let channels = self.channels;
        let samples: Vec<&[f32]> = self.pending.iter().map(|c| &c[..n]).collect();
        match self.sample {
            Sample::I16(kind) => fill(&mut frame, kind, &samples, channels, |v| {
                quantise(v, 16) as i16
            })?,
            Sample::I32(kind) => fill(&mut frame, kind, &samples, channels, |v| quantise(v, 32))?,
            Sample::F32(kind) => fill(&mut frame, kind, &samples, channels, |v| v)?,
            Sample::F64(kind) => fill(&mut frame, kind, &samples, channels, f64::from)?,
            other => {
                return Err(unsupported(format!(
                    "the audio encoder wants {other:?} samples"
                )));
            }
        }
        for pending in &mut self.pending {
            pending.drain(..n);
        }
        frame.set_pts(Some(self.next_pts));
        self.next_pts += n as i64;
        self.encoder
            .send_frame(&frame)
            .context(|| "encoding audio".into())
    }

    fn write_packets(&mut self, octx: &mut ffmpeg::format::context::Output) -> Result<()> {
        let tb = ffmpeg::Rational::new(1, self.rate as i32);
        loop {
            let mut packet = ffmpeg::Packet::empty();
            match self.encoder.receive_packet(&mut packet) {
                Ok(()) => {
                    packet.rescale_ts(tb, self.out_tb);
                    packet.set_stream(self.out_index);
                    packet
                        .write_interleaved(octx)
                        .context(|| "writing audio".into())?;
                }
                Err(e) if e == ffmpeg::Error::Eof || is_again(&e) => return Ok(()),
                Err(source) => {
                    return Err(IoError::Ffmpeg {
                        context: "encoding audio".into(),
                        source,
                    });
                }
            }
        }
    }
}

/// A sample (±1.0 full scale) as a `bits`-bit integer, rounded and clipped. Samples already on
/// that grid (or a coarser one) come out exactly.
fn quantise(v: f32, bits: u32) -> i32 {
    let scale = libm::ldexp(1.0, bits as i32 - 1);
    (f64::from(v) * scale).round().clamp(-scale, scale - 1.0) as i32
}

/// Native-endian bytes of a sample, for packed frames.
trait NeBytes: Copy {
    const SIZE: usize;
    fn put(self, out: &mut [u8]);
}

macro_rules! ne_bytes {
    ($($t:ty),*) => {$(
        impl NeBytes for $t {
            const SIZE: usize = std::mem::size_of::<$t>();
            fn put(self, out: &mut [u8]) {
                out.copy_from_slice(&self.to_ne_bytes());
            }
        }
    )*};
}
ne_bytes!(i16, i32, f32, f64);

/// Writes planar `samples` into `frame`, packed or planar, converted by `to`.
fn fill<T: NeBytes + ffmpeg::frame::audio::Sample>(
    frame: &mut ffmpeg::frame::Audio,
    kind: Type,
    samples: &[&[f32]],
    channels: usize,
    to: impl Fn(f32) -> T,
) -> Result<()> {
    let n = samples.first().map_or(0, |c| c.len());
    match kind {
        Type::Packed => {
            let data = frame.data_mut(0);
            for i in 0..n {
                for (c, channel) in samples.iter().enumerate() {
                    let at = (i * channels + c) * T::SIZE;
                    to(channel[i]).put(&mut data[at..at + T::SIZE]);
                }
            }
        }
        Type::Planar => {
            // Only the first plane's line size is set for audio: index the planes as samples.
            for (c, channel) in samples.iter().enumerate() {
                for (out, &v) in frame.plane_mut::<T>(c).iter_mut().zip(*channel) {
                    *out = to(v);
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantising_keeps_samples_on_the_grid() {
        for k in [-32768, -1, 0, 1, 12345, 32767] {
            let v = k as f32 / 32768.0;
            assert_eq!(quantise(v, 16), k);
            assert_eq!(quantise(v, 32), k << 16);
        }
        for k in [-(1 << 23), -1, 0, 1, 4_567_891, (1 << 23) - 1] {
            let v = k as f32 / (1 << 23) as f32;
            assert_eq!(quantise(v, 32), k << 8, "{k}");
        }
        assert_eq!(quantise(1.0, 16), 32767);
        assert_eq!(quantise(-2.0, 16), -32768);
    }
}
