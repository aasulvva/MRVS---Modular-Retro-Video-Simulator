//! Integration tests for pipeline files and seeding.

mod common;

use common::*;
use mrvs_core::file::{self, LoadError, LoadOptions};
use mrvs_core::graph::{ExecMode, Graph, NodeId};
use mrvs_core::module::{ParamError, ParamValue, Registry};

const FIXTURE_V1: &str = include_str!("fixtures/pipeline-v1.json");
const FIXTURE_V2: &str = include_str!("fixtures/pipeline-v2.json");

fn strict() -> LoadOptions {
    LoadOptions::default()
}

fn load(json: &str) -> Result<Graph, LoadError> {
    file::load(json, &registry(), &strict()).map(|l| l.graph)
}

/// Generator → noise → hash sink.
fn noise_graph(r: &Registry, seed: u64) -> Graph {
    let mut g = Graph::new();
    g.set_seed(seed);
    let gen_ = node(&mut g, r, "test.generator", "Generator", &[("frames", 4)]);
    let noise = g.add_node(
        "test.noise",
        "Noise",
        r.params_for("test.noise", None, &[]).unwrap(),
    );
    let sink = node(&mut g, r, "test.sink", "Sink", &[]);
    g.connect(gen_, 0, noise, 0).unwrap();
    g.connect(noise, 0, sink, 0).unwrap();
    g
}

/// Runs `g` with a fresh result slot for its sink (node 2) and returns (hash, units).
fn run(mut g: Graph, mode: ExecMode, threads: usize) -> (u64, u64) {
    let slot = new_slot();
    g.node_mut(NodeId(2))
        .unwrap()
        .params
        .set("slot", ParamValue::Int(slot))
        .unwrap();
    g.build(&registry())
        .unwrap()
        .run(&options(mode, threads))
        .unwrap();
    result(slot)
}

// ---------------------------------------------------------------------------------------------
// Round trips

/// Acceptance (#4): load → save → load gives an identical file.
#[test]
fn round_trip_is_identical() {
    let r = registry();
    let mut g = noise_graph(&r, u64::MAX);
    let noise = g.node_mut(NodeId(1)).unwrap();
    for (id, value) in [
        ("amount", ParamValue::Float(0.1 + 0.2)),
        ("distribution", ParamValue::Enum("uniform".into())),
        ("enabled", ParamValue::Bool(false)),
        ("variation", ParamValue::Seed(u64::MAX - 1)),
        ("unused", ParamValue::Int(7)),
    ] {
        noise.params.set(id, value).unwrap();
    }
    noise.position = Some([120.5, -40.25]);
    g.node_mut(NodeId(0)).unwrap().position = Some([0.0, 1e-3]);
    g.gui_extra.insert(
        "viewport".into(),
        serde_json::json!({ "zoom": 1.5, "pan": [3, 4] }),
    );

    let saved = file::save(&g);
    let loaded = load(&saved).unwrap();
    assert_eq!(loaded, g);
    let resaved = file::save(&loaded);
    assert_eq!(resaved, saved);
    assert_eq!(load(&resaved).unwrap(), loaded);
}

/// Every old file must keep loading in every future version: a format-1 file is upgraded (its
/// modules here have nothing to migrate) and saved as the current format.
#[test]
fn v1_fixture_loads_and_saves_upgraded() {
    let fixture = FIXTURE_V1.replace("\r\n", "\n");
    let g = load(&fixture).unwrap();
    assert_eq!(g.seed(), 20_260_101);
    assert_eq!(g.nodes().count(), 3);
    assert_eq!(g.node(NodeId(1)).unwrap().params.f64("amount"), 0.08);
    assert_eq!(file::save(&g), FIXTURE_V2.replace("\r\n", "\n"));
    let (_, units) = run(g, ExecMode::Sequential, 1);
    assert_eq!(units, 4);
}

/// Every format-2 file must keep loading, unchanged, in every future version.
#[test]
fn v2_fixture_loads_and_saves_identically() {
    let fixture = FIXTURE_V2.replace("\r\n", "\n");
    let g = load(&fixture).unwrap();
    assert_eq!(file::save(&g), fixture);
}

#[test]
fn missing_parameters_take_their_defaults() {
    let json = FIXTURE_V1.replace(r#""unused": 3,"#, "");
    assert_ne!(json, FIXTURE_V1);
    let g = load(&json).unwrap();
    assert_eq!(g.node(NodeId(1)).unwrap().params.i64("unused"), 3);
}

// ---------------------------------------------------------------------------------------------
// Errors

fn load_err(json: &str) -> String {
    load(json).unwrap_err().to_string()
}

#[test]
fn invalid_files_are_readable_errors() {
    let msg = load_err("{\n  \"mrvs_pipeline\": 1,\n  \"seed\": 1,,\n}");
    assert!(msg.contains("line 3"), "{msg}");

    assert_eq!(load(r#"{ "seed": 1 }"#), Err(LoadError::NotAPipeline));
    assert_eq!(
        load(r#"{ "mrvs_pipeline": 9, "seed": 1, "nodes": [] }"#),
        Err(LoadError::TooNew {
            found: 9,
            supported: file::FORMAT_VERSION
        })
    );
    assert!(load_err(r#"{ "mrvs_pipeline": 0 }"#).contains("positive integer"));

    let typo = FIXTURE_V1.replace(r#""seed""#, r#""sede""#);
    let msg = load_err(&typo);
    assert!(msg.contains("unknown field `sede`"), "{msg}");
    assert!(msg.contains("line"), "{msg}");
}

#[test]
fn unknown_module_names_the_node() {
    let json = FIXTURE_V1.replace("test.noise", "test.hiss");
    assert_eq!(
        load_err(&json),
        "node \"Tape hiss\" (#1) uses unknown module type `test.hiss`"
    );
    // Lenient loading can't invent a module either.
    let lenient = LoadOptions { lenient: true };
    assert!(matches!(
        file::load(&json, &registry(), &lenient),
        Err(LoadError::UnknownModule { .. })
    ));
}

#[test]
fn bad_parameters_fail_strictly_and_warn_leniently() {
    let lenient = LoadOptions { lenient: true };
    let cases = [
        (
            r#""amount": 0.08"#,
            r#""amont": 0.08"#,
            "unknown parameter `amont`",
        ),
        (
            r#""amount": 0.08"#,
            r#""amount": 4.0"#,
            "parameter `amount` = 4 is outside 0 … 1",
        ),
        (
            r#""amount": 0.08"#,
            r#""amount": "lots""#,
            "parameter `amount` expects a float value, got a string",
        ),
        (
            r#""distribution": "uniform""#,
            r#""distribution": "pink""#,
            "parameter `distribution` has no option `pink` (valid: gaussian, uniform)",
        ),
    ];
    for (from, to, problem) in cases {
        let json = FIXTURE_V1.replace(from, to);
        assert_ne!(json, FIXTURE_V1, "{from}");
        assert_eq!(
            load_err(&json),
            format!("node \"Tape hiss\" (#1): {problem}")
        );
        let loaded = file::load(&json, &registry(), &lenient).unwrap();
        assert_eq!(loaded.warnings.len(), 1, "{to}");
        assert_eq!(
            loaded.warnings[0].to_string(),
            format!("node \"Tape hiss\": {problem} (ignored; using the default)")
        );
        // The rest of the node is still loaded, and the bad value is the default.
        let params = &loaded.graph.node(NodeId(1)).unwrap().params;
        assert_eq!(params.i64("unused"), 3);
        if to.contains("amount") {
            assert_eq!(params.f64("amount"), 0.05);
        }
    }
    let err = load(&FIXTURE_V1.replace(r#""amount": 0.08"#, r#""amont": 0.08"#)).unwrap_err();
    assert!(matches!(
        err,
        LoadError::Param { source, .. } if *source == ParamError::Unknown("amont".into())
    ));
}

#[test]
fn structural_errors() {
    let dup = FIXTURE_V1.replace(r#""id": 2"#, r#""id": 1"#);
    assert_eq!(load(&dup), Err(LoadError::DuplicateNode(NodeId(1))));
    let dangling = FIXTURE_V1.replace(r#""node": 2"#, r#""node": 7"#);
    assert_eq!(
        load(&dangling),
        Err(LoadError::EdgeToMissingNode(NodeId(7)))
    );
}

// ---------------------------------------------------------------------------------------------
// Seeding

/// Acceptance (#4): the same pipeline and seed give bit-identical output across runs, executor
/// modes and thread counts, and on every machine (the golden hash is checked on Linux and
/// Windows in CI).
#[test]
fn seeded_output_is_identical_everywhere() {
    let r = registry();
    for distribution in ["gaussian", "uniform"] {
        let mut g = noise_graph(&r, 1234);
        g.node_mut(NodeId(1))
            .unwrap()
            .params
            .set("distribution", ParamValue::Enum(distribution.into()))
            .unwrap();
        // Through a file, as the CLI would run it.
        let g = load(&file::save(&g)).unwrap();
        let mut hashes = Vec::new();
        for _ in 0..2 {
            for mode in MODES {
                for threads in [1, 4] {
                    hashes.push(run(g.clone(), mode, threads));
                }
            }
        }
        let first = hashes[0];
        assert!(hashes.iter().all(|h| *h == first), "{hashes:x?}");
        assert_eq!(first.1, 4);
        let golden = match distribution {
            "gaussian" => GOLDEN_GAUSSIAN,
            _ => GOLDEN_UNIFORM,
        };
        assert_eq!(first.0, golden, "{distribution}: {:#x}", first.0);

        let mut reseeded = g.clone();
        reseeded.set_seed(1235);
        assert_ne!(run(reseeded, ExecMode::Sequential, 1).0, first.0);
    }
}

const GOLDEN_GAUSSIAN: u64 = 0x960c_6b0c_a285_ad21;
const GOLDEN_UNIFORM: u64 = 0xe78f_18f1_236c_a2e1;

/// Renumbering or adding *other* nodes doesn't change a node's noise: it depends on its own id.
#[test]
fn noise_depends_on_the_node_not_its_neighbours() {
    let r = registry();
    let plain = run(noise_graph(&r, 99), ExecMode::Sequential, 1);
    let mut g = noise_graph(&r, 99);
    // Insert a passthrough between the generator and the noise node.
    let pass = g.add_node(
        "test.passthrough",
        "Pass",
        r.params_for("test.passthrough", None, &[]).unwrap(),
    );
    let old = *g
        .edges()
        .iter()
        .find(|e| e.to == NodeId(1))
        .expect("generator → noise");
    g.disconnect(&old);
    g.connect(NodeId(0), 0, pass, 0).unwrap();
    g.connect(pass, 0, NodeId(1), 0).unwrap();
    assert_eq!(run(g, ExecMode::Pipelined, 4), plain);
}

#[test]
fn path_parameters_round_trip() {
    let r = registry();
    let mut g = Graph::new();
    let src = node(&mut g, &r, "test.file-source", "Source", &[]);
    let sink = node(&mut g, &r, "test.file-sink", "Out", &[]);
    g.connect(src, 0, sink, 0).unwrap();
    let path = r#"C:\Vidéo\tape "one".mov"#;
    g.node_mut(src)
        .unwrap()
        .params
        .set("file", ParamValue::Path(path.into()))
        .unwrap();
    let saved = file::save(&g);
    assert!(
        saved.contains(r#""file": "C:\\Vidéo\\tape \"one\".mov""#),
        "{saved}"
    );
    let loaded = load(&saved).unwrap();
    assert_eq!(loaded, g);
    let params = &loaded.node(src).unwrap().params;
    assert_eq!(params.path("file").unwrap().to_str(), Some(path));
    // Unset paths are stored as empty strings.
    assert_eq!(loaded.node(sink).unwrap().params.path("file"), None);
    assert!(saved.contains(r#""file": """#));

    // A number where a path belongs is a parameter error.
    let bad = saved.replace(r#""file": """#, r#""file": 3"#);
    assert!(load(&bad).is_err());
}
