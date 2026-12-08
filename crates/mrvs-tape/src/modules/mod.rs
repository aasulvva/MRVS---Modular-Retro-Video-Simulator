//! The modules of this crate, for the pipeline graph:
//!
//! - `format.vhs` ([`vhs`]): a VHS deck, recording its input and playing it back through the
//!   colour-under engine ([`crate::colour_under`]).
//! - `format.svhs` ([`svhs`]): an S-VHS deck, the same implementation on S-VHS's parameter set.

pub mod svhs;
pub mod vhs;

use mrvs_core::module::{Registry, RegistryError};

/// Registers the module types of this crate.
pub fn register(registry: &mut Registry) -> Result<(), RegistryError> {
    registry.register(vhs::descriptor())?;
    registry.register(svhs::descriptor())?;
    Ok(())
}
