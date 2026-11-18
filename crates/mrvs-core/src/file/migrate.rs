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

/// Entry `i` upgrades format `i + 1` to `i + 2`.
pub(crate) const MIGRATIONS: &[Migration] = &[v1_to_v2];

/// Format 2 (#23): the Video File Output's `preset` parameter became its detailed codec
/// parameters (codec, profile, rate control, …), with the presets as descriptor presets. Each
/// old preset is written out as the values it stood for, as they were at format 2 (later
/// changes to the presets must not change old files). No `preset` was the default,
/// `high_quality`.
fn v1_to_v2(file: &mut Value) -> Result<(), String> {
    let Some(nodes) = file.get_mut("nodes").and_then(Value::as_array_mut) else {
        return Ok(());
    };
    for node in nodes {
        if node.get("type").and_then(Value::as_str) != Some("output.video_file") {
            continue;
        }
        let label = node
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let Some(params) = node.get_mut("params").and_then(Value::as_object_mut) else {
            continue;
        };
        let preset = match params.remove("preset") {
            None => "high_quality".to_string(),
            Some(Value::String(p)) => p,
            Some(other) => {
                return Err(format!(
                    "node \"{label}\": the Video File Output's preset {other} isn't a name"
                ));
            }
        };
        let e = |v: &str| Value::from(v);
        let values: Vec<(&str, Value)> = match preset.as_str() {
            "lossless" => vec![("codec", e("x264")), ("rate_control", e("lossless"))],
            "archive" => vec![("codec", e("prores")), ("profile", e("prores_hq"))],
            "high_quality" => vec![("codec", e("x264")), ("crf", Value::from(16.0))],
            "web" => vec![
                ("codec", e("x264")),
                ("profile", e("h264_high")),
                ("crf", Value::from(20.0)),
            ],
            "small" => vec![
                ("codec", e("x265")),
                ("bit_depth", e("10")),
                ("crf", Value::from(24.0)),
            ],
            other => {
                return Err(format!(
                    "node \"{label}\": unknown Video File Output preset `{other}`"
                ));
            }
        };
        // Every new parameter, at its format-2 value, so later default changes leave the file
        // alone. Old files rounded when reducing the depth, so they keep rounding.
        let base: [(&str, Value); 17] = [
            ("codec", e("x264")),
            ("profile", e("auto")),
            ("bit_depth", e("auto")),
            ("rate_control", e("crf")),
            ("crf", Value::from(18.0)),
            ("bitrate", Value::from(8.0)),
            ("two_pass", Value::from(false)),
            ("maxrate", Value::from(0.0)),
            ("vbv_buffer", Value::from(1.0)),
            ("speed", e("slow")),
            ("tune", e("none")),
            ("level", e("auto")),
            ("keyframe_interval", Value::from(2.0)),
            ("interlace", e("auto")),
            ("prores_qscale", Value::from(0)),
            ("prores_quant_matrix", e("auto")),
            ("dither", Value::from(false)),
        ];
        for (key, value) in base.into_iter().chain(values) {
            params.insert(key.into(), value);
        }
    }
    Ok(())
}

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
    fn video_file_presets_become_parameters() {
        let node = |params: Value| {
            json!({ "mrvs_pipeline": 1, "nodes": [
                { "id": 0, "type": "output.video_file", "label": "Out", "params": params },
                { "id": 1, "type": "input.digital_video", "label": "In",
                  "params": { "preset": "kept" } },
            ]})
        };
        let mut v = node(json!({ "preset": "web", "audio": "none" }));
        run_chain(&mut v, 1, MIGRATIONS).unwrap();
        assert_eq!(v["mrvs_pipeline"], 2);
        let p = &v["nodes"][0]["params"];
        assert_eq!(p.as_object().unwrap().len(), 18);
        assert!(p.get("preset").is_none());
        assert_eq!(
            (
                &p["audio"],
                &p["codec"],
                &p["profile"],
                &p["crf"],
                &p["speed"],
                &p["dither"]
            ),
            (
                &json!("none"),
                &json!("x264"),
                &json!("h264_high"),
                &json!(20.0),
                &json!("slow"),
                &json!(false)
            )
        );
        // Other modules are left alone.
        assert_eq!(v["nodes"][1]["params"], json!({ "preset": "kept" }));
        // No preset was High quality.
        let mut v = node(json!({}));
        run_chain(&mut v, 1, MIGRATIONS).unwrap();
        let p = &v["nodes"][0]["params"];
        assert_eq!((&p["codec"], &p["crf"]), (&json!("x264"), &json!(16.0)));
        let mut v = node(json!({ "preset": "medium" }));
        assert_eq!(
            run_chain(&mut v, 1, MIGRATIONS),
            Err((
                1,
                "node \"Out\": unknown Video File Output preset `medium`".into()
            ))
        );
    }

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
    fn format_2_is_current() {
        assert_eq!(super::super::FORMAT_VERSION, 2);
    }
}
