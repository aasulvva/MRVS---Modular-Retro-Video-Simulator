//! Macro controls (#142): Simple mode's scales. A macro sets a group of a module's parameters
//! at once, at one of eight levels from 0 (pristine, the best) to 7 (the worst), so a look is
//! picked without knowing the detailed settings. It only ever writes ordinary parameters:
//! pipeline files, renders and their reproducibility don't know macros exist.

use super::params::{ParamError, ParamKind, ParamValue, Params, Preset};

/// The number of levels of every macro: 0 (pristine) to 7 (the worst).
pub const LEVELS: usize = 8;

/// One level of a macro: its label and what it looks like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Level {
    /// A word or two: "Pristine", "Worn", "Ruined".
    pub label: &'static str,
    /// What you'd see, in the words of the parameters' value guides.
    pub text: &'static str,
}

/// A macro control: a scale of [`LEVELS`] levels over some of a module's parameters.
#[derive(Debug, Clone)]
pub struct Macro {
    /// Its id, unlike any parameter's: `--set node.tape=5` applies a level.
    pub id: &'static str,
    pub name: &'static str,
    /// What it covers, a sentence.
    pub description: &'static str,
    pub levels: [Level; LEVELS],
    /// The parameters it sets (each level sets some of them).
    pub params: &'static [&'static str],
    /// The values of `level` for a node whose parameters are `params`: a level can depend on
    /// the node's other settings (a source's bandwidth on its raster).
    pub values: fn(&Params, usize) -> Vec<(&'static str, ParamValue)>,
}

impl Macro {
    /// The values `level` sets on a node with `params`.
    pub fn values_at(&self, params: &Params, level: usize) -> Vec<(&'static str, ParamValue)> {
        (self.values)(params, level)
    }

    /// The level `params` are at: the first whose every value they have. `None` is "Custom",
    /// the detailed settings changed since.
    pub fn level(&self, params: &Params) -> Option<usize> {
        (0..LEVELS).find(|&level| {
            self.values_at(params, level)
                .iter()
                .all(|(id, value)| params.get(id) == Some(value))
        })
    }
}

/// A level from a table: `ids[i]` = `row[i]`, as an int where the parameter is one; `NaN`
/// leaves that parameter out of the level (a ghost's level where there are no ghosts).
pub fn row(params: &Params, ids: &[&'static str], row: &[f64]) -> Vec<(&'static str, ParamValue)> {
    assert_eq!(ids.len(), row.len(), "a row's values match its ids");
    ids.iter()
        .zip(row)
        .filter(|(_, v)| !v.is_nan())
        .map(|(&id, &v)| {
            let int = params
                .specs()
                .iter()
                .any(|s| s.id == id && matches!(s.kind, ParamKind::Int { .. }));
            let value = if int {
                ParamValue::Int(v.round() as i64)
            } else {
                ParamValue::Float(v)
            };
            (id, value)
        })
        .collect()
}

/// The eight [`Level`]s from `(label, text)` pairs.
pub const fn levels(l: [(&'static str, &'static str); LEVELS]) -> [Level; LEVELS] {
    let mut out = [Level {
        label: "",
        text: "",
    }; LEVELS];
    let mut i = 0;
    while i < LEVELS {
        out[i] = Level {
            label: l[i].0,
            text: l[i].1,
        };
        i += 1;
    }
    out
}

impl Params {
    /// Sets `level` of `m`. All or nothing: on an error no value changes.
    pub fn apply_macro(&mut self, m: &Macro, level: usize) -> Result<(), ParamError> {
        if level >= LEVELS {
            return Err(ParamError::UnknownLevel {
                id: m.id.to_string(),
                level: level.to_string(),
            });
        }
        let mut next = self.clone();
        for (id, value) in m.values_at(self, level) {
            next.set(id, value)?;
        }
        *self = next;
        Ok(())
    }
}

/// Checks a module's macros: ids unlike its parameters' and each other's, texts present, and,
/// on the defaults and every preset, each level sets only the macro's own parameters to legal
/// values, at least one of them.
pub fn check_macros(defaults: &Params, presets: &[Preset], macros: &[Macro]) -> Result<(), String> {
    let mut ids = std::collections::BTreeSet::new();
    for m in macros {
        if defaults.get(m.id).is_some() {
            return Err(format!("macro `{}` has a parameter's id", m.id));
        }
        if !ids.insert(m.id) {
            return Err(format!("macro `{}` is declared twice", m.id));
        }
        if m.name.is_empty() || m.description.is_empty() {
            return Err(format!("macro `{}` needs a name and a description", m.id));
        }
        for (i, level) in m.levels.iter().enumerate() {
            if level.label.is_empty() || level.text.is_empty() {
                return Err(format!(
                    "macro `{}`: level {i} needs a label and a text",
                    m.id
                ));
            }
        }
        for id in m.params {
            if defaults.get(id).is_none() {
                return Err(format!("macro `{}`: no parameter `{id}`", m.id));
            }
        }
        let mut bases = vec![defaults.clone()];
        for preset in presets {
            let mut p = defaults.clone();
            if p.apply_preset(preset).is_ok() {
                bases.push(p);
            }
        }
        for base in &bases {
            for level in 0..LEVELS {
                let values = m.values_at(base, level);
                if values.is_empty() {
                    return Err(format!("macro `{}`: level {level} sets nothing", m.id));
                }
                if let Some((id, _)) = values.iter().find(|(id, _)| !m.params.contains(id)) {
                    return Err(format!(
                        "macro `{}`: level {level} sets `{id}`, not one of its parameters",
                        m.id
                    ));
                }
                base.clone()
                    .apply_macro(m, level)
                    .map_err(|e| format!("macro `{}`: level {level}: {e}", m.id))?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::module::{ParamHints, ParamKind, ParamSpec, Unit};

    fn specs() -> Vec<ParamSpec> {
        ["gain", "noise"]
            .into_iter()
            .map(|id| ParamSpec {
                id,
                name: id,
                description: "",
                group: "",
                advanced: false,
                kind: ParamKind::Float {
                    min: 0.0,
                    max: 10.0,
                    unit: Unit::None,
                },
                default: ParamValue::Float(0.0),
                hints: ParamHints::default(),
            })
            .collect()
    }

    const LEVEL: Level = Level {
        label: "Level",
        text: "What you see.",
    };

    fn wear() -> Macro {
        Macro {
            id: "wear",
            name: "Wear",
            description: "How worn.",
            levels: [LEVEL; LEVELS],
            params: &["noise"],
            values: |_, level| vec![("noise", ParamValue::Float(level as f64))],
        }
    }

    #[test]
    fn a_level_sets_its_values_and_is_recognised() {
        let m = wear();
        let mut p = Params::defaults(&specs());
        assert_eq!(m.level(&p), Some(0));
        p.apply_macro(&m, 5).unwrap();
        assert_eq!(p.f64("noise"), 5.0);
        assert_eq!(m.level(&p), Some(5));
        p.set("noise", ParamValue::Float(5.5)).unwrap();
        assert_eq!(m.level(&p), None, "changed since: Custom");
        assert!(matches!(
            p.apply_macro(&m, LEVELS),
            Err(ParamError::UnknownLevel { .. })
        ));
        assert_eq!(p.f64("noise"), 5.5, "a failed level changes nothing");
    }

    #[test]
    fn bad_macros_are_refused() {
        let defaults = Params::defaults(&specs());
        assert_eq!(check_macros(&defaults, &[], &[wear()]), Ok(()));
        let bad = |change: fn(&mut Macro)| {
            let mut m = wear();
            change(&mut m);
            check_macros(&defaults, &[], &[m]).unwrap_err()
        };
        assert!(bad(|m| m.id = "gain").contains("parameter's id"));
        assert!(bad(|m| m.levels[3].text = "").contains("level 3"));
        assert!(bad(|m| m.params = &["hiss"]).contains("no parameter `hiss`"));
        assert!(bad(|m| m.params = &["gain"]).contains("not one of its parameters"));
        assert!(
            bad(|m| m.values = |_, l| vec![("noise", ParamValue::Float(l as f64 * 2.0))])
                .contains("outside")
        );
        assert!(bad(|m| m.values = |_, _| vec![]).contains("sets nothing"));
        assert!(
            check_macros(&defaults, &[], &[wear(), wear()])
                .unwrap_err()
                .contains("twice")
        );
    }
}
