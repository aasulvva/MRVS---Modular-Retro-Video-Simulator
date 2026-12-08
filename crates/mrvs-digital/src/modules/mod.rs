//! The modules of this crate, for the pipeline graph:
//!
//! - `format.minidv`, `format.digital8`, `format.dvcam`, `format.dvcpro`, `format.dvcpro50` and
//!   `format.dvcpro_hd` ([`dv25`]): DV decks, recording their input as DV25, DVCPRO, DVCPRO50 or
//!   DVCPRO HD through the DV engine ([`crate::dv`]) and playing it back.
//! - `format.dvd` ([`dvd`]): DVD-Video, MPEG-2 through the MPEG engine ([`crate::mpeg`]).
//! - `format.vcd` ([`vcd`]) and `format.svcd` ([`svcd`]): Video CD and Super Video CD, MPEG-1
//!   and MPEG-2 through the same engine, on a CD ([`cd`]).
//! - `format.hdv` ([`hdv`]): HDV, MPEG-2 MP@H-14 through the same engine, a transport stream
//!   on DV tape.

pub mod cd;
pub mod dv25;
pub mod dvd;
pub mod hdv;
pub mod svcd;
pub mod vcd;

use mrvs_core::module::{Registry, RegistryError};

/// Registers the module types of this crate.
pub fn register(registry: &mut Registry) -> Result<(), RegistryError> {
    registry.register(dv25::minidv())?;
    registry.register(dv25::digital8())?;
    registry.register(dv25::dvcam())?;
    registry.register(dv25::dvcpro())?;
    registry.register(dv25::dvcpro50())?;
    registry.register(dv25::dvcpro_hd())?;
    registry.register(dvd::dvd())?;
    registry.register(vcd::vcd())?;
    registry.register(svcd::svcd())?;
    registry.register(hdv::hdv())?;
    Ok(())
}
