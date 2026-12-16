//! Netglance's core: everything that needs no display, no D-Bus connection and
//! nothing from one distribution, all of it unit-tested.
//!
//! - `counters`: reading `/proc/net/dev`.
//! - `interfaces`: what kind each interface is, and whether "All" counts it.
//! - `json`: quoting for the JSON the command-line tools print.
//! - `engine`: counter readings to bytes and speeds, across resets and restarts.
//! - `scope`: which interfaces a figure covers, and its speed.
//! - `units`: speeds and totals as text, exactly as the mockup shows them.
//! - `days`: 5-minute UTC buckets and local days.
//! - `store` and `queries`: the SQLite history.
//! - `settings`: every setting; the GSettings schema is generated from it.
//! - `contract`: the D-Bus names and signatures; `data/dbus/` is generated from it.
//! - `chart`: scales and bar geometry for the history charts.

pub mod chart;
pub mod contract;
pub mod counters;
pub mod days;
pub mod engine;
pub mod interfaces;
pub mod json;
pub mod queries;
pub mod scope;
pub mod settings;
pub mod store;
pub mod units;

/// The application ID this build was made with.
pub const APP_ID: &str = env!("NETGLANCE_APP_ID");

/// `"devel"` or `"release"`.
pub const PROFILE: &str = env!("NETGLANCE_PROFILE");

/// The version every part of Netglance shares.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The line a binary prints for `--version`.
pub fn version_line(binary: &str) -> String {
    format!("{binary} {VERSION} ({APP_ID})")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_id_matches_the_profile() {
        match PROFILE {
            "devel" => assert_eq!(APP_ID, "io.github.bhagyajitjagdev.Netglance.Devel"),
            "release" => assert_eq!(APP_ID, "io.github.bhagyajitjagdev.Netglance"),
            other => panic!("unexpected profile {other}"),
        }
    }

    #[test]
    fn the_version_line_names_binary_version_and_id() {
        assert_eq!(
            version_line("netglance"),
            format!("netglance {VERSION} ({APP_ID})")
        );
    }
}
