//! Parsing `--preset` and `--set` values.

/// A `--set node.param=value` assignment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assignment {
    /// A node label or numeric id (`3` or `#3`).
    pub node: String,
    pub param: String,
    pub value: String,
}

/// Parses `node.param=value`. The node is split off at the last `.` before the `=`, so labels
/// may contain dots; the value may contain anything.
pub fn parse_assignment(text: &str) -> Result<Assignment, String> {
    let usage = || format!("invalid --set `{text}`: expected NODE.PARAM=VALUE");
    let (key, value) = text.split_once('=').ok_or_else(usage)?;
    let (node, param) = key.rsplit_once('.').ok_or_else(usage)?;
    if node.is_empty() || param.is_empty() {
        return Err(usage());
    }
    Ok(Assignment {
        node: node.to_string(),
        param: param.to_string(),
        value: value.to_string(),
    })
}

/// Parses `NODE=PRESET`.
pub fn parse_preset(text: &str) -> Result<(String, String), String> {
    match text.split_once('=') {
        Some((node, preset)) if !node.is_empty() && !preset.is_empty() => {
            Ok((node.to_string(), preset.to_string()))
        }
        _ => Err(format!(
            "`{text}` isn't NODE=PRESET (for example Output=archive)"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assignments() {
        assert_eq!(
            parse_assignment("Output.preset=web"),
            Ok(Assignment {
                node: "Output".into(),
                param: "preset".into(),
                value: "web".into()
            })
        );
        let a = parse_assignment("Tape 1.5.path=a=b.mkv").unwrap();
        assert_eq!((a.node.as_str(), a.param.as_str()), ("Tape 1.5", "path"));
        assert_eq!(a.value, "a=b.mkv");
        assert_eq!(parse_assignment("#2.gain=").unwrap().value, "");
        for bad in ["nodot=1", "Output.preset", ".x=1", "Out.=1"] {
            assert!(parse_assignment(bad).is_err(), "{bad}");
        }
    }
}
