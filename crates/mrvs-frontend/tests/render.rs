//! Rendering through the shared front-end code.

use std::path::{Path, PathBuf};

use mrvs_core::file::{self, LoadOptions};
use mrvs_core::graph::{CancelToken, Graph, NodeId};
use mrvs_core::module::{ParamValue, PathRole, TimeRange};
use mrvs_frontend::audio_level::Verdict;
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

/// The bars-and-tone example writing to `output`, its tone a line-up sine at `dbfs`, and its
/// node ids (pattern, output).
fn bars_and_tone(output: &Path, dbfs: f64) -> (Graph, NodeId, NodeId) {
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let json = std::fs::read_to_string(examples.join("bars-tone-x264.json")).unwrap();
    let registry = registry();
    let mut graph = file::load(&json, &registry, &LoadOptions::default())
        .unwrap()
        .graph;
    let ids: Vec<NodeId> = graph.nodes().map(|(id, _)| id).collect();
    let (pattern, out) = (ids[0], ids[1]);
    let params = &mut graph.node_mut(pattern).unwrap().params;
    params
        .set("tone", ParamValue::Enum("lineup".into()))
        .unwrap();
    params
        .set("tone_level_dbfs", ParamValue::Float(dbfs))
        .unwrap();
    graph
        .node_mut(out)
        .unwrap()
        .params
        .set("path", ParamValue::Path(output.display().to_string()))
        .unwrap();
    (graph, pattern, out)
}

fn one_second() -> RenderOptions {
    RenderOptions {
        range: Some(TimeRange {
            start: 0.0,
            end: Some(1.0),
        }),
        threads: Some(2),
    }
}

/// A render reports the loudness of the audio its output receives (#228): a stereo line-up
/// tone at −23 dBFS reads −23 LUFS.
#[test]
fn a_render_reports_its_audio_loudness() {
    let output = scratch("tone.mkv");
    let (graph, ..) = bars_and_tone(&output, -23.0);
    let registry = registry();
    let rendered = prepare(&graph, &registry, &one_second())
        .unwrap()
        .run(None, CancelToken::new())
        .unwrap();
    assert_eq!(rendered.audio.len(), 1, "{:?}", rendered.audio_lines());
    let s = &rendered.audio[0].summary;
    let i = s.integrated.unwrap();
    assert!((i + 23.0).abs() < 0.2, "{i}");
    assert!((s.peak_db() + 23.0).abs() < 0.1, "{}", s.peak_db());
    assert_eq!(s.over, 0);
    assert_eq!(rendered.audio[0].verdict(), Verdict::Fine);
    let line = &rendered.audio_lines()[0];
    assert!(line.starts_with("Output audio: peak -23.0 dBFS"), "{line}");
}

/// A full-scale tone turned up 6 dB on an analog line before an ADC clips there, and the
/// report counts the clipped samples.
#[test]
fn a_render_reports_audio_clipped_by_an_adc() {
    let output = scratch("clipped.mkv");
    let (mut graph, pattern, out) = bars_and_tone(&output, 0.0);
    let registry = registry();
    let edge = *graph.edges().iter().find(|e| e.to_port == 1).unwrap();
    graph.disconnect(&edge);
    let add = |g: &mut Graph, type_id: &str, label: &str, set: &[(&str, ParamValue)]| {
        let params = registry.params_for(type_id, None, set).unwrap();
        g.add_node(type_id, label, params)
    };
    let dac = add(&mut graph, "convert.audio_dac", "DAC", &[]);
    let line = add(
        &mut graph,
        "signal.audio_line",
        "Line",
        &[("gain_db", ParamValue::Float(6.0))],
    );
    let adc = add(&mut graph, "convert.audio_adc", "ADC", &[]);
    graph.connect(pattern, 1, dac, 0).unwrap();
    graph.connect(dac, 0, line, 0).unwrap();
    graph.connect(line, 0, adc, 0).unwrap();
    graph.connect(adc, 0, out, 1).unwrap();
    let rendered = prepare(&graph, &registry, &one_second())
        .unwrap()
        .run(None, CancelToken::new())
        .unwrap();
    let s = &rendered.audio[0].summary;
    assert!(s.over > 1000 && s.places > 100, "{}", s.line());
    assert_eq!(s.verdict(), Verdict::Clips);
    assert!(s.line().contains("samples at full scale"), "{}", s.line());
}
