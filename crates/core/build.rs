//! Chooses the application ID at build time, for every crate in the workspace.
//!
//! `NETGLANCE_PROFILE=devel` gives the development ID, `release` the release ID.
//! Without it, `cargo build` gives devel and `cargo build --release` gives release.
//! The two builds have different IDs, so they can run side by side with their
//! own settings, bus names and data.

use std::env;

fn main() {
    println!("cargo::rerun-if-env-changed=NETGLANCE_PROFILE");
    let profile = env::var("NETGLANCE_PROFILE").unwrap_or_else(|_| {
        match env::var("PROFILE").as_deref() {
            Ok("release") => "release",
            _ => "devel",
        }
        .to_owned()
    });
    let app_id = match profile.as_str() {
        "release" => "io.github.bhagyajitjagdev.Netglance",
        "devel" => "io.github.bhagyajitjagdev.Netglance.Devel",
        other => panic!("NETGLANCE_PROFILE must be \"devel\" or \"release\", not {other:?}"),
    };
    println!("cargo::rustc-env=NETGLANCE_APP_ID={app_id}");
    println!("cargo::rustc-env=NETGLANCE_PROFILE={profile}");
}
