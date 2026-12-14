//! What the two front ends, `mrvs` (the CLI) and `mrvs-gui`, share, so a pipeline renders the same
//! from either: the built-in module types ([`registry`]), the file paths in a pipeline
//! ([`paths`]), render ranges ([`range`]), rendering itself ([`render`]), the GUI's preview of any node ([`preview`]), audio levels
//! ([`audio_level`]) and the options this build can't use ([`available`]).
//!
//! Part of MRVS, the Modular Retro Video Simulator. See `docs/ARCHITECTURE.md`.

pub mod audio_level;
pub mod available;
pub mod paths;
pub mod preview;
pub mod range;
pub mod render;
pub mod scope;

use mrvs_core::module::Registry;

pub use available::option_unavailable;

/// Every built-in module type.
pub fn registry() -> Registry {
    let mut registry = Registry::new();
    mrvs_io::modules::register(&mut registry).expect("built-in module types are valid");
    mrvs_video::modules::register(&mut registry).expect("built-in module types are valid");
    mrvs_tape::modules::register(&mut registry).expect("built-in module types are valid");
    mrvs_digital::modules::register(&mut registry).expect("built-in module types are valid");
    registry
}
