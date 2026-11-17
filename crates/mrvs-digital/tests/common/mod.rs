//! Helpers shared by the DV and DVD tests: pattern frames, conversion as the engines do it,
//! PSNR, and the registry.
#![allow(dead_code)]

use std::path::PathBuf;

use mrvs_core::module::Registry;
use mrvs_core::signal::{Frame, FrameFormat};
use mrvs_digital::formats::dv25::DvSystem;
use mrvs_video::digital::{Converter, Spec};
use mrvs_video::generate::{DigitalRaster, render_frame};
use mrvs_video::pattern::Pattern;

pub fn registry() -> Registry {
    let mut r = mrvs_measure::test_registry();
    mrvs_digital::modules::register(&mut r).unwrap();
    r
}

/// A fresh scratch directory under `target/`.
pub fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("mrvs-digital")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A moving zone plate: detail everywhere, so every macroblock has something to lose.
pub const ZONE: Pattern = Pattern::ZonePlate {
    h_mhz: 4.0,
    v_cph: 300.0,
    speed: 0.1,
};

/// The SD raster of `system`, as 4:4:4.
pub fn raster(system: DvSystem) -> DigitalRaster {
    DigitalRaster::find(match system {
        DvSystem::Sys525 => "480i",
        DvSystem::Sys625 => "576i",
    })
    .unwrap()
}

/// `n` frames of `pattern` in `system`'s 4:4:4 SD raster.
pub fn source(system: DvSystem, pattern: &Pattern, n: u64) -> Vec<Frame> {
    let r = raster(system);
    (0..n)
        .map(|i| render_frame(pattern, &r, false, 8, i).unwrap())
        .collect()
}

/// Converts frames to `format` the way the engine does.
pub fn convert(frames: &[Frame], format: FrameFormat) -> Vec<Frame> {
    let spec = Spec {
        width: format.width,
        height: format.height,
        scan: format.scan,
        frame_rate: format.frame_rate,
        par: format.par,
        color_model: format.color_model,
        subsampling: format.subsampling,
        siting: format.siting,
        colorimetry: format.colorimetry,
        bit_depth: format.bit_depth,
        ..Spec::keep(frames[0].format())
    };
    let mut c = Converter::new(*frames[0].format(), &spec).unwrap();
    let mut out = Vec::new();
    for f in frames {
        c.push(f.clone()).unwrap();
        while let Some(f) = c.pop().unwrap() {
            out.push(f.with_format(format).unwrap());
        }
    }
    c.finish();
    while let Some(f) = c.pop().unwrap() {
        out.push(f.with_format(format).unwrap());
    }
    out
}

/// PSNR in dB of one plane (black 0, white 1).
pub fn psnr(a: &Frame, b: &Frame, plane: usize) -> f64 {
    let (mut err, mut n) = (0.0f64, 0usize);
    for (x, y) in a.plane(plane).data().iter().zip(b.plane(plane).data()) {
        let d = f64::from(x - y);
        err += d * d;
        n += 1;
    }
    10.0 * (n as f64 / err.max(1e-20)).log10()
}

/// `n` frames of `pattern` in the named raster (`"480i"`, `"1080p23.976"`, …), as 4:4:4.
pub fn frames(raster: &str, pattern: &Pattern, n: u64) -> Vec<Frame> {
    let r = DigitalRaster::find(raster).unwrap();
    (0..n)
        .map(|i| render_frame(pattern, &r, false, 8, i).unwrap())
        .collect()
}
