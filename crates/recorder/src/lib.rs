//! The recorder's parts, as a library so its tests and the binary share them.
//!
//! - `sources`: the kernel's counters and interfaces, the boot ID, the clocks.
//! - `trace`: the `NETGLANCE_TRACE` hook, counters replayed from a file.
//! - `live`: the state between samples: bytes not written yet, the last ten
//!   minutes of speeds, and the top bar's text.
//! - `service`: the running recorder without its main loop: samples and commits.
//! - `saving`: where the history lives, and the one-writer lock.
//! - `bus`: the D-Bus interfaces.
//! - `log`: messages for the journal.

pub mod bus;
pub mod live;
pub mod log;
pub mod saving;
pub mod service;
pub mod sources;
pub mod trace;
