//! The MPEG engine: an MPEG-1/MPEG-2 recorder and player, shared by the MPEG-family formats
//! (DVD, Video CD and Super Video CD so far; HDV, IMX, XDCAM and D-VHS use it too).
//!
//! 1. **Conversion** to the format's coded raster ([`MpegSpec::native`]), with
//!    `mrvs_video`'s [`Converter`].
//! 2. **Encoding** with FFmpeg's `mpeg2video` or `mpeg1video` under the format's rate control
//!    ([`RateControl`]: VBR or CBR, peak rate, VBV buffer), GOP structure ([`Gop`]) and encoder
//!    effort ([`Effort`]). Two-pass encoding spools the converted frames ([`mrvs_io::Spool`]) and codes
//!    them again at the end, streamed through [`MpegEngine::drain`].
//! 3. **Soft 2:3 pulldown** ([`pulldown`]) for film on 525-line formats.
//! 4. **The medium** ([`Medium`]): the bytes of each coded picture that don't play back.
//! 5. **Decoding** with FFmpeg (with its error concealment), pictures matched to the stream by
//!    timestamp so a lost picture repeats the one before. The player decodes damaged pictures
//!    or holds the last good one ([`OnError`]); then the **player's output** ([`PlayerOutput`]).
//!
//! The coded pictures (after the medium) are the `[RAW-VIDEO]` output; [`es`] reads their
//! headers and [`check`] checks them against a format's rules.

pub mod check;
pub mod es;
pub mod pulldown;

use std::collections::BTreeMap;
use std::ops::Range;

use mrvs_core::Rational;
use mrvs_core::module::ModuleError;
use mrvs_core::signal::{
    CodecId, ContainerHint, FieldOrder, Frame, FrameFormat, RawPacket, RawStreamInfo, Scan,
};
use mrvs_io::{Pass, RawDecodeOptions, RawDecoder, RawEncoder};
use mrvs_video::digital::aspect::{ASPECT_4_3, ASPECT_16_9, aspect_of, par_for};
use mrvs_video::digital::{Converter, Fit, ParConvention, RateMode, Scaling, Spec};

use mrvs_io::Spool;

/// How the bit rate is controlled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BitrateMode {
    /// Variable: the average rate, with peaks up to the maximum.
    #[default]
    Vbr,
    /// Constant: every second gets the same bits (stuffed if need be).
    Cbr,
}

/// The rate control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateControl {
    pub mode: BitrateMode,
    /// The average (VBR) or constant (CBR) rate, bit/s.
    pub bitrate: u64,
    /// The peak rate, bit/s (VBR).
    pub max_bitrate: u64,
    /// The VBV buffer, bits.
    pub vbv_bits: u64,
}

/// The group-of-pictures structure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gop {
    /// Pictures per GOP (N).
    pub length: u32,
    /// B-pictures between references (M − 1).
    pub b_frames: u32,
    /// Closed GOPs: B-pictures at a GOP's start don't refer back into the previous one.
    pub closed: bool,
}

/// How hard the encoder works.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Effort {
    /// An authoring encoder: rate-distortion mode decisions, trellis quantisation, 10-bit DC,
    /// the intra VLC table and the non-linear quantiser (the alternate scan when interlaced).
    #[default]
    Authoring,
    /// A real-time hardware encoder, as in a DVD recorder: FFmpeg's plain defaults.
    Realtime,
}

/// What the player outputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PlayerOutput {
    /// An interlaced player (480i / 576i / 1080i): film is shown through 2:3 pulldown at 29.97
    /// frames/s top field first, and progressive full-height pictures are output as interlaced
    /// frames. SIF and 720p pictures stay as they are.
    #[default]
    Interlaced,
    /// A progressive-scan player: pictures as decoded (film at 23.976 frames/s).
    Progressive,
    /// A player sending a TV the full raster, as (Super) Video CD players and HDV decks do: as
    /// [`PlayerOutput::Interlaced`], then SIF's lines doubled (each line in both fields, film
    /// through 2:3 to 29.97 frames/s), pictures narrower than 720 samples scaled onto BT.601's
    /// nominal picture of 720 × 480 / 576, and HDV's 1440 × 1080 onto BT.709's 1920 × 1080.
    Tv,
}

/// What the player does with pictures the medium damaged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum OnError {
    /// Skips what it couldn't read and decodes the rest: FFmpeg conceals the missing slices,
    /// and the damage spreads through the predicted pictures until the next I-picture.
    #[default]
    Skip,
    /// Holds the last good picture until a clean I-picture: every picture that is damaged or
    /// predicted from a damaged one is replaced.
    Freeze,
}

/// What to record and how.
#[derive(Debug, Clone, PartialEq)]
pub struct MpegSpec {
    pub codec: CodecId,
    /// The coded format. With [`MpegSpec::pulldown`], 23.976 frames/s progressive.
    pub native: FrameFormat,
    pub rate: RateControl,
    pub gop: Gop,
    pub two_pass: bool,
    pub effort: Effort,
    /// Soft 2:3 pulldown to 29.97 frames/s.
    pub pulldown: bool,
    /// Progressive pictures sent as progressive segmented frames: an interlaced sequence with
    /// each picture flagged progressive ([`pulldown::patch_psf`]), as HDV 1080 records 25p and
    /// 30p.
    pub psf: bool,
    /// FFmpeg's `level` (4 High, 6 High-1440, 8 Main) at Main Profile, where its choice from
    /// the raster alone would be wrong; `None` leaves both to FFmpeg.
    pub level: Option<u8>,
    pub player: PlayerOutput,
    pub on_error: OnError,
    /// `video_format` for a sequence display extension, if one is wanted.
    pub video_format: Option<u8>,
    /// How input of another shape fits the coded raster.
    pub fit: Fit,
    /// The medium's container, for the `[RAW-VIDEO]` stream.
    pub container: ContainerHint,
}

/// The medium the stream is recorded on. Plays back each coded picture (in coded order) and
/// says which of its bytes didn't come back.
pub trait Medium: Send {
    fn read(&mut self, index: u64, packet: &RawPacket) -> Vec<Range<usize>>;
}

/// What came out of the player: decoded pictures and the coded pictures as played back.
#[derive(Debug, Default)]
pub struct Played {
    pub frames: Vec<Frame>,
    pub packets: Vec<RawPacket>,
}

impl Played {
    fn extend(&mut self, other: Played) {
        self.frames.extend(other.frames);
        self.packets.extend(other.packets);
    }
}

fn io(e: mrvs_io::IoError) -> ModuleError {
    ModuleError::Other(format!("MPEG: {e}"))
}

/// FFmpeg's options for `spec`. MPEG-1 has no sequence display extension, 10-bit DC, intra VLC
/// table, non-linear quantiser or alternate scan: those go to MPEG-2 alone.
pub fn encoder_options(spec: &MpegSpec) -> Vec<(String, String)> {
    let r = &spec.rate;
    let mpeg2 = spec.codec == CodecId::Mpeg2Video;
    let mut o: Vec<(&str, String)> = vec![
        ("b", r.bitrate.to_string()),
        ("bufsize", r.vbv_bits.to_string()),
        ("g", spec.gop.length.to_string()),
        ("bf", spec.gop.b_frames.to_string()),
        // GOPs of exactly N pictures: no scene-change I-pictures.
        ("sc_threshold", "1000000000".into()),
        ("mpv_flags", "+strict_gop".into()),
    ];
    match r.mode {
        BitrateMode::Vbr => o.push(("maxrate", r.max_bitrate.to_string())),
        BitrateMode::Cbr => {
            o.push(("maxrate", r.bitrate.to_string()));
            o.push(("minrate", r.bitrate.to_string()));
        }
    }
    if spec.gop.closed {
        o.push(("flags", "+cgop".into()));
    }
    if let Some(level) = spec.level.filter(|_| mpeg2) {
        // FFmpeg takes a level only with the profile: Main.
        o.push(("profile", "4".into()));
        o.push(("level", level.to_string()));
    }
    if !mpeg2 {
        // Motion vectors within ±64 samples: FFmpeg then sets MPEG-1's constrained parameters
        // flag (when the raster, rate and buffer allow it, as a Video CD's do).
        o.push(("me_range", "64".into()));
    }
    if let Some(v) = spec.video_format.filter(|_| mpeg2) {
        o.push(("video_format", v.to_string()));
        o.push(("seq_disp_ext", "1".into()));
    }
    if spec.effort == Effort::Authoring {
        for (k, v) in [
            ("mbd", "rd"),
            ("trellis", "2"),
            ("cmp", "2"),
            ("subcmp", "2"),
        ] {
            o.push((k, v.into()));
        }
        if mpeg2 {
            for (k, v) in [
                ("dc", "10"),
                ("intra_vlc", "1"),
                ("non_linear_quant", "1"),
                // The non-linear quantiser's limit.
                ("qmax", "28"),
            ] {
                o.push((k, v.into()));
            }
        }
        if mpeg2 && spec.native.scan != Scan::Progressive {
            o.push(("alternate_scan", "1".into()));
        }
    }
    o.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

/// Where the engine is.
enum Stage {
    /// Taking input (and, two-pass, running the first pass).
    Recording,
    /// Two-pass: coding the spool again.
    SecondPass,
    Done,
}

/// An MPEG recorder and player. Push frames in order; at the end call [`MpegEngine::finish`],
/// then [`MpegEngine::drain`] until it returns `None`.
pub struct MpegEngine {
    spec: MpegSpec,
    /// The input relabelled (24 → 23.976 frames/s film, every frame kept).
    relabel: Option<FrameFormat>,
    converter: Converter,
    options: Vec<(String, String)>,
    encoder: RawEncoder,
    info: RawStreamInfo,
    decoder: RawDecoder,
    medium: Option<Box<dyn Medium>>,
    spool: Option<Spool>,
    stage: Stage,
    /// Pictures coded in the pass being played.
    pictures: u64,
    /// Coded pictures played back.
    played: u64,
    /// Decoded pictures put in display order (within one batch from the decoder).
    held: BTreeMap<i64, Frame>,
    /// The next display index to output.
    next: i64,
    /// The last picture output, repeated for lost ones.
    last: Option<Frame>,
    /// The last undamaged picture output (for [`OnError::Freeze`]).
    last_good: Option<Frame>,
    /// Whether the older and the newer reference picture (in coded order) are damaged or
    /// predicted from damage.
    refs: (bool, bool),
    /// Display index → damaged or predicted from damage, for pictures not yet shown.
    tainted: BTreeMap<i64, bool>,
    /// The format decoded pictures are labelled with before the player's stages.
    labelled: FrameFormat,
    /// The player's conversions, in order: the interlaced player's 2:3 pulldown, for film;
    /// a TV player's line doubling and scaling.
    stages: Vec<Converter>,
    output: FrameFormat,
}

impl MpegEngine {
    pub fn new(
        input: FrameFormat,
        spec: &MpegSpec,
        medium: Option<Box<dyn Medium>>,
    ) -> Result<MpegEngine, ModuleError> {
        let native = spec.native;
        // Film at 24 frames/s plays at 23.976 on 525-line media, every frame kept.
        let film = native.frame_rate == Rational::new(24000, 1001);
        let relabel = (film && input.frame_rate == Rational::integer(24)).then_some(FrameFormat {
            frame_rate: native.frame_rate,
            ..input
        });
        let source = relabel.unwrap_or(input);
        let target = Spec {
            width: native.width,
            height: native.height,
            scan: native.scan,
            frame_rate: native.frame_rate,
            par: native.par,
            color_model: native.color_model,
            subsampling: native.subsampling,
            siting: native.siting,
            colorimetry: native.colorimetry,
            bit_depth: native.bit_depth,
            fit: spec.fit,
            // Interlaced coding gets each field from its own instant (2:3 from film when
            // pulldown is off, real fields from 59.94p).
            rate: RateMode::PerField,
            ..Spec::keep(&source)
        };
        let converter = Converter::new(source, &target)?;
        let options = encoder_options(spec);
        let pass = if spec.two_pass {
            Pass::First
        } else {
            Pass::One
        };
        let encoder = RawEncoder::with_pass(spec.codec, &native, &options, &pass).map_err(io)?;
        let mut info = encoder.info().clone();
        info.container = spec.container;
        if spec.pulldown {
            info.time_base = pulldown::FIELD_TIME_BASE;
        }
        let decoder = RawDecoder::new(&info, &RawDecodeOptions::default()).map_err(io)?;
        let coded = info.coded_format;
        let interlaced = spec.player != PlayerOutput::Progressive;
        let (mut stages, labelled) = match (interlaced, spec.pulldown, coded.scan) {
            (true, true, _) => {
                let spec = Spec {
                    scan: Scan::Interlaced(FieldOrder::Tff),
                    frame_rate: Rational::NTSC_FRAME,
                    rate: RateMode::PerField,
                    ..Spec::keep(&coded)
                };
                (vec![Converter::new(coded, &spec)?], coded)
            }
            // Full-height progressive pictures go out as interlaced frames; SIF and 720p stay
            // as they are.
            (true, false, Scan::Progressive) if matches!(coded.height, 480 | 576 | 1080) => (
                vec![],
                FrameFormat {
                    scan: Scan::Interlaced(FieldOrder::Tff),
                    ..coded
                },
            ),
            _ => (vec![], coded),
        };
        if spec.player == PlayerOutput::Tv {
            let shown = stages.last().map_or(labelled, Converter::output);
            stages.extend(tv_stages(shown)?);
        }
        let output = stages.last().map_or(labelled, Converter::output);
        Ok(MpegEngine {
            spec: spec.clone(),
            relabel,
            converter,
            options,
            encoder,
            info,
            decoder,
            medium,
            spool: if spec.two_pass {
                Some(Spool::new(native, false)?)
            } else {
                None
            },
            stage: Stage::Recording,
            pictures: 0,
            played: 0,
            held: BTreeMap::new(),
            next: 0,
            last: None,
            last_good: None,
            refs: (false, false),
            tainted: BTreeMap::new(),
            labelled,
            stages,
            output,
        })
    }

    /// Plays back through `medium` from now on (a module installs it once it has its seeder).
    pub fn set_medium(&mut self, medium: Box<dyn Medium>) {
        self.medium = Some(medium);
    }

    /// The player's output format.
    pub fn output(&self) -> FrameFormat {
        self.output
    }

    /// The coded stream's description.
    pub fn stream(&self) -> &RawStreamInfo {
        &self.info
    }

    /// Records one input frame; returns what has played back.
    pub fn push(&mut self, frame: Frame) -> Result<Played, ModuleError> {
        let frame = match self.relabel {
            Some(f) => frame.with_format(f)?,
            None => frame,
        };
        self.converter.push(frame)?;
        self.pump()
    }

    /// Ends the input. One pass: flushes everything. Two-pass: ends the first pass; the second
    /// comes out of [`MpegEngine::drain`].
    pub fn finish(&mut self) -> Result<Played, ModuleError> {
        self.converter.finish();
        let mut out = self.pump()?;
        if self.spec.two_pass {
            self.encoder.finish().map_err(io)?;
            let stats = self.encoder.stats().to_string();
            self.encoder = RawEncoder::with_pass(
                self.spec.codec,
                &self.spec.native,
                &self.options,
                &Pass::Second(stats),
            )
            .map_err(io)?;
            self.stage = Stage::SecondPass;
        } else {
            out.extend(self.end()?);
        }
        Ok(out)
    }

    /// The next part of a two-pass encode's second pass (a GOP's worth), or `None` once it is
    /// all out.
    pub fn drain(&mut self) -> Result<Option<Played>, ModuleError> {
        if !matches!(self.stage, Stage::SecondPass) {
            return Ok(None);
        }
        let mut out = Played::default();
        let spool = self.spool.as_mut().expect("two-pass");
        let mut frames = Vec::new();
        for _ in 0..self.spec.gop.length.max(1) {
            match spool.read()? {
                Some(f) => frames.push(f),
                None => break,
            }
        }
        let exhausted = frames.len() < self.spec.gop.length.max(1) as usize;
        for f in frames {
            self.pictures += 1;
            let packets = self.encoder.encode(&f).map_err(io)?;
            out.extend(self.play(packets)?);
        }
        if exhausted {
            out.extend(self.end()?);
        }
        Ok(Some(out))
    }

    fn pump(&mut self) -> Result<Played, ModuleError> {
        let mut out = Played::default();
        while let Some(frame) = self.converter.pop()? {
            let frame = frame.with_format(self.spec.native)?;
            match &mut self.spool {
                Some(spool) => {
                    spool.push(&frame)?;
                    self.encoder.encode(&frame).map_err(io)?;
                }
                None => {
                    self.pictures += 1;
                    let packets = self.encoder.encode(&frame).map_err(io)?;
                    out.extend(self.play(packets)?);
                }
            }
        }
        Ok(out)
    }

    /// Flushes the encoder, the decoder and the player.
    fn end(&mut self) -> Result<Played, ModuleError> {
        let packets = self.encoder.finish().map_err(io)?;
        let mut out = self.play(packets)?;
        let frames = self.decoder.flush_timed().map_err(io)?;
        out.frames.extend(self.receive(frames)?);
        // Whatever never came out is lost: the last picture stays on screen.
        while self.next < self.pictures as i64 {
            let frame = self.repeat()?;
            self.tainted.remove(&self.next);
            self.next += 1;
            out.frames.extend(self.show(frame)?);
        }
        for i in 0..self.stages.len() {
            self.stages[i].finish();
            let mut frames = Vec::new();
            while let Some(f) = self.stages[i].pop()? {
                frames.push(f);
            }
            out.frames
                .extend(through(&mut self.stages[i + 1..], frames)?);
        }
        self.stage = Stage::Done;
        Ok(out)
    }

    /// Plays coded pictures back through the medium and the decoder.
    fn play(&mut self, packets: Vec<RawPacket>) -> Result<Played, ModuleError> {
        let mut out = Played::default();
        for mut packet in packets {
            if self.spec.pulldown {
                pulldown::patch(&mut packet);
            } else if packet.duration == 0 {
                // FFmpeg's MPEG encoders leave it unset: a picture is a frame.
                let frame = self.info.coded_format.frame_rate.recip().to_f64();
                packet.duration = (frame / self.info.time_base.to_f64()).round() as i64;
            }
            if self.spec.psf {
                pulldown::patch_psf(&mut packet);
            }
            if let Some(medium) = &mut self.medium {
                let lost = medium.read(self.played, &packet);
                let damaged = lost.iter().any(|r| r.start < r.end.min(packet.data.len()));
                self.taint(&packet, damaged);
                remove(&mut packet.data, lost);
            }
            self.played += 1;
            // An empty packet would tell the decoder the stream has ended.
            if !packet.data.is_empty() {
                let frames = self.decoder.decode_timed(&packet).map_err(io)?;
                out.frames.extend(self.receive(frames)?);
                out.packets.push(packet);
            }
        }
        Ok(out)
    }

    /// The display index of a packet's or picture's timestamp.
    fn display_index(&self, pts: i64) -> i64 {
        if self.spec.pulldown {
            pulldown::picture_at(pts)
        } else {
            pts
        }
    }

    /// Tracks damage through prediction, in coded order: an I-picture is tainted only by its
    /// own damage, a P-picture also by its reference, a B-picture by either of its two (only
    /// the I-picture's at the start of a closed GOP).
    fn taint(&mut self, packet: &RawPacket, damaged: bool) {
        let Some(picture) = es::pictures(&packet.data).into_iter().next() else {
            return;
        };
        let (older, newer) = self.refs;
        let tainted = match picture.header.coding_type {
            es::PictureType::B => damaged || older || newer,
            es::PictureType::P => damaged || newer,
            _ => damaged,
        };
        match picture.header.coding_type {
            es::PictureType::B => {}
            es::PictureType::I if picture.gop_header.is_some_and(|g| g.closed) => {
                self.refs = (tainted, tainted);
            }
            _ => self.refs = (newer, tainted),
        }
        if let Some(pts) = packet.pts {
            let k = self.display_index(pts);
            self.tainted.insert(k, tainted);
        }
    }

    /// Puts decoded pictures in display order. The decoder outputs in display order, so a
    /// picture arriving means every earlier one that hasn't is lost.
    fn receive(&mut self, frames: Vec<(Option<i64>, Frame)>) -> Result<Vec<Frame>, ModuleError> {
        let mut out = Vec::new();
        for (pts, frame) in frames {
            let k = match pts {
                Some(t) => self.display_index(t),
                None => self.held.last_key_value().map_or(self.next, |(k, _)| k + 1),
            };
            if k < self.next || k >= self.pictures as i64 {
                continue;
            }
            self.held.insert(k, frame);
        }
        while let Some((&k, _)) = self.held.first_key_value() {
            while self.next < k {
                let frame = self.repeat()?;
                self.tainted.remove(&self.next);
                self.next += 1;
                out.extend(self.show(frame)?);
            }
            let mut frame = self.held.remove(&k).expect("held");
            let tainted = self.tainted.remove(&k).unwrap_or(false);
            if tainted && self.spec.on_error == OnError::Freeze {
                frame = self.repeat()?;
            } else if !tainted {
                self.last_good = Some(frame.clone());
            }
            self.next += 1;
            out.extend(self.show(frame)?);
        }
        Ok(out)
    }

    /// The picture to show for a lost one: the last shown (the last good one when freezing),
    /// or black.
    fn repeat(&self) -> Result<Frame, ModuleError> {
        let last = match self.spec.on_error {
            OnError::Skip => &self.last,
            OnError::Freeze => &self.last_good,
        };
        match last {
            Some(f) => Ok(f.clone()),
            None => Ok(Frame::new(self.info.coded_format)?),
        }
    }

    /// Outputs one decoded picture through the player.
    fn show(&mut self, frame: Frame) -> Result<Vec<Frame>, ModuleError> {
        self.last = Some(frame.clone());
        let frame = frame.with_format(self.labelled)?;
        through(&mut self.stages, vec![frame])
    }
}

/// Passes `frames` through the player's `stages` in turn.
fn through(stages: &mut [Converter], mut frames: Vec<Frame>) -> Result<Vec<Frame>, ModuleError> {
    for stage in stages {
        let mut out = Vec::new();
        for f in frames {
            stage.push(f)?;
            while let Some(f) = stage.pop()? {
                out.push(f);
            }
        }
        frames = out;
    }
    Ok(frames)
}

/// A TV player's conversions of what it shows (`shown`) to the full BT.601 raster.
/// - SIF's lines doubled, each in both fields (nearest-neighbour, so exactly), as the
///   (Super) Video CD players' decoders send a field's worth of lines to both fields; film at
///   23.976 goes through 2:3 to 29.97 interlaced on the way.
/// - Pictures narrower than 720 samples scaled across onto its nominal picture (352 → 704,
///   480 → 720), line by line; HDV's 1440 × 1080 onto 1920 square pixels, as a deck's HD
///   output sends it.
fn tv_stages(shown: FrameFormat) -> Result<Vec<Converter>, ModuleError> {
    let mut stages = Vec::new();
    let mut at = shown;
    if at.scan == Scan::Progressive && matches!(at.height, 240 | 288) {
        let film = at.frame_rate == Rational::new(24000, 1001);
        let spec = Spec {
            height: at.height * 2,
            scan: Scan::Interlaced(FieldOrder::Tff),
            frame_rate: if film {
                Rational::NTSC_FRAME
            } else {
                at.frame_rate
            },
            // Lines half as tall.
            par: at.par.mul(Rational::integer(2)),
            scaling: Scaling::Nearest,
            rate: RateMode::PerField,
            ..Spec::keep(&at)
        };
        let c = Converter::new(at, &spec)?;
        at = c.output();
        stages.push(c);
    }
    if at.width < 720 && matches!(at.height, 480 | 576) {
        let wide = aspect_of(at.width, at.height, at.par, ParConvention::Itu) > 1.55;
        let aspect = if wide { ASPECT_16_9 } else { ASPECT_4_3 };
        let spec = Spec {
            width: 720,
            par: par_for(720, at.height, aspect, ParConvention::Itu),
            ..Spec::keep(&at)
        };
        stages.push(Converter::new(at, &spec)?);
    }
    if at.width == 1440 && at.height == 1080 {
        let spec = Spec {
            width: 1920,
            par: Rational::integer(1),
            ..Spec::keep(&at)
        };
        stages.push(Converter::new(at, &spec)?);
    }
    Ok(stages)
}

/// Removes the byte ranges `lost` (in any order, possibly overlapping) from `data`.
fn remove(data: &mut Vec<u8>, mut lost: Vec<Range<usize>>) {
    if lost.is_empty() {
        return;
    }
    lost.sort_by_key(|r| r.start);
    let mut keep = Vec::with_capacity(data.len());
    let mut at = 0;
    for r in lost {
        let (start, end) = (r.start.min(data.len()), r.end.min(data.len()));
        if start > at {
            keep.extend_from_slice(&data[at..start]);
        }
        at = at.max(end);
    }
    keep.extend_from_slice(&data[at.min(data.len())..]);
    *data = keep;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lost_ranges_are_cut_out() {
        let mut d: Vec<u8> = (0..10).collect();
        remove(&mut d, vec![7..9, 1..3, 2..4]);
        assert_eq!(d, vec![0, 4, 5, 6, 9]);
        let mut d: Vec<u8> = (0..4).collect();
        remove(&mut d, vec![3..4, 2..100]);
        assert_eq!(d, vec![0, 1], "past the end");
    }
}
