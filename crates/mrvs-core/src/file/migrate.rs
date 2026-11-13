//! Upgrading files saved in older format versions.
//!
//! Each migration turns a file of version N into version N + 1, working on the raw JSON. To change
//! the format:
//! 1. append a migration for the current version to [`MIGRATIONS`] (which bumps
//!    [`super::FORMAT_VERSION`]);
//! 2. update the serde types in `file/mod.rs` and regenerate the schema;
//! 3. keep every old fixture in `tests/fixtures/` and add one for the new version.

use serde_json::Value;

/// Turns a file of one version into the next, or explains why it can't.
pub(crate) type Migration = fn(&mut Value) -> Result<(), String>;

/// Entry `i` upgrades format `i + 1` to `i + 2`. Format 1 is the first version, so this is empty.
pub(crate) const MIGRATIONS: &[Migration] = &[];

/// Runs `chain` on `value`, a file of format `from`, up to format `chain.len() + 1`. On failure
/// returns the version that could not be upgraded and the reason.
pub(crate) fn run_chain(
    value: &mut Value,
    from: u32,
    chain: &[Migration],
) -> Result<(), (u32, String)> {
    for (i, migrate) in chain.iter().enumerate().skip(from as usize - 1) {
        let version = i as u32 + 1;
        migrate(value).map_err(|reason| (version, reason))?;
        value["mrvs_pipeline"] = Value::from(version + 1);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // A synthetic history: v2 renamed `seed` to `random_seed`, v3 moved `label` into `name`.
    fn v1_to_v2(v: &mut Value) -> Result<(), String> {
        let obj = v.as_object_mut().ok_or("not an object")?;
        let seed = obj.remove("seed").ok_or("no seed")?;
        obj.insert("random_seed".into(), seed);
        Ok(())
    }

    fn v2_to_v3(v: &mut Value) -> Result<(), String> {
        for node in v["nodes"].as_array_mut().ok_or("no nodes")? {
            let obj = node.as_object_mut().ok_or("bad node")?;
            if let Some(label) = obj.remove("label") {
                obj.insert("name".into(), label);
            }
        }
        Ok(())
    }

    const CHAIN: &[Migration] = &[v1_to_v2, v2_to_v3];

    #[test]
    fn upgrades_from_every_old_version() {
        let mut v1 = json!({ "mrvs_pipeline": 1, "seed": 5, "nodes": [{ "label": "a" }] });
        run_chain(&mut v1, 1, CHAIN).unwrap();
        let v3 = json!({ "mrvs_pipeline": 3, "random_seed": 5, "nodes": [{ "name": "a" }] });
        assert_eq!(v1, v3);

        let mut v2 = json!({ "mrvs_pipeline": 2, "random_seed": 5, "nodes": [{ "label": "a" }] });
        run_chain(&mut v2, 2, CHAIN).unwrap();
        assert_eq!(v2, v3);

        let mut current = v3.clone();
        run_chain(&mut current, 3, CHAIN).unwrap();
        assert_eq!(current, v3);
    }

    #[test]
    fn reports_the_failing_version() {
        let mut v = json!({ "mrvs_pipeline": 1, "seed": 5 });
        assert_eq!(run_chain(&mut v, 1, CHAIN), Err((2, "no nodes".into())));
    }

    #[test]
    fn no_migrations_yet() {
        assert_eq!(super::super::FORMAT_VERSION, 1);
    }
}
