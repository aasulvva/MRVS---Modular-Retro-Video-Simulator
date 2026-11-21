//! What a parameter's metadata says beyond its type and default, for the front ends: when it
//! applies (and when each of its options does), what its special value means, its typical
//! range, and its guide (what it looks like, what causes it in real equipment, and what a few
//! values look like). None of it changes what a module does with its values: a parameter that doesn't apply
//! is still stored and checked, the GUI just doesn't show it.
//!
//! Conditions are written in terms of the module's own enum and bool parameters, and the registry
//! checks them when a module type is registered ([`check_hints`]).

use std::fmt;

use super::params::{ParamKind, ParamSpec, ParamValue, Params, Preset};

/// When a parameter, or one option of an enum parameter, applies.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum When {
    /// An enum parameter has one of these options, or a bool parameter is one of `"true"`,
    /// `"false"`.
    Is(&'static str, &'static [&'static str]),
    /// A numeric parameter is more than this (`ghosts` > 1, `generations` > 1).
    Above(&'static str, f64),
    /// Every one of these holds.
    All(&'static [When]),
    /// At least one of these holds.
    Any(&'static [When]),
    /// This doesn't hold.
    Not(&'static When),
}

impl When {
    /// Whether the condition holds for `params`. A condition naming a parameter `params` lacks
    /// doesn't hold (the registry refuses such conditions, so this is only a fallback).
    pub fn holds(&self, params: &Params) -> bool {
        match self {
            When::Is(id, values) => match params.get(id) {
                Some(ParamValue::Enum(v)) => values.contains(&v.as_str()),
                Some(ParamValue::Bool(b)) => values.contains(&if *b { "true" } else { "false" }),
                _ => false,
            },
            When::Above(id, x) => match params.get(id) {
                Some(ParamValue::Float(v)) => v > x,
                Some(ParamValue::Int(v)) => (*v as f64) > *x,
                _ => false,
            },
            When::All(all) => all.iter().all(|w| w.holds(params)),
            When::Any(any) => any.iter().any(|w| w.holds(params)),
            When::Not(w) => !w.holds(params),
        }
    }

    /// The parameters it names.
    pub fn params(&self) -> Vec<&'static str> {
        match self {
            When::Is(id, _) | When::Above(id, _) => vec![id],
            When::All(ws) | When::Any(ws) => ws.iter().flat_map(When::params).collect(),
            When::Not(w) => w.params(),
        }
    }

    /// Each `(parameter, value)` it compares with; `None` for a numeric comparison.
    fn comparisons(&self) -> Vec<(&'static str, Option<&'static str>)> {
        match self {
            When::Is(id, values) => values.iter().map(|v| (*id, Some(*v))).collect(),
            When::Above(id, _) => vec![(*id, None)],
            When::All(ws) | When::Any(ws) => ws.iter().flat_map(When::comparisons).collect(),
            When::Not(w) => w.comparisons(),
        }
    }

    /// The condition in the parameters' names and the options' labels, for people:
    /// `Codec is Apple ProRes`, `Horizontal is DAC and DAC pixels is Custom`, `Codec isn't
    /// Apple ProRes`. [`fmt::Display`] gives the ids, for the command line.
    pub fn describe(&self, specs: &[ParamSpec]) -> String {
        let is = |id: &str, values: &[&str], negated: bool| {
            let spec = specs.iter().find(|s| s.id == id);
            let name = spec.map_or(id, |s| s.name);
            let label = |v: &str| match spec.map(|s| s.kind) {
                Some(ParamKind::Enum { options }) => options
                    .iter()
                    .find(|o| o.id == v)
                    .map_or(v.to_string(), |o| o.label.to_string()),
                Some(ParamKind::Bool) => if v == "true" { "on" } else { "off" }.to_string(),
                _ => v.to_string(),
            };
            let values: Vec<String> = values.iter().map(|v| label(v)).collect();
            let verb = if negated { "isn't" } else { "is" };
            format!("{name} {verb} {}", values.join(" or "))
        };
        let join = |ws: &[When], word: &str| {
            ws.iter()
                .map(|w| match w {
                    When::All(_) | When::Any(_) => format!("({})", w.describe(specs)),
                    _ => w.describe(specs),
                })
                .collect::<Vec<_>>()
                .join(word)
        };
        match self {
            When::Is(id, values) => is(id, values, false),
            When::Not(When::Is(id, values)) => is(id, values, true),
            When::Above(id, x) => {
                let name = specs.iter().find(|s| s.id == *id).map_or(*id, |s| s.name);
                format!("{name} is more than {x}")
            }
            When::All(ws) => join(ws, " and "),
            When::Any(ws) => join(ws, " or "),
            When::Not(w) => format!("not ({})", w.describe(specs)),
        }
    }
}

/// `codec = prores`, `mode = dac and dot_clock = custom`, `codec ≠ prores`.
impl fmt::Display for When {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let join = |f: &mut fmt::Formatter<'_>, ws: &[When], word: &str| {
            for (i, w) in ws.iter().enumerate() {
                if i > 0 {
                    write!(f, " {word} ")?;
                }
                match w {
                    When::All(_) | When::Any(_) => write!(f, "({w})")?,
                    _ => write!(f, "{w}")?,
                }
            }
            Ok(())
        };
        match self {
            When::Is(id, values) => write!(f, "{id} = {}", values.join(" or ")),
            When::Above(id, x) => write!(f, "{id} > {x}"),
            When::All(ws) => join(f, ws, "and"),
            When::Any(ws) => join(f, ws, "or"),
            When::Not(When::Is(id, values)) => write!(f, "{id} ≠ {}", values.join(" or ")),
            When::Not(w) => write!(f, "not ({w})"),
        }
    }
}

/// A numeric value with a meaning of its own (`0`: "as it comes", "auto", "none").
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Special {
    pub value: f64,
    /// Shown instead of the number, as in "0: as it comes".
    pub label: &'static str,
}

/// The front ends' metadata of a parameter (see the module docs).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParamHints {
    /// When the parameter applies (always, if `None`).
    pub when: Option<When>,
    /// When individual options of an enum parameter apply (options not listed always do).
    pub options: Vec<(&'static str, When)>,
    /// A value with a meaning of its own.
    pub special: Option<Special>,
    /// The range real equipment (or normal use) covers, inside the parameter's limits: values
    /// outside it are allowed, for exaggeration.
    pub typical: Option<(f64, f64)>,
    /// One of the module's key modes (VHS's tape speed, the analog source's mode), shown on the
    /// node in the GUI.
    pub key: bool,
    /// What the effect looks like on the picture.
    pub looks_like: Option<&'static str>,
    /// What causes it in real equipment.
    pub cause: Option<&'static str>,
    /// What some values look like, `(value, what you see)` in ascending order: a numeric
    /// parameter's scale from mild to ruined.
    pub guide: &'static [(f64, &'static str)],
}

/// Builders for the hints, used where modules declare their parameters.
impl ParamSpec {
    /// Applies only when `when` holds.
    pub fn only_when(mut self, when: When) -> Self {
        self.hints.when = Some(when);
        self
    }

    /// Option `option` applies only when `when` holds.
    pub fn option_only_when(mut self, option: &'static str, when: When) -> Self {
        self.hints.options.push((option, when));
        self
    }

    /// `value` means `label` ("0: as it comes").
    pub fn special(mut self, value: f64, label: &'static str) -> Self {
        self.hints.special = Some(Special { value, label });
        self
    }

    /// One of the module's key modes.
    pub fn key(mut self) -> Self {
        self.hints.key = true;
        self
    }

    /// The typical range.
    pub fn typical(mut self, low: f64, high: f64) -> Self {
        self.hints.typical = Some((low, high));
        self
    }

    /// What the effect looks like.
    pub fn looks_like(mut self, text: &'static str) -> Self {
        self.hints.looks_like = Some(text);
        self
    }

    /// What causes it in real equipment.
    pub fn cause(mut self, text: &'static str) -> Self {
        self.hints.cause = Some(text);
        self
    }

    /// What some values look like, ascending.
    pub fn guide(mut self, anchors: &'static [(f64, &'static str)]) -> Self {
        self.hints.guide = anchors;
        self
    }

    /// The guide's anchor that describes `value`: the highest one at or below it (`None` below
    /// the first, or without a guide).
    pub fn guide_anchor(&self, value: &ParamValue) -> Option<(f64, &'static str)> {
        let v = match value {
            ParamValue::Float(v) => *v,
            ParamValue::Int(v) => *v as f64,
            _ => return None,
        };
        self.hints
            .guide
            .iter()
            .rev()
            .find(|(a, _)| *a <= v)
            .copied()
    }

    /// The special value's label, if `value` is it.
    pub fn special_label(&self, value: &ParamValue) -> Option<&'static str> {
        let special = self.hints.special?;
        let v = match value {
            ParamValue::Float(v) => *v,
            ParamValue::Int(v) => *v as f64,
            _ => return None,
        };
        (v == special.value).then_some(special.label)
    }

    /// Whether `value` is numeric, not the special value, and outside the typical range.
    pub fn atypical(&self, value: &ParamValue) -> bool {
        let Some((low, high)) = self.hints.typical else {
            return false;
        };
        let v = match value {
            ParamValue::Float(v) => *v,
            ParamValue::Int(v) => *v as f64,
            _ => return false,
        };
        self.special_label(value).is_none() && !(low..=high).contains(&v)
    }
}

/// Applies `f` to each of the parameters `ids` of `specs`: how modules add hints to parameters
/// declared elsewhere (shared sets of them, or long lists). Panics if one is missing, a mistake
/// in the module that its registration test catches.
pub fn hint(specs: &mut [ParamSpec], ids: &[&str], f: impl Fn(ParamSpec) -> ParamSpec) {
    for id in ids {
        let spec = specs
            .iter_mut()
            .find(|s| s.id == *id)
            .unwrap_or_else(|| panic!("no parameter `{id}` to hint"));
        *spec = f(std::mem::replace(spec, placeholder()));
    }
}

fn placeholder() -> ParamSpec {
    ParamSpec {
        id: "",
        name: "",
        description: "",
        group: "",
        advanced: false,
        kind: ParamKind::Bool,
        default: ParamValue::Bool(false),
        hints: ParamHints::default(),
    }
}

impl Params {
    /// Whether parameter `id` applies, given the other values.
    pub fn applies(&self, id: &str) -> bool {
        self.specs()
            .iter()
            .find(|s| s.id == id)
            .and_then(|s| s.hints.when)
            .is_none_or(|w| w.holds(self))
    }

    /// Whether option `option` of enum parameter `id` applies, given the other values.
    pub fn option_applies(&self, id: &str, option: &str) -> bool {
        self.specs().iter().find(|s| s.id == id).is_none_or(|s| {
            s.hints
                .options
                .iter()
                .filter(|(o, _)| *o == option)
                .all(|(_, w)| w.holds(self))
        })
    }

    /// Puts every enum parameter whose option doesn't apply any more back to an option that
    /// does (its default if that applies, else the first that does), repeating until nothing
    /// changes (a reset can make another option stop applying). Returns `(parameter, old option,
    /// new option)` for each reset.
    pub fn fix_options(&mut self) -> Vec<(&'static str, String, &'static str)> {
        let mut resets = Vec::new();
        for _ in 0..self.specs().len() + 1 {
            let mut changed = false;
            for spec in self.specs().to_vec() {
                let ParamKind::Enum { options } = spec.kind else {
                    continue;
                };
                let current = self.enum_id(spec.id).to_string();
                if self.option_applies(spec.id, &current) {
                    continue;
                }
                let default = match &spec.default {
                    ParamValue::Enum(d) => d.as_str(),
                    _ => continue,
                };
                let next = options
                    .iter()
                    .map(|o| o.id)
                    .find(|o| *o == default && self.option_applies(spec.id, o))
                    .or_else(|| {
                        options
                            .iter()
                            .map(|o| o.id)
                            .find(|o| self.option_applies(spec.id, o))
                    });
                if let Some(next) = next {
                    self.set(spec.id, ParamValue::Enum(next.to_string()))
                        .expect("an option of the parameter");
                    resets.push((spec.id, current, next));
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        resets
    }
}

/// Checks a module type's hints: conditions name the type's own enum and bool parameters and
/// their real options; option conditions name real options; special values and typical ranges
/// are legal values of numeric parameters; a guide's anchors are too, in ascending order, and
/// every text (the guide's, looks like, cause, a preset's description) says something; and the
/// defaults, and each preset applied over them, leave every enum parameter on an option that
/// applies.
pub fn check_hints(specs: &[ParamSpec], presets: &[Preset]) -> Result<(), String> {
    let find = |id: &str| specs.iter().find(|s| s.id == id);
    let check_when = |owner: &str, when: &When| -> Result<(), String> {
        for (id, value) in when.comparisons() {
            let Some(target) = find(id) else {
                return Err(format!("`{owner}`'s condition names no parameter `{id}`"));
            };
            if id == owner {
                return Err(format!("`{owner}`'s condition names itself"));
            }
            let ok = match (target.kind, value) {
                (ParamKind::Enum { options }, Some(value)) => options.iter().any(|o| o.id == value),
                (ParamKind::Bool, Some(value)) => value == "true" || value == "false",
                (ParamKind::Float { .. } | ParamKind::Int { .. }, None) => true,
                (_, None) => {
                    return Err(format!(
                        "`{owner}`'s condition compares `{id}`, which isn't numeric, with a number"
                    ));
                }
                _ => {
                    return Err(format!(
                        "`{owner}`'s condition names `{id}`, which isn't an enum or bool"
                    ));
                }
            };
            if !ok {
                return Err(format!(
                    "`{owner}`'s condition: `{id}` has no value `{}`",
                    value.unwrap_or_default()
                ));
            }
        }
        Ok(())
    };
    let numeric = |spec: &ParamSpec| match spec.kind {
        ParamKind::Float { min, max, .. } => Some((min, max)),
        ParamKind::Int { min, max, .. } => Some((min as f64, max as f64)),
        _ => None,
    };
    for spec in specs {
        let hints = &spec.hints;
        if let Some(when) = &hints.when {
            check_when(spec.id, when)?;
        }
        for (option, when) in &hints.options {
            let ParamKind::Enum { options } = spec.kind else {
                return Err(format!(
                    "`{}` has option conditions but no options",
                    spec.id
                ));
            };
            if !options.iter().any(|o| o.id == *option) {
                return Err(format!("`{}` has no option `{option}`", spec.id));
            }
            check_when(spec.id, when)?;
        }
        if let Some(special) = hints.special {
            let Some((min, max)) = numeric(spec) else {
                return Err(format!(
                    "`{}` has a special value but isn't numeric",
                    spec.id
                ));
            };
            if !(min..=max).contains(&special.value) {
                return Err(format!("`{}`'s special value is out of range", spec.id));
            }
        }
        for text in [hints.looks_like, hints.cause].into_iter().flatten() {
            if text.trim().is_empty() {
                return Err(format!("`{}` has an empty guide text", spec.id));
            }
        }
        if !hints.guide.is_empty() {
            let Some((min, max)) = numeric(spec) else {
                return Err(format!("`{}` has a value guide but isn't numeric", spec.id));
            };
            for (i, (value, text)) in hints.guide.iter().enumerate() {
                if !(min..=max).contains(value) {
                    return Err(format!(
                        "`{}`'s guide value {value} isn't inside {min}..{max}",
                        spec.id
                    ));
                }
                if i > 0 && hints.guide[i - 1].0 >= *value {
                    return Err(format!("`{}`'s guide isn't in ascending order", spec.id));
                }
                if text.trim().is_empty() {
                    return Err(format!("`{}`'s guide value {value} has no text", spec.id));
                }
            }
        }
        if let Some((low, high)) = hints.typical {
            let Some((min, max)) = numeric(spec) else {
                return Err(format!(
                    "`{}` has a typical range but isn't numeric",
                    spec.id
                ));
            };
            if !(min <= low && low <= high && high <= max) {
                return Err(format!(
                    "`{}`'s typical range {low}..{high} isn't inside {min}..{max}",
                    spec.id
                ));
            }
        }
    }
    let defaults = Params::defaults(specs);
    let stuck = |params: &Params| {
        specs.iter().find_map(|s| {
            let ParamValue::Enum(v) = params.get(s.id)? else {
                return None;
            };
            (!params.option_applies(s.id, v)).then(|| format!("`{}` = `{v}`", s.id))
        })
    };
    if let Some(what) = stuck(&defaults) {
        return Err(format!(
            "the default {what} doesn't apply with the other defaults"
        ));
    }
    for preset in presets {
        if preset.description.trim().is_empty() {
            return Err(format!("preset `{}` has no description", preset.id));
        }
        let mut params = defaults.clone();
        // A preset that doesn't apply at all is the registry's other check.
        let stuck_at = params
            .apply_preset(preset)
            .ok()
            .and_then(|()| stuck(&params));
        if let Some(what) = stuck_at {
            return Err(format!(
                "preset `{}` sets {what}, which doesn't apply",
                preset.id
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::module::params::{EnumOption, Unit};

    const CODECS: &[EnumOption] = &[
        EnumOption {
            id: "x264",
            label: "x264",
        },
        EnumOption {
            id: "prores",
            label: "ProRes",
        },
    ];
    const PROFILES: &[EnumOption] = &[
        EnumOption {
            id: "auto",
            label: "Auto",
        },
        EnumOption {
            id: "high",
            label: "High",
        },
        EnumOption {
            id: "hq",
            label: "422 HQ",
        },
    ];
    const PRORES: When = When::Is("codec", &["prores"]);
    const X264: When = When::Is("codec", &["x264"]);

    fn spec(id: &'static str, kind: ParamKind, default: ParamValue) -> ParamSpec {
        ParamSpec {
            id,
            name: id,
            description: "",
            group: "",
            advanced: false,
            kind,
            default,
            hints: ParamHints::default(),
        }
    }

    fn specs() -> Vec<ParamSpec> {
        vec![
            spec(
                "codec",
                ParamKind::Enum { options: CODECS },
                ParamValue::Enum("x264".into()),
            ),
            spec(
                "profile",
                ParamKind::Enum { options: PROFILES },
                ParamValue::Enum("auto".into()),
            )
            .option_only_when("high", X264)
            .option_only_when("hq", PRORES),
            spec(
                "qscale",
                ParamKind::Int {
                    min: 0,
                    max: 31,
                    unit: Unit::None,
                },
                ParamValue::Int(0),
            )
            .only_when(PRORES)
            .special(0.0, "auto")
            .typical(4.0, 11.0),
            spec("fast", ParamKind::Bool, ParamValue::Bool(false)),
            spec(
                "bw",
                ParamKind::Float {
                    min: 0.0,
                    max: 10.0,
                    unit: Unit::MHz,
                },
                ParamValue::Float(0.0),
            )
            .only_when(When::All(&[X264, When::Not(&When::Is("fast", &["true"]))])),
        ]
    }

    #[test]
    fn conditions() {
        let mut p = Params::defaults(&specs());
        assert!(!p.applies("qscale"));
        assert!(p.applies("bw"));
        assert!(p.applies("codec"));
        assert!(p.option_applies("profile", "high"));
        assert!(!p.option_applies("profile", "hq"));
        p.set("fast", ParamValue::Bool(true)).unwrap();
        assert!(!p.applies("bw"));
        assert!(!When::Above("qscale", 0.0).holds(&p));
        p.set("qscale", ParamValue::Int(3)).unwrap();
        assert!(When::Above("qscale", 0.0).holds(&p));
        assert_eq!(When::Above("qscale", 1.0).to_string(), "qscale > 1");
        p.set("codec", ParamValue::Enum("prores".into())).unwrap();
        assert!(p.applies("qscale"));
        assert_eq!(
            When::All(&[X264, When::Not(&When::Is("fast", &["true"]))]).to_string(),
            "codec = x264 and fast ≠ true"
        );
        assert_eq!(PRORES.to_string(), "codec = prores");
        let specs = specs();
        assert_eq!(PRORES.describe(&specs), "codec is ProRes");
        assert_eq!(
            When::All(&[X264, When::Not(&When::Is("fast", &["true"]))]).describe(&specs),
            "codec is x264 and fast isn't on"
        );
    }

    #[test]
    fn options_that_stop_applying_are_reset() {
        let mut p = Params::defaults(&specs());
        p.set("profile", ParamValue::Enum("high".into())).unwrap();
        assert!(p.fix_options().is_empty());
        p.set("codec", ParamValue::Enum("prores".into())).unwrap();
        assert_eq!(
            p.fix_options(),
            vec![("profile", "high".to_string(), "auto")]
        );
        assert_eq!(p.enum_id("profile"), "auto");
    }

    #[test]
    fn special_and_typical() {
        let specs = specs();
        let q = &specs[2];
        assert_eq!(q.special_label(&ParamValue::Int(0)), Some("auto"));
        assert_eq!(q.special_label(&ParamValue::Int(5)), None);
        assert!(
            !q.atypical(&ParamValue::Int(0)),
            "the special value is never atypical"
        );
        assert!(!q.atypical(&ParamValue::Int(6)));
        assert!(q.atypical(&ParamValue::Int(20)));
    }

    #[test]
    fn the_guide_anchor_is_the_highest_at_or_below() {
        let s = spec(
            "bw",
            ParamKind::Float {
                min: 0.0,
                max: 10.0,
                unit: Unit::MHz,
            },
            ParamValue::Float(0.0),
        )
        .guide(&[(1.0, "soft"), (5.0, "blurred")]);
        let at = |v| s.guide_anchor(&ParamValue::Float(v)).map(|(_, t)| t);
        assert_eq!(at(0.5), None);
        assert_eq!(at(1.0), Some("soft"));
        assert_eq!(at(4.9), Some("soft"));
        assert_eq!(at(9.0), Some("blurred"));
        assert_eq!(s.guide_anchor(&ParamValue::Bool(true)), None);
    }

    #[test]
    fn bad_hints_are_refused() {
        assert_eq!(check_hints(&specs(), &[]), Ok(()));
        let with = |f: fn(&mut Vec<ParamSpec>)| {
            let mut s = specs();
            f(&mut s);
            check_hints(&s, &[])
        };
        assert!(with(|s| s[2].hints.when = Some(When::Is("nope", &["x"]))).is_err());
        assert!(with(|s| s[2].hints.when = Some(When::Is("codec", &["x265"]))).is_err());
        assert!(with(|s| s[2].hints.when = Some(When::Is("bw", &["1"]))).is_err());
        assert!(with(|s| s[2].hints.when = Some(When::Is("qscale", &["1"]))).is_err());
        assert!(with(|s| s[4].hints.when = Some(When::Above("qscale", 0.0))).is_ok());
        assert!(with(|s| s[4].hints.when = Some(When::Above("codec", 0.0))).is_err());
        assert!(with(|s| s[1].hints.options.push(("nope", X264))).is_err());
        assert!(with(|s| s[2].hints.typical = Some((0.0, 40.0))).is_err());
        assert!(
            with(|s| s[2].hints.special = Some(Special {
                value: -1.0,
                label: "x"
            }))
            .is_err()
        );
        assert!(
            with(|s| s[3].hints.special = Some(Special {
                value: 0.0,
                label: "x"
            }))
            .is_err()
        );
        // Guides: numeric, in range, ascending, with text.
        assert!(with(|s| s[4].hints.guide = &[(1.0, "soft"), (5.0, "blurred")]).is_ok());
        assert!(with(|s| s[4].hints.guide = &[(5.0, "blurred"), (1.0, "soft")]).is_err());
        assert!(with(|s| s[4].hints.guide = &[(11.0, "gone")]).is_err());
        assert!(with(|s| s[4].hints.guide = &[(1.0, "")]).is_err());
        assert!(with(|s| s[3].hints.guide = &[(1.0, "on")]).is_err());
        assert!(with(|s| s[3].hints.looks_like = Some("")).is_err());
        assert!(with(|s| s[3].hints.cause = Some("A worn switch.")).is_ok());
        // A default that doesn't apply with the other defaults.
        assert!(with(|s| s[1].default = ParamValue::Enum("hq".into())).is_err());
        // A preset that leaves an option that doesn't apply.
        let preset = Preset {
            id: "bad",
            name: "Bad",
            description: "Leaves the profile on one that doesn't apply.",
            values: vec![("profile", ParamValue::Enum("hq".into()))],
        };
        assert!(check_hints(&specs(), &[preset]).is_err());
        // A preset without a description.
        let preset = Preset {
            id: "quiet",
            name: "Quiet",
            description: " ",
            values: vec![],
        };
        assert!(check_hints(&specs(), &[preset]).is_err());
    }
}
