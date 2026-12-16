//! The D-Bus contract between the recorder, the top bar and the app:
//! names, paths, member signatures and the API version, from `overview.md`
//! section 4. The introspection files in `data/dbus/` are generated from
//! the tables here (`make dbus`), and a test fails if they differ, so the
//! recorder, the app and the extension all read one description.
//!
//! The "1" in an interface name changes only on a breaking change; inside
//! it, changes are additive and `ApiVersion` counts them.

use crate::scope::Scope;

/// Counts additive changes to `Panel1`. The top bar asks for a new login
/// when the recorder's is higher than its own.
pub const PANEL_API_VERSION: u32 = 1;

/// Counts additive changes to `History1`. 2: `Absent`.
pub const HISTORY_API_VERSION: u32 = 2;

pub const PANEL: &str = "io.github.bhagyajitjagdev.Netglance.Panel1";
pub const HISTORY: &str = "io.github.bhagyajitjagdev.Netglance.History1";

/// The recorder's bus name: the application ID plus `.Recorder` (the app
/// itself owns the bare ID).
pub const BUS_NAME: &str = concat!(env!("NETGLANCE_APP_ID"), ".Recorder");

/// The top bar extension's UUID for this build.
pub fn extension_uuid() -> &'static str {
    if crate::PROFILE == "release" {
        "netglance@bhagyajitjagdev.github.io"
    } else {
        "netglance-devel@bhagyajitjagdev.github.io"
    }
}

/// The recorder's systemd user unit for this build.
pub fn recorder_unit() -> &'static str {
    if crate::PROFILE == "release" {
        "netglance-recorder.service"
    } else {
        "netglance-recorder-devel.service"
    }
}

/// The recorder's object path, from its bus name.
pub fn object_path() -> String {
    format!("/{}", BUS_NAME.replace('.', "/"))
}

/// One argument of a method or signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Arg {
    pub name: &'static str,
    pub signature: &'static str,
    /// For methods: `true` for an argument the method returns.
    pub out: bool,
}

const fn arg(name: &'static str, signature: &'static str) -> Arg {
    Arg {
        name,
        signature,
        out: false,
    }
}

const fn out(name: &'static str, signature: &'static str) -> Arg {
    Arg {
        name,
        signature,
        out: true,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Member {
    /// A read-only property.
    Property {
        name: &'static str,
        signature: &'static str,
    },
    Signal {
        name: &'static str,
        args: &'static [Arg],
    },
    Method {
        name: &'static str,
        args: &'static [Arg],
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interface {
    pub name: &'static str,
    pub members: &'static [Member],
}

/// What the top bar uses.
pub const PANEL_INTERFACE: Interface = Interface {
    name: PANEL,
    members: &[
        Member::Property {
            name: "ApiVersion",
            signature: "u",
        },
        // "both", "down" or "up".
        Member::Property {
            name: "Show",
            signature: "s",
        },
        // "all" or "iface:<name>".
        Member::Property {
            name: "Source",
            signature: "s",
        },
        // "All networks", "Wi-Fi", ...
        Member::Property {
            name: "SourceLabel",
            signature: "s",
        },
        // The widest numbers and every unit of the current family: the bar
        // sizes its slots for these.
        Member::Property {
            name: "NumberSamples",
            signature: "as",
        },
        Member::Property {
            name: "UnitSamples",
            signature: "as",
        },
        // The `card-open-on-hover` setting: the extension has no schema.
        Member::Property {
            name: "OpenOnHover",
            signature: "b",
        },
        // One line for the card when something is wrong, empty otherwise.
        Member::Property {
            name: "Notice",
            signature: "s",
        },
        // Once per interval, already formatted.
        Member::Signal {
            name: "Tick",
            args: &[
                arg("rx_bps", "t"),
                arg("tx_bps", "t"),
                arg("rx_number", "s"),
                arg("rx_unit", "s"),
                arg("tx_number", "s"),
                arg("tx_unit", "s"),
            ],
        },
        // "A bar is showing the speed": the recorder samples at full rate
        // only while one is attached.
        Member::Method {
            name: "Attach",
            args: &[],
        },
        Member::Method {
            name: "Detach",
            args: &[],
        },
        // id, label, detail, kind: the card's network picker. The detail is
        // the second line under the label (the connection, "Not connected").
        Member::Method {
            name: "ListSources",
            args: &[out("sources", "a(ssss)")],
        },
        Member::Method {
            name: "SetSource",
            args: &[arg("id", "s")],
        },
        // Local date, received and sent bytes; seven rows, oldest first.
        Member::Method {
            name: "GetWeek",
            args: &[out("days", "a(stt)")],
        },
        // Everything the card shows, as text and bar heights (0 to 1 of the
        // chart's height), so the extension does no arithmetic. Each day:
        // label ("Thu 10 Dec", "Today"), short label ("Thu"), received text,
        // sent text, received height, sent height; oldest first.
        Member::Method {
            name: "GetCard",
            args: &[
                out("today_rx", "s"),
                out("today_tx", "s"),
                out("days", "a(ssssdd)"),
                out("total_rx", "s"),
                out("total_tx", "s"),
            ],
        },
    ],
};

/// What the app uses.
pub const HISTORY_INTERFACE: Interface = Interface {
    name: HISTORY,
    members: &[
        Member::Property {
            name: "ApiVersion",
            signature: "u",
        },
        // name, kind, label, is up, counted in All.
        Member::Property {
            name: "Interfaces",
            signature: "a(sssbb)",
        },
        // Interfaces the history holds that are not present now (unplugged,
        // or a VPN that is off): name, kind, label, counted in All, last seen
        // (UTC seconds).
        Member::Property {
            name: "Absent",
            signature: "a(sssbx)",
        },
        // One of the `Health` keys.
        Member::Property {
            name: "Health",
            signature: "s",
        },
        // After each write, with the local day written.
        Member::Signal {
            name: "HistoryChanged",
            args: &[arg("local_day", "s")],
        },
        Member::Method {
            name: "GetDaily",
            args: &[arg("scope", "s"), arg("days", "u"), out("rows", "a(stt)")],
        },
        Member::Method {
            name: "GetTotals",
            args: &[
                arg("scope", "s"),
                arg("from_utc", "x"),
                arg("to_utc", "x"),
                out("rx", "t"),
                out("tx", "t"),
            ],
        },
        // step: "5min", "hour", "day" or "month".
        Member::Method {
            name: "GetSeries",
            args: &[
                arg("scope", "s"),
                arg("from_utc", "x"),
                arg("to_utc", "x"),
                arg("step", "s"),
                out("points", "a(xtt)"),
            ],
        },
        // time in ms, received and sent bytes per second, from the live buffer.
        Member::Method {
            name: "GetRecent",
            args: &[arg("seconds", "u"), out("points", "a(ttt)")],
        },
        Member::Method {
            name: "ClearHistory",
            args: &[arg("scope", "s"), arg("before_utc", "x")],
        },
    ],
};

pub const INTERFACES: [Interface; 2] = [PANEL_INTERFACE, HISTORY_INTERFACE];

/// The state the recorder reports in `History1.Health`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    Ok,
    /// The history cannot be written: the folder is read-only.
    ReadOnly,
    DiskFull,
    /// The history file is damaged.
    Damaged,
    /// The history was written by a newer Netglance.
    NewerHistory,
    /// The clock looks wrong; bytes are held until it is right.
    ClockUnsynced,
    /// Writing failed for another reason; the journal says which.
    WriteFailed,
}

impl Health {
    pub fn key(self) -> &'static str {
        match self {
            Health::Ok => "ok",
            Health::ReadOnly => "read-only",
            Health::DiskFull => "disk-full",
            Health::Damaged => "damaged",
            Health::NewerHistory => "newer-history",
            Health::ClockUnsynced => "clock-unsynced",
            Health::WriteFailed => "write-failed",
        }
    }

    /// The line the card and the app show; empty when all is well.
    pub fn notice(self) -> &'static str {
        match self {
            Health::Ok => "",
            Health::ReadOnly => {
                "History cannot be saved because its folder cannot be written. Speeds still work."
            }
            Health::DiskFull => {
                "History cannot be saved because the disk is full. Speeds still work."
            }
            Health::Damaged => {
                "History cannot be saved because its file is damaged. Speeds still work."
            }
            Health::NewerHistory => {
                "History cannot be saved because a newer Netglance wrote it. Speeds still work."
            }
            Health::ClockUnsynced => {
                "Usage waits to be saved until the clock is right. Speeds still work."
            }
            Health::WriteFailed => "History cannot be saved right now. Speeds still work.",
        }
    }
}

/// Reads a scope string: `all` or `iface:<name>`. (`net:<uuid>` is reserved
/// for per-network views, not in version 1.)
pub fn parse_scope(text: &str) -> Option<Scope> {
    match text {
        "all" => Some(Scope::All),
        _ => text
            .strip_prefix("iface:")
            .filter(|name| !name.is_empty())
            .map(|name| Scope::One(name.to_owned())),
    }
}

/// The scope string for a scope with one interface or all of them.
pub fn scope_text(scope: &Scope) -> Option<String> {
    match scope {
        Scope::All => Some("all".to_owned()),
        Scope::One(name) => Some(format!("iface:{name}")),
        Scope::Set(_) => None,
    }
}

/// The introspection XML for one interface.
pub fn introspection(iface: &Interface) -> String {
    let mut xml = String::from(
        "<!DOCTYPE node PUBLIC \"-//freedesktop//DTD D-BUS Object Introspection 1.0//EN\"\n \
         \"http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd\">\n\
         <!-- Generated by `make dbus` from crates/core/src/contract.rs. Do not edit by hand. -->\n\
         <node>\n",
    );
    xml.push_str(&format!("  <interface name=\"{}\">\n", iface.name));
    for m in iface.members {
        match m {
            Member::Property { name, signature } => xml.push_str(&format!(
                "    <property name=\"{name}\" type=\"{signature}\" access=\"read\"/>\n"
            )),
            Member::Signal { name, args } | Member::Method { name, args } => {
                let tag = if matches!(m, Member::Signal { .. }) {
                    "signal"
                } else {
                    "method"
                };
                if args.is_empty() {
                    xml.push_str(&format!("    <{tag} name=\"{name}\"/>\n"));
                    continue;
                }
                xml.push_str(&format!("    <{tag} name=\"{name}\">\n"));
                for a in *args {
                    let direction = match (tag, a.out) {
                        ("method", true) => " direction=\"out\"",
                        ("method", false) => " direction=\"in\"",
                        _ => "",
                    };
                    xml.push_str(&format!(
                        "      <arg name=\"{}\" type=\"{}\"{direction}/>\n",
                        a.name, a.signature
                    ));
                }
                xml.push_str(&format!("    </{tag}>\n"));
            }
        }
    }
    xml.push_str("  </interface>\n</node>\n");
    xml
}

/// The file name in `data/dbus/` for an interface.
pub fn file_name(iface: &Interface) -> String {
    format!("{}.xml", iface.name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checked_in_descriptions_are_the_generated_ones() {
        let files = [
            (
                PANEL_INTERFACE,
                include_str!("../../../data/dbus/io.github.bhagyajitjagdev.Netglance.Panel1.xml"),
            ),
            (
                HISTORY_INTERFACE,
                include_str!("../../../data/dbus/io.github.bhagyajitjagdev.Netglance.History1.xml"),
            ),
        ];
        for (iface, checked_in) in files {
            assert_eq!(
                checked_in,
                introspection(&iface),
                "{} is out of date: run `make dbus`",
                file_name(&iface)
            );
        }
    }

    #[test]
    fn names_follow_the_build() {
        assert_eq!(BUS_NAME, format!("{}.Recorder", crate::APP_ID));
        assert_eq!(object_path(), format!("/{}", BUS_NAME.replace('.', "/")));
        assert!(object_path().ends_with("/Recorder"));
    }

    #[test]
    fn interface_names_do_not_follow_the_build() {
        assert!(!PANEL.contains("Devel") && !HISTORY.contains("Devel"));
    }

    #[test]
    fn member_names_are_unique_within_an_interface() {
        for iface in INTERFACES {
            let mut seen = std::collections::BTreeSet::new();
            for m in iface.members {
                let name = match m {
                    Member::Property { name, .. }
                    | Member::Signal { name, .. }
                    | Member::Method { name, .. } => name,
                };
                assert!(seen.insert(name), "{} has {name} twice", iface.name);
            }
        }
    }

    #[test]
    fn both_interfaces_report_their_version() {
        for iface in INTERFACES {
            assert!(iface.members.contains(&Member::Property {
                name: "ApiVersion",
                signature: "u"
            }));
        }
    }

    #[test]
    fn scopes_parse_and_print() {
        assert_eq!(parse_scope("all"), Some(Scope::All));
        assert_eq!(
            parse_scope("iface:wlp0s20f3"),
            Some(Scope::One("wlp0s20f3".into()))
        );
        assert_eq!(parse_scope("iface:"), None);
        assert_eq!(parse_scope("net:1234"), None);
        assert_eq!(parse_scope("everything"), None);
        for s in [Scope::All, Scope::One("eth0".into())] {
            assert_eq!(parse_scope(&scope_text(&s).expect("text")), Some(s));
        }
    }

    #[test]
    fn health_keys_are_distinct() {
        let all = [
            Health::Ok,
            Health::ReadOnly,
            Health::DiskFull,
            Health::Damaged,
            Health::NewerHistory,
            Health::ClockUnsynced,
            Health::WriteFailed,
        ];
        let keys: std::collections::BTreeSet<_> = all.iter().map(|h| h.key()).collect();
        assert_eq!(keys.len(), all.len());
        // Only Ok is silent; every problem says that speeds still work.
        for h in all {
            assert_eq!(h.notice().is_empty(), h == Health::Ok, "{h:?}");
            if h != Health::Ok {
                assert!(h.notice().ends_with("Speeds still work."), "{h:?}");
            }
        }
        // The mockup's wording for a full disk.
        assert_eq!(
            Health::DiskFull.notice(),
            "History cannot be saved because the disk is full. Speeds still work."
        );
    }
}
