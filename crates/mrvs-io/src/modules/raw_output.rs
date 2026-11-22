//! `output.raw_digital`: writes a digital format's `[RAW-DIGITAL]` bitstream to a file as it
//! is (damage included): miniDV's `.dv`, DVD's `.vob` or `.m2v`, (Super) Video CD's `.mpg`, or
//! the same packets in another container, with the source's audio passed through or beside it in a sidecar.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use mrvs_core::module::{
    Category, Context, EnumOption, Module, ModuleDescriptor, ModuleError, Outputs, ParamHints,
    ParamKind, ParamSpec, ParamValue, Params, PathRole, PortSpec, Ports, Setup,
};
use mrvs_core::signal::{CodecId, ContainerHint, RawStreamInfo, Signal, SignalFormat, SignalKind};

use super::frame_span;
use crate::{AudioSource, AudioWriter, Container, VideoTrack, Writer, audio_copies, check_raw};

pub const TYPE_ID: &str = "output.raw_digital";

/// The extensions `native` recognises: those of the containers a raw codec goes in.
pub const EXTENSIONS: &[&str] = &[
    "dv", "vob", "m2v", "mpg", "mpeg", "m1v", "m2t", "ts", "m2ts", "mts", "mkv", "mov", "qt", "mxf",
];

/// The sidecar's extension (Matroska audio, which takes any codec untouched).
pub const SIDECAR_EXTENSION: &str = "mka";

const CONTAINERS: &[EnumOption] = &[
    EnumOption {
        id: "native",
        label: "The medium's own (from the file extension, else the format's)",
    },
    EnumOption {
        id: "mkv",
        label: "Matroska (.mkv)",
    },
    EnumOption {
        id: "mov",
        label: "QuickTime (.mov, DV only)",
    },
    EnumOption {
        id: "mxf",
        label: "MXF (.mxf)",
    },
    EnumOption {
        id: "dv",
        label: "DV DIF stream (.dv)",
    },
    EnumOption {
        id: "vob",
        label: "DVD program stream (.vob)",
    },
    EnumOption {
        id: "mpg",
        label: "MPEG program stream (.mpg)",
    },
    EnumOption {
        id: "vcd",
        label: "Video CD system stream (.mpg, MPEG-1 only)",
    },
    EnumOption {
        id: "svcd",
        label: "Super Video CD program stream (.mpg, MPEG-2 only)",
    },
    EnumOption {
        id: "m2t",
        label: "MPEG transport stream (.m2t)",
    },
    EnumOption {
        id: "m2v",
        label: "MPEG-2 elementary stream (.m2v, video only)",
    },
];

const AUDIO: &[EnumOption] = &[
    EnumOption {
        id: "file",
        label: "In the file (converted if the container needs it)",
    },
    EnumOption {
        id: "never_convert",
        label: "Never converted (a sidecar if the container can't take it)",
    },
    EnumOption {
        id: "sidecar",
        label: "Separate file (.mka sidecar)",
    },
    EnumOption {
        id: "none",
        label: "None",
    },
];

/// Where the source's audio goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioChoice {
    /// In the file: copied when the container takes the codec, otherwise converted to the
    /// container's own (VOB → AC-3, `.dv` → 16-bit 48 kHz stereo PCM, MPG/TS → MP2, MXF → 24-bit
    /// PCM). `.m2v` takes no audio, so it goes to a sidecar there.
    File,
    /// Copied into the file when the container takes the codec untouched, otherwise copied
    /// untouched to a sidecar.
    NeverConvert,
    /// Always a sidecar.
    Sidecar,
    None,
}

pub fn descriptor() -> ModuleDescriptor {
    let spec = |id, name, description, kind, default| ParamSpec {
        id,
        name,
        description,
        group: "Output",
        advanced: false,
        kind,
        default,
        hints: ParamHints::default(),
    };
    let choice = |id: &str| ParamValue::Enum(id.into());
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "Raw Digital Output",
        category: Category::Output,
        description: "Writes a digital format's [RAW-DIGITAL] bitstream to a file as it is, damage \
                      and all (miniDV's .dv, DVD's .vob or .m2v, (Super) Video CD's .mpg), with nothing \
                      re-encoded or re-timed, and the source's audio in the file or in a .mka sidecar.",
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
                "container",
                "Container",
                "`native` takes the container from the file's extension, else the medium's own \
                 (.dv for DV, .vob for DVD, the 2324-byte sectors for VCD and SVCD; a .mpg \
                 file from either keeps them). Another container repackages the packets unchanged, \
                 so every coded picture and its damage stays byte for byte, but the medium's own \
                 structure doesn't: a VOB's 2048-byte packs and navigation packs are gone, so \
                 the result is no longer a DVD file. In .dv the DIF frames are kept as \
                 recorded except their subcode and VAUX blocks, which the muxer writes (timecode, \
                 date, the aspect flag from the stream), and their audio blocks when it carries \
                 audio. A container the codec can't go in is refused.",
                ParamKind::Enum {
                    options: CONTAINERS,
                },
                choice("native"),
            ),
            spec(
                "audio",
                "Audio",
                "The source file's audio: in the file (copied when the container takes it, \
                 otherwise converted to the container's own: AC-3 in a VOB, 16-bit 48 kHz PCM in \
                 .dv, MP2 in MPG/TS, 224 kbit/s 44.1 kHz MP2 on a (S)VCD, 24-bit PCM in MXF; .m2v takes none, so it goes to a \
                 sidecar), never converted (copied into the file, or to a sidecar when the \
                 container can't take it untouched), always in a sidecar, or none. The sidecar \
                 has the output's name with a .mka extension and holds the source's packets \
                 unchanged, timed to line up with the video. DV's own audio isn't simulated: it \
                 is passed through.",
                ParamKind::Enum { options: AUDIO },
                choice("file"),
            ),
        ],
        presets: vec![],
        macros: Vec::new(),
        factory,
    }
}

fn factory(params: &Params) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(RawDigitalOutput {
        path: params.path("path").map(PathBuf::from),
        container: container_choice(params.enum_id("container")),
        audio: audio_choice(params.enum_id("audio")),
        setup: Setup::default(),
        plan: None,
        writer: None,
        sidecar: None,
    }))
}

/// The container a `container` option names (`None`: native).
pub fn container_choice(id: &str) -> Option<Container> {
    match id {
        "mkv" => Some(Container::Mkv),
        "mov" => Some(Container::Mov),
        "mxf" => Some(Container::Mxf),
        "dv" => Some(Container::Dv),
        "vob" => Some(Container::Vob),
        "mpg" => Some(Container::Mpg),
        "vcd" => Some(Container::Vcd),
        "svcd" => Some(Container::Svcd),
        "m2t" => Some(Container::MpegTs),
        "m2v" => Some(Container::M2v),
        _ => None,
    }
}

pub fn audio_choice(id: &str) -> AudioChoice {
    match id {
        "never_convert" => AudioChoice::NeverConvert,
        "sidecar" => AudioChoice::Sidecar,
        "none" => AudioChoice::None,
        _ => AudioChoice::File,
    }
}

/// The audio sidecar written next to `output`: the same name with a `.mka` extension.
pub fn sidecar_path(output: &Path) -> PathBuf {
    output.with_extension(SIDECAR_EXTENSION)
}

/// The container to write: `chosen`, else the file's extension, else the medium's own. The
/// codec must go in it.
pub fn resolve_container(
    chosen: Option<Container>,
    path: &Path,
    info: &RawStreamInfo,
) -> Result<Container, ModuleError> {
    let native = Container::for_raw(info);
    // A file named for the medium's own container (a VCD's .mpg) gets that container.
    let named = Container::from_path(path).map(|c| match native {
        Some(n) if n.extension() == c.extension() => n,
        _ => c,
    });
    let container = chosen
        .or(named)
        .or(native)
        .or(match (info.container, info.codec) {
            (ContainerHint::Es, CodecId::Mpeg2Video) => Some(Container::M2v),
            _ => None,
        })
        .ok_or_else(|| {
            ModuleError::Other(format!(
                "can't tell the container from {}: give the file an extension or set \
                 `container`",
                path.display()
            ))
        })?;
    check_raw(container, info.codec)?;
    Ok(container)
}

#[derive(Debug, Clone, PartialEq)]
enum AudioPlan {
    InFile(AudioSource),
    Sidecar(AudioSource),
}

struct Plan {
    path: PathBuf,
    container: Container,
    info: RawStreamInfo,
    audio: Option<AudioPlan>,
}

struct RawDigitalOutput {
    path: Option<PathBuf>,
    container: Option<Container>,
    audio: AudioChoice,
    setup: Setup,
    plan: Option<Plan>,
    writer: Option<Writer>,
    sidecar: Option<AudioWriter>,
}

impl RawDigitalOutput {
    fn audio_plan(
        &self,
        container: Container,
        info: &RawStreamInfo,
    ) -> Result<Option<AudioPlan>, ModuleError> {
        let Some(input) = self.setup.inputs.first() else {
            return Ok(None);
        };
        let (first, _) = frame_span(self.setup.range, info.coded_format.frame_rate);
        let start = first as f64 / info.coded_format.frame_rate.to_f64();
        let source = AudioSource::copy(input).starting_at(start);
        let plan = match self.audio {
            AudioChoice::None => None,
            AudioChoice::Sidecar => Some(AudioPlan::Sidecar(source)),
            AudioChoice::File if container == Container::M2v => Some(AudioPlan::Sidecar(source)),
            AudioChoice::File => Some(AudioPlan::InFile(source)),
            AudioChoice::NeverConvert => match audio_copies(&source, container)? {
                Some(true) => Some(AudioPlan::InFile(source)),
                Some(false) => Some(AudioPlan::Sidecar(source)),
                None => None,
            },
        };
        // A source without audio gets no sidecar, so it isn't listed as an output file.
        Ok(match plan {
            Some(AudioPlan::Sidecar(source))
                if self.audio != AudioChoice::NeverConvert
                    && audio_copies(&source, Container::Mkv)?.is_none() =>
            {
                None
            }
            plan => plan,
        })
    }

    fn open(&mut self) -> Result<(), ModuleError> {
        let plan = self
            .plan
            .as_ref()
            .ok_or_else(|| ModuleError::Other("not configured".into()))?;
        let in_file = match &plan.audio {
            Some(AudioPlan::InFile(source)) => Some(source.clone()),
            _ => None,
        };
        let writer = Writer::create(
            &plan.path,
            plan.container,
            VideoTrack::Raw(plan.info.clone()),
            in_file,
        )?;
        if let Some(AudioPlan::Sidecar(source)) = &plan.audio {
            self.sidecar = AudioWriter::create(sidecar_path(&plan.path), source)?;
        }
        self.writer = Some(writer);
        Ok(())
    }
}

impl Module for RawDigitalOutput {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("stream", SignalKind::RawDigital)],
            outputs: vec![],
        }
    }

    fn setup(&mut self, setup: &Setup) {
        self.setup = setup.clone();
    }

    /// Checks the container and plans the audio without creating any file; they are written
    /// from the first packet on.
    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let [SignalFormat::RawDigital(info)] = inputs else {
            return Err(ModuleError::InvalidInput(
                "expected one [RAW-DIGITAL] input".into(),
            ));
        };
        let path = self.path.clone().ok_or_else(|| {
            ModuleError::Other("no output file: pass -o or set the `path` parameter".into())
        })?;
        let container = resolve_container(self.container, &path, info)?;
        let audio = self.audio_plan(container, info)?;
        if matches!(audio, Some(AudioPlan::Sidecar(_))) && sidecar_path(&path) == path {
            return Err(ModuleError::Other(format!(
                "{} would also be the audio sidecar's name; use another extension",
                path.display()
            )));
        }
        self.plan = Some(Plan {
            path,
            container,
            info: info.clone(),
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
        let Signal::RawDigital(packet) = &*input else {
            return Err(ModuleError::InvalidInput(
                "expected a [RAW-DIGITAL] packet".into(),
            ));
        };
        if self.writer.is_none() {
            self.open()?;
        }
        let writer = self.writer.as_mut().expect("opened above");
        writer.write_packet(packet)?;
        if let Some(sidecar) = &mut self.sidecar {
            sidecar.write_until(writer.video_end())?;
        }
        Ok(())
    }

    fn output_files(&self) -> Vec<PathBuf> {
        let Some(plan) = &self.plan else {
            return Vec::new();
        };
        let mut files = vec![plan.path.clone()];
        if matches!(plan.audio, Some(AudioPlan::Sidecar(_))) {
            files.push(sidecar_path(&plan.path));
        }
        files
    }

    fn finish(&mut self, _: &mut Outputs, _: &Context) -> Result<(), ModuleError> {
        let Some(writer) = self.writer.take() else {
            return Err(ModuleError::Other(
                "no packets to write: the input produced none".into(),
            ));
        };
        let end = writer.video_end();
        writer.finish()?;
        if let Some(sidecar) = self.sidecar.take() {
            sidecar.finish(end)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::Rational;
    use mrvs_core::module::Registry;
    use mrvs_core::signal::{
        ChromaSiting, ColorModel, Colorimetry, FieldOrder, FrameFormat, Range, Scan, Subsampling,
    };

    fn info(codec: CodecId, container: ContainerHint) -> RawStreamInfo {
        RawStreamInfo {
            codec,
            container,
            coded_format: FrameFormat {
                width: 720,
                height: 576,
                color_model: ColorModel::YCbCr,
                subsampling: Subsampling::S420,
                siting: ChromaSiting::Left,
                bit_depth: 8,
                range: Range::Limited,
                colorimetry: Colorimetry::Bt601_625,
                scan: Scan::Interlaced(FieldOrder::Tff),
                frame_rate: Rational::integer(25),
                par: Rational::new(16, 15),
            },
            bitrate: None,
            extradata: vec![],
            time_base: Rational::new(1, 25),
        }
    }

    #[test]
    fn parameters_and_defaults() {
        let mut r = Registry::new();
        crate::modules::register(&mut r).unwrap();
        let d = r.get(TYPE_ID).unwrap();
        assert_eq!(d.category, Category::Output);
        let p = r.params_for(TYPE_ID, None, &[]).unwrap();
        assert_eq!(container_choice(p.enum_id("container")), None);
        assert_eq!(audio_choice(p.enum_id("audio")), AudioChoice::File);
        for o in CONTAINERS.iter().filter(|o| o.id != "native") {
            let c = container_choice(o.id).unwrap();
            // Each option is named for its extension, the Video CD's after its muxer.
            let name = if matches!(c, Container::Vcd | Container::Svcd) {
                c.muxer()
            } else {
                c.extension()
            };
            assert_eq!(name, o.id, "{}", o.id);
        }
        for (id, a) in [
            ("never_convert", AudioChoice::NeverConvert),
            ("sidecar", AudioChoice::Sidecar),
            ("none", AudioChoice::None),
        ] {
            assert_eq!(audio_choice(id), a);
        }
        assert_eq!(
            sidecar_path(Path::new("out/disc.vob")),
            Path::new("out/disc.mka")
        );
    }

    #[test]
    fn extensions_are_the_raw_containers() {
        let raw = |c: Container| {
            [CodecId::DvVideo, CodecId::Mpeg1Video, CodecId::Mpeg2Video]
                .into_iter()
                .any(|codec| c.accepts_raw(codec))
        };
        for ext in EXTENSIONS {
            let c = Container::from_path(format!("a.{ext}")).unwrap_or_else(|| panic!("{ext}"));
            assert!(raw(c), "{ext}");
        }
        // Every extension `from_path` knows for such a container is listed, and no other.
        for ext in [
            "mkv", "mp4", "mov", "qt", "mxf", "dv", "vob", "m2t", "ts", "m2ts", "mts", "mpg",
            "mpeg", "m1v", "m2v",
        ] {
            let c = Container::from_path(format!("a.{ext}")).unwrap();
            assert_eq!(EXTENSIONS.contains(&ext), raw(c), "{ext}");
        }
    }

    #[test]
    fn containers_resolve() {
        let dv = info(CodecId::DvVideo, ContainerHint::Dv);
        let dvd = info(CodecId::Mpeg2Video, ContainerHint::MpegPs);
        let es = info(CodecId::Mpeg2Video, ContainerHint::Es);
        let p = Path::new;
        let ok = |c, path, i| resolve_container(c, p(path), i).unwrap();
        assert_eq!(ok(None, "a.dv", &dv), Container::Dv);
        assert_eq!(ok(None, "a", &dv), Container::Dv);
        assert_eq!(ok(None, "a.mov", &dv), Container::Mov);
        assert_eq!(ok(None, "a.vob", &dvd), Container::Vob);
        assert_eq!(ok(None, "a.m2v", &dvd), Container::M2v);
        assert_eq!(ok(None, "a.mkv", &dvd), Container::Mkv);
        assert_eq!(ok(None, "disc", &dvd), Container::Vob);
        assert_eq!(ok(None, "a.bin", &es), Container::M2v);
        // The parameter wins over the extension.
        assert_eq!(ok(Some(Container::Mkv), "a.vob", &dvd), Container::Mkv);
        let err = |c, path, i| resolve_container(c, p(path), i).unwrap_err().to_string();
        assert_eq!(
            err(None, "a.vob", &dv),
            "unsupported: DV can't be written to .vob; use dv, mov, mkv, mxf"
        );
        assert_eq!(
            err(Some(Container::Mov), "a.mov", &dvd),
            "unsupported: MPEG-2 video can't be written to .mov; use vob, mpg, m2t, mxf, mkv, m2v"
        );
        // A Video CD's .mpg keeps its sectors; another MPEG-1 stream's is a plain program stream.
        let vcd = info(CodecId::Mpeg1Video, ContainerHint::Vcd);
        let ps1 = info(CodecId::Mpeg1Video, ContainerHint::MpegPs);
        assert_eq!(ok(None, "a.mpg", &vcd), Container::Vcd);
        assert_eq!(ok(None, "a", &vcd), Container::Vcd);
        assert_eq!(ok(None, "a.mkv", &vcd), Container::Mkv);
        assert_eq!(ok(Some(Container::Mpg), "a.mpg", &vcd), Container::Mpg);
        assert_eq!(ok(None, "a.mpg", &ps1), Container::Mpg);
        let svcd = info(CodecId::Mpeg2Video, ContainerHint::Svcd);
        assert_eq!(ok(None, "a.mpg", &svcd), Container::Svcd);
        assert_eq!(ok(None, "a.vob", &svcd), Container::Vob);
        let es1 = info(CodecId::Mpeg1Video, ContainerHint::Es);
        assert!(err(None, "a.bin", &es1).starts_with("can't tell the container from a.bin"));
    }
}
