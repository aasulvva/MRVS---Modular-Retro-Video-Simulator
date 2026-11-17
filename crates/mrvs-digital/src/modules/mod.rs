//! The modules of this crate, for the pipeline graph:
//!
//! - `format.minidv` and `format.digital8` ([`dv25`]): consumer DV decks, recording their input
//!   as DV25 through the DV engine ([`crate::dv`]) and playing it back.
//! - `format.dvd` ([`dvd`]): DVD-Video, MPEG-2 through the MPEG engine ([`crate::mpeg`]).

pub mod dv25;
pub mod dvd;

use mrvs_core::module::{Registry, RegistryError};

/// Registers the module types of this crate.
pub fn register(registry: &mut Registry) -> Result<(), RegistryError> {
    registry.register(dv25::minidv())?;
    registry.register(dv25::digital8())?;
    registry.register(dvd::dvd())?;
    Ok(())
}
