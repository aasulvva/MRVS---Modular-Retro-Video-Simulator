//! `input.analog_video`: a video file as a complete component `[ANALOG-VIDEO]` signal (YPbPr or RGB,
//! with blanking and sync), on an SD, 240p/288p or HD raster.
//!
//! The horizontal detail is set in one of two ways: **pure analog** (the picture is sampled on
//! the analog grid and low-passed at a bandwidth per channel, with no pixel structure) or
//! **DAC** (a digital width at a dot clock, held and filtered, as a game console or computer
//! outputs it). The rendering is [`mrvs_video::analog_out::AnalogRenderer`].
//!
//! The audio is the player's line output: `[ANALOG-AUDIO]` at its own alignment (Consumer by
//! default, as a CD or DVD player's 2 V r.m.s. full scale).

use mrvs_core::module::{
    Category, Connections, Context, EnumOption, Flow, Module, ModuleDescriptor, ModuleError,
    Outputs, ParamValue, Params, PortSpec, Ports, Preset, Quality, Setup, TimeRange,
};
use mrvs_core::signal::audio::{Alignment, AnalogAudioFormat};
use mrvs_core::signal::{Signal, SignalFormat, SignalKind};
use mrvs_video::analog_out::{AnalogRenderer, AnalogSpec};
use mrvs_video::digital::shrink::shrink_factor;
use mrvs_video::modules::analog::{self, RASTERS};
use mrvs_video::modules::audio_convert::{alignment_of, alignment_param_as, to_volts};

use super::file_source::{Common, Reader, SourceAudio, audio_params, opt, source_params};

pub const TYPE_ID: &str = "input.analog_video";

/// The audio output's alignment setting.
const AUDIO_ALIGNMENT: &str = "audio_alignment";

const FORMS: &[EnumOption] = &[opt("ypbpr", "Component YPbPr"), opt("rgb", "RGB")];

const VARIANT: analog::Variant = analog::Variant {
    rasters: RASTERS,
    default_raster: "480i",
    raster_description: "The line standard: 525 or 625 lines, the 15 kHz progressive 240p/288p of \
                         game consoles, or HD.",
    forms: FORMS,
    form_description: "Component YPbPr or RGB.",
};

pub fn descriptor() -> ModuleDescriptor {
    let mut params = source_params();
    params.extend(analog::params(&VARIANT));
    params.extend(audio_params());
    params.push(alignment_param_as(
        AUDIO_ALIGNMENT,
        "Audio",
        Alignment::Consumer,
    ));
    let mut presets: Vec<Preset> = RASTERS
        .iter()
        .map(|r| Preset {
            id: r.id,
            name: r.label,
            description: "The source on this line standard.",
            values: vec![("raster", ParamValue::Enum(r.id.into()))],
        })
        .collect();
    for (id, name, description, raster) in [
        (
            "console_240p",
            "Console 240p: RGB, 320 px DAC",
            "A 1980s–90s games console on a 60 Hz TV: 240 progressive lines from a 320-pixel \
             video chip, its RGB output.",
            "240p",
        ),
        (
            "console_288p",
            "Console 288p: RGB, 320 px DAC",
            "A 1980s–90s games console on a 50 Hz TV: 288 progressive lines from a 320-pixel \
             video chip, its RGB output.",
            "288p",
        ),
    ] {
        presets.push(Preset {
            id,
            name,
            description,
            values: vec![
                ("raster", ParamValue::Enum(raster.into())),
                ("form", ParamValue::Enum("rgb".into())),
                ("mode", ParamValue::Enum("dac".into())),
                ("dot_clock", ParamValue::Enum("320".into())),
            ],
        });
    }
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "Analog Video Source",
        category: Category::Input,
        description: "Reads a video file (anything FFmpeg decodes) as a complete component \
                      [ANALOG-VIDEO] signal: YPbPr or RGB with blanking and sync, on 525/625 lines, \
                      240p/288p or HD. Horizontal detail comes from a bandwidth (pure analog) \
                      or from a DAC's pixels and dot clock.",
        params,
        presets,
        macros: analog::macros(),
        factory,
    }
}

/// The analog spec `params` describe, without the file.
fn spec_from(params: &Params, quality: Quality) -> Result<AnalogSpec, ModuleError> {
    let raster = params.enum_id("raster");
    let standard = analog::standard(params)
        .ok_or_else(|| ModuleError::Other(format!("unknown raster `{raster}`")))?;
    analog::spec(params, standard, quality)
}

fn factory(params: &Params) -> Result<Box<dyn Module>, ModuleError> {
    let common = Common::from_params(params);
    let spec = spec_from(params, Quality::Full)?;
    Ok(Box::new(AnalogVideoSource {
        audio: SourceAudio::new(common.audio.clone()),
        alignment: alignment_of(params, AUDIO_ALIGNMENT),
        audio_format: None,
        common,
        params: params.clone(),
        spec,
        range: None,
        reader: None,
        renderer: None,
        drained: false,
    }))
}

struct AnalogVideoSource {
    common: Common,
    params: Params,
    spec: AnalogSpec,
    range: Option<TimeRange>,
    reader: Option<Reader>,
    renderer: Option<AnalogRenderer>,
    /// Whether every source frame has gone into the renderer.
    drained: bool,
    audio: SourceAudio,
    /// The analog level the file's full scale comes out at.
    alignment: Alignment,
    audio_format: Option<AnalogAudioFormat>,
}

impl Module for AnalogVideoSource {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![],
            outputs: vec![
                PortSpec::new("video", SignalKind::AnalogVideo),
                PortSpec::new("audio", SignalKind::AnalogAudio),
            ],
        }
    }

    fn connect(&mut self, connections: &Connections) {
        self.audio.connect(connections, 1);
    }

    fn setup(&mut self, setup: &Setup) {
        self.range = setup.range;
        if setup.quality != Quality::Full {
            // The factory checked these params at full quality; only the rate differs here.
            if let Ok(spec) = spec_from(&self.params, setup.quality) {
                self.spec = spec;
            }
        }
    }

    fn configure(&mut self, _: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let mut reader = Reader::open(&self.common)?;
        let mut renderer = AnalogRenderer::new(reader.format(), &self.spec)?;
        // A source far larger than the line's picture is shrunk as it is read (#210).
        let picture = renderer.picture();
        let k = shrink_factor(
            &reader.format(),
            (picture.width, picture.height),
            self.spec.scaling,
        );
        if k > 1 {
            reader.set_shrink(k)?;
            renderer = AnalogRenderer::new(reader.format(), &self.spec)?;
        }
        // The range is in the output's time when the frames are sped up.
        let source_rate = reader.format().frame_rate;
        let timeline = self
            .common
            .rate
            .source_rate(source_rate, renderer.picture().frame_rate);
        let first = reader.set_range(self.range, timeline)?;
        if self.range.is_some() {
            renderer.start_at(first as f64 / timeline.to_f64());
        }
        let format = renderer.format();
        // A block per field, numbered as the field is, cut at the source's own timing.
        let block_rate = SignalFormat::AnalogVideo(format)
            .unit_rate()
            .mul(source_rate)
            .div(timeline);
        let first_field = renderer.first_field();
        let SignalFormat::DigitalAudio(file_audio) =
            self.audio
                .configure(&reader.path, block_rate, first_field)?
        else {
            return Err(ModuleError::Other("the file's audio is not PCM".into()));
        };
        let audio = AnalogAudioFormat::new(file_audio.clock).with_alignment(Some(self.alignment));
        self.audio_format = Some(audio);
        self.reader = Some(reader);
        self.renderer = Some(renderer);
        Ok(vec![
            SignalFormat::AnalogVideo(format),
            SignalFormat::AnalogAudio(audio),
        ])
    }

    fn generate(&mut self, out: &mut Outputs, ctx: &Context) -> Result<Flow, ModuleError> {
        let (Some(reader), Some(renderer)) = (self.reader.as_mut(), self.renderer.as_mut()) else {
            return Err(ModuleError::Other("not configured".into()));
        };
        loop {
            if let Some(field) = renderer.pop() {
                if let Some(Signal::DigitalAudio(block)) = self.audio.block(field.field_index())? {
                    let format = self.audio_format.expect("configured");
                    out.push(
                        1,
                        Signal::AnalogAudio(to_volts(&block, format, self.alignment)?),
                    );
                }
                out.push(0, Signal::AnalogVideo(field));
                return Ok(Flow::Continue);
            }
            if self.drained {
                return Ok(Flow::Done);
            }
            match reader.next(ctx)? {
                Some(frame) => renderer.push(frame)?,
                None => {
                    self.drained = true;
                    renderer.finish()?;
                }
            }
        }
    }

    fn expected_units(&self) -> Option<u64> {
        let frames = self.reader.as_ref()?.expected_frames()?;
        Some(self.renderer.as_ref()?.output_count(frames))
    }

    fn notices(&self) -> Vec<String> {
        self.audio.notices()
    }
}

#[cfg(test)]
mod tests {
    use mrvs_core::signal::SyncType;
    use mrvs_video::analog_out::Horizontal;

    use super::*;

    fn params(set: &[(&str, ParamValue)]) -> Params {
        let d = descriptor();
        let mut p = Params::defaults(&d.params);
        for (id, v) in set {
            p.set(id, v.clone()).unwrap();
        }
        p
    }

    fn e(id: &str) -> ParamValue {
        ParamValue::Enum(id.into())
    }

    #[test]
    fn every_raster_has_a_standard_and_a_format() {
        for r in RASTERS {
            let p = params(&[("raster", e(r.id))]);
            let spec = spec_from(&p, Quality::Full).unwrap();
            spec.format.validate().unwrap();
            assert_eq!(
                spec.format.sync == SyncType::TriLevel,
                spec.format.line_standard.is_hd()
            );
        }
    }

    #[test]
    fn dac_options() {
        let p = params(&[("mode", e("dac")), ("dot_clock", e("640"))]);
        let spec = spec_from(&p, Quality::Full).unwrap();
        let Horizontal::Dac(dac) = spec.horizontal else {
            panic!()
        };
        assert_eq!(dac.width, 640);
        let p = params(&[
            ("raster", e("1080i50")),
            ("mode", e("dac")),
            ("dot_clock", e("hd")),
        ]);
        let spec = spec_from(&p, Quality::Full).unwrap();
        let Horizontal::Dac(dac) = spec.horizontal else {
            panic!()
        };
        assert_eq!((dac.width, dac.dot_clock_mhz), (1920, 74.25));
    }

    #[test]
    fn black_and_white_options() {
        use mrvs_video::colour::Monochrome;
        let mono = |set: &[(&str, ParamValue)]| {
            spec_from(&params(set), Quality::Full).map(|s| s.monochrome)
        };
        assert_eq!(mono(&[]).unwrap(), None);
        assert_eq!(
            mono(&[("monochrome", e("luma"))]).unwrap(),
            Some(Monochrome::Luma)
        );
        assert_eq!(
            mono(&[("monochrome", e("orthochromatic"))]).unwrap(),
            Some(Monochrome::Spectral(Monochrome::ORTHOCHROMATIC))
        );
        let f = ParamValue::Float;
        assert_eq!(
            mono(&[
                ("monochrome", e("custom")),
                ("mono_red", f(0.5)),
                ("mono_green", f(0.5)),
                ("mono_blue", f(1.0)),
            ])
            .unwrap(),
            Some(Monochrome::Spectral([0.25, 0.25, 0.5]))
        );
        let zero = [
            ("monochrome", e("custom")),
            ("mono_red", f(0.0)),
            ("mono_green", f(0.0)),
            ("mono_blue", f(0.0)),
        ];
        assert!(mono(&zero).is_err());
    }

    #[test]
    fn refused_settings() {
        let p = params(&[("sync", e("sync_on_green"))]);
        assert!(spec_from(&p, Quality::Full).is_err());
        let p = params(&[("raster", e("240p")), ("lines", ParamValue::Int(280))]);
        assert!(spec_from(&p, Quality::Full).is_err());
    }
}
