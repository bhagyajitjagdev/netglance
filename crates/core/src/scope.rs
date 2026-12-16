//! Which interfaces a figure covers, and the speed of that selection.
//!
//! "All networks" adds up the interfaces whose role is counted, after the
//! user's per-interface switches. Speeds are built from each interface's own
//! change in the step, never from differences of sums, so changing the scope
//! or losing an interface can never give a negative number or a spike.
//! Evidence: network 2.5, 2.6.

use std::collections::{BTreeMap, BTreeSet};

use crate::counters::Counters;
use crate::engine::Step;
use crate::interfaces::{Interface, Role};

/// What a figure covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    All,
    One(String),
    Set(BTreeSet<String>),
}

/// Decides which interfaces "All networks" counts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Membership {
    /// The user's switches, by interface name: on or off in "All".
    pub overrides: BTreeMap<String, bool>,
}

impl Membership {
    /// Counted interfaces are in "All" unless switched off; separate ones
    /// (tunnels) only when switched on; ignored ones never.
    pub fn in_all(&self, iface: &Interface) -> bool {
        match iface.role() {
            Role::Ignored => false,
            role => self
                .overrides
                .get(&iface.name)
                .copied()
                .unwrap_or(role == Role::Counted),
        }
    }

    /// The names in "All", out of the interfaces known now.
    pub fn all_of<'a>(&self, known: impl IntoIterator<Item = &'a Interface>) -> BTreeSet<String> {
        known
            .into_iter()
            .filter(|i| self.in_all(i))
            .map(|i| i.name.clone())
            .collect()
    }
}

impl Scope {
    /// Whether an interface belongs to this scope; `all` is the set "All" means now.
    pub fn covers(&self, name: &str, all: &BTreeSet<String>) -> bool {
        match self {
            Scope::All => all.contains(name),
            Scope::One(one) => one == name,
            Scope::Set(set) => set.contains(name),
        }
    }
}

/// Bytes per second, received and sent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Speed {
    pub rx: f64,
    pub tx: f64,
}

/// The bytes this step added within the scope, for the totals.
pub fn bytes_in(step: &Step, scope: &Scope, all: &BTreeSet<String>) -> Counters {
    step.changes
        .iter()
        .filter(|c| scope.covers(&c.name, all))
        .fold(Counters::default(), |sum, c| Counters {
            rx: sum.rx.saturating_add(c.bytes.rx),
            tx: sum.tx.saturating_add(c.bytes.tx),
        })
}

/// The scope's speed over this step, or `None` when the step gives none
/// (first reading, or a suspend in between).
pub fn speed(step: &Step, scope: &Scope, all: &BTreeSet<String>) -> Option<Speed> {
    let elapsed = step.elapsed.filter(|&e| e > 0.0)?;
    let (rx, tx) = step
        .changes
        .iter()
        .filter(|c| c.in_speed && scope.covers(&c.name, all))
        .fold((0u64, 0u64), |(rx, tx), c| {
            (rx.saturating_add(c.bytes.rx), tx.saturating_add(c.bytes.tx))
        });
    Some(Speed {
        rx: rx as f64 / elapsed,
        tx: tx as f64 / elapsed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Clock, Engine, Reading};
    use crate::interfaces::Kind;

    fn iface(name: &str, kind: Kind, physical: bool) -> Interface {
        Interface {
            name: name.into(),
            kind,
            physical,
            usb: false,
            ifindex: Some(1),
        }
    }

    fn at(seconds: u64) -> Clock {
        Clock {
            mono_ns: seconds * 1_000_000_000,
            boot_ns: (seconds + 100) * 1_000_000_000,
        }
    }

    fn read(name: &str, ifindex: u32, rx: u64, tx: u64) -> Reading {
        Reading {
            name: name.into(),
            ifindex: Some(ifindex),
            counters: Counters { rx, tx },
            link_bytes_per_sec: None,
        }
    }

    fn known() -> Vec<Interface> {
        vec![
            iface("wlan0", Kind::Wifi, true),
            iface("eth0", Kind::Ethernet, true),
            iface("wg0", Kind::WireGuard, false),
            iface("docker0", Kind::Bridge, false),
            iface("lo", Kind::Loopback, false),
        ]
    }

    #[test]
    fn all_counts_physical_interfaces_only() {
        let all = Membership::default().all_of(&known());
        assert_eq!(all, BTreeSet::from(["eth0".to_owned(), "wlan0".to_owned()]));
    }

    #[test]
    fn the_users_switches_change_what_all_counts() {
        let mut m = Membership::default();
        m.overrides.insert("eth0".into(), false);
        m.overrides.insert("wg0".into(), true);
        m.overrides.insert("docker0".into(), true); // ignored interfaces cannot be switched on
        let all = m.all_of(&known());
        assert_eq!(all, BTreeSet::from(["wg0".to_owned(), "wlan0".to_owned()]));
    }

    #[test]
    fn traffic_through_a_vpn_is_counted_once_in_all() {
        let all = Membership::default().all_of(&known());
        let mut e = Engine::new("b", Vec::new(), false);
        e.step(at(0), &[read("wlan0", 3, 0, 0), read("wg0", 9, 0, 0)]);
        // 1 MB through the tunnel; the Wi-Fi card carries it plus 60 kB of wrapping.
        let s = e.step(
            at(1),
            &[read("wlan0", 3, 1_060_000, 0), read("wg0", 9, 1_000_000, 0)],
        );
        assert_eq!(bytes_in(&s, &Scope::All, &all).rx, 1_060_000);
        assert_eq!(speed(&s, &Scope::All, &all).expect("speed").rx, 1_060_000.0);
        // The tunnel alone can still be watched.
        let vpn = Scope::One("wg0".into());
        assert_eq!(speed(&s, &vpn, &all).expect("speed").rx, 1_000_000.0);
    }

    #[test]
    fn changing_scope_mid_run_gives_no_spike() {
        let all = Membership::default().all_of(&known());
        let mut e = Engine::new("b", Vec::new(), false);
        e.step(
            at(0),
            &[read("wlan0", 3, 5_000_000_000, 0), read("eth0", 2, 10, 0)],
        );
        let s = e.step(
            at(1),
            &[read("wlan0", 3, 5_000_001_000, 0), read("eth0", 2, 20, 0)],
        );
        let one = Scope::One("eth0".into());
        assert_eq!(speed(&s, &Scope::All, &all).expect("speed").rx, 1010.0);
        assert_eq!(speed(&s, &one, &all).expect("speed").rx, 10.0);
        let s = e.step(
            at(2),
            &[read("wlan0", 3, 5_000_002_000, 0), read("eth0", 2, 30, 0)],
        );
        assert_eq!(speed(&s, &Scope::All, &all).expect("speed").rx, 1010.0);
    }

    #[test]
    fn an_interface_that_disappears_leaves_the_others_right() {
        let all = Membership::default().all_of(&known());
        let mut e = Engine::new("b", Vec::new(), false);
        e.step(
            at(0),
            &[read("wlan0", 3, 0, 0), read("eth0", 2, 9_000_000, 0)],
        );
        let s = e.step(at(1), &[read("wlan0", 3, 2000, 500)]);
        let sp = speed(&s, &Scope::All, &all).expect("speed");
        assert_eq!((sp.rx, sp.tx), (2000.0, 500.0));
    }

    #[test]
    fn a_new_interface_counts_in_totals_but_not_in_speed() {
        let all = Membership::default().all_of(&known());
        let mut e = Engine::new("b", Vec::new(), false);
        e.step(at(0), &[read("wlan0", 3, 0, 0)]);
        let s = e.step(
            at(1),
            &[read("wlan0", 3, 100, 0), read("eth0", 2, 70_000, 0)],
        );
        assert_eq!(bytes_in(&s, &Scope::All, &all).rx, 70_100);
        assert_eq!(speed(&s, &Scope::All, &all).expect("speed").rx, 100.0);
    }

    #[test]
    fn speed_is_bytes_over_the_seconds_that_passed() {
        let all = Membership::default().all_of(&known());
        let mut e = Engine::new("b", Vec::new(), false);
        e.step(at(0), &[read("wlan0", 3, 0, 0)]);
        let s = e.step(at(4), &[read("wlan0", 3, 4000, 800)]);
        let sp = speed(&s, &Scope::All, &all).expect("speed");
        assert_eq!((sp.rx, sp.tx), (1000.0, 200.0));
    }

    #[test]
    fn no_speed_on_the_first_reading() {
        let all = Membership::default().all_of(&known());
        let mut e = Engine::new("b", Vec::new(), false);
        let s = e.step(at(0), &[read("wlan0", 3, 10, 10)]);
        assert_eq!(speed(&s, &Scope::All, &all), None);
    }

    #[test]
    fn a_chosen_set_counts_exactly_its_members() {
        let all = Membership::default().all_of(&known());
        let mut e = Engine::new("b", Vec::new(), false);
        e.step(
            at(0),
            &[
                read("wlan0", 3, 0, 0),
                read("eth0", 2, 0, 0),
                read("wg0", 9, 0, 0),
            ],
        );
        let s = e.step(
            at(1),
            &[
                read("wlan0", 3, 1, 0),
                read("eth0", 2, 10, 0),
                read("wg0", 9, 100, 0),
            ],
        );
        let set = Scope::Set(BTreeSet::from(["eth0".to_owned(), "wg0".to_owned()]));
        assert_eq!(speed(&s, &set, &all).expect("speed").rx, 110.0);
    }
}
