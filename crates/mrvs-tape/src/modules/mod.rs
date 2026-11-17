//! The modules of this crate, for the pipeline graph:
//!
//! - `format.vhs` ([`vhs`]): a VHS deck, recording its input and playing it back through the
//!   colour-under engine ([`crate::colour_under`]).

pub mod vhs;

use mrvs_core::module::{Registry, RegistryError};

/// Registers the module types of this crate.
pub fn register(registry: &mut Registry) -> Result<(), RegistryError> {
    registry.register(vhs::descriptor())?;
    Ok(())
}
