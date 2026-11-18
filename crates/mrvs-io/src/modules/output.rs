//! `output.video_file`: encodes `[DIGITAL]` frames into a video file, as they are, passing the
//! source's audio through.

use std::path::PathBuf;
use std::sync::Arc;

use mrvs_core::module::{
    Category, Context, EnumOption, Module, ModuleDescriptor, ModuleError, Outputs, ParamKind,
    ParamSpec, ParamValue, Params, PathRole, PortSpec, Ports, Setup,
};
use mrvs_core::signal::{ColorModel, FrameFormat, Signal, SignalFormat, SignalKind, Subsampling};

use super::frame_span;
use crate::{AudioSource, Container, EncoderSettings, VideoCodec, VideoTrack, Writer};

pub const TYPE_ID: &str = "output.video_file";

/// The encoding presets.
pub const PRESETS: &[EnumOption] = &[
    EnumOption {
        id: "lossless",
        label: "Lossless (x264 QP 0)",
    },
    EnumOption {
        id: "archive",
        label: "Archive (ProRes 422 HQ)",
    },
    EnumOption {
        id: "high_quality",
        label: "High quality (x264 CRF 16)",
    },
    EnumOption {
        id: "web",
        label: "Web (x264 CRF 20, High, 4:2:0 8-bit)",
    },
    EnumOption {
        id: "small",
        label: "Small (x265 CRF 24, Main 10)",
    },
];

/// The extensions `auto` recognises.
pub const EXTENSIONS: &[&str] = &["mkv", "mp4", "mov", "mxf"];

const CONTAINERS: &[EnumOption] = &[
    EnumOption {
        id: "auto",
        label: "From the file extension",
    },
    EnumOption {
        id: "mkv",
        label: "Matroska (.mkv)",
    },
    EnumOption {
        id: "mp4",
        label: "MPEG-4 (.mp4)",
    },
    EnumOption {
        id: "mov",
        label: "QuickTime (.mov)",
    },
    EnumOption {
        id: "mxf",
        label: "MXF (.mxf)",
    },
];

const AUDIO: &[EnumOption] = &[
    EnumOption {
        id: "source",
        label: "From the source file",
    },
    EnumOption {
        id: "none",
        label: "None",
    },
];

pub fn descriptor() -> ModuleDescriptor {
    let spec = |id, name, description, kind, default| ParamSpec {
        id,
        name,
        description,
        group: "Output",
        advanced: false,
        kind,
        default,
    };
    let choice = |id: &str| ParamValue::Enum(id.into());
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "Video File Output",
        category: Category::Output,
        description: "Encodes [DIGITAL] frames into a video file as they are (no scaling or \
                      deinterlacing; interlaced material is coded as fields with its field order \
                      flagged), with the source's audio passed through.",
        params: vec![
            spec(
                "path",
                "File",
                "The file to write. `mrvs render -o` sets it.",
                ParamKind::Path {
                    role: PathRole::Output,
                    extensions: EXTENSIONS,
                },
                ParamValue::Path(String::new()),
            ),
            spec(
                "preset",
                "Preset",
                "Codec and quality. Archive needs 4:2:2 input and Web 4:2:0.",
                ParamKind::Enum { options: PRESETS },
                choice("high_quality"),
            ),
            spec(
                "container",
                "Container",
                "The file format; `auto` picks it from the file's extension.",
                ParamKind::Enum {
                    options: CONTAINERS,
                },
                choice("auto"),
            ),
            spec(
                "audio",
                "Audio",
                "Pass the source file's audio through (copied when the container takes it), or \
                 write video only.",
                ParamKind::Enum { options: AUDIO },
                choice("source"),
            ),
        ],
        presets: vec![],
        factory,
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
    Ok(Box::new(VideoFileOutput {
        path: params.path("path").map(PathBuf::from),
        preset: params.enum_id("preset").to_string(),
        container,
        audio: params.enum_id("audio") == "source",
        setup: Setup::default(),
        plan: None,
        writer: None,
    }))
}

/// The encoder settings for a preset, and the input it needs.
pub fn preset_settings(preset: &str, format: &FrameFormat) -> Result<EncoderSettings, String> {
    // A keyframe every 2 s.
    let gop = (2.0 * format.frame_rate.to_f64())
        .round()
        .max(1.0)
        .to_string();
    let x264 = |crf: &str| {
        EncoderSettings::new(VideoCodec::X264)
            .option("crf", crf)
            .option("preset", "slow")
            .option("g", gop.clone())
    };
    let needs = |subsampling: Subsampling, name: &str| {
        if format.color_model == ColorModel::YCbCr && format.subsampling == subsampling {
            Ok(())
        } else {
            Err(format!(
                "the {name} preset needs Y'CbCr {} input, not {format}; chroma conversion comes \
                 with the full Video File Output, so pick another preset for now",
                match subsampling {
                    Subsampling::S420 => "4:2:0",
                    _ => "4:2:2",
                }
            ))
        }
    };
    Ok(match preset {
        "lossless" => EncoderSettings::x264_lossless()
            .option("preset", "slow")
            .option("g", gop),
        "archive" => {
            needs(Subsampling::S422, "Archive (ProRes 422 HQ)")?;
            EncoderSettings::new(VideoCodec::ProRes)
                .option("profile", "hq")
                .option("vendor", "apl0")
        }
        "high_quality" => x264("16"),
        "web" => {
            needs(Subsampling::S420, "Web (x264 High)")?;
            x264("20").option("profile", "high").bit_depth(8)
        }
        "small" => EncoderSettings::new(VideoCodec::X265)
            .option("crf", "24")
            .option("preset", "slow")
            .option("g", gop)
            .option("x265-params", "log-level=error")
            .bit_depth(10),
        other => return Err(format!("unknown preset `{other}`")),
    })
}

struct Plan {
    path: PathBuf,
    container: Container,
    format: FrameFormat,
    settings: EncoderSettings,
    audio: Option<AudioSource>,
}

struct VideoFileOutput {
    path: Option<PathBuf>,
    preset: String,
    container: Option<Container>,
    audio: bool,
    setup: Setup,
    plan: Option<Plan>,
    writer: Option<Writer>,
}

impl Module for VideoFileOutput {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("video", SignalKind::Digital)],
            outputs: vec![],
        }
    }

    fn setup(&mut self, setup: &Setup) {
        self.setup = setup.clone();
    }

    /// Checks everything the encode needs without creating the file, which is written from the
    /// first frame on.
    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let [SignalFormat::Digital(format)] = inputs else {
            return Err(ModuleError::InvalidInput(
                "expected one [DIGITAL] input".into(),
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
        let settings = preset_settings(&self.preset, format).map_err(ModuleError::InvalidInput)?;
        crate::check_encode(container, format, &settings)?;
        let audio = match (self.audio, self.setup.inputs.first()) {
            (true, Some(source)) => {
                let (first, _) = frame_span(self.setup.range, format.frame_rate);
                let start = first as f64 / format.frame_rate.to_f64();
                Some(AudioSource::copy(source).starting_at(start))
            }
            _ => None,
        };
        self.plan = Some(Plan {
            path,
            container,
            format: *format,
            settings,
            audio,
        });
        Ok(vec![])
    }

    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        _: &mut Outputs,
        _: &Context,
    ) -> Result<(), ModuleError> {
        let Signal::Digital(frame) = &*input else {
            return Err(ModuleError::InvalidInput(
                "expected a [DIGITAL] frame".into(),
            ));
        };
        let writer = match &mut self.writer {
            Some(writer) => writer,
            None => {
                let plan = self
                    .plan
                    .as_ref()
                    .ok_or_else(|| ModuleError::Other("not configured".into()))?;
                let video = VideoTrack::Encode {
                    format: plan.format,
                    settings: plan.settings.clone(),
                };
                let writer = Writer::create(&plan.path, plan.container, video, plan.audio.clone())?;
                self.writer.insert(writer)
            }
        };
        writer.write_frame(frame)?;
        Ok(())
    }

    fn output_files(&self) -> Vec<PathBuf> {
        self.plan.iter().map(|p| p.path.clone()).collect()
    }

    fn finish(&mut self, _: &mut Outputs, _: &Context) -> Result<(), ModuleError> {
        match self.writer.take() {
            Some(writer) => Ok(writer.finish()?),
            None => Err(ModuleError::Other(
                "no frames to write: the input produced none".into(),
            )),
        }
    }
}
