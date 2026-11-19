//! The parameter hints against the real modules and the examples.

use mrvs_core::file::{self, LoadOptions};
use mrvs_core::module::ParamKind;
use mrvs_frontend::registry;

/// Every example's values are ones that apply: no option the GUI would have to mark or reset,
/// and no value set on a parameter that doesn't apply (which the file could leave out).
#[test]
fn the_examples_use_only_values_that_apply() {
    let registry = registry();
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let mut count = 0;
    let mut problems = Vec::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        count += 1;
        let text = std::fs::read_to_string(&path).unwrap();
        let graph = file::load(&text, &registry, &LoadOptions::default())
            .unwrap()
            .graph;
        let name = path.file_name().unwrap().to_string_lossy();
        for (_, node) in graph.nodes() {
            let params = &node.params;
            for spec in params.specs() {
                let value = params.get(spec.id).unwrap();
                if let ParamKind::Enum { .. } = spec.kind
                    && !params.option_applies(spec.id, &value.to_string())
                {
                    problems.push(format!(
                        "{name}: \"{}\".{} = {value} doesn't apply",
                        node.label, spec.id
                    ));
                }
                if *value != spec.default && !params.applies(spec.id) {
                    problems.push(format!(
                        "{name}: \"{}\".{} = {value} is set but doesn't apply",
                        node.label, spec.id
                    ));
                }
            }
        }
    }
    assert!(count >= 15, "found {count} examples in {}", dir.display());
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// The modules mark their key modes: the ones the issue names show on the node.
#[test]
fn key_modes() {
    let registry = registry();
    let keys = |type_id: &str| -> Vec<&str> {
        registry
            .get(type_id)
            .unwrap()
            .params
            .iter()
            .filter(|s| s.hints.key)
            .map(|s| s.id)
            .collect()
    };
    assert!(keys("format.vhs").contains(&"speed"));
    assert!(keys("input.analog_video").contains(&"mode"));
    assert!(keys("output.video_file").contains(&"codec"));
}
