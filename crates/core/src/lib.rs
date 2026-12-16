//! Netglance's core: everything that needs no display, no D-Bus and nothing
//! from one distribution. Counter parsing, speeds, units, time buckets and the
//! history store arrive in Phase 1 of the build plan.

pub mod contract;
pub mod counters;
pub mod days;
pub mod engine;
pub mod interfaces;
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
