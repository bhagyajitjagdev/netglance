//! The recorder's parts, as a library so its tests and the binary share them.
//!
//! - `sources`: the kernel's counters and interfaces, the boot ID, the clocks.
//! - `trace`: the `NETGLANCE_TRACE` hook, counters replayed from a file.
//! - `live`: the state between samples: bytes not written yet, the last ten
//!   minutes of speeds, and the top bar's text.
//! - `service`: the running recorder without its main loop: samples and commits.
//! - `saving`: where the history lives, and the one-writer lock.
//! - `settings`: the GSettings keys the recorder follows.
//! - `sleep`: logind's sleep and shutdown, with a delay inhibitor.
//! - `bus`: the D-Bus interfaces.
//! - `daemon`: the main thread's timer, settings and signals.
//! - `log`: messages for the journal.
//! - `nm`: NetworkManager's devices and connections, when it is there.

pub mod bus;
pub mod daemon;
pub mod live;
pub mod log;
pub mod nm;
pub mod saving;
pub mod service;
pub mod settings;
pub mod sleep;
pub mod sources;
pub mod trace;
