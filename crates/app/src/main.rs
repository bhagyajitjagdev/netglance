//! `netglance`: the window for usage history and preferences. Phase 0 has
//! the version command and window dumps; the window arrives in Phase 4.

mod dump;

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
        _ => usage(),
    }
}

fn usage() -> glib::ExitCode {
    eprintln!("usage: netglance --version | --dump-ui SURFACE OUT.png");
    glib::ExitCode::from(2)
}
