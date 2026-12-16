//! `netglance`: the window for usage history and preferences.
//!
//! `--version` prints the version and the build's application ID;
//! `--dump-ui SURFACE OUT.png` renders one screen with the mockup's fixture.
//! Otherwise it runs the application, which D-Bus can also start.

mod app;
mod chart;
mod client;
mod dump;
mod export;
mod fixture;
mod model;
mod prefs;
mod source;
mod window;

use std::ffi::OsString;
use std::path::Path;

use gtk::glib;

fn main() -> glib::ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [flag] if flag == "--version" => {
            println!("{}", netglance_core::version_line("netglance"));
            glib::ExitCode::SUCCESS
        }
        [flag, surface, out] if flag == "--dump-ui" => match surface.to_str() {
            Some(surface) => dump::run(surface, Path::new(out)),
            None => usage(),
        },
        [] => app::run(),
        [flag] if flag == "--check-ui" => dump::check(),
        [flag] if flag == "--check-prefs" => dump::check_prefs(),
        [flag, out] if flag == "--check-recorder" => dump::check_recorder(Path::new(out)),
        // GApplication's own options, such as --gapplication-service.
        [first, ..]
            if first
                .to_str()
                .is_some_and(|f| f.starts_with("--gapplication")) =>
        {
            app::run()
        }
        _ => usage(),
    }
}

fn usage() -> glib::ExitCode {
    eprintln!("usage: netglance [--version | --dump-ui SURFACE OUT.png | --check-ui]");
    glib::ExitCode::from(2)
}
