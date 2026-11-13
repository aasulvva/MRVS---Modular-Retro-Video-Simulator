//! `input.digital_video`: a video file as `[DIGITAL]` frames, in the file's own format.

use std::path::PathBuf;

use mrvs_core::module::{
    Category, Context, Flow, Module, ModuleDescriptor, ModuleError, Outputs, ParamKind, ParamSpec,
    ParamValue, Params, PathRole, PortSpec, Ports, Setup, TimeRange,
};
use mrvs_core::signal::{Signal, SignalFormat, SignalKind};

use super::frame_span;
use crate::{Input, InputOverrides};

pub const TYPE_ID: &str = "input.digital_video";

pub fn descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "Digital Video Source",
        category: Category::Input,
        description: "Reads a video file (anything FFmpeg decodes) as [DIGITAL] frames in the \
                      file's own format: raster, subsampling, bit depth, colorimetry, field \
                      order and pixel aspect ratio.",
        params: vec![ParamSpec {
            id: "path",
            name: "File",
            description: "The video file to read. `mrvs render -i` sets it.",
            group: "Source",
            advanced: false,
            kind: ParamKind::Path {
                role: PathRole::Input,
            },
            default: ParamValue::Path(String::new()),
        }],
        presets: vec![],
        factory,
    }
}

fn factory(params: &Params) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(DigitalVideoSource {
        path: params.path("path").map(PathBuf::from),
        range: None,
        input: None,
        first: 0,
        end: None,
        next: 0,
    }))
}

struct DigitalVideoSource {
    path: Option<PathBuf>,
    range: Option<TimeRange>,
    input: Option<Input>,
    /// Index of the first frame to emit.
    first: u64,
    /// Index of the first frame not to emit.
    end: Option<u64>,
    /// Index in the file of the next frame to decode.
    next: u64,
}

impl Module for DigitalVideoSource {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![],
            outputs: vec![PortSpec::new("video", SignalKind::Digital)],
        }
    }

    fn setup(&mut self, setup: &Setup) {
        self.range = setup.range;
    }

    fn configure(&mut self, _: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let path = self.path.as_ref().ok_or_else(|| {
            ModuleError::Other("no input file: pass -i or set the `path` parameter".into())
        })?;
        let input = Input::open(path, &InputOverrides::default())?;
        let format = *input.format();
        (self.first, self.end) = frame_span(self.range, format.frame_rate);
        if let Some(range) = self.range {
            let fps = format.frame_rate.to_f64();
            if self.end.is_some_and(|end| end <= self.first) {
                return Err(ModuleError::Other(format!(
                    "the range {} contains no frames at {fps:.3} fps",
                    describe(range)
                )));
            }
            if let Some(total) = input.expected_frames().filter(|&t| t <= self.first) {
                return Err(ModuleError::Other(format!(
                    "the range starts at {} s, after the end of {} ({:.3} s)",
                    range.start,
                    path.display(),
                    total as f64 / fps
                )));
            }
        }
        self.input = Some(input);
        Ok(vec![SignalFormat::Digital(format)])
    }

    fn generate(&mut self, out: &mut Outputs, ctx: &Context) -> Result<Flow, ModuleError> {
        let input = self
            .input
            .as_mut()
            .ok_or_else(|| ModuleError::Other("not configured".into()))?;
        while self.next < self.first {
            if ctx.cancel.is_cancelled() || !input.skip_frame()? {
                return Ok(Flow::Done);
            }
            self.next += 1;
        }
        if self.end.is_some_and(|end| self.next >= end) {
            return Ok(Flow::Done);
        }
        match input.next_frame()? {
            Some(frame) => {
                self.next += 1;
                out.push(0, Signal::Digital(frame));
                Ok(Flow::Continue)
            }
            None => Ok(Flow::Done),
        }
    }

    fn expected_units(&self) -> Option<u64> {
        let total = self.input.as_ref()?.expected_frames()?;
        let end = self.end.map_or(total, |end| end.min(total));
        Some(end.saturating_sub(self.first))
    }
}

fn describe(range: TimeRange) -> String {
    match range.end {
        Some(end) => format!("{}–{} s", range.start, end),
        None => format!("from {} s", range.start),
    }
}
