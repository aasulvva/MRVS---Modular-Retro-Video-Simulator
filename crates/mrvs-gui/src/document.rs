//! The pipeline being edited: its [`Graph`], the file it came from, whether it has unsaved
//! changes, and its undo history. No UI here, so every edit the GUI makes is testable.
//!
//! The graph is what pipeline files store ([`mrvs_core::file`]), so saving writes exactly what
//! `mrvs render` reads. Stored paths are kept as written; relative ones are resolved against the
//! file's directory only when rendering, as the CLI does.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use mrvs_core::file::{self, LoadError, LoadOptions, LoadWarning};
use mrvs_core::graph::{Edge, Graph, NodeId};
use mrvs_core::module::{ParamError, ParamValue, Params, Registry};

use crate::history::History;

/// A pipeline open in the editor.
#[derive(Debug, Clone)]
pub struct Document {
    graph: Graph,
    /// The file it was opened from or last saved to (`None`: never saved).
    path: Option<PathBuf>,
    /// The graph as last saved or opened, to tell whether there are unsaved changes.
    saved: Graph,
    history: History,
    /// What an edit changed besides what was asked (an option reset because it stopped
    /// applying), for the status bar.
    note: Option<String>,
}

impl Document {
    /// An empty pipeline with the given seed.
    pub fn new(seed: u64) -> Self {
        let mut graph = Graph::new();
        graph.set_seed(seed);
        Self::from_graph(graph, None)
    }

    /// A document for `graph`; `path` is where it was loaded from (`None`: untitled).
    pub fn from_graph(graph: Graph, path: Option<PathBuf>) -> Self {
        Document {
            history: History::new(&graph),
            note: None,
            saved: graph.clone(),
            graph,
            path,
        }
    }

    /// Parses a pipeline file's text. With `lenient`, unknown or invalid parameters take their
    /// defaults and come back as warnings.
    pub fn parse(
        json: &str,
        registry: &Registry,
        path: Option<PathBuf>,
        lenient: bool,
    ) -> Result<(Self, Vec<LoadWarning>), LoadError> {
        let loaded = file::load(json, registry, &LoadOptions { lenient })?;
        Ok((Self::from_graph(loaded.graph, path), loaded.warnings))
    }

    /// Opens a pipeline file. See [`Document::parse`].
    pub fn open(
        path: &Path,
        registry: &Registry,
        lenient: bool,
    ) -> Result<(Self, Vec<LoadWarning>), OpenError> {
        let json = std::fs::read_to_string(path).map_err(|e| OpenError::Read(e.to_string()))?;
        Self::parse(&json, registry, Some(path.to_path_buf()), lenient).map_err(OpenError::Load)
    }

    /// The text a save writes (what [`file::save`] writes for the graph).
    pub fn to_json(&self) -> String {
        file::save(&self.graph)
    }

    /// Saves to `path` (through a temporary file, so a failed write leaves the old file intact)
    /// and makes it the document's file.
    pub fn save_as(&mut self, path: &Path) -> std::io::Result<()> {
        let mut name = path.file_name().unwrap_or_default().to_os_string();
        name.push(".tmp");
        let temp = path.with_file_name(name);
        std::fs::write(&temp, self.to_json())?;
        if let Err(e) = std::fs::rename(&temp, path) {
            let _ = std::fs::remove_file(&temp);
            return Err(e);
        }
        self.path = Some(path.to_path_buf());
        self.saved = self.graph.clone();
        Ok(())
    }

    pub fn graph(&self) -> &Graph {
        &self.graph
    }

    /// Direct access, for edits the methods below don't cover (node positions, parameters set
    /// from widgets). [`Document::commit`] makes them an undo step.
    pub fn graph_mut(&mut self) -> &mut Graph {
        &mut self.graph
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// The file's name, or "Untitled".
    pub fn title(&self) -> String {
        self.path.as_deref().and_then(Path::file_name).map_or_else(
            || "Untitled".to_string(),
            |n| n.to_string_lossy().into_owned(),
        )
    }

    /// Whether the graph differs from the file.
    pub fn is_dirty(&self) -> bool {
        self.graph != self.saved
    }

    /// Ends an edit: records the graph as an undo step if it changed.
    pub fn commit(&mut self) {
        self.history.commit(&self.graph);
    }

    pub fn undo(&mut self) -> bool {
        self.history.undo(&mut self.graph)
    }

    pub fn redo(&mut self) -> bool {
        self.history.redo(&mut self.graph)
    }

    pub fn can_undo(&self) -> bool {
        self.history.can_undo(&self.graph)
    }

    pub fn can_redo(&self) -> bool {
        self.history.can_redo(&self.graph)
    }

    /// Adds a node of `type_id` with its default parameters, labelled with the type's name
    /// (numbered when taken: "VHS 2"), at `position`.
    pub fn add_node(
        &mut self,
        registry: &Registry,
        type_id: &str,
        position: [f32; 2],
    ) -> Result<NodeId, String> {
        let descriptor = registry.get(type_id).map_err(|e| e.to_string())?;
        let label = self.unique_label(descriptor.name);
        let id = self
            .graph
            .add_node(type_id, &label, Params::defaults(&descriptor.params));
        self.graph.node_mut(id).expect("just added").position = Some(position);
        self.commit();
        Ok(id)
    }

    /// Copies a node (parameters, not connections), offset from the original.
    pub fn duplicate_node(&mut self, id: NodeId) -> Option<NodeId> {
        let node = self.graph.node(id)?.clone();
        let label = self.unique_label(&node.label);
        let copy = self.graph.add_node(&node.type_id, &label, node.params);
        self.graph.node_mut(copy).expect("just added").position =
            node.position.map(|[x, y]| [x + 40.0, y + 40.0]);
        self.commit();
        Some(copy)
    }

    pub fn remove_node(&mut self, id: NodeId) {
        if self.graph.remove_node(id).is_ok() {
            self.commit();
        }
    }

    /// Renames a node. Labels name nodes in messages and on the command line (`--set
    /// LABEL.param=…`), so an empty or taken one is refused.
    pub fn rename(&mut self, id: NodeId, label: &str) -> Result<(), String> {
        let label = label.trim();
        if label.is_empty() {
            return Err("a node needs a name".into());
        }
        if self
            .graph
            .nodes()
            .any(|(other, n)| other != id && n.label == label)
        {
            return Err(format!("another node is already called \"{label}\""));
        }
        if let Some(node) = self.graph.node_mut(id) {
            node.label = label.to_string();
            self.commit();
        }
        Ok(())
    }

    /// Connects an output to an input, checking that the ports exist and carry the same kind of
    /// signal and that no cycle forms. A connection already into that input is replaced. On a
    /// refusal the graph is unchanged and the reason is returned.
    pub fn connect(
        &mut self,
        registry: &Registry,
        from: NodeId,
        from_port: usize,
        to: NodeId,
        to_port: usize,
    ) -> Result<(), String> {
        let edge = Edge {
            from,
            from_port,
            to,
            to_port,
        };
        self.graph
            .check_edge(registry, &edge)
            .map_err(|e| e.to_string())?;
        if from == to || self.reaches(to, from) {
            let label = |id| self.graph.node(id).map_or("?", |n| n.label.as_str());
            return Err(format!(
                "cannot connect \"{}\" to \"{}\": the signal would loop back into \"{}\"",
                label(from),
                label(to),
                label(from)
            ));
        }
        let replaced: Vec<Edge> = self
            .graph
            .edges()
            .iter()
            .filter(|e| e.to == to && e.to_port == to_port)
            .copied()
            .collect();
        for e in &replaced {
            self.graph.disconnect(e);
        }
        self.graph
            .connect(from, from_port, to, to_port)
            .map_err(|e| e.to_string())?;
        self.commit();
        Ok(())
    }

    pub fn disconnect(&mut self, edge: &Edge) {
        self.graph.disconnect(edge);
        self.commit();
    }

    /// Whether `to` can be reached from `from` along connections.
    fn reaches(&self, from: NodeId, to: NodeId) -> bool {
        let mut seen = BTreeSet::new();
        let mut stack = vec![from];
        while let Some(id) = stack.pop() {
            if id == to {
                return true;
            }
            if seen.insert(id) {
                stack.extend(
                    self.graph
                        .edges()
                        .iter()
                        .filter(|e| e.from == id)
                        .map(|e| e.to),
                );
            }
        }
        false
    }

    /// Sets one parameter (not an undo step until [`Document::commit`], so a slider drag is
    /// one).
    pub fn set_param(
        &mut self,
        id: NodeId,
        param: &str,
        value: ParamValue,
    ) -> Result<(), ParamError> {
        match self.graph.node_mut(id) {
            Some(node) => {
                node.params.set(param, value)?;
                self.fix_options(id);
                Ok(())
            }
            None => Ok(()),
        }
    }

    /// Puts the node's options that stopped applying (a ProRes profile after switching the
    /// codec to x264) back to ones that do, and notes what changed.
    fn fix_options(&mut self, id: NodeId) {
        let Some(node) = self.graph.node_mut(id) else {
            return;
        };
        let resets = node.params.fix_options();
        let params = &node.params;
        let notes: Vec<String> = resets
            .iter()
            .filter_map(|(param, old, new)| {
                let spec = params.specs().iter().find(|s| s.id == *param)?;
                let mrvs_core::module::ParamKind::Enum { options } = spec.kind else {
                    return None;
                };
                let label = |id: &str| {
                    options
                        .iter()
                        .find(|o| o.id == id)
                        .map_or(id.to_string(), |o| o.label.to_string())
                };
                let why = spec
                    .hints
                    .options
                    .iter()
                    .find(|(o, _)| o == old)
                    .map(|(_, when)| {
                        format!(
                            ": \"{}\" needs {}",
                            label(old),
                            when.describe(params.specs())
                        )
                    })
                    .unwrap_or_default();
                Some(format!("{} reset to \"{}\"{why}", spec.name, label(new)))
            })
            .collect();
        if !notes.is_empty() {
            self.note = Some(notes.join("; "));
        }
    }

    /// What the last edit changed besides what was asked, once.
    pub fn take_note(&mut self) -> Option<String> {
        self.note.take()
    }

    /// Sets a parameter back to its default.
    pub fn reset_param(&mut self, id: NodeId, param: &str) {
        let Some(node) = self.graph.node_mut(id) else {
            return;
        };
        if let Some(default) = node
            .params
            .specs()
            .iter()
            .find(|s| s.id == param)
            .map(|s| s.default.clone())
        {
            node.params.set(param, default).expect("defaults are valid");
            self.fix_options(id);
            self.commit();
        }
    }

    /// Sets every parameter of a node back to its default.
    pub fn reset_all(&mut self, id: NodeId) {
        if let Some(node) = self.graph.node_mut(id) {
            node.params = Params::defaults(node.params.specs());
            self.commit();
        }
    }

    /// Applies one of the node type's presets over the node's values.
    pub fn apply_preset(
        &mut self,
        registry: &Registry,
        id: NodeId,
        preset: &str,
    ) -> Result<(), String> {
        let node = self.graph.node_mut(id).ok_or("no such node")?;
        let descriptor = registry.get(&node.type_id).map_err(|e| e.to_string())?;
        let preset = descriptor
            .presets
            .iter()
            .find(|p| p.id == preset)
            .ok_or_else(|| format!("no preset `{preset}`"))?;
        node.params
            .apply_preset(preset)
            .map_err(|e| e.to_string())?;
        self.fix_options(id);
        self.commit();
        Ok(())
    }

    /// Sets `level` of the node's macro `id` (#142, Simple mode): one edit, like a preset.
    pub fn apply_macro(
        &mut self,
        registry: &Registry,
        id: NodeId,
        macro_id: &str,
        level: usize,
    ) -> Result<(), String> {
        let node = self.graph.node_mut(id).ok_or("no such node")?;
        let descriptor = registry.get(&node.type_id).map_err(|e| e.to_string())?;
        let m = descriptor
            .macros
            .iter()
            .find(|m| m.id == macro_id)
            .ok_or_else(|| format!("no macro `{macro_id}`"))?;
        node.params
            .apply_macro(m, level)
            .map_err(|e| e.to_string())?;
        self.fix_options(id);
        self.commit();
        Ok(())
    }

    /// The preset whose values the node has (the first, if several match).
    pub fn matching_preset(&self, registry: &Registry, id: NodeId) -> Option<&'static str> {
        let node = self.graph.node(id)?;
        let descriptor = registry.get(&node.type_id).ok()?;
        descriptor
            .presets
            .iter()
            .find(|p| {
                p.values
                    .iter()
                    .all(|(param, value)| node.params.get(param) == Some(value))
            })
            .map(|p| p.id)
    }

    pub fn set_seed(&mut self, seed: u64) {
        self.graph.set_seed(seed);
    }

    /// `base`, or `base 2`, `base 3`, … whichever no node has yet.
    fn unique_label(&self, base: &str) -> String {
        let taken = |label: &str| self.graph.nodes().any(|(_, n)| n.label == label);
        if !taken(base) {
            return base.to_string();
        }
        (2..)
            .map(|n| format!("{base} {n}"))
            .find(|l| !taken(l))
            .expect("some number is free")
    }
}

/// Why a file could not be opened.
#[derive(Debug, Clone, PartialEq)]
pub enum OpenError {
    Read(String),
    Load(LoadError),
}

impl OpenError {
    /// Whether a lenient load could open it (only invalid or unknown parameters are wrong).
    pub fn lenient_would_help(&self) -> bool {
        matches!(self, OpenError::Load(LoadError::Param { .. }))
    }
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpenError::Read(e) => write!(f, "can't read the file: {e}"),
            OpenError::Load(e) => write!(f, "{e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::module::PathRole;

    fn registry() -> Registry {
        mrvs_frontend::registry()
    }

    #[test]
    fn nodes_get_unique_labels() {
        let r = registry();
        let mut doc = Document::new(1);
        let a = doc.add_node(&r, "format.vhs", [0.0, 0.0]).unwrap();
        let b = doc.add_node(&r, "format.vhs", [0.0, 0.0]).unwrap();
        let c = doc.duplicate_node(a).unwrap();
        let label = |id| doc.graph().node(id).unwrap().label.clone();
        assert_eq!(
            (label(a), label(b), label(c)),
            ("VHS".into(), "VHS 2".into(), "VHS 3".into())
        );
        assert!(doc.rename(b, "VHS").is_err());
        assert!(doc.rename(b, "  ").is_err());
        doc.rename(b, "Dub deck").unwrap();
        assert_eq!(doc.graph().node(b).unwrap().label, "Dub deck");
        assert!(doc.add_node(&r, "format.nope", [0.0, 0.0]).is_err());
    }

    #[test]
    fn wrong_connections_are_refused_with_the_reason() {
        let r = registry();
        let mut doc = Document::new(1);
        let bars = doc.add_node(&r, "input.test_pattern", [0.0, 0.0]).unwrap();
        let vhs = doc.add_node(&r, "format.vhs", [0.0, 0.0]).unwrap();
        let before = doc.graph().clone();
        let err = doc.connect(&r, bars, 0, vhs, 0).unwrap_err();
        assert!(
            err.contains("[DIGITAL-VIDEO]") && err.contains("[ANALOG-VIDEO]"),
            "{err}"
        );
        assert_eq!(*doc.graph(), before, "a refused connection changes nothing");
        assert!(
            doc.connect(&r, bars, 0, vhs, 3)
                .unwrap_err()
                .contains("no input 3")
        );

        // A loop.
        let a = doc.add_node(&r, "utility.resize", [0.0, 0.0]).unwrap();
        let b = doc.add_node(&r, "utility.resize", [0.0, 0.0]).unwrap();
        doc.connect(&r, a, 0, b, 0).unwrap();
        assert!(doc.connect(&r, b, 0, a, 0).unwrap_err().contains("loop"));
        assert!(doc.connect(&r, a, 0, a, 0).unwrap_err().contains("loop"));
    }

    #[test]
    fn a_new_connection_replaces_the_old_one_into_an_input() {
        let r = registry();
        let mut doc = Document::new(1);
        let one = doc.add_node(&r, "input.test_pattern", [0.0, 0.0]).unwrap();
        let two = doc.add_node(&r, "input.test_pattern", [0.0, 0.0]).unwrap();
        let out = doc.add_node(&r, "output.video_file", [0.0, 0.0]).unwrap();
        doc.connect(&r, one, 0, out, 0).unwrap();
        doc.connect(&r, two, 0, out, 0).unwrap();
        assert_eq!(doc.graph().edges().len(), 1);
        assert_eq!(doc.graph().edges()[0].from, two);
        assert!(doc.undo());
        assert_eq!(doc.graph().edges()[0].from, one);
    }

    #[test]
    fn edits_undo_and_mark_the_document_dirty() {
        let r = registry();
        let mut doc = Document::new(1);
        assert!(!doc.is_dirty() && !doc.can_undo());
        let vhs = doc.add_node(&r, "format.vhs", [0.0, 0.0]).unwrap();
        assert!(doc.is_dirty());
        // A slider drag: many sets, one step.
        for g in 2..=4 {
            doc.set_param(vhs, "generations", ParamValue::Int(g))
                .unwrap();
        }
        doc.commit();
        doc.reset_param(vhs, "generations");
        assert_eq!(doc.graph().node(vhs).unwrap().params.i64("generations"), 1);
        assert!(doc.undo());
        assert_eq!(doc.graph().node(vhs).unwrap().params.i64("generations"), 4);
        assert!(doc.undo());
        assert_eq!(doc.graph().node(vhs).unwrap().params.i64("generations"), 1);
        assert!(doc.undo());
        assert_eq!(doc.graph().nodes().count(), 0);
        assert!(!doc.is_dirty());
        assert!(doc.redo());
        assert_eq!(doc.graph().nodes().count(), 1);
        assert!(
            doc.set_param(vhs, "generations", ParamValue::Int(99))
                .is_err()
        );
    }

    #[test]
    fn presets_apply_and_are_recognised() {
        let r = registry();
        let mut doc = Document::new(1);
        let out = doc.add_node(&r, "output.video_file", [0.0, 0.0]).unwrap();
        doc.apply_preset(&r, out, "archive").unwrap();
        assert_eq!(doc.matching_preset(&r, out), Some("archive"));
        assert_eq!(
            doc.graph().node(out).unwrap().params.enum_id("codec"),
            "prores"
        );
        doc.set_param(out, "codec", ParamValue::Enum("x265".into()))
            .unwrap();
        assert_eq!(doc.matching_preset(&r, out), None);
        assert!(doc.apply_preset(&r, out, "nope").is_err());
    }

    #[test]
    fn saves_what_the_cli_reads() {
        let r = registry();
        let mut doc = Document::new(42);
        let bars = doc
            .add_node(&r, "input.test_pattern", [10.0, 20.0])
            .unwrap();
        let out = doc
            .add_node(&r, "output.video_file", [300.0, 20.0])
            .unwrap();
        doc.connect(&r, bars, 0, out, 0).unwrap();
        doc.apply_preset(&r, out, "lossless").unwrap();

        let dir = std::env::temp_dir().join(format!("mrvs-gui-doc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bars.json");
        doc.save_as(&path).unwrap();
        assert!(!doc.is_dirty());
        assert_eq!(doc.title(), "bars.json");
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, file::save(doc.graph()));

        let (again, warnings) = Document::open(&path, &r, false).unwrap();
        assert!(warnings.is_empty());
        assert_eq!(again.graph(), doc.graph());
        assert_eq!(again.to_json(), text, "save → load → save is byte for byte");
        assert!(again.graph().check(&r).is_ok());
        let slots = mrvs_frontend::paths::slots(again.graph(), &r, PathRole::Output);
        assert_eq!(slots.len(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn bad_parameters_open_leniently() {
        let r = registry();
        let json = r#"{"mrvs_pipeline": 2, "seed": 1, "nodes": [
            {"id": 0, "type": "format.vhs", "label": "VHS", "params": {"warp": 3}}]}"#;
        let err = Document::parse(json, &r, None, false).unwrap_err();
        assert!(OpenError::Load(err).lenient_would_help());
        let (doc, warnings) = Document::parse(json, &r, None, true).unwrap();
        assert_eq!(warnings.len(), 1);
        assert_eq!(doc.graph().nodes().count(), 1);
        assert_eq!(doc.title(), "Untitled");
    }
}
