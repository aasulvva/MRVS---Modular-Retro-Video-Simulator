//! The module types the CLI knows. Moves to a shared crate when the GUI needs the same list.

use mrvs_core::module::Registry;

/// Every built-in module type.
pub fn registry() -> Registry {
    let mut registry = Registry::new();
    mrvs_io::modules::register(&mut registry).expect("built-in module types are valid");
    mrvs_video::modules::register(&mut registry).expect("built-in module types are valid");
    mrvs_tape::modules::register(&mut registry).expect("built-in module types are valid");
    mrvs_digital::modules::register(&mut registry).expect("built-in module types are valid");
    registry
}
