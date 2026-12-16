//! Every setting, in one table. The GSettings schema is generated from it
//! (`make schema`), and a test fails if the checked-in schema differs.
//!
//! The app's Preferences writes these; the recorder reads them and applies
//! the display keys by changing the text it sends to the top bar. The
//! extension has no schema of its own. Evidence: storage 2.8, checklist
//! section 2.

/// What values a key takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A string, one of these values.
    Choice(&'static [&'static str]),
    /// Any string.
    Text,
    Bool,
    /// An unsigned whole number in a range.
    Unsigned {
        min: u32,
        max: u32,
    },
    /// A whole number in a range.
    Signed {
        min: i32,
        max: i32,
    },
    /// Interface name to on or off.
    Switches,
}

impl Kind {
    /// The GVariant type string.
    pub fn signature(self) -> &'static str {
        match self {
            Kind::Choice(_) | Kind::Text => "s",
            Kind::Bool => "b",
            Kind::Unsigned { .. } => "u",
            Kind::Signed { .. } => "i",
            Kind::Switches => "a{sb}",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    pub name: &'static str,
    pub kind: Kind,
    /// The default, in GVariant text form.
    pub default: &'static str,
    pub summary: &'static str,
    pub description: &'static str,
}

pub const SHOW: &str = "show";
pub const SOURCE: &str = "source";
pub const UNIT_FAMILY: &str = "unit-family";
pub const UNIT: &str = "unit";
pub const UPDATE_INTERVAL_MS: &str = "update-interval-ms";
pub const CARD_OPEN_ON_HOVER: &str = "card-open-on-hover";
pub const COMMIT_INTERVAL_S: &str = "commit-interval-s";
pub const DETAIL_RETENTION_DAYS: &str = "detail-retention-days";
pub const RECORD_NETWORK_NAMES: &str = "record-network-names";
pub const COUNTED_IN_ALL: &str = "counted-in-all";

/// Every key, in the order the schema lists them.
pub const KEYS: &[Key] = &[
    Key {
        name: SHOW,
        kind: Kind::Choice(&["both", "down", "up"]),
        default: "'both'",
        summary: "Speeds shown in the top bar",
        description: "Download and upload, download only, or upload only.",
    },
    Key {
        name: SOURCE,
        kind: Kind::Text,
        default: "'all'",
        summary: "Network shown in the top bar",
        description: "“all” for all networks, or “iface:” followed by an interface name.",
    },
    Key {
        name: UNIT_FAMILY,
        kind: Kind::Choice(&["bytes", "binary-bytes", "bits"]),
        default: "'bytes'",
        summary: "Units for speeds",
        description: "Bytes counted in thousands (kB/s), bytes counted in 1024s (KiB/s), or bits (kbit/s).",
    },
    Key {
        name: UNIT,
        kind: Kind::Choice(&["auto", "kilo", "mega", "giga"]),
        default: "'auto'",
        summary: "Unit for speeds",
        description: "Automatic picks the unit that fits the speed; the others keep one unit of the chosen family.",
    },
    Key {
        name: UPDATE_INTERVAL_MS,
        kind: Kind::Unsigned {
            min: 500,
            max: 5000,
        },
        default: "1000",
        summary: "Time between speed updates, in milliseconds",
        description: "Under one second some network cards report uneven speeds.",
    },
    Key {
        name: CARD_OPEN_ON_HOVER,
        kind: Kind::Bool,
        default: "true",
        summary: "Open the card on hover",
        description: "Resting the pointer on the speeds opens the card; a click always opens it and keeps it open.",
    },
    Key {
        name: COMMIT_INTERVAL_S,
        kind: Kind::Unsigned { min: 10, max: 600 },
        default: "60",
        summary: "Seconds between writes to the history",
        description: "A power cut loses at most this much. The history is also written before sleep and shutdown.",
    },
    Key {
        name: DETAIL_RETENTION_DAYS,
        kind: Kind::Signed { min: -1, max: 3650 },
        default: "400",
        summary: "Days of 5-minute detail to keep",
        description: "Daily totals are kept for ever; -1 keeps the detail for ever too.",
    },
    Key {
        name: RECORD_NETWORK_NAMES,
        kind: Kind::Bool,
        default: "true",
        summary: "Store network names",
        description: "Names such as a Wi-Fi network’s are kept in the history on this computer only.",
    },
    Key {
        name: COUNTED_IN_ALL,
        kind: Kind::Switches,
        default: "@a{sb} {}",
        summary: "Networks counted in All",
        description: "Interface names switched on or off for “All networks”. Physical devices are counted unless switched off; tunnels are not counted unless switched on.",
    },
];

/// The key with this name.
pub fn key(name: &str) -> Option<&'static Key> {
    KEYS.iter().find(|k| k.name == name)
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The schema template (`data/netglance.gschema.xml.in`); the Makefile fills
/// in `@APP_ID@` and `@SCHEMA_PATH@` for each build.
pub fn schema_template() -> String {
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!-- Generated by `make schema` from crates/core/src/settings.rs. Do not edit by hand. -->\n\
         <schemalist>\n  <schema id=\"@APP_ID@\" path=\"@SCHEMA_PATH@\">\n",
    );
    for k in KEYS {
        xml.push_str(&format!(
            "    <key name=\"{}\" type=\"{}\">\n",
            k.name,
            k.kind.signature()
        ));
        match k.kind {
            Kind::Choice(values) => {
                xml.push_str("      <choices>\n");
                for v in values {
                    xml.push_str(&format!("        <choice value=\"{v}\"/>\n"));
                }
                xml.push_str("      </choices>\n");
            }
            Kind::Unsigned { min, max } => {
                xml.push_str(&format!("      <range min=\"{min}\" max=\"{max}\"/>\n"));
            }
            Kind::Signed { min, max } => {
                xml.push_str(&format!("      <range min=\"{min}\" max=\"{max}\"/>\n"));
            }
            Kind::Text | Kind::Bool | Kind::Switches => {}
        }
        xml.push_str(&format!("      <default>{}</default>\n", escape(k.default)));
        xml.push_str(&format!("      <summary>{}</summary>\n", escape(k.summary)));
        xml.push_str(&format!(
            "      <description>{}</description>\n",
            escape(k.description)
        ));
        xml.push_str("    </key>\n");
    }
    xml.push_str("  </schema>\n</schemalist>\n");
    xml
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checked_in_schema_is_the_generated_one() {
        let checked_in = include_str!("../../../data/netglance.gschema.xml.in");
        assert_eq!(
            checked_in,
            schema_template(),
            "data/netglance.gschema.xml.in is out of date: run `make schema`"
        );
    }

    #[test]
    fn names_are_unique_and_lowercase_with_dashes() {
        let mut seen = std::collections::BTreeSet::new();
        for k in KEYS {
            assert!(seen.insert(k.name), "{} twice", k.name);
            assert!(
                k.name.chars().all(|c| c.is_ascii_lowercase() || c == '-'),
                "{}",
                k.name
            );
        }
    }

    #[test]
    fn defaults_are_allowed_values() {
        for k in KEYS {
            match k.kind {
                Kind::Choice(values) => {
                    let unquoted = k.default.trim_matches('\'');
                    assert!(values.contains(&unquoted), "{}: {}", k.name, k.default);
                }
                Kind::Unsigned { min, max } => {
                    let v: u32 = k.default.parse().expect("number");
                    assert!((min..=max).contains(&v), "{}", k.name);
                }
                Kind::Signed { min, max } => {
                    let v: i32 = k.default.parse().expect("number");
                    assert!((min..=max).contains(&v), "{}", k.name);
                }
                Kind::Bool => assert!(["true", "false"].contains(&k.default)),
                Kind::Text => assert!(k.default.starts_with('\'') && k.default.ends_with('\'')),
                Kind::Switches => assert!(k.default.contains("{}")),
            }
        }
    }

    #[test]
    fn the_unit_families_match_the_formatter() {
        let Some(Key {
            kind: Kind::Choice(values),
            ..
        }) = key(UNIT_FAMILY)
        else {
            panic!("unit-family is a choice");
        };
        for v in *values {
            assert!(crate::units::Family::from_key(v).is_some(), "{v}");
        }
    }

    #[test]
    fn the_agreed_defaults() {
        let default = |name: &str| key(name).expect("key").default;
        assert_eq!(default(SHOW), "'both'");
        assert_eq!(default(UNIT_FAMILY), "'bytes'");
        assert_eq!(default(UNIT), "'auto'");
        assert_eq!(default(UPDATE_INTERVAL_MS), "1000");
        assert_eq!(default(CARD_OPEN_ON_HOVER), "true");
        assert_eq!(default(COMMIT_INTERVAL_S), "60");
        assert_eq!(default(DETAIL_RETENTION_DAYS), "400");
        assert_eq!(default(RECORD_NETWORK_NAMES), "true");
    }
}
