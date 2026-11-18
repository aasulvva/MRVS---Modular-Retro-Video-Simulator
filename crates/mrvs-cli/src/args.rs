//! Parsing `--range`, `--preset` and `--set` values.

use mrvs_core::module::TimeRange;

/// Parses a render range: two bounds, each `[[hh:]mm:]ss[.frac]` or empty, separated by `..`
/// (`1:30..2:00`, `90..`, `..2:00`), or by a single `:` when both bounds are plain seconds
/// (`10:20.5`, `10:`, `:20`).
pub fn parse_range(text: &str) -> Result<TimeRange, String> {
    let err = |why: String| {
        format!(
            "invalid range `{text}`: {why} (use START..END with times as seconds or \
             [hh:]mm:ss, for example 10:20.5 or 1:30..2:00; either side may be empty)"
        )
    };
    let (start, end) = match text.split_once("..") {
        Some(bounds) => bounds,
        None => match text.split_once(':') {
            Some((a, b)) if !b.contains(':') => (a, b),
            _ => return Err(err("timecodes must be separated by `..`".into())),
        },
    };
    let start = match start.trim() {
        "" => 0.0,
        s => parse_time(s).map_err(err)?,
    };
    let end = match end.trim() {
        "" => None,
        s => Some(parse_time(s).map_err(err)?),
    };
    if end.is_some_and(|end| end <= start) {
        return Err(err("the end must come after the start".into()));
    }
    Ok(TimeRange { start, end })
}

/// Parses `[[hh:]mm:]ss[.frac]` into seconds.
pub fn parse_time(text: &str) -> Result<f64, String> {
    let bad = || format!("`{text}` is not a time");
    let parts: Vec<&str> = text.split(':').collect();
    if parts.len() > 3 {
        return Err(bad());
    }
    let (last, whole) = parts.split_last().expect("split gives at least one part");
    let seconds: f64 = last.parse().map_err(|_| bad())?;
    if !seconds.is_finite() || seconds < 0.0 || last.starts_with('+') {
        return Err(bad());
    }
    let mut total = 0.0;
    for (i, part) in whole.iter().enumerate() {
        let v: u32 = part.parse().map_err(|_| bad())?;
        // Minutes under an hours field must be below 60.
        if i > 0 && v >= 60 {
            return Err(format!("`{text}`: minutes must be below 60"));
        }
        total = total * 60.0 + f64::from(v);
    }
    if !whole.is_empty() && seconds >= 60.0 {
        return Err(format!("`{text}`: seconds must be below 60"));
    }
    Ok(total * 60.0 + seconds)
}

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

    fn range(start: f64, end: Option<f64>) -> TimeRange {
        TimeRange { start, end }
    }

    #[test]
    fn ranges() {
        assert_eq!(parse_range("10:20.5"), Ok(range(10.0, Some(20.5))));
        assert_eq!(parse_range("0.5:1.5"), Ok(range(0.5, Some(1.5))));
        assert_eq!(parse_range("10:"), Ok(range(10.0, None)));
        assert_eq!(parse_range(":20"), Ok(range(0.0, Some(20.0))));
        assert_eq!(parse_range("1:30..2:00"), Ok(range(90.0, Some(120.0))));
        assert_eq!(parse_range("1:00:00.5.."), Ok(range(3600.5, None)));
        assert_eq!(parse_range("..1:02:03"), Ok(range(0.0, Some(3723.0))));
        assert_eq!(parse_range("90..100"), Ok(range(90.0, Some(100.0))));
        for bad in [
            "1:30:2:00",
            "20:10",
            "5:5",
            "a:b",
            "1:75..",
            "1:00:75..",
            "-1:",
            "x",
            "1:2:3:4..",
        ] {
            let err = parse_range(bad).unwrap_err();
            assert!(err.starts_with(&format!("invalid range `{bad}`")), "{err}");
        }
    }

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
