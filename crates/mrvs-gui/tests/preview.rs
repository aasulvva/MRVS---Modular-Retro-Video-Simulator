//! The acceptance test of the preview (#25): changing a parameter updates the preview of a 480i
//! VHS pipeline in under a second, in Fast quality (the preview's speed mode).
//!
//! The pipelines are built through the GUI's document: an NTSC test pattern, composite, a VHS
//! deck (as it comes, or a worn EP tape dubbed once), the ADC and a file output. The preview
//! shows the ADC 5 s in; the tape's noise changes through `Document::set_param` (a little either
//! side of the format's), and the clock runs, debounce and build included, until the preview has
//! the new frame, through the same `Preview::update` calls the panel makes each frame. Fast
//! quality's times are asserted in release builds (`cargo test --release`); Full quality's, and
//! everything in debug builds, are only reported.
//!
//! Run with `--nocapture` to see the times and each module's share. It measures wall time, so
//! run it on an otherwise idle machine.

use std::sync::Arc;
use std::time::{Duration, Instant};

use mrvs_core::graph::{NodeId, Quality};
use mrvs_core::module::ParamValue;
use mrvs_frontend::preview::{Preview, Target};
use mrvs_frontend::registry;
use mrvs_gui::cost::duration;
use mrvs_gui::document::Document;
use mrvs_gui::render::resolved;

const LIMIT: Duration = Duration::from_secs(1);
/// 5 s in, at 29.97 fps.
const FRAME: u64 = 150;

/// The tape: a deck as it comes (SP), or (`dub`) a worn EP tape dubbed once.
fn pipeline(dub: bool) -> (Document, NodeId, NodeId) {
    let r = registry();
    let mut doc = Document::new(7);
    let pattern = doc
        .add_node(&r, "input.analog_test_pattern", [0.0, 0.0])
        .unwrap();
    let composite = doc.add_node(&r, "signal.composite", [360.0, 0.0]).unwrap();
    let vhs = doc.add_node(&r, "format.vhs", [720.0, 0.0]).unwrap();
    let adc = doc.add_node(&r, "convert.adc", [1080.0, 0.0]).unwrap();
    let out = doc
        .add_node(&r, "output.video_file", [1440.0, 0.0])
        .unwrap();
    doc.connect(&r, pattern, 0, composite, 0).unwrap();
    doc.connect(&r, composite, 0, vhs, 0).unwrap();
    doc.connect(&r, vhs, 0, adc, 0).unwrap();
    doc.connect(&r, adc, 0, out, 0).unwrap();
    doc.set_param(pattern, "duration_s", ParamValue::Float(10.0))
        .unwrap();
    if dub {
        doc.apply_preset(&r, vhs, "worn_ep").unwrap();
        doc.set_param(vhs, "generations", ParamValue::Int(2))
            .unwrap();
    }
    doc.apply_preset(&r, out, "lossless").unwrap();
    doc.set_param(out, "path", ParamValue::Path("never-written.mkv".into()))
        .unwrap();
    doc.commit();
    (doc, vhs, adc)
}

/// Updates the preview as the panel does, every 5 ms, until frame `FRAME` is in.
fn wait(preview: &mut Preview, doc: &Document, target: Target, quality: Quality) -> Duration {
    let started = Instant::now();
    let graph = resolved(doc);
    loop {
        preview.update(&graph, Some(target), &[], quality, FRAME);
        if let Some(error) = preview.error() {
            panic!("the preview failed: {error}");
        }
        if preview.entry(FRAME).is_some() {
            return started.elapsed();
        }
        assert!(started.elapsed() < Duration::from_secs(300), "no preview");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn report(preview: &Preview) {
    let costs = preview.costs();
    let total: Duration = costs.iter().map(|c| c.busy).sum();
    for c in costs {
        println!(
            "    {:<20} {:>9} {:>4.0}%  {} in, {} out, {} per unit",
            c.label,
            duration(c.busy),
            100.0 * c.busy.as_secs_f64() / total.as_secs_f64().max(1e-9),
            c.units_in,
            c.units_out,
            c.per_unit().map_or("-".into(), duration),
        );
    }
}

#[test]
fn a_parameter_change_updates_the_preview_in_under_a_second() {
    let mut worsts: Vec<(&str, Quality, Duration)> = Vec::new();
    for (name, dub, quality) in [
        ("VHS SP", false, Quality::Full),
        ("VHS SP", false, Quality::Fast),
        ("worn EP dub", true, Quality::Full),
        ("worn EP dub", true, Quality::Fast),
    ] {
        let (mut doc, vhs, adc) = pipeline(dub);
        let target = Target { node: adc, port: 0 };
        let mut preview = Preview::new(Arc::new(registry()), Arc::new(|| {}));
        let first = wait(&mut preview, &doc, target, quality);
        let before = preview.entry(FRAME).unwrap().picture.clone();

        let mut times = Vec::new();
        for noise in [1.25, 0.75, 1.5] {
            doc.set_param(vhs, "noise", ParamValue::Float(noise))
                .unwrap();
            let t = wait(&mut preview, &doc, target, quality);
            assert_ne!(preview.entry(FRAME).unwrap().picture, before, "{quality:?}");
            times.push(t);
        }
        println!(
            "{name}, {quality:?}: first preview {}, after a change {}",
            duration(first),
            times
                .iter()
                .map(|t| duration(*t))
                .collect::<Vec<_>>()
                .join(", ")
        );
        report(&preview);
        worsts.push((name, quality, times.iter().max().copied().unwrap()));
        assert!(!std::path::Path::new("never-written.mkv").exists());
    }
    for (name, quality, worst) in worsts {
        if quality == Quality::Full {
            continue;
        }
        if cfg!(debug_assertions) {
            println!(
                "(a debug build: not checking the {} limit)",
                duration(LIMIT)
            );
        } else {
            assert!(
                worst < LIMIT,
                "{name}, {quality:?}: a change took {} to show",
                duration(worst)
            );
        }
    }
}
