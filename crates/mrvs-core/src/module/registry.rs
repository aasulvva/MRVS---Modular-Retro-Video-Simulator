//! The registry of module types.

use std::collections::BTreeMap;

use thiserror::Error;

use super::hints::check_hints;
use super::macros::{Macro, check_macros};
use super::params::{ParamError, ParamValue, Params, Preset};
use super::{Category, Module, ModuleError, ParamSpec};

/// Creates a module instance from its parameters.
pub type Factory = fn(&Params) -> Result<Box<dyn Module>, ModuleError>;

/// Describes a module type: its stable id, metadata, parameters, presets and constructor.
#[derive(Debug, Clone)]
pub struct ModuleDescriptor {
    /// Stable dotted id stored in pipeline files, for example `format.vhs`.
    pub type_id: &'static str,
    pub name: &'static str,
    pub category: Category,
    pub description: &'static str,
    pub params: Vec<ParamSpec>,
    pub presets: Vec<Preset>,
    /// Simple mode's controls (#142): each sets a group of parameters at one of eight levels.
    pub macros: Vec<Macro>,
    pub factory: Factory,
}

/// Errors from the registry.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum RegistryError {
    #[error("unknown module type `{0}`")]
    UnknownType(String),
    #[error("module type `{0}` is registered twice")]
    Duplicate(&'static str),
    #[error("module type `{type_id}` is invalid: {reason}")]
    InvalidDescriptor {
        type_id: &'static str,
        reason: String,
    },
    #[error("module type `{type_id}`: {source}")]
    Param {
        type_id: String,
        #[source]
        source: Box<ParamError>,
    },
    #[error("module type `{type_id}` could not be created: {source}")]
    Create {
        type_id: String,
        #[source]
        source: Box<ModuleError>,
    },
}

/// All known module types, by id.
#[derive(Debug, Clone, Default)]
pub struct Registry {
    types: BTreeMap<&'static str, ModuleDescriptor>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a module type. Rejects duplicate ids, duplicate parameter ids, defaults that fail
    /// their own spec, presets that don't apply, bad hints ([`check_hints`]) and bad macros
    /// ([`check_macros`]).
    pub fn register(&mut self, descriptor: ModuleDescriptor) -> Result<(), RegistryError> {
        let type_id = descriptor.type_id;
        if self.types.contains_key(type_id) {
            return Err(RegistryError::Duplicate(type_id));
        }
        let invalid = |reason: String| RegistryError::InvalidDescriptor { type_id, reason };
        let mut seen = std::collections::BTreeSet::new();
        for spec in &descriptor.params {
            if !seen.insert(spec.id) {
                return Err(invalid(format!(
                    "parameter `{}` is declared twice",
                    spec.id
                )));
            }
            spec.check(&spec.default)
                .map_err(|e| invalid(format!("bad default: {e}")))?;
        }
        let defaults = Params::defaults(&descriptor.params);
        for preset in &descriptor.presets {
            defaults
                .clone()
                .apply_preset(preset)
                .map_err(|e| invalid(format!("preset `{}`: {e}", preset.id)))?;
        }
        check_hints(&descriptor.params, &descriptor.presets).map_err(invalid)?;
        check_macros(&defaults, &descriptor.presets, &descriptor.macros).map_err(invalid)?;
        self.types.insert(type_id, descriptor);
        Ok(())
    }

    pub fn get(&self, type_id: &str) -> Result<&ModuleDescriptor, RegistryError> {
        self.types
            .get(type_id)
            .ok_or_else(|| RegistryError::UnknownType(type_id.to_string()))
    }

    /// All module types, sorted by category and then name (ignoring case, so miniDV sorts
    /// among the M's).
    pub fn iter(&self) -> impl Iterator<Item = &ModuleDescriptor> {
        let mut all: Vec<_> = self.types.values().collect();
        all.sort_by_cached_key(|d| (d.category, d.name.to_lowercase()));
        all.into_iter()
    }

    /// Parameters for `type_id`: defaults, then `preset` (if any), then `overrides`.
    pub fn params_for(
        &self,
        type_id: &str,
        preset: Option<&str>,
        overrides: &[(&str, ParamValue)],
    ) -> Result<Params, RegistryError> {
        let descriptor = self.get(type_id)?;
        let param_err = |source| RegistryError::Param {
            type_id: type_id.to_string(),
            source: Box::new(source),
        };
        let mut params = Params::defaults(&descriptor.params);
        if let Some(preset_id) = preset {
            let preset = descriptor
                .presets
                .iter()
                .find(|p| p.id == preset_id)
                .ok_or_else(|| param_err(ParamError::UnknownPreset(preset_id.to_string())))?;
            params.apply_preset(preset).map_err(param_err)?;
        }
        for (id, value) in overrides {
            params.set(id, value.clone()).map_err(param_err)?;
        }
        Ok(params)
    }

    /// Creates an instance of `type_id`.
    pub fn instantiate(
        &self,
        type_id: &str,
        params: &Params,
    ) -> Result<Box<dyn Module>, RegistryError> {
        let descriptor = self.get(type_id)?;
        (descriptor.factory)(params).map_err(|source| RegistryError::Create {
            type_id: type_id.to_string(),
            source: Box::new(source),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::module::ParamHints;
    use crate::module::{ParamKind, Ports, Unit};
    use crate::signal::SignalFormat;

    struct Nothing;
    impl Module for Nothing {
        fn ports(&self) -> Ports {
            Ports::default()
        }
        fn configure(&mut self, _: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
            Ok(vec![])
        }
    }

    fn descriptor(type_id: &'static str) -> ModuleDescriptor {
        ModuleDescriptor {
            type_id,
            name: "Test",
            category: Category::Utility,
            description: "",
            params: vec![ParamSpec {
                id: "gain",
                name: "Gain",
                description: "",
                group: "",
                advanced: false,
                kind: ParamKind::Float {
                    min: 0.0,
                    max: 2.0,
                    unit: Unit::Multiplier,
                },
                default: ParamValue::Float(1.0),
                hints: ParamHints::default(),
            }],
            presets: vec![Preset {
                id: "half",
                name: "Half",
                description: "Half the gain.",
                values: vec![("gain", ParamValue::Float(0.5))],
            }],
            macros: Vec::new(),
            factory: |_| Ok(Box::new(Nothing)),
        }
    }

    #[test]
    fn register_and_lookup() {
        let mut r = Registry::new();
        r.register(descriptor("util.test")).unwrap();
        assert_eq!(
            r.register(descriptor("util.test")),
            Err(RegistryError::Duplicate("util.test"))
        );
        assert_eq!(
            r.get("util.nope").unwrap_err().to_string(),
            "unknown module type `util.nope`"
        );
        let p = r.params_for("util.test", Some("half"), &[]).unwrap();
        assert_eq!(p.f64("gain"), 0.5);
        let p = r
            .params_for(
                "util.test",
                Some("half"),
                &[("gain", ParamValue::Float(2.0))],
            )
            .unwrap();
        assert_eq!(p.f64("gain"), 2.0);
        assert!(r.params_for("util.test", Some("nope"), &[]).is_err());
        assert!(r.instantiate("util.test", &p).is_ok());
    }

    #[test]
    fn rejects_bad_descriptors() {
        let mut r = Registry::new();
        let mut d = descriptor("util.bad-default");
        d.params[0].default = ParamValue::Float(5.0);
        assert!(matches!(
            r.register(d),
            Err(RegistryError::InvalidDescriptor { .. })
        ));
        let mut d = descriptor("util.bad-preset");
        d.presets[0].values[0].1 = ParamValue::Int(1);
        assert!(matches!(
            r.register(d),
            Err(RegistryError::InvalidDescriptor { .. })
        ));
        let mut d = descriptor("util.dup-param");
        d.params.push(d.params[0].clone());
        assert!(matches!(
            r.register(d),
            Err(RegistryError::InvalidDescriptor { .. })
        ));
    }
}
