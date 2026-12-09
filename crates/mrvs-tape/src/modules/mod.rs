//! The modules of this crate, for the pipeline graph. The colour-under decks share one
//! implementation ([`colour_under`]) around the colour-under engine ([`crate::colour_under`]):
//!
//! - `format.vhs` ([`vhs`]): a VHS deck, recording its input and playing it back.
//! - `format.svhs` ([`svhs`]): an S-VHS deck.
//! - `format.video8` ([`video8`]): a Video8 deck or camcorder.
//! - `format.hi8` ([`hi8`]): a Hi8 deck or camcorder.
//! - `format.betamax` ([`betamax`]): a Betamax deck.
//! - `format.ed_beta` ([`ed_beta`]): an ED Beta deck.
//! - `format.umatic` ([`umatic`]): a U-matic deck.

pub mod betamax;
pub mod colour_under;
pub mod ed_beta;
pub mod hi8;
pub mod svhs;
pub mod umatic;
pub mod vhs;
pub mod video8;

use mrvs_core::module::{Registry, RegistryError};

/// Registers the module types of this crate.
pub fn register(registry: &mut Registry) -> Result<(), RegistryError> {
    registry.register(vhs::descriptor())?;
    registry.register(svhs::descriptor())?;
    registry.register(video8::descriptor())?;
    registry.register(hi8::descriptor())?;
    registry.register(betamax::descriptor())?;
    registry.register(ed_beta::descriptor())?;
    registry.register(umatic::descriptor())?;
    Ok(())
}
