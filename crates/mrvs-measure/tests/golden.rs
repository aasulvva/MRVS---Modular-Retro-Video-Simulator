//! Golden snapshot mechanics, in a scratch directory: a round trip passes, a tiny change passes,
//! a real one fails and leaves the actual and difference images, and a missing reference says
//! how to make one.

use std::path::PathBuf;

use mrvs_core::signal::AnalogFormat;
use mrvs_core::standards::ColorSystem;
use mrvs_measure::{Tolerance, check_golden};
use mrvs_video::generate::{DigitalRaster, render_field, render_frame};
use mrvs_video::pattern::Pattern;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("mrvs-golden-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[test]
fn frames_round_trip_and_tolerate_tiny_changes() {
    let dir = scratch("frame");
    let r = DigitalRaster::find("480p").unwrap();
    let frame = render_frame(&Pattern::SmpteBars, &r, false, 10, 0).unwrap();
    let tol = Tolerance::default();
    check_golden(&dir, "bars", &frame, tol, true).unwrap();
    assert!(dir.join("bars.png").exists());
    check_golden(&dir, "bars", &frame, tol, false).unwrap();

    // A rounding-level change everywhere passes.
    let mut nudged = frame.clone();
    for v in nudged.plane_mut(0).data_mut() {
        *v += 2e-4;
    }
    check_golden(&dir, "bars", &nudged, tol, false).unwrap();

    // A visible change fails, naming what failed and where the images are.
    let mut broken = frame.clone();
    for row in 100..200 {
        for v in &mut broken.plane_mut(0).row_mut(row)[100..300] {
            *v += 0.2;
        }
    }
    let err = check_golden(&dir, "bars", &broken, tol, false).unwrap_err();
    assert!(
        err.contains("plane 0: PSNR") && err.contains("SSIM"),
        "{err}"
    );
    assert!(err.contains("MRVS_UPDATE_GOLDEN=1"), "{err}");
    for suffix in ["actual", "diff"] {
        let line = err
            .lines()
            .find(|l| l.contains(&format!("bars.{suffix}.png")))
            .unwrap_or_else(|| panic!("{err}"));
        let path = line.rsplit(": ").next().unwrap();
        assert!(std::path::Path::new(path).exists(), "{path}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn analog_fields_and_missing_or_resized_references() {
    let dir = scratch("field");
    let tol = Tolerance::default();
    let fmt = AnalogFormat::composite(ColorSystem::NtscM, 1);
    let field = render_field(&Pattern::EbuBars, &fmt, 0).unwrap();
    let err = check_golden(&dir, "ntsc", &field, tol, false).unwrap_err();
    assert!(
        err.contains("no golden image") && err.contains("MRVS_UPDATE_GOLDEN=1"),
        "{err}"
    );
    check_golden(&dir, "ntsc", &field, tol, true).unwrap();
    check_golden(&dir, "ntsc", &field, tol, false).unwrap();
    // Field 1 has a different line count.
    let other = render_field(&Pattern::EbuBars, &fmt, 1).unwrap();
    let err = check_golden(&dir, "ntsc", &other, tol, false).unwrap_err();
    assert!(err.contains("reference"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}
