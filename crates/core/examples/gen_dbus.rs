//! Writes the D-Bus introspection files into the folder given; `make dbus`
//! runs it for `data/dbus/`.

use std::path::Path;

use netglance_core::contract;

fn main() -> std::process::ExitCode {
    let Some(dir) = std::env::args_os().nth(1) else {
        eprintln!("usage: gen_dbus FOLDER");
        return std::process::ExitCode::from(2);
    };
    for iface in contract::INTERFACES {
        let path = Path::new(&dir).join(contract::file_name(&iface));
        if let Err(err) = std::fs::write(&path, contract::introspection(&iface)) {
            eprintln!("gen_dbus: cannot write {}: {err}", path.display());
            return std::process::ExitCode::FAILURE;
        }
    }
    std::process::ExitCode::SUCCESS
}
