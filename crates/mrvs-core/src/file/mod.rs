//! Pipeline files: a [`Graph`] saved as versioned JSON.
//!
//! ```json
//! {
//!   "mrvs_pipeline": 2,
//!   "seed": 1234,
//!   "nodes": [
//!     { "id": 0, "type": "format.vhs", "label": "VHS deck", "params": { "noise": 0.3 } }
//!   ],
//!   "edges": [ { "from": { "node": 0, "port": 0 }, "to": { "node": 1, "port": 0 } } ],
//!   "gui": { "nodes": { "0": { "x": 120.0, "y": 40.0 } } }
//! }
//! ```
//!
//! - Parameters are stored by their stable ids, and **every** value is stored, so a later change
//!   to a default does not change how an existing pipeline renders. A parameter missing from a
//!   file (one added to the module later) takes its default, so a new parameter's default must
//!   reproduce the module's old behaviour.
//! - [`save`] writes a canonical form (nodes, parameters and edges sorted), so saving a loaded
//!   file reproduces it byte for byte.
//! - [`load`] upgrades older format versions through a chain of migrations (see
//!   `file/migrate.rs`). Unknown modules are always an error. Unknown or invalid
//!   parameters are errors too, unless [`LoadOptions::lenient`] is set, in which case they are
//!   reported as [`LoadWarning`]s and the defaults are used.
//! - The JSON Schema ([`schema`]) is committed as `docs/schema/pipeline-v<N>.schema.json`.

mod migrate;

use std::collections::BTreeMap;
use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use thiserror::Error;

use crate::graph::{Graph, GraphError, Node, NodeId};
use crate::module::params::kind_name;
use crate::module::{ParamError, ParamKind, ParamSpec, ParamValue, Params, Registry};

/// The format version this build writes, and the newest it reads.
pub const FORMAT_VERSION: u32 = 1 + migrate::MIGRATIONS.len() as u32;

/// How strictly [`load`] treats parameters it can't use.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LoadOptions {
    /// Ignore unknown parameters and invalid values (using the defaults) instead of failing,
    /// and report them as warnings.
    pub lenient: bool,
}

/// A loaded pipeline and anything that was ignored while loading it.
#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    pub graph: Graph,
    /// Only ever non-empty with [`LoadOptions::lenient`].
    pub warnings: Vec<LoadWarning>,
}

/// A parameter that was ignored by a lenient load. The node uses the default instead.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadWarning {
    pub node: NodeId,
    pub label: String,
    pub problem: ParamError,
}

impl fmt::Display for LoadWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "node \"{}\": {} (ignored; using the default)",
            self.label, self.problem
        )
    }
}

/// Why a pipeline file could not be loaded.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum LoadError {
    /// Not valid JSON, or not the expected structure. The message includes line and column.
    #[error("invalid pipeline file: {0}")]
    Syntax(String),
    #[error("not an MRVS pipeline file (no `mrvs_pipeline` version)")]
    NotAPipeline,
    #[error(
        "the pipeline file was saved by a newer version of MRVS (format {found}; this build \
         reads up to format {supported})"
    )]
    TooNew { found: u64, supported: u32 },
    #[error("could not upgrade the pipeline file from format {from}: {reason}")]
    Migration { from: u32, reason: String },
    #[error("node \"{label}\" ({node}) uses unknown module type `{type_id}`")]
    UnknownModule {
        node: NodeId,
        label: String,
        type_id: String,
    },
    #[error("node \"{label}\" ({node}): {source}")]
    Param {
        node: NodeId,
        label: String,
        #[source]
        source: Box<ParamError>,
    },
    #[error("node id {0} is used more than once")]
    DuplicateNode(NodeId),
    #[error("a connection refers to node {0}, which is not in the file")]
    EdgeToMissingNode(NodeId),
}

/// Reads a pipeline file, upgrading it from an older format version if needed.
pub fn load(json: &str, registry: &Registry, options: &LoadOptions) -> Result<Loaded, LoadError> {
    let syntax = |e: serde_json::Error| LoadError::Syntax(e.to_string());
    let mut value: Value = serde_json::from_str(json).map_err(syntax)?;
    let version = value
        .get("mrvs_pipeline")
        .ok_or(LoadError::NotAPipeline)?
        .as_u64()
        .filter(|v| *v >= 1)
        .ok_or_else(|| {
            LoadError::Syntax("`mrvs_pipeline` must be a positive integer".to_string())
        })?;
    if version > u64::from(FORMAT_VERSION) {
        return Err(LoadError::TooNew {
            found: version,
            supported: FORMAT_VERSION,
        });
    }
    let file: FileV1 = if version == u64::from(FORMAT_VERSION) {
        // Parse the text again (rather than the value) so errors carry line and column.
        serde_json::from_str(json).map_err(syntax)?
    } else {
        migrate::run_chain(&mut value, version as u32, migrate::MIGRATIONS)
            .map_err(|(from, reason)| LoadError::Migration { from, reason })?;
        serde_json::from_value(value).map_err(syntax)?
    };
    decode(file, registry, options)
}

/// Writes `graph` in the current format, in canonical form, ending with a newline.
pub fn save(graph: &Graph) -> String {
    let nodes = graph
        .nodes()
        .map(|(id, node)| FileNode {
            id: id.0,
            type_id: node.type_id.clone(),
            label: node.label.clone(),
            params: node
                .params
                .iter()
                .map(|(k, v)| (k.to_string(), encode_value(v)))
                .collect(),
        })
        .collect();
    let mut edges: Vec<FileEdge> = graph
        .edges()
        .iter()
        .map(|e| FileEdge {
            from: FilePort {
                node: e.from.0,
                port: e.from_port as u32,
            },
            to: FilePort {
                node: e.to.0,
                port: e.to_port as u32,
            },
        })
        .collect();
    edges.sort();
    let positions: BTreeMap<u32, FilePos> = graph
        .nodes()
        .filter_map(|(id, n)| n.position.map(|[x, y]| (id.0, FilePos { x, y })))
        .collect();
    let mut extra = graph.gui_extra.clone();
    extra.remove("nodes");
    let gui = (!positions.is_empty() || !extra.is_empty()).then_some(FileGui {
        nodes: positions,
        extra,
    });
    let file = FileV1 {
        mrvs_pipeline: FORMAT_VERSION,
        seed: graph.seed(),
        nodes,
        edges,
        gui,
    };
    let mut out = serde_json::to_string_pretty(&file).expect("pipeline files always serialize");
    out.push('\n');
    out
}

/// The JSON Schema of the current format, pretty-printed and ending with a newline.
pub fn schema() -> String {
    let schema = schemars::schema_for!(FileV1);
    let mut out = serde_json::to_string_pretty(&schema).expect("schemas always serialize");
    out.push('\n');
    out
}

fn decode(file: FileV1, registry: &Registry, options: &LoadOptions) -> Result<Loaded, LoadError> {
    let mut graph = Graph::new();
    graph.set_seed(file.seed);
    let mut warnings = Vec::new();
    let gui = file.gui.unwrap_or_default();
    for n in file.nodes {
        let id = NodeId(n.id);
        let descriptor = registry
            .get(&n.type_id)
            .map_err(|_| LoadError::UnknownModule {
                node: id,
                label: n.label.clone(),
                type_id: n.type_id.clone(),
            })?;
        let mut params = Params::defaults(&descriptor.params);
        for (key, raw) in &n.params {
            let result = descriptor
                .params
                .iter()
                .find(|s| s.id == key)
                .ok_or_else(|| ParamError::Unknown(key.clone()))
                .and_then(|spec| params.set(spec.id, decode_value(spec, raw)?));
            if let Err(problem) = result {
                if !options.lenient {
                    return Err(LoadError::Param {
                        node: id,
                        label: n.label,
                        source: Box::new(problem),
                    });
                }
                warnings.push(LoadWarning {
                    node: id,
                    label: n.label.clone(),
                    problem,
                });
            }
        }
        let node = Node {
            type_id: n.type_id,
            label: n.label,
            params,
            position: gui.nodes.get(&n.id).map(|p| [p.x, p.y]),
        };
        graph
            .insert_node(id, node)
            .map_err(|_| LoadError::DuplicateNode(id))?;
    }
    for e in file.edges {
        let (from, to) = (NodeId(e.from.node), NodeId(e.to.node));
        graph
            .connect(from, e.from.port as usize, to, e.to.port as usize)
            .map_err(|err| match err {
                GraphError::UnknownNode(id) => LoadError::EdgeToMissingNode(id),
                other => unreachable!("connect only reports unknown nodes: {other}"),
            })?;
    }
    graph.gui_extra = gui.extra;
    Ok(Loaded { graph, warnings })
}

fn encode_value(value: &ParamValue) -> Value {
    match value {
        ParamValue::Float(v) => Value::from(*v),
        ParamValue::Int(v) => Value::from(*v),
        ParamValue::Enum(v) => Value::from(v.as_str()),
        ParamValue::Bool(v) => Value::from(*v),
        ParamValue::Seed(v) => Value::from(*v),
        ParamValue::Path(v) => Value::from(v.as_str()),
    }
}

fn decode_value(spec: &ParamSpec, raw: &Value) -> Result<ParamValue, ParamError> {
    let value = match spec.kind {
        ParamKind::Float { .. } => raw.as_f64().map(ParamValue::Float),
        ParamKind::Int { .. } => raw.as_i64().map(ParamValue::Int),
        ParamKind::Enum { .. } => raw.as_str().map(|s| ParamValue::Enum(s.to_string())),
        ParamKind::Bool => raw.as_bool().map(ParamValue::Bool),
        ParamKind::Seed => raw.as_u64().map(ParamValue::Seed),
        ParamKind::Path { .. } => raw.as_str().map(|s| ParamValue::Path(s.to_string())),
    };
    value.ok_or_else(|| ParamError::WrongType {
        id: spec.id.to_string(),
        expected: kind_name(&spec.kind),
        got: json_type(raw),
    })
}

fn json_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) if n.is_f64() => "fractional number",
        Value::Number(n) if n.is_i64() => "negative integer",
        Value::Number(_) => "integer above 2^63",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

// ----------------------------------------------------------------------------------------------
// The file structure (format 1).

/// An MRVS pipeline: modules (nodes), the connections between them, and the random seed.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(title = "MRVS pipeline")]
struct FileV1 {
    /// Format version of this file.
    mrvs_pipeline: u32,
    /// Seed of every random process in the pipeline. The same file and seed render identically.
    seed: u64,
    nodes: Vec<FileNode>,
    #[serde(default)]
    edges: Vec<FileEdge>,
    /// Editor state. It does not affect rendering.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gui: Option<FileGui>,
}

/// A module instance.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct FileNode {
    /// Stable node id, unique within the file.
    id: u32,
    /// Module type id, for example `format.vhs`.
    #[serde(rename = "type")]
    type_id: String,
    /// Name shown in the editor and in messages.
    label: String,
    /// Parameter values by parameter id. The allowed values depend on the module type.
    #[serde(default)]
    #[schemars(with = "BTreeMap<String, ParamJson>")]
    params: BTreeMap<String, Value>,
}

/// One parameter value: a number (float, int or seed), a string (enum option id) or a boolean.
#[derive(JsonSchema)]
#[schemars(untagged)]
#[allow(dead_code)]
enum ParamJson {
    Number(f64),
    String(String),
    Bool(bool),
}

/// A connection from an output port to an input port.
#[derive(Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
struct FileEdge {
    from: FilePort,
    to: FilePort,
}

/// One port of one node. Ports are numbered from 0 in the module's declared order.
#[derive(Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
struct FilePort {
    node: u32,
    port: u32,
}

/// Editor state: node positions, plus anything else the editor stores (kept as is).
#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
struct FileGui {
    /// Node positions by node id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    nodes: BTreeMap<u32, FilePos>,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct FilePos {
    x: f32,
    y: f32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::module::ParamHints;
    use crate::module::{EnumOption, Unit};

    fn spec(kind: ParamKind, default: ParamValue) -> ParamSpec {
        ParamSpec {
            id: "p",
            name: "P",
            description: "",
            group: "",
            advanced: false,
            kind,
            default,
            hints: ParamHints::default(),
        }
    }

    #[test]
    fn values_round_trip_through_json() {
        const OPTS: &[EnumOption] = &[EnumOption {
            id: "sp",
            label: "SP",
        }];
        let cases = [
            (
                ParamKind::Float {
                    min: -1.0,
                    max: 1.0,
                    unit: Unit::None,
                },
                ParamValue::Float(0.1 + 0.2),
            ),
            (
                ParamKind::Int {
                    min: -5,
                    max: 5,
                    unit: Unit::Lines,
                },
                ParamValue::Int(-3),
            ),
            (
                ParamKind::Enum { options: OPTS },
                ParamValue::Enum("sp".into()),
            ),
            (ParamKind::Bool, ParamValue::Bool(true)),
            (ParamKind::Seed, ParamValue::Seed(u64::MAX)),
        ];
        for (kind, value) in cases {
            let s = spec(kind, value.clone());
            let text = serde_json::to_string(&encode_value(&value)).unwrap();
            let back: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(decode_value(&s, &back).unwrap(), value, "{text}");
        }
    }

    #[test]
    fn whole_numbers_are_floats_but_not_the_reverse() {
        let float = spec(
            ParamKind::Float {
                min: 0.0,
                max: 10.0,
                unit: Unit::None,
            },
            ParamValue::Float(0.0),
        );
        assert_eq!(
            decode_value(&float, &Value::from(2)),
            Ok(ParamValue::Float(2.0))
        );
        let int = spec(
            ParamKind::Int {
                min: 0,
                max: 10,
                unit: Unit::None,
            },
            ParamValue::Int(0),
        );
        assert_eq!(
            decode_value(&int, &Value::from(2.5))
                .unwrap_err()
                .to_string(),
            "parameter `p` expects a int value, got a fractional number"
        );
        let seed = spec(ParamKind::Seed, ParamValue::Seed(0));
        assert!(decode_value(&seed, &Value::from(-1)).is_err());
    }

    #[test]
    fn schema_is_up_to_date() {
        let name = format!("docs/schema/pipeline-v{FORMAT_VERSION}.schema.json");
        let path = format!("{}/../../{name}", env!("CARGO_MANIFEST_DIR"));
        let fresh = schema();
        if std::env::var_os("MRVS_UPDATE_SCHEMA").is_some() {
            std::fs::write(&path, &fresh).unwrap();
            return;
        }
        let committed = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(
            committed.replace("\r\n", "\n") == fresh,
            "{name} is out of date; regenerate it with \
             `MRVS_UPDATE_SCHEMA=1 cargo test -p mrvs-core --lib schema`"
        );
    }
}
