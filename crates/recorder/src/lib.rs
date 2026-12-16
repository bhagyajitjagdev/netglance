//! The recorder's parts, as a library so its tests and the binary share them.
//!
//! - `sources`: the kernel's counters and interfaces, the boot ID, the clocks.
//! - `trace`: the `NETGLANCE_TRACE` hook, counters replayed from a file.
//! - `live`: the state between samples: bytes not written yet, the last ten
//!   minutes of speeds, and the top bar's text.

pub mod live;
pub mod sources;
pub mod trace;
