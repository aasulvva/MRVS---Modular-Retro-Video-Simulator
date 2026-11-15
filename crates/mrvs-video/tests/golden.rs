//! Golden snapshots of the generators: what the patterns look like, as viewable 16-bit PNGs in
//! `tests/golden/`. `MRVS_UPDATE_GOLDEN=1 cargo test -p mrvs-video --test golden` rewrites them
//! after a deliberate change (the generator checksum in `analog.rs` must be updated too).

use std::path::Path;

use mrvs_core::signal::{AnalogFormat, SignalForm};
use mrvs_core::standards::{ColorSystem, LineStandard};
use mrvs_measure::{Tolerance, assert_golden};
use mrvs_video::generate::{DigitalRaster, render_field, render_frame};
use mrvs_video::pattern::Pattern;

fn dir() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden"))
}

#[test]
fn digital_patterns() {
    let r = DigitalRaster::find("576i").unwrap();
    // Detailed patterns (zone plates) make large references; the generator checksum locks them.
    let frame = render_frame(&Pattern::SmpteBars, &r, false, 10, 0).unwrap();
    assert_golden(dir(), "smpte-bars-576i", &frame, Tolerance::default());
}

#[test]
fn analog_fields() {
    // 13.5 MHz sampling keeps the references small.
    let ntsc = AnalogFormat::composite(ColorSystem::NtscM, 1);
    let field = render_field(&Pattern::SmpteBars, &ntsc, 0).unwrap();
    assert_golden(dir(), "smpte-bars-ntsc", &field, Tolerance::default());
    let pal = AnalogFormat::component(LineStandard::Sd625, SignalForm::YPbPr, 1);
    let field = render_field(&Pattern::EbuBars, &pal, 1).unwrap();
    assert_golden(dir(), "ebu-bars-625-ypbpr", &field, Tolerance::default());
}
