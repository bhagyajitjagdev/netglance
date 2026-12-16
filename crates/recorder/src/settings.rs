//! The recorder's side of the settings: the keys of `data/netglance.gschema.xml.in`
//! (generated from `netglance_core::settings`) read into plain values. The
//! settings object lives on the main thread; other threads write the
//! `source` key through `write_source`, which hands the work to it.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use gio::glib;
use gio::prelude::*;
use netglance_core::contract;
use netglance_core::scope::{Membership, Scope};
use netglance_core::settings as keys;
use netglance_core::units::Family;

use crate::live::{Display, Show, Unit};

/// Everything the recorder takes from the settings.
#[derive(Debug, Clone, PartialEq)]
pub struct Values {
    pub display: Display,
    pub source: Scope,
    pub membership: Membership,
    pub interval: Duration,
    pub commit_every: Duration,
    /// Days of 5-minute detail to keep; -1 keeps it for ever.
    pub retention_days: i32,
    pub record_names: bool,
    /// The card opens on hover as well as on click.
    pub open_on_hover: bool,
}

impl Default for Values {
    /// The schema's defaults, for when no schema is installed.
    fn default() -> Self {
        Self {
            display: Display::default(),
            source: Scope::All,
            membership: Membership::default(),
            interval: Duration::from_millis(1000),
            commit_every: Duration::from_secs(60),
            retention_days: 400,
            record_names: true,
            open_on_hover: true,
        }
    }
}

/// The settings, or `None` when the schema is not installed (GLib would
/// abort the process on a missing schema, so it is looked up first).
pub fn open() -> Option<gio::Settings> {
    let schema = gio::SettingsSchemaSource::default()?.lookup(netglance_core::APP_ID, true)?;
    Some(gio::Settings::new_full(
        &schema,
        None::<&gio::SettingsBackend>,
        None,
    ))
}

/// Reads every key.
pub fn read(settings: &gio::Settings) -> Values {
    let mut values = Values::default();
    for key in keys::KEYS {
        read_key(settings, key.name, &mut values);
    }
    values
}

/// Reads one key into `values`; unknown keys and odd values are ignored.
pub fn read_key(settings: &gio::Settings, key: &str, values: &mut Values) {
    match key {
        keys::SHOW => {
            if let Some(show) = Show::from_key(&settings.string(key)) {
                values.display.show = show;
            }
        }
        keys::UNIT_FAMILY => {
            if let Some(family) = Family::from_key(&settings.string(key)) {
                values.display.family = family;
            }
        }
        keys::UNIT => {
            if let Some(unit) = Unit::from_key(&settings.string(key)) {
                values.display.unit = unit;
            }
        }
        keys::SOURCE => {
            values.source = contract::parse_scope(&settings.string(key)).unwrap_or(Scope::All);
        }
        keys::COUNTED_IN_ALL => {
            let map = settings
                .value(key)
                .get::<HashMap<String, bool>>()
                .unwrap_or_default();
            values.membership = Membership {
                overrides: map.into_iter().collect::<BTreeMap<_, _>>(),
            };
        }
        keys::UPDATE_INTERVAL_MS => {
            values.interval = Duration::from_millis(u64::from(settings.uint(key).clamp(500, 5000)));
        }
        keys::COMMIT_INTERVAL_S => {
            values.commit_every = Duration::from_secs(u64::from(settings.uint(key).clamp(10, 600)));
        }
        keys::DETAIL_RETENTION_DAYS => values.retention_days = settings.int(key),
        keys::RECORD_NETWORK_NAMES => values.record_names = settings.boolean(key),
        keys::CARD_OPEN_ON_HOVER => values.open_on_hover = settings.boolean(key),
        _ => {}
    }
}

thread_local! {
    /// The settings object, on the main thread only.
    static SETTINGS: RefCell<Option<gio::Settings>> = const { RefCell::new(None) };
}

/// Makes `settings` the one `write_source` writes to. Call on the main thread.
pub fn keep(settings: &gio::Settings) {
    SETTINGS.with(|s| *s.borrow_mut() = Some(settings.clone()));
}

/// Writes the `source` key from any thread; the main loop does the write.
pub fn write_source(id: String) {
    glib::MainContext::default().invoke(move || {
        SETTINGS.with(|s| {
            if let Some(settings) = s.borrow().as_ref()
                && let Err(e) = settings.set_string(keys::SOURCE, &id)
            {
                crate::log::warning(&format!("cannot save the chosen network: {e}"));
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::process::Command;

    /// The schema compiled into a scratch folder, read with a memory backend.
    struct Compiled(PathBuf);

    impl Compiled {
        fn new() -> Self {
            static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "netglance-schema-{}-{}",
                std::process::id(),
                N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).expect("dir");
            let xml = include_str!("../../../data/netglance.gschema.xml.in")
                .replace("@APP_ID@", netglance_core::APP_ID)
                .replace(
                    "@SCHEMA_PATH@",
                    "/io/github/bhagyajitjagdev/Netglance/Test/",
                );
            std::fs::write(
                dir.join(format!("{}.gschema.xml", netglance_core::APP_ID)),
                xml,
            )
            .expect("schema");
            let status = Command::new("glib-compile-schemas")
                .arg("--strict")
                .arg(&dir)
                .status()
                .expect("glib-compile-schemas");
            assert!(status.success());
            Compiled(dir)
        }

        fn settings(&self) -> gio::Settings {
            let source =
                gio::SettingsSchemaSource::from_directory(&self.0, None, true).expect("source");
            let schema = source
                .lookup(netglance_core::APP_ID, false)
                .expect("schema");
            let backend = gio::memory_settings_backend_new();
            gio::Settings::new_full(&schema, Some(&backend), None)
        }
    }

    impl Drop for Compiled {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn the_defaults_match_the_schema() {
        let compiled = Compiled::new();
        assert_eq!(read(&compiled.settings()), Values::default());
    }

    #[test]
    fn every_key_is_read() {
        let compiled = Compiled::new();
        let s = compiled.settings();
        s.set_string(keys::SHOW, "down").expect("show");
        s.set_string(keys::UNIT_FAMILY, "bits").expect("family");
        s.set_string(keys::UNIT, "mega").expect("unit");
        s.set_string(keys::SOURCE, "iface:wlp0s20f3")
            .expect("source");
        s.set_uint(keys::UPDATE_INTERVAL_MS, 500).expect("interval");
        s.set_uint(keys::COMMIT_INTERVAL_S, 30).expect("commit");
        s.set_int(keys::DETAIL_RETENTION_DAYS, -1)
            .expect("retention");
        s.set_boolean(keys::RECORD_NETWORK_NAMES, false)
            .expect("names");
        s.set_boolean(keys::CARD_OPEN_ON_HOVER, false)
            .expect("hover");
        let map: HashMap<String, bool> =
            HashMap::from([("wg0".to_owned(), true), ("enp7s0f1".to_owned(), false)]);
        s.set_value(keys::COUNTED_IN_ALL, &map.to_variant())
            .expect("counted");
        let v = read(&s);
        assert_eq!(
            v.display,
            Display {
                show: Show::Down,
                family: Family::Bits,
                unit: Unit::Fixed(1)
            }
        );
        assert_eq!(v.source, Scope::One("wlp0s20f3".into()));
        assert_eq!(v.interval, Duration::from_millis(500));
        assert_eq!(v.commit_every, Duration::from_secs(30));
        assert_eq!(v.retention_days, -1);
        assert!(!v.record_names);
        assert!(!v.open_on_hover);
        assert_eq!(v.membership.overrides.get("wg0"), Some(&true));
        assert_eq!(v.membership.overrides.get("enp7s0f1"), Some(&false));
    }

    #[test]
    fn a_source_that_does_not_parse_means_all() {
        let compiled = Compiled::new();
        let s = compiled.settings();
        s.set_string(keys::SOURCE, "net:whatever").expect("source");
        assert_eq!(read(&s).source, Scope::All);
    }
}
