//! The module types backed by FFmpeg, for the pipeline graph:
//!
//! - `input.digital_video` ([`source`]): reads a video file as `[DIGITAL]` frames.
//! - `output.video_file` ([`output`]): encodes `[DIGITAL]` frames into a file, passing the
//!   source's audio through.
//! - `output.raw_digital` ([`raw_output`]): writes a digital format's `[RAW-DIGITAL]`
//!   bitstream as it is (`.dv`, `.vob`, `.m2v`, …), with the source's audio in the file or in a
//!   `.mka` sidecar.
//!
//! These are the first, minimal versions: the source passes the file's own format through and
//! the output encodes it as it is. Scaling and format conversion come with the full modules
//! (issues #9 and #23), which must keep the behaviour of existing pipeline files.

pub mod analog_source;
mod file_source;
pub mod output;
pub mod raw_output;
pub mod source;

use mrvs_core::Rational;
use mrvs_core::module::{ModuleError, Registry, RegistryError, TimeRange};

use crate::IoError;

/// Registers the module types of this crate.
pub fn register(registry: &mut Registry) -> Result<(), RegistryError> {
    registry.register(source::descriptor())?;
    registry.register(analog_source::descriptor())?;
    registry.register(output::descriptor())?;
    registry.register(raw_output::descriptor())?;
    Ok(())
}

impl From<IoError> for ModuleError {
    fn from(err: IoError) -> Self {
        match err {
            IoError::Format(err) => ModuleError::Format(err),
            err => ModuleError::Other(err.to_string()),
        }
    }
}

/// The frames a render range covers, counted from the input's first frame at `rate`: the first
/// frame inside it and, if the range has an end, the first frame past it. Frame `k` starts at
/// `k / rate` seconds and is inside when that time is in `[start, end)`.
pub(crate) fn frame_span(range: Option<TimeRange>, rate: Rational) -> (u64, Option<u64>) {
    let Some(range) = range else {
        return (0, None);
    };
    let fps = rate.to_f64();
    // Tolerance for bounds given in rounded seconds, like 0.033 for frame 1 at 29.97.
    let frame = |t: f64| (t * fps - 1e-6).ceil().max(0.0) as u64;
    (frame(range.start), range.end.map(frame))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn span_of_a_range() {
        let r = |start, end| Some(TimeRange { start, end });
        let pal = Rational::integer(25);
        assert_eq!(frame_span(None, pal), (0, None));
        assert_eq!(frame_span(r(0.5, Some(1.5)), pal), (13, Some(38)));
        assert_eq!(frame_span(r(1.0, Some(2.0)), pal), (25, Some(50)));
        assert_eq!(frame_span(r(10.0, None), pal), (250, None));
        // 1001/30000 rounded to 0.0334 is still frame 1.
        let ntsc = Rational::NTSC_FRAME;
        assert_eq!(frame_span(r(0.0334, None), ntsc), (2, None));
        assert_eq!(frame_span(r(0.03336, None), ntsc), (1, None));
    }
}
