//! fx-microharness's configuration: the tiers and the frozen config, safe mode,
//! the anonymous-session state and the sibling executables. A leaf crate of
//! `microharness-core`; every caller imports from this crate.
//! See docs/technical-design.md.

pub mod anonymous;
pub mod assets;
pub mod config;
pub mod exe;
pub mod install;

/// this repository's release version (the harness and the toolbox share it);
/// `microprotocol::VERSION` is fx-microprotocol's, which versions on its own
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Python truthiness of a JSON value
pub fn truthy(value: &serde_json::Value) -> bool {
    microprotocol_util::pyfmt::truthy(value)
}
