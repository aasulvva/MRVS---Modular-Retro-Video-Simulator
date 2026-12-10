//! Module parameters: typed specs with metadata (which generate GUI panels and CLI `--set`), values
//! and presets.

use std::collections::BTreeMap;
use std::fmt;

use thiserror::Error;

use super::hints::ParamHints;

/// Unit of a numeric parameter, shown next to its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Unit {
    None,
    Hz,
    KHz,
    MHz,
    Db,
    /// Signal strength: dB relative to 1 µV.
    DbMicrovolts,
    Percent,
    Ire,
    Volts,
    Milliseconds,
    Microseconds,
    Nanoseconds,
    Lines,
    Samples,
    Seconds,
    Degrees,
    /// Sixtieths of a degree (a head's azimuth error).
    ArcMinutes,
    Multiplier,
    Metres,
    Millimetres,
    /// Bit rate, Mbit/s.
    MbitPerSecond,
}

impl Unit {
    /// The suffix shown after a value ("" for [`Unit::None`]).
    pub const fn suffix(self) -> &'static str {
        match self {
            Unit::None => "",
            Unit::Hz => "Hz",
            Unit::KHz => "kHz",
            Unit::MHz => "MHz",
            Unit::Db => "dB",
            Unit::DbMicrovolts => "dBµV",
            Unit::Percent => "%",
            Unit::Ire => "IRE",
            Unit::Volts => "V",
            Unit::Milliseconds => "ms",
            Unit::Microseconds => "µs",
            Unit::Nanoseconds => "ns",
            Unit::Lines => "lines",
            Unit::Samples => "samples",
            Unit::Seconds => "s",
            Unit::Degrees => "°",
            Unit::ArcMinutes => "′",
            Unit::Multiplier => "×",
            Unit::Metres => "m",
            Unit::Millimetres => "mm",
            Unit::MbitPerSecond => "Mbit/s",
        }
    }
}

/// One choice of an enum parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnumOption {
    /// Stable id, stored in pipeline files.
    pub id: &'static str,
    /// Display label.
    pub label: &'static str,
}

/// The type of a parameter and its constraints.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ParamKind {
    Float {
        min: f64,
        max: f64,
        unit: Unit,
    },
    Int {
        min: i64,
        max: i64,
        unit: Unit,
    },
    Enum {
        options: &'static [EnumOption],
    },
    Bool,
    /// A random seed (any `u64`).
    Seed,
    /// A file path (empty: not set). The role says whether the file is read or written, which
    /// is how `mrvs render -i/-o` find the paths to fill in.
    Path {
        role: PathRole,
        /// The file extensions it takes, lower-case and without the dot (empty: any). With
        /// several outputs, `mrvs render -o` gives each path to the one output that takes it.
        extensions: &'static [&'static str],
    },
}

/// Whether a path parameter names a file to read or to write.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PathRole {
    Input,
    Output,
}

/// A parameter value.
#[derive(Debug, Clone, PartialEq)]
pub enum ParamValue {
    Float(f64),
    Int(i64),
    /// The id of an [`EnumOption`].
    Enum(String),
    Bool(bool),
    Seed(u64),
    /// A file path (empty: not set).
    Path(String),
}

impl ParamValue {
    fn type_name(&self) -> &'static str {
        match self {
            ParamValue::Float(_) => "float",
            ParamValue::Int(_) => "int",
            ParamValue::Enum(_) => "enum",
            ParamValue::Bool(_) => "bool",
            ParamValue::Seed(_) => "seed",
            ParamValue::Path(_) => "path",
        }
    }
}

impl fmt::Display for ParamValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParamValue::Float(v) => write!(f, "{v}"),
            ParamValue::Int(v) => write!(f, "{v}"),
            ParamValue::Enum(v) => write!(f, "{v}"),
            ParamValue::Bool(v) => write!(f, "{v}"),
            ParamValue::Seed(v) => write!(f, "{v}"),
            ParamValue::Path(v) => write!(f, "{v}"),
        }
    }
}

/// Describes one parameter of a module type.
#[derive(Debug, Clone, PartialEq)]
pub struct ParamSpec {
    /// Stable id, stored in pipeline files and used by `--set node.id=value`.
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    /// Group heading in the GUI panel.
    pub group: &'static str,
    /// Hidden behind an "advanced" disclosure in the GUI.
    pub advanced: bool,
    pub kind: ParamKind,
    pub default: ParamValue,
    /// When it applies, what its special value means, its typical range: for the front ends
    /// (see [`super::hints`]).
    pub hints: ParamHints,
}

impl ParamSpec {
    /// Checks that `value` has the right type and is within range.
    pub fn check(&self, value: &ParamValue) -> Result<(), ParamError> {
        let mismatch = || ParamError::WrongType {
            id: self.id.to_string(),
            expected: kind_name(&self.kind),
            got: value.type_name(),
        };
        let out_of_range = |v: String, min: String, max: String| ParamError::OutOfRange {
            id: self.id.to_string(),
            value: v,
            min,
            max,
        };
        match (&self.kind, value) {
            (ParamKind::Float { min, max, .. }, ParamValue::Float(v)) => {
                if !v.is_finite() || v < min || v > max {
                    return Err(out_of_range(
                        v.to_string(),
                        min.to_string(),
                        max.to_string(),
                    ));
                }
            }
            (ParamKind::Int { min, max, .. }, ParamValue::Int(v)) => {
                if v < min || v > max {
                    return Err(out_of_range(
                        v.to_string(),
                        min.to_string(),
                        max.to_string(),
                    ));
                }
            }
            (ParamKind::Enum { options }, ParamValue::Enum(v)) => {
                if !options.iter().any(|o| o.id == v) {
                    return Err(ParamError::UnknownOption {
                        id: self.id.to_string(),
                        option: v.clone(),
                        valid: options.iter().map(|o| o.id).collect::<Vec<_>>().join(", "),
                    });
                }
            }
            (ParamKind::Bool, ParamValue::Bool(_))
            | (ParamKind::Seed, ParamValue::Seed(_))
            | (ParamKind::Path { .. }, ParamValue::Path(_)) => {}
            _ => return Err(mismatch()),
        }
        Ok(())
    }

    /// Parses `text` as a value of this parameter (as `--set node.param=value` gives it) and
    /// checks it: numbers, an option id, `true`/`false`, a seed, or a path taken verbatim.
    pub fn parse(&self, text: &str) -> Result<ParamValue, ParamError> {
        let invalid = || ParamError::Unparsable {
            id: self.id.to_string(),
            expected: kind_name(&self.kind),
            text: text.to_string(),
        };
        let t = text.trim();
        let value = match self.kind {
            ParamKind::Float { .. } => ParamValue::Float(t.parse().map_err(|_| invalid())?),
            ParamKind::Int { .. } => ParamValue::Int(t.parse().map_err(|_| invalid())?),
            ParamKind::Enum { .. } => ParamValue::Enum(t.to_string()),
            ParamKind::Bool => ParamValue::Bool(match t.to_ascii_lowercase().as_str() {
                "true" | "on" | "yes" | "1" => true,
                "false" | "off" | "no" | "0" => false,
                _ => return Err(invalid()),
            }),
            ParamKind::Seed => ParamValue::Seed(t.parse().map_err(|_| invalid())?),
            ParamKind::Path { .. } => ParamValue::Path(text.to_string()),
        };
        self.check(&value)?;
        Ok(value)
    }
}

pub(crate) fn kind_name(kind: &ParamKind) -> &'static str {
    match kind {
        ParamKind::Float { .. } => "float",
        ParamKind::Int { .. } => "int",
        ParamKind::Enum { .. } => "enum",
        ParamKind::Bool => "bool",
        ParamKind::Seed => "seed",
        ParamKind::Path { .. } => "path",
    }
}

/// A named set of parameter values for a module type (for example "VHS SP, worn tape").
#[derive(Debug, Clone, PartialEq)]
pub struct Preset {
    pub id: &'static str,
    pub name: &'static str,
    /// The scenario it recreates, a sentence.
    pub description: &'static str,
    pub values: Vec<(&'static str, ParamValue)>,
}

/// Errors from setting parameters.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum ParamError {
    #[error("unknown parameter `{0}`")]
    Unknown(String),
    #[error("parameter `{id}` expects a {expected} value, got a {got}")]
    WrongType {
        id: String,
        expected: &'static str,
        got: &'static str,
    },
    #[error("parameter `{id}` = {value} is outside {min} … {max}")]
    OutOfRange {
        id: String,
        value: String,
        min: String,
        max: String,
    },
    #[error("parameter `{id}` has no option `{option}` (valid: {valid})")]
    UnknownOption {
        id: String,
        option: String,
        valid: String,
    },
    #[error("unknown preset `{0}`")]
    UnknownPreset(String),
    #[error("macro `{id}` has no level {level} (levels: 0 … 7)")]
    UnknownLevel { id: String, level: String },
    #[error("parameter `{id}` expects a {expected} value, got `{text}`")]
    Unparsable {
        id: String,
        expected: &'static str,
        text: String,
    },
}

/// A complete, validated set of values for one module instance.
#[derive(Debug, Clone, PartialEq)]
pub struct Params {
    specs: Vec<ParamSpec>,
    values: BTreeMap<&'static str, ParamValue>,
}

impl Params {
    /// Every parameter at its default.
    pub fn defaults(specs: &[ParamSpec]) -> Self {
        let values = specs.iter().map(|s| (s.id, s.default.clone())).collect();
        Params {
            specs: specs.to_vec(),
            values,
        }
    }

    /// Sets one value, checking the id, type and range.
    pub fn set(&mut self, id: &str, value: ParamValue) -> Result<(), ParamError> {
        let spec = self
            .specs
            .iter()
            .find(|s| s.id == id)
            .ok_or_else(|| ParamError::Unknown(id.into()))?;
        spec.check(&value)?;
        self.values.insert(spec.id, value);
        Ok(())
    }

    /// Applies every value of `preset`. All or nothing: on an error no value changes.
    pub fn apply_preset(&mut self, preset: &Preset) -> Result<(), ParamError> {
        let mut next = self.clone();
        for (id, value) in &preset.values {
            next.set(id, value.clone())?;
        }
        *self = next;
        Ok(())
    }

    pub fn specs(&self) -> &[ParamSpec] {
        &self.specs
    }

    pub fn get(&self, id: &str) -> Option<&ParamValue> {
        self.values.get(id)
    }

    /// All values, sorted by id.
    pub fn iter(&self) -> impl Iterator<Item = (&'static str, &ParamValue)> {
        self.values.iter().map(|(k, v)| (*k, v))
    }

    /// A float parameter. Panics if `id` is not a float parameter of this module, which is a
    /// programming error in the module, not a user error.
    pub fn f64(&self, id: &str) -> f64 {
        match self.get(id) {
            Some(ParamValue::Float(v)) => *v,
            other => panic!("parameter `{id}` is not a float: {other:?}"),
        }
    }

    /// An int parameter. Panics like [`Params::f64`].
    pub fn i64(&self, id: &str) -> i64 {
        match self.get(id) {
            Some(ParamValue::Int(v)) => *v,
            other => panic!("parameter `{id}` is not an int: {other:?}"),
        }
    }

    /// A bool parameter. Panics like [`Params::f64`].
    pub fn bool(&self, id: &str) -> bool {
        match self.get(id) {
            Some(ParamValue::Bool(v)) => *v,
            other => panic!("parameter `{id}` is not a bool: {other:?}"),
        }
    }

    /// The selected option id of an enum parameter. Panics like [`Params::f64`].
    pub fn enum_id(&self, id: &str) -> &str {
        match self.get(id) {
            Some(ParamValue::Enum(v)) => v,
            other => panic!("parameter `{id}` is not an enum: {other:?}"),
        }
    }

    /// A seed parameter. Panics like [`Params::f64`].
    pub fn seed(&self, id: &str) -> u64 {
        match self.get(id) {
            Some(ParamValue::Seed(v)) => *v,
            other => panic!("parameter `{id}` is not a seed: {other:?}"),
        }
    }

    /// The path parameters with `role`, as `(id, value)` (empty values included), in declaration
    /// order.
    pub fn paths(&self, role: PathRole) -> impl Iterator<Item = (&'static str, &str)> {
        self.specs
            .iter()
            .filter_map(move |spec| match (spec.kind, self.get(spec.id)) {
                (ParamKind::Path { role: r, .. }, Some(ParamValue::Path(v))) if r == role => {
                    Some((spec.id, v.as_str()))
                }
                _ => None,
            })
    }

    /// A path parameter, or `None` if it's empty. Panics like [`Params::f64`].
    pub fn path(&self, id: &str) -> Option<&std::path::Path> {
        match self.get(id) {
            Some(ParamValue::Path(v)) => (!v.is_empty()).then(|| std::path::Path::new(v)),
            other => panic!("parameter `{id}` is not a path: {other:?}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEEDS: &[EnumOption] = &[
        EnumOption {
            id: "sp",
            label: "SP",
        },
        EnumOption {
            id: "lp",
            label: "LP",
        },
        EnumOption {
            id: "ep",
            label: "EP",
        },
    ];

    fn specs() -> Vec<ParamSpec> {
        vec![
            ParamSpec {
                id: "bandwidth",
                name: "Luma bandwidth",
                description: "",
                group: "Video",
                advanced: false,
                kind: ParamKind::Float {
                    min: 0.5,
                    max: 6.0,
                    unit: Unit::MHz,
                },
                default: ParamValue::Float(3.0),
                hints: ParamHints::default(),
            },
            ParamSpec {
                id: "generations",
                name: "Generations",
                description: "",
                group: "Tape",
                advanced: false,
                kind: ParamKind::Int {
                    min: 1,
                    max: 10,
                    unit: Unit::None,
                },
                default: ParamValue::Int(1),
                hints: ParamHints::default(),
            },
            ParamSpec {
                id: "speed",
                name: "Tape speed",
                description: "",
                group: "Tape",
                advanced: false,
                kind: ParamKind::Enum { options: SPEEDS },
                default: ParamValue::Enum("sp".into()),
                hints: ParamHints::default(),
            },
            ParamSpec {
                id: "file",
                name: "File",
                description: "",
                group: "",
                advanced: false,
                kind: ParamKind::Path {
                    role: PathRole::Input,
                    extensions: &[],
                },
                default: ParamValue::Path(String::new()),
                hints: ParamHints::default(),
            },
            ParamSpec {
                id: "hq",
                name: "HQ",
                description: "",
                group: "Deck",
                advanced: true,
                kind: ParamKind::Bool,
                default: ParamValue::Bool(false),
                hints: ParamHints::default(),
            },
        ]
    }

    #[test]
    fn defaults_and_getters() {
        let p = Params::defaults(&specs());
        assert_eq!(p.f64("bandwidth"), 3.0);
        assert_eq!(p.i64("generations"), 1);
        assert_eq!(p.enum_id("speed"), "sp");
        assert!(!p.bool("hq"));
        assert_eq!(p.path("file"), None);
        assert_eq!(p.iter().count(), 5);
    }

    #[test]
    fn set_validates() {
        let mut p = Params::defaults(&specs());
        p.set("bandwidth", ParamValue::Float(4.2)).unwrap();
        assert_eq!(p.f64("bandwidth"), 4.2);
        assert!(matches!(
            p.set("bandwidth", ParamValue::Float(9.0)),
            Err(ParamError::OutOfRange { .. })
        ));
        assert!(matches!(
            p.set("bandwidth", ParamValue::Float(f64::NAN)),
            Err(ParamError::OutOfRange { .. })
        ));
        assert!(matches!(
            p.set("bandwidth", ParamValue::Int(4)),
            Err(ParamError::WrongType { .. })
        ));
        assert!(matches!(
            p.set("nope", ParamValue::Bool(true)),
            Err(ParamError::Unknown(_))
        ));
        let err = p.set("speed", ParamValue::Enum("slp".into())).unwrap_err();
        assert_eq!(
            err.to_string(),
            "parameter `speed` has no option `slp` (valid: sp, lp, ep)"
        );
        assert_eq!(
            p.f64("bandwidth"),
            4.2,
            "failed sets leave the value unchanged"
        );
    }

    #[test]
    fn parse_text_values() {
        let s = specs();
        let by_id = |id| s.iter().find(|p| p.id == id).unwrap();
        assert_eq!(by_id("bandwidth").parse("4.5"), Ok(ParamValue::Float(4.5)));
        assert_eq!(by_id("generations").parse(" 3 "), Ok(ParamValue::Int(3)));
        assert_eq!(
            by_id("speed").parse("lp"),
            Ok(ParamValue::Enum("lp".into()))
        );
        assert_eq!(by_id("hq").parse("On"), Ok(ParamValue::Bool(true)));
        assert_eq!(
            by_id("file").parse("a dir/clip.mov"),
            Ok(ParamValue::Path("a dir/clip.mov".into()))
        );
        assert_eq!(
            by_id("bandwidth").parse("wide").unwrap_err().to_string(),
            "parameter `bandwidth` expects a float value, got `wide`"
        );
        assert!(matches!(
            by_id("bandwidth").parse("60"),
            Err(ParamError::OutOfRange { .. })
        ));
        assert!(matches!(
            by_id("speed").parse("vhs"),
            Err(ParamError::UnknownOption { .. })
        ));
    }

    #[test]
    fn presets() {
        let mut p = Params::defaults(&specs());
        let ep = Preset {
            id: "ep-worn",
            name: "EP, worn",
            description: "A worn EP copy.",
            values: vec![
                ("speed", ParamValue::Enum("ep".into())),
                ("generations", ParamValue::Int(3)),
            ],
        };
        p.apply_preset(&ep).unwrap();
        assert_eq!((p.enum_id("speed"), p.i64("generations")), ("ep", 3));
        let before = p.clone();
        let bad = Preset {
            id: "bad",
            name: "Bad",
            description: "Out of range.",
            values: vec![
                ("speed", ParamValue::Enum("lp".into())),
                ("generations", ParamValue::Int(99)),
            ],
        };
        assert!(p.apply_preset(&bad).is_err());
        assert_eq!(p, before, "a failed preset changes nothing");
    }
}
