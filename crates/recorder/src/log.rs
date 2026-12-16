//! Messages for the journal: starts, stops and errors only, never one per
//! sample. Under systemd, stderr is the journal (`JOURNAL_STREAM` is set) and
//! a `<N>` prefix gives each line its priority; in a terminal the prefix is
//! left out. Evidence: storage 2.6.

use std::sync::OnceLock;

fn to_journal() -> bool {
    static JOURNAL: OnceLock<bool> = OnceLock::new();
    *JOURNAL.get_or_init(|| std::env::var_os("JOURNAL_STREAM").is_some())
}

fn say(priority: u8, message: &str) {
    if to_journal() {
        eprintln!("<{priority}>{message}");
    } else {
        eprintln!("netglance-recorder: {message}");
    }
}

/// Something went wrong and needs attention.
pub fn error(message: &str) {
    say(3, message);
}

/// Something unusual that the recorder handled.
pub fn warning(message: &str) {
    say(4, message);
}

/// Starts and stops.
pub fn info(message: &str) {
    say(6, message);
}
