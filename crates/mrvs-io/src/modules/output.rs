//! `output.video_file`: encodes `[DIGITAL-VIDEO]` frames into a video file, as they are (no scaling,
//! rate change or deinterlacing), with x264, x265 or ProRes, with the graph's audio from its
//! optional `[DIGITAL-AUDIO]` input or, unwired, the source file's passed through. What the chosen
//! profile can't store is converted, and reported as notices.

use std::path::PathBuf;
use std::sync::Arc;

use mrvs_core::module::{
    AvPair, Category, Connections, Context, EnumOption, Module, ModuleDescriptor, ModuleError,
    Outputs, ParamHints, ParamKind, ParamSpec, ParamValue, Params, PathRole, PortSpec, Ports,
    Preset, Setup, Unit, When, check_av_formats, hint,
};
use mrvs_core::signal::{
    AudioBlock, AudioClock, DigitalAudioFormat, FrameFormat, Signal, SignalFormat, SignalKind,
};

use super::frame_span;
use crate::{
    AudioCodec, AudioSource, Container, H264_LEVELS, InterlaceCoding, Profile, QuantMatrix,
    RateControl, Speed, Tune, VideoCodec, VideoFileWriter, VideoSettings, check_graph_audio,
    check_video_file,
};

pub const TYPE_ID: &str = "output.video_file";

/// The extensions `auto` recognises.
pub const EXTENSIONS: &[&str] = &["mkv", "mp4", "mov", "mxf"];

const fn opt(id: &'static str, label: &'static str) -> EnumOption {
    EnumOption { id, label }
}

const CONTAINERS: &[EnumOption] = &[
    opt("auto", "From the file extension"),
    opt("mkv", "Matroska (.mkv)"),
    opt("mp4", "MPEG-4 (.mp4)"),
    opt("mov", "QuickTime (.mov)"),
    opt("mxf", "MXF (.mxf, ProRes only)"),
];

const AUDIO: &[EnumOption] = &[
    opt(
        "source",
        "The audio input, or unwired the source file's (in the container's own codec)",
    ),
    opt("file", "The source file's, even with the audio input wired"),
    opt("pcm", "As PCM (MKV, MOV, MXF)"),
    opt("aac", "As AAC (MP4, MOV, MKV)"),
    opt("none", "None"),
];

const CODECS: &[EnumOption] = &[
    opt("x264", "H.264 (x264)"),
    opt("x265", "HEVC (x265)"),
    opt("prores", "Apple ProRes (prores_ks)"),
];

/// Profile ids, each with its codec's prefix.
const PROFILES: &[(EnumOption, Profile)] = &[
    (
        opt("auto", "Auto (the lowest that fits the input)"),
        Profile::Auto,
    ),
    (
        opt("h264_high", "H.264 High (4:2:0 8-bit)"),
        Profile::H264High,
    ),
    (
        opt("h264_high10", "H.264 High 10 (4:2:0 10-bit)"),
        Profile::H264High10,
    ),
    (
        opt("h264_high422", "H.264 High 4:2:2 (8/10-bit)"),
        Profile::H264High422,
    ),
    (
        opt("h264_high444", "H.264 High 4:4:4 Predictive (8/10-bit)"),
        Profile::H264High444,
    ),
    (
        opt("hevc_main", "HEVC Main (4:2:0 8-bit)"),
        Profile::HevcMain,
    ),
    (
        opt("hevc_main10", "HEVC Main 10 (4:2:0 10-bit)"),
        Profile::HevcMain10,
    ),
    (
        opt("hevc_main12", "HEVC Main 12 (4:2:0 12-bit)"),
        Profile::HevcMain12,
    ),
    (
        opt("hevc_main422_10", "HEVC Main 4:2:2 10"),
        Profile::HevcMain422_10,
    ),
    (
        opt("hevc_main444", "HEVC Main 4:4:4 (8-bit)"),
        Profile::HevcMain444,
    ),
    (
        opt("hevc_main444_10", "HEVC Main 4:4:4 10"),
        Profile::HevcMain444_10,
    ),
    (
        opt("prores_proxy", "ProRes 422 Proxy"),
        Profile::ProResProxy,
    ),
    (opt("prores_lt", "ProRes 422 LT"), Profile::ProResLt),
    (
        opt("prores_standard", "ProRes 422"),
        Profile::ProResStandard,
    ),
    (opt("prores_hq", "ProRes 422 HQ"), Profile::ProResHq),
    (opt("prores_4444", "ProRes 4444"), Profile::ProRes4444),
    (
        opt("prores_4444xq", "ProRes 4444 XQ"),
        Profile::ProRes4444Xq,
    ),
];

const PROFILE_OPTIONS: &[EnumOption] = &{
    let mut out = [opt("", ""); PROFILES.len()];
    let mut i = 0;
    while i < PROFILES.len() {
        out[i] = PROFILES[i].0;
        i += 1;
    }
    out
};

const BIT_DEPTHS: &[EnumOption] = &[
    opt("auto", "Auto (the input's, as the profile allows)"),
    opt("8", "8-bit"),
    opt("10", "10-bit"),
    opt("12", "12-bit (x265 Main 12)"),
];

const RATE_CONTROLS: &[EnumOption] = &[
    opt("crf", "Constant quality (CRF)"),
    opt("bitrate", "Target bitrate"),
    opt("lossless", "Lossless"),
];

const SPEEDS: &[EnumOption] = &{
    let mut out = [opt("", ""); Speed::ALL.len()];
    let mut i = 0;
    while i < Speed::ALL.len() {
        let id = Speed::ALL[i].id();
        out[i] = opt(id, id);
        i += 1;
    }
    out
};

const TUNES: &[EnumOption] = &[
    opt("none", "None"),
    opt("film", "Film (x264)"),
    opt("animation", "Animation (x264)"),
    opt("grain", "Grain (x264, x265)"),
    opt("psnr", "PSNR (x265)"),
    opt("ssim", "SSIM (x265)"),
];

/// `auto`, then the H.264 levels (which include every HEVC level).
const LEVELS: &[EnumOption] = &{
    let mut out = [opt("auto", "Auto"); H264_LEVELS.len() + 1];
    let mut i = 0;
    while i < H264_LEVELS.len() {
        out[i + 1] = opt(H264_LEVELS[i], H264_LEVELS[i]);
        i += 1;
    }
    out
};

const INTERLACE: &[EnumOption] = &[
    opt("auto", "Auto (fields for x264 and ProRes, woven for x265)"),
    opt("fields", "Field coding"),
    opt("woven", "Woven (frames, field order flagged)"),
];

const QUANT_MATRICES: &[EnumOption] = &[
    opt("auto", "The profile's own"),
    opt("default", "Default"),
    opt("proxy", "Proxy"),
    opt("lt", "LT"),
    opt("standard", "Standard"),
    opt("hq", "HQ"),
];

const OUTPUT: &str = "Output";
const CODEC: &str = "Codec";
const RATE: &str = "Rate control";
const ENCODER: &str = "Encoder";
const PRORES: &str = "ProRes";

pub fn descriptor() -> ModuleDescriptor {
    let spec = |id, name, description, group, kind, default| ParamSpec {
        id,
        name,
        description,
        group,
        advanced: false,
        kind,
        default,
        hints: ParamHints::default(),
    };
    let choice = |id: &str| ParamValue::Enum(id.into());
    let enumeration = |options| ParamKind::Enum { options };
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "Video File Output",
        category: Category::Output,
        description: "Encodes [DIGITAL-VIDEO] frames into a video file as they are (no scaling, rate \
                      change or deinterlacing; interlaced material stays interlaced with its \
                      field order flagged), with x264, x265 or ProRes, and the source's audio \
                      passed through. Subsampling the profile can't store is converted, per \
                      field for interlaced material, with a warning.",
        params: hints(vec![
            spec(
                "path",
                "File",
                "The file to write. `mrvs render -o` sets it.",
                OUTPUT,
                ParamKind::Path {
                    role: PathRole::Output,
                    extensions: EXTENSIONS,
                },
                ParamValue::Path(String::new()),
            ),
            spec(
                "container",
                "Container",
                "The file format; `auto` picks it from the file's extension. x264 and x265 go in \
                 MKV, MP4 or MOV; ProRes in MOV (or MKV, MXF).",
                OUTPUT,
                enumeration(CONTAINERS),
                choice("auto"),
            ),
            spec(
                "audio",
                "Audio",
                "Where the audio comes from and how it's coded. With the audio input wired, the \
                 graph's audio, encoded in the container's own codec (PCM in MKV, MOV and MXF, \
                 bit-exact; AAC in MP4). Unwired, or with `file`, the source file's audio, timed \
                 from its video's start: copied when the container takes it, otherwise \
                 re-encoded as above. `pcm` and `aac` force that codec (a source file already \
                 in it is copied); `none` writes no audio.",
                OUTPUT,
                enumeration(AUDIO),
                choice("source"),
            ),
            spec(
                "codec",
                "Codec",
                "x264 (H.264), x265 (HEVC) or ProRes. A codec FFmpeg lacks (`ffmpeg-free` has no \
                 x264 or x265) is refused before anything is written; `mrvs info` lists them.",
                CODEC,
                enumeration(CODECS),
                choice("x264"),
            ),
            spec(
                "profile",
                "Profile",
                "The codec's profile; it sets the subsampling and bit depth stored. Auto picks \
                 the lowest that holds the input (4:1:1 and 3:1:1 as 4:2:2, 4:1:0 as 4:2:0; \
                 ProRes 422 HQ, or 4444 for 4:4:4). Anything else the profile can't store is \
                 converted, per field for interlaced material. Lossless x264 is always High \
                 4:4:4 Predictive. A profile of another codec is refused.",
                CODEC,
                enumeration(PROFILE_OPTIONS),
                choice("auto"),
            ),
            spec(
                "bit_depth",
                "Bit depth",
                "The depth coded: with an auto profile it helps choose it (8-bit 4:2:0 → \
                 High/Main, 10-bit → High 10/Main 10); a profile that codes several depths \
                 (H.264 High 4:2:2 and 4:4:4) codes this one. Reducing the depth dithers.",
                CODEC,
                enumeration(BIT_DEPTHS),
                choice("auto"),
            ),
            spec(
                "rate_control",
                "Rate control",
                "x264 and x265: constant quality, a target bitrate (one or two passes), or \
                 mathematically lossless. ProRes ignores it: its profile sets the bitrate.",
                RATE,
                enumeration(RATE_CONTROLS),
                choice("crf"),
            ),
            spec(
                "crf",
                "CRF",
                "Constant quality, 0–51: lower is better (and bigger). 18 is visually \
                 transparent for most material.",
                RATE,
                ParamKind::Float {
                    min: 0.0,
                    max: 51.0,
                    unit: Unit::None,
                },
                ParamValue::Float(18.0),
            ),
            spec(
                "bitrate",
                "Bitrate",
                "The average video bitrate (target bitrate mode).",
                RATE,
                ParamKind::Float {
                    min: 0.05,
                    max: 500.0,
                    unit: Unit::MbitPerSecond,
                },
                ParamValue::Float(8.0),
            ),
            spec(
                "two_pass",
                "Two passes",
                "Target bitrate: analyse the whole programme, then encode it, so the bits go \
                 where they're needed. The frames are kept in a temporary file between the \
                 passes and the file is written at the end.",
                RATE,
                ParamKind::Bool,
                ParamValue::Bool(false),
            ),
            spec(
                "maxrate",
                "Maximum bitrate",
                "Target bitrate: the peak rate (VBV); 0 for none.",
                RATE,
                ParamKind::Float {
                    min: 0.0,
                    max: 500.0,
                    unit: Unit::MbitPerSecond,
                },
                ParamValue::Float(0.0),
            ),
            spec(
                "vbv_buffer",
                "VBV buffer",
                "With a maximum bitrate: the decoder buffer, in seconds at the maximum bitrate.",
                RATE,
                ParamKind::Float {
                    min: 0.1,
                    max: 10.0,
                    unit: Unit::Seconds,
                },
                ParamValue::Float(1.0),
            ),
            spec(
                "speed",
                "Speed",
                "x264 and x265: the speed preset. Slower presets compress better. x264's profile \
                 is a ceiling, and ultrafast turns off the tools that need High (it writes \
                 Constrained Baseline).",
                ENCODER,
                enumeration(SPEEDS),
                choice("slow"),
            ),
            spec(
                "tune",
                "Tune",
                "Tunes the encoder for the material: x264 has film, animation and grain; x265 \
                 grain, psnr and ssim. A tune the codec lacks is refused.",
                ENCODER,
                enumeration(TUNES),
                choice("none"),
            ),
            spec(
                "level",
                "Level",
                "x264 and x265: the level to declare (and stay within); auto lets the encoder \
                 choose. HEVC has no 1b, 1.1–1.3, 2.2 or 3.2.",
                ENCODER,
                enumeration(LEVELS),
                choice("auto"),
            ),
            spec(
                "keyframe_interval",
                "Keyframe interval",
                "Seconds between keyframes (where a player can seek to).",
                ENCODER,
                ParamKind::Float {
                    min: 0.04,
                    max: 60.0,
                    unit: Unit::Seconds,
                },
                ParamValue::Float(2.0),
            ),
            spec(
                "interlace",
                "Interlace coding",
                "For interlaced input. Field coding: x264 MBAFF and ProRes interlaced pictures, \
                 and x265 field pictures (each field a picture; FFmpeg-based players and MRVS \
                 read them as frames, others may show half-height fields). Woven: each frame \
                 coded as one picture, the field order still flagged; the pixels are the same, \
                 only compression differs.",
                ENCODER,
                enumeration(INTERLACE),
                choice("auto"),
            ),
            spec(
                "prores_qscale",
                "Quantiser scale",
                "ProRes: a fixed quantiser, 1–31 (lower is better and bigger); 0 leaves the \
                 rate to the profile.",
                PRORES,
                ParamKind::Int {
                    min: 0,
                    max: 31,
                    unit: Unit::None,
                },
                ParamValue::Int(0),
            ),
            spec(
                "prores_quant_matrix",
                "Quantiser matrix",
                "ProRes: the quantiser matrix; the profile's own by default.",
                PRORES,
                enumeration(QUANT_MATRICES),
                choice("auto"),
            ),
            ParamSpec {
                advanced: true,
                ..spec(
                    "dither",
                    "Dither",
                    "When the coded depth is below the input's (10-bit material in 8-bit High), \
                     quantise with an ordered dither instead of rounding, so smooth gradients \
                     don't band.",
                    ENCODER,
                    ParamKind::Bool,
                    ParamValue::Bool(true),
                )
            },
        ]),
        presets: presets(),
        macros: Vec::new(),
        factory,
    }
}

/// The encoding presets. Pipeline files from before format 2 named these in a `preset`
/// parameter; the migration (`mrvs_core::file`) writes their values out.
fn presets() -> Vec<Preset> {
    let e = |v: &str| ParamValue::Enum(v.into());
    let f = ParamValue::Float;
    vec![
        Preset {
            id: "lossless",
            name: "Lossless (x264 QP 0)",
            description: "Bit-exact H.264, for further processing or comparison.",
            values: vec![("codec", e("x264")), ("rate_control", e("lossless"))],
        },
        Preset {
            id: "archive",
            name: "Archive (ProRes 422 HQ)",
            description: "Near-lossless 10-bit ProRes, as an archive or an editor's intermediate.",
            values: vec![("codec", e("prores")), ("profile", e("prores_hq"))],
        },
        Preset {
            id: "high_quality",
            name: "High quality (x264 CRF 16)",
            description: "Visually transparent H.264 at a reasonable size.",
            values: vec![("codec", e("x264")), ("crf", f(16.0))],
        },
        Preset {
            id: "web",
            name: "Web (x264 CRF 20, High, 4:2:0 8-bit)",
            description: "H.264 that plays everywhere: browsers, phones, video sites.",
            values: vec![
                ("codec", e("x264")),
                ("profile", e("h264_high")),
                ("crf", f(20.0)),
            ],
        },
        Preset {
            id: "small",
            name: "Small (x265 CRF 24, Main 10)",
            description: "Compact HEVC for sharing, with some loss of fine noise and grain.",
            values: vec![
                ("codec", e("x265")),
                ("bit_depth", e("10")),
                ("crf", f(24.0)),
            ],
        },
    ]
}

/// The codec a `codec` option names (`None` for an option that isn't one).
pub fn codec_for(option: &str) -> Option<VideoCodec> {
    match option {
        "x264" => Some(VideoCodec::X264),
        "x265" => Some(VideoCodec::X265),
        "prores" => Some(VideoCodec::ProRes),
        _ => None,
    }
}

/// The codec settings the parameters describe.
pub fn settings(params: &Params) -> VideoSettings {
    let codec = codec_for(params.enum_id("codec")).unwrap_or(VideoCodec::X264);
    let profile = PROFILES
        .iter()
        .find(|(o, _)| o.id == params.enum_id("profile"))
        .map_or(Profile::Auto, |(_, p)| *p);
    let mbit = |id| (params.f64(id) * 1000.0).round() as u32;
    let rate = match params.enum_id("rate_control") {
        "lossless" => RateControl::Lossless,
        "bitrate" => {
            let maxrate = (mbit("maxrate") > 0).then(|| mbit("maxrate"));
            RateControl::Bitrate {
                kbps: mbit("bitrate").max(1),
                two_pass: params.bool("two_pass"),
                maxrate,
                bufsize: maxrate
                    .map(|m| (f64::from(m) * params.f64("vbv_buffer")).round().max(1.0) as u32),
            }
        }
        _ => RateControl::Crf(params.f64("crf")),
    };
    VideoSettings {
        codec,
        profile,
        bit_depth: params.enum_id("bit_depth").parse().ok(),
        rate,
        speed: Speed::ALL
            .into_iter()
            .find(|s| s.id() == params.enum_id("speed"))
            .unwrap_or_default(),
        tune: match params.enum_id("tune") {
            "film" => Tune::Film,
            "animation" => Tune::Animation,
            "grain" => Tune::Grain,
            "psnr" => Tune::Psnr,
            "ssim" => Tune::Ssim,
            _ => Tune::None,
        },
        level: match params.enum_id("level") {
            "auto" => None,
            level => Some(level.to_string()),
        },
        keyframe_interval: params.f64("keyframe_interval"),
        interlace: match params.enum_id("interlace") {
            "fields" => InterlaceCoding::Fields,
            "woven" => InterlaceCoding::Woven,
            _ => InterlaceCoding::Auto,
        },
        prores_qscale: match params.i64("prores_qscale") {
            q @ 1..=31 => Some(q as u8),
            _ => None,
        },
        prores_quant_matrix: match params.enum_id("prores_quant_matrix") {
            "default" => QuantMatrix::Default,
            "proxy" => QuantMatrix::Proxy,
            "lt" => QuantMatrix::Lt,
            "standard" => QuantMatrix::Standard,
            "hq" => QuantMatrix::Hq,
            _ => QuantMatrix::Auto,
        },
        dither: params.bool("dither"),
    }
}

fn factory(params: &Params) -> Result<Box<dyn Module>, ModuleError> {
    let container = match params.enum_id("container") {
        "mkv" => Some(Container::Mkv),
        "mp4" => Some(Container::Mp4),
        "mov" => Some(Container::Mov),
        "mxf" => Some(Container::Mxf),
        _ => None,
    };
    let audio = match params.enum_id("audio") {
        "none" => None,
        "pcm" => Some(AudioCodec::Pcm),
        "aac" => Some(AudioCodec::Aac),
        _ => Some(AudioCodec::Auto),
    };
    Ok(Box::new(VideoFileOutput {
        path: params.path("path").map(PathBuf::from),
        settings: settings(params),
        container,
        audio,
        file_audio: params.enum_id("audio") == "file",
        audio_wired: false,
        setup: Setup::default(),
        plan: None,
        writer: None,
        pair: None,
        join: None,
    }))
}

/// Where the file's audio comes from.
enum PlannedAudio {
    None,
    File(AudioSource),
    Graph(DigitalAudioFormat, AudioCodec),
}

struct Plan {
    path: PathBuf,
    container: Container,
    format: FrameFormat,
    audio: PlannedAudio,
    notices: Vec<String>,
}

struct VideoFileOutput {
    path: Option<PathBuf>,
    settings: VideoSettings,
    container: Option<Container>,
    /// `None`: no audio.
    audio: Option<AudioCodec>,
    /// `audio = file`: the source file's audio even with the input wired.
    file_audio: bool,
    audio_wired: bool,
    setup: Setup,
    plan: Option<Plan>,
    writer: Option<VideoFileWriter>,
    /// Frames and their audio blocks, written in pairs, when the graph's audio is used.
    pair: Option<AvPair>,
    /// Audio in a block per field, joined into a block per frame first.
    join: Option<Join>,
}

/// Audio cut in blocks a whole number of times as often as the frames it goes with (an analog
/// chain's: a block per field), joined that many at a time into a block per frame. The blocks
/// of a frame cover exactly its samples, as a block per frame would have.
struct Join {
    n: u64,
    /// The joined blocks' format: the input's at the frame rate.
    format: DigitalAudioFormat,
    held: Vec<AudioBlock<DigitalAudioFormat>>,
}

impl Join {
    /// The join for `audio` going with `video`, when its blocks come a whole number of times
    /// (two or more) as often as the frames.
    fn of(video: &SignalFormat, audio: &SignalFormat) -> Option<Join> {
        let (SignalFormat::DigitalVideo(_), SignalFormat::DigitalAudio(format)) = (video, audio)
        else {
            return None;
        };
        let ratio = format.clock.block_rate.div(video.unit_rate());
        (ratio.den() == 1 && ratio.num() >= 2).then(|| Join {
            n: ratio.num() as u64,
            format: DigitalAudioFormat {
                clock: AudioClock {
                    block_rate: video.unit_rate(),
                    ..format.clock
                },
                ..*format
            },
            held: Vec::new(),
        })
    }

    /// Takes a block; returns its frame's block once the frame's last has come.
    fn push(&mut self, unit: &Signal) -> Result<Option<Arc<Signal>>, ModuleError> {
        let Signal::DigitalAudio(block) = unit else {
            return Err(ModuleError::InvalidInput(format!(
                "a {} unit on the audio input",
                unit.kind()
            )));
        };
        if self.held.is_empty() && block.block_index() % self.n != 0 {
            return Err(ModuleError::InvalidInput(format!(
                "audio block {} starts part of the way through a frame ({} blocks to a frame)",
                block.block_index(),
                self.n
            )));
        }
        self.held.push(block.clone());
        if (self.held.len() as u64) < self.n {
            return Ok(None);
        }
        let frame = self.held[0].block_index() / self.n;
        let channels = (0..block.channel_count())
            .map(|c| {
                self.held
                    .iter()
                    .flat_map(|b| b.channel(c).iter().copied())
                    .collect()
            })
            .collect();
        self.held.clear();
        let joined = AudioBlock::from_channels(self.format, frame, channels)?;
        Ok(Some(Arc::new(Signal::DigitalAudio(joined))))
    }
}

impl Module for VideoFileOutput {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![
                PortSpec::new("video", SignalKind::DigitalVideo),
                PortSpec::optional("audio", SignalKind::DigitalAudio),
            ],
            outputs: vec![],
        }
    }

    fn setup(&mut self, setup: &Setup) {
        self.setup = setup.clone();
    }

    fn connect(&mut self, connections: &Connections) {
        self.audio_wired = connections.input(1);
    }

    /// Checks everything the encode needs without creating the file, which is written from the
    /// first frame on (with two passes, at the end).
    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let (video, wired) = match inputs {
            [video] => (video, None),
            [video, audio] => (video, Some(audio)),
            _ => {
                return Err(ModuleError::InvalidInput(
                    "expected a [DIGITAL-VIDEO] input and an optional [DIGITAL-AUDIO] one".into(),
                ));
            }
        };
        let SignalFormat::DigitalVideo(format) = video else {
            return Err(ModuleError::InvalidInput(
                "expected a [DIGITAL-VIDEO] input".into(),
            ));
        };
        let path = self.path.clone().ok_or_else(|| {
            ModuleError::Other("no output file: pass -o or set the `path` parameter".into())
        })?;
        let container = match self.container {
            Some(container) => container,
            None => Container::from_path(&path)
                .filter(|c| {
                    matches!(
                        c,
                        Container::Mkv | Container::Mp4 | Container::Mov | Container::Mxf
                    )
                })
                .ok_or_else(|| {
                    ModuleError::Other(format!(
                        "can't tell the container from {}: name the file .mkv, .mp4, .mov or \
                         .mxf, or set `container`",
                        path.display()
                    ))
                })?,
        };
        let mut notices = Vec::new();
        let audio = match (self.audio, wired) {
            (Some(codec), Some(audio)) if !self.file_audio => {
                let join = Join::of(video, audio);
                if join.is_none() {
                    check_av_formats(video, audio)?;
                }
                let SignalFormat::DigitalAudio(audio) = audio else {
                    return Err(ModuleError::InvalidInput(format!(
                        "the audio input takes [DIGITAL-AUDIO], not {}",
                        audio.kind()
                    )));
                };
                let audio = join.as_ref().map_or(*audio, |j| j.format);
                check_graph_audio(container, codec, &audio)?;
                self.join = join;
                PlannedAudio::Graph(audio, codec)
            }
            (codec, wired) => {
                if wired.is_some() {
                    notices.push(format!(
                        "the audio input isn't written (`audio` is {})",
                        if codec.is_none() { "none" } else { "file" }
                    ));
                }
                match (codec, self.setup.inputs.first()) {
                    (Some(codec), Some(source)) => {
                        let codec = if self.file_audio {
                            AudioCodec::Auto
                        } else {
                            codec
                        };
                        let (first, _) = frame_span(self.setup.range, format.frame_rate);
                        let start = first as f64 / format.frame_rate.to_f64();
                        PlannedAudio::File(
                            AudioSource::copy(source).starting_at(start).codec(codec),
                        )
                    }
                    _ => PlannedAudio::None,
                }
            }
        };
        let file_audio = match &audio {
            PlannedAudio::File(source) => Some(source),
            _ => None,
        };
        let resolved = check_video_file(container, format, &self.settings, file_audio)?;
        notices.extend(resolved.notices);
        self.pair = matches!(audio, PlannedAudio::Graph(..)).then(AvPair::new);
        self.plan = Some(Plan {
            path,
            container,
            format: *format,
            audio,
            notices,
        });
        Ok(vec![])
    }

    fn process(
        &mut self,
        port: usize,
        input: Arc<Signal>,
        _: &mut Outputs,
        _: &Context,
    ) -> Result<(), ModuleError> {
        let Some(pair) = &mut self.pair else {
            // The audio input, wired but not written, is dropped.
            return match port {
                0 => self.write(&input, None),
                _ => Ok(()),
            };
        };
        match (port, &mut self.join) {
            (0, _) => pair.push_video(input)?,
            (_, None) => pair.push_audio(input)?,
            // A frame's last field block completes it; a part frame at the end (a field
            // the video didn't make a frame of) is left out.
            (_, Some(join)) => {
                if let Some(block) = join.push(&input)? {
                    pair.push_audio(block)?;
                }
            }
        }
        while let Some((video, audio)) = self
            .pair
            .as_mut()
            .map(AvPair::next_pair)
            .transpose()?
            .flatten()
        {
            self.write(&video, Some(&audio))?;
        }
        Ok(())
    }

    fn output_files(&self) -> Vec<PathBuf> {
        self.plan.iter().map(|p| p.path.clone()).collect()
    }

    fn notices(&self) -> Vec<String> {
        self.plan
            .as_ref()
            .map(|p| p.notices.clone())
            .unwrap_or_default()
    }

    fn finish(&mut self, _: &mut Outputs, _: &Context) -> Result<(), ModuleError> {
        if let Some(pair) = &mut self.pair {
            let (video, audio) = pair.take_leftovers();
            if !video.is_empty() || !audio.is_empty() {
                return Err(ModuleError::InvalidInput(if video.is_empty() {
                    format!("the video ended {} blocks before the audio", audio.len())
                } else {
                    format!("the audio ended {} frames before the video", video.len())
                }));
            }
        }
        match self.writer.take() {
            Some(writer) => Ok(writer.finish()?),
            None => Err(ModuleError::Other(
                "no frames to write: the input produced none".into(),
            )),
        }
    }
}

impl VideoFileOutput {
    /// Writes a frame and, with the graph's audio, its block; the file is created with the
    /// first frame.
    fn write(&mut self, video: &Signal, audio: Option<&Signal>) -> Result<(), ModuleError> {
        let Signal::DigitalVideo(frame) = video else {
            return Err(ModuleError::InvalidInput(
                "expected a [DIGITAL-VIDEO] frame".into(),
            ));
        };
        let writer = match &mut self.writer {
            Some(writer) => writer,
            None => {
                let plan = self
                    .plan
                    .as_ref()
                    .ok_or_else(|| ModuleError::Other("not configured".into()))?;
                let writer = match &plan.audio {
                    PlannedAudio::Graph(format, codec) => VideoFileWriter::create_with_audio(
                        &plan.path,
                        plan.container,
                        &plan.format,
                        &self.settings,
                        format,
                        *codec,
                    )?,
                    PlannedAudio::File(source) => VideoFileWriter::create(
                        &plan.path,
                        plan.container,
                        &plan.format,
                        &self.settings,
                        Some(source.clone()),
                    )?,
                    PlannedAudio::None => VideoFileWriter::create(
                        &plan.path,
                        plan.container,
                        &plan.format,
                        &self.settings,
                        None,
                    )?,
                };
                self.writer.insert(writer)
            }
        };
        writer.write_frame(frame)?;
        match audio {
            Some(Signal::DigitalAudio(block)) => writer.write_audio(block)?,
            Some(other) => {
                return Err(ModuleError::InvalidInput(format!(
                    "a {} unit on the audio input",
                    other.kind()
                )));
            }
            None => {}
        }
        Ok(())
    }
}

/// What applies to each codec: x264's and x265's profiles, rate control, speed, tune and level;
/// ProRes's own settings. The codec and rate control are the key modes.
fn hints(mut p: Vec<ParamSpec>) -> Vec<ParamSpec> {
    const X264: When = When::Is("codec", &["x264"]);
    const X265: When = When::Is("codec", &["x265"]);
    const PRORES: When = When::Is("codec", &["prores"]);
    const NOT_PRORES: When = When::Not(&PRORES);
    const CRF: When = When::All(&[NOT_PRORES, When::Is("rate_control", &["crf"])]);
    const BITRATE: When = When::All(&[NOT_PRORES, When::Is("rate_control", &["bitrate"])]);
    const VBV: When = When::All(&[BITRATE, When::Above("maxrate", 0.0)]);
    let p_ = &mut p;
    hint(p_, &["codec", "rate_control"], |s| s.key());
    hint(p_, &["profile"], |s| {
        PROFILES.iter().fold(s, |s, (o, _)| {
            let when = if o.id.starts_with("h264_") {
                X264
            } else if o.id.starts_with("hevc_") {
                X265
            } else if o.id.starts_with("prores_") {
                PRORES
            } else {
                return s;
            };
            s.option_only_when(o.id, when)
        })
    });
    // ProRes is 10-bit; only x265 codes 12.
    hint(p_, &["bit_depth"], |s| {
        s.option_only_when("8", NOT_PRORES)
            .option_only_when("12", X265)
    });
    hint(p_, &["rate_control", "speed", "level", "tune"], |s| {
        s.only_when(NOT_PRORES)
    });
    hint(p_, &["tune"], |s| {
        s.option_only_when("film", X264)
            .option_only_when("animation", X264)
            .option_only_when("psnr", X265)
            .option_only_when("ssim", X265)
    });
    hint(p_, &["crf"], |s| s.only_when(CRF).typical(14.0, 28.0));
    hint(p_, &["bitrate", "two_pass", "maxrate"], |s| {
        s.only_when(BITRATE)
    });
    hint(p_, &["bitrate"], |s| s.typical(1.0, 50.0));
    hint(p_, &["maxrate"], |s| s.special(0.0, "none"));
    hint(p_, &["vbv_buffer"], |s| s.only_when(VBV).typical(0.5, 3.0));
    hint(p_, &["keyframe_interval"], |s| s.typical(0.5, 10.0));
    hint(p_, &["prores_qscale", "prores_quant_matrix"], |s| {
        s.only_when(PRORES)
    });
    hint(p_, &["prores_qscale"], |s| {
        s.special(0.0, "from the profile")
    });
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_enum_option_maps() {
        let d = descriptor();
        let mut params = Params::defaults(&d.params);
        for (option, profile) in PROFILES {
            params
                .set("profile", ParamValue::Enum(option.id.into()))
                .unwrap();
            assert_eq!(settings(&params).profile, *profile, "{}", option.id);
        }
        for speed in Speed::ALL {
            params
                .set("speed", ParamValue::Enum(speed.id().into()))
                .unwrap();
            assert_eq!(settings(&params).speed, speed);
        }
        for tune in TUNES {
            params
                .set("tune", ParamValue::Enum(tune.id.into()))
                .unwrap();
            assert_eq!(settings(&params).tune.id(), tune.id);
        }
        assert_eq!(LEVELS.len(), H264_LEVELS.len() + 1);
        assert!(
            crate::HEVC_LEVELS
                .iter()
                .all(|l| LEVELS.iter().any(|o| o.id == *l))
        );
    }

    #[test]
    fn defaults_and_rate_controls() {
        let d = descriptor();
        let mut params = Params::defaults(&d.params);
        let s = settings(&params);
        assert_eq!(s, VideoSettings::new(VideoCodec::X264));
        for option in CODECS {
            assert!(codec_for(option.id).is_some(), "{}", option.id);
        }
        params
            .set("rate_control", ParamValue::Enum("bitrate".into()))
            .unwrap();
        params.set("bitrate", ParamValue::Float(4.5)).unwrap();
        params.set("maxrate", ParamValue::Float(8.0)).unwrap();
        params.set("vbv_buffer", ParamValue::Float(0.5)).unwrap();
        params.set("two_pass", ParamValue::Bool(true)).unwrap();
        assert_eq!(
            settings(&params).rate,
            RateControl::Bitrate {
                kbps: 4500,
                two_pass: true,
                maxrate: Some(8000),
                bufsize: Some(4000)
            }
        );
    }
}
