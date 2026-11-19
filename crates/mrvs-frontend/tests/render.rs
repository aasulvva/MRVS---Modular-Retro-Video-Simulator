//! Rendering through the shared front-end code.

use std::path::{Path, PathBuf};

use mrvs_core::file::{self, LoadOptions};
use mrvs_core::graph::{CancelToken, Graph};
use mrvs_core::module::{ParamValue, PathRole, TimeRange};
use mrvs_frontend::paths::{resolve_relative, slots};
use mrvs_frontend::registry;
use mrvs_frontend::render::{RenderOptions, prepare};

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("mrvs-frontend-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    let _ = std::fs::remove_file(&path);
    path
}

/// The bars example, writing to `output`.
fn bars(output: &Path) -> Graph {
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let json = std::fs::read_to_string(examples.join("bars-x264.json")).unwrap();
    let registry = registry();
    let mut graph = file::load(&json, &registry, &LoadOptions::default())
        .unwrap()
        .graph;
    resolve_relative(&mut graph, &examples);
    let [slot] = slots(&graph, &registry, PathRole::Output)
        .try_into()
        .unwrap();
    graph
        .node_mut(slot.node)
        .unwrap()
        .params
        .set(slot.param, ParamValue::Path(output.display().to_string()))
        .unwrap();
    graph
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

#[test]
fn renders_and_reports_existing_outputs() {
    let output = scratch("bars.mkv");
    let graph = bars(&output);
    let registry = registry();
    let prepared = prepare(&graph, &registry, &short()).unwrap();
    assert_eq!(prepared.outputs, vec![output.clone()]);
    assert!(prepared.existing().is_empty());
    let rendered = prepared.run(None, CancelToken::new()).unwrap();
    assert_eq!(rendered.report.source_units, 5);
    assert!(output.exists());
    assert!(rendered.summary().starts_with("Rendered 5 frames to "));

    let again = prepare(&graph, &registry, &short()).unwrap();
    assert_eq!(again.existing(), vec![output.as_path()]);
}

#[test]
fn a_cancelled_render_leaves_no_file() {
    let output = scratch("cancelled.mkv");
    let graph = bars(&output);
    let prepared = prepare(&graph, &registry(), &short()).unwrap();
    let cancel = CancelToken::new();
    cancel.cancel();
    let failed = prepared.run(None, cancel).unwrap_err();
    assert!(failed.cancelled, "{}", failed.error);
    assert!(!output.exists());
}
