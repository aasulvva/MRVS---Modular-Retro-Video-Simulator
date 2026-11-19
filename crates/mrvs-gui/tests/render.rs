//! The acceptance test of the GUI (#24): a pipeline built in the GUI renders identically from
//! `mrvs render`. The pipeline is built through the GUI's document and saved; the GUI's render
//! (a [`RenderJob`] on the document) and a render of the saved file the way `mrvs render` does it
//! (load, resolve relative paths against the file, `mrvs_frontend::render`) decode to the same
//! frames.

use std::path::{Path, PathBuf};

use mrvs_core::file::{self, LoadOptions};
use mrvs_core::graph::{CancelToken, NodeId};
use mrvs_core::module::{ParamValue, TimeRange};
use mrvs_core::signal::digital::Frame;
use mrvs_frontend::paths::resolve_relative;
use mrvs_frontend::registry;
use mrvs_frontend::render::{RenderOptions, prepare};
use mrvs_gui::document::Document;
use mrvs_gui::render::{RenderJob, resolved};
use mrvs_io::{Input, InputOverrides};

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("mrvs-gui-render-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn frames(path: &Path) -> Vec<Frame> {
    let mut input = Input::open(path, &InputOverrides::default()).unwrap();
    std::iter::from_fn(|| input.next_frame().unwrap()).collect()
}

fn short() -> RenderOptions {
    RenderOptions {
        range: Some(TimeRange {
            start: 0.0,
            end: Some(0.2),
        }),
        threads: Some(2),
    }
}

/// A test pattern on a worn VHS tape (random dropouts, so the seed matters), digitised and
/// written losslessly to `output` (relative to the pipeline file), built as the GUI builds it.
fn tape(output: &str, seed: u64) -> (Document, NodeId) {
    let r = registry();
    let mut doc = Document::new(seed);
    let pattern = doc
        .add_node(&r, "input.analog_test_pattern", [0.0, 0.0])
        .unwrap();
    let vhs = doc.add_node(&r, "format.vhs", [280.0, 0.0]).unwrap();
    let adc = doc.add_node(&r, "convert.adc", [560.0, 0.0]).unwrap();
    let out = doc.add_node(&r, "output.video_file", [840.0, 0.0]).unwrap();
    doc.connect(&r, pattern, 0, vhs, 0).unwrap();
    doc.connect(&r, vhs, 0, adc, 0).unwrap();
    doc.connect(&r, adc, 0, out, 0).unwrap();
    doc.set_param(vhs, "dropouts", ParamValue::Float(200.0))
        .unwrap();
    doc.set_param(vhs, "head_wear", ParamValue::Float(0.5))
        .unwrap();
    doc.apply_preset(&r, out, "lossless").unwrap();
    doc.set_param(out, "path", ParamValue::Path(output.into()))
        .unwrap();
    doc.commit();
    (doc, out)
}

/// Renders a pipeline file as `mrvs render FILE` does.
fn render_file(path: &Path, output: &Path) {
    let r = registry();
    let json = std::fs::read_to_string(path).unwrap();
    let mut graph = file::load(&json, &r, &LoadOptions::default())
        .unwrap()
        .graph;
    resolve_relative(&mut graph, path.parent().unwrap());
    let out = graph
        .nodes()
        .find(|(_, n)| n.type_id == "output.video_file")
        .unwrap()
        .0;
    graph
        .node_mut(out)
        .unwrap()
        .params
        .set("path", ParamValue::Path(output.display().to_string()))
        .unwrap();
    let prepared = prepare(&graph, &r, &short()).unwrap();
    prepared.run(None, CancelToken::new()).unwrap();
}

#[test]
fn a_pipeline_built_in_the_gui_renders_as_mrvs_render_renders_it() {
    let dir = scratch("same");
    let (mut doc, _) = tape("gui.mkv", 1234);
    let file = dir.join("tape.json");
    doc.save_as(&file).unwrap();

    // The GUI: the document as saved, relative paths resolved against its file.
    let prepared = prepare(&resolved(&doc), &registry(), &short()).unwrap();
    assert_eq!(prepared.outputs, vec![dir.join("gui.mkv")]);
    let rendered = RenderJob::start(prepared, || {}).wait().unwrap();
    assert!(
        rendered.summary().starts_with("Rendered "),
        "{}",
        rendered.summary()
    );

    // `mrvs render tape.json -o cli.mkv`.
    render_file(&file, &dir.join("cli.mkv"));

    let gui = frames(&dir.join("gui.mkv"));
    assert!(gui.len() >= 5, "{} frames", gui.len());
    assert!(
        gui == frames(&dir.join("cli.mkv")),
        "the GUI's render differs"
    );

    // The seed is the file's: another one gives another tape.
    doc.set_seed(99);
    doc.save_as(&file).unwrap();
    render_file(&file, &dir.join("other.mkv"));
    assert!(
        gui != frames(&dir.join("other.mkv")),
        "the seed changed nothing"
    );
}

#[test]
fn a_cancelled_gui_render_leaves_no_file() {
    let dir = scratch("cancel");
    let (mut doc, _) = tape("cancelled.mkv", 1);
    doc.save_as(&dir.join("tape.json")).unwrap();
    let prepared = prepare(
        &resolved(&doc),
        &registry(),
        &RenderOptions {
            range: None,
            threads: Some(1),
        },
    )
    .unwrap();
    let job = RenderJob::start(prepared, || {});
    job.cancel();
    let failed = job.wait().unwrap_err();
    assert!(failed.cancelled, "{}", failed.error);
    assert!(!dir.join("cancelled.mkv").exists());
}

#[test]
fn dropping_a_running_render_stops_it_and_cleans_up() {
    let dir = scratch("drop");
    let (mut doc, _) = tape("dropped.mkv", 1);
    doc.save_as(&dir.join("tape.json")).unwrap();
    let options = RenderOptions {
        range: None,
        threads: Some(1),
    };
    let job = RenderJob::start(
        prepare(&resolved(&doc), &registry(), &options).unwrap(),
        || {},
    );
    while job.progress().is_none() {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    drop(job);
    assert!(!dir.join("dropped.mkv").exists());
}
