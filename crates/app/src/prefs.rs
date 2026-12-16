//! Preferences: an `AdwPreferencesDialog` bound to the settings, applied at
//! once. Pages, rows and wording: the "Preferences and dialogs" section of
//! `ui-mockup.html`. The recorder follows every key while it runs (task 2.6),
//! so the top bar changes within one interval.

use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use netglance_core::settings as keys;
use netglance_core::units::{self, AutoUnit, Family};

use crate::source::{Background, DataSource, Scope};

/// The settings, or `None` when the schema is not installed (GLib would
/// abort on a missing schema, so it is looked up first).
pub fn settings() -> Option<gio::Settings> {
    let schema = gio::SettingsSchemaSource::default()?.lookup(netglance_core::APP_ID, true)?;
    Some(gio::Settings::new_full(
        &schema,
        None::<&gio::SettingsBackend>,
        None,
    ))
}

/// A combo row for a string key with fixed values. Follows the key both ways.
fn choice(
    settings: Option<&gio::Settings>,
    key: &'static str,
    title: &str,
    subtitle: &str,
    values: &'static [(&'static str, &'static str)],
) -> adw::ComboRow {
    let names: Vec<&str> = values.iter().map(|v| v.1).collect();
    let row = adw::ComboRow::builder()
        .title(title)
        .model(&gtk::StringList::new(&names))
        .build();
    if !subtitle.is_empty() {
        row.set_subtitle(subtitle);
    }
    let Some(settings) = settings else {
        row.set_sensitive(false);
        return row;
    };
    let show = {
        let row = row.downgrade();
        move |s: &gio::Settings| {
            let v = s.string(key);
            if let (Some(row), Some(i)) = (row.upgrade(), values.iter().position(|x| x.0 == v)) {
                row.set_selected(i as u32);
            }
        }
    };
    settings.connect_changed(Some(key), move |s, _| show(s));
    // Read after connecting: GSettings reports changes to keys read since.
    let v = settings.string(key);
    if let Some(i) = values.iter().position(|x| x.0 == v) {
        row.set_selected(i as u32);
    }
    row.connect_selected_notify({
        let settings = settings.clone();
        move |row| {
            if let Some((value, _)) = values.get(row.selected() as usize)
                && settings.string(key) != *value
            {
                let _ = settings.set_string(key, value);
            }
        }
    });
    row
}

/// A combo row for a number key with fixed values.
fn number(
    settings: Option<&gio::Settings>,
    key: &'static str,
    title: &str,
    subtitle: &str,
    values: &'static [(i64, &'static str)],
) -> adw::ComboRow {
    let names: Vec<&str> = values.iter().map(|v| v.1).collect();
    let row = adw::ComboRow::builder()
        .title(title)
        .subtitle(subtitle)
        .model(&gtk::StringList::new(&names))
        .build();
    let Some(settings) = settings else {
        row.set_sensitive(false);
        return row;
    };
    let read = |s: &gio::Settings| -> i64 {
        let v = s.value(key);
        v.get::<u32>()
            .map(i64::from)
            .or_else(|| v.get::<i32>().map(i64::from))
            .unwrap_or(0)
    };
    let nearest = move |v: i64| {
        values
            .iter()
            .enumerate()
            .min_by_key(|(_, x)| (x.0 - v).abs())
            .map(|(i, _)| i as u32)
            .unwrap_or(0)
    };
    settings.connect_changed(Some(key), {
        let row = row.downgrade();
        move |s, _| {
            if let Some(row) = row.upgrade() {
                row.set_selected(nearest(read(s)));
            }
        }
    });
    row.set_selected(nearest(read(settings)));
    row.connect_selected_notify({
        let settings = settings.clone();
        move |row| {
            if let Some((value, _)) = values.get(row.selected() as usize)
                && read(&settings) != *value
            {
                let variant = match settings.value(key).type_().as_str() {
                    "u" => u32::try_from(*value).unwrap_or(0).to_variant(),
                    _ => i32::try_from(*value).unwrap_or(0).to_variant(),
                };
                let _ = settings.set_value(key, &variant);
            }
        }
    });
    row
}

/// A switch row bound to a boolean key.
fn switch(
    settings: Option<&gio::Settings>,
    key: &'static str,
    title: &str,
    subtitle: &str,
) -> adw::SwitchRow {
    let row = adw::SwitchRow::builder()
        .title(title)
        .subtitle(subtitle)
        .build();
    match settings {
        Some(s) => s.bind(key, &row, "active").build(),
        None => row.set_sensitive(false),
    }
    row
}

/// The bar's text as it will look: the live speed, or a sample, formatted
/// as the recorder formats it for these settings.
pub fn preview_text(settings: Option<&gio::Settings>, rx: f64, tx: f64) -> (String, String) {
    let get = |key| {
        settings
            .map(|s| s.string(key).to_string())
            .unwrap_or_default()
    };
    let family = Family::from_key(&get(keys::UNIT_FAMILY)).unwrap_or(Family::Bytes);
    let level = match get(keys::UNIT).as_str() {
        "kilo" => Some(0),
        "mega" => Some(1),
        "giga" => Some(2),
        _ => None,
    };
    let text = |v: f64| {
        let (n, u) = match level {
            Some(level) => units::fixed(v, family, level),
            None => AutoUnit::new().format(v, family, 1.0),
        };
        format!("{n} {u}")
    };
    let show = get(keys::SHOW);
    let down = if show == "up" {
        String::new()
    } else {
        format!("↓ {}", text(rx))
    };
    let up = if show == "down" {
        String::new()
    } else {
        format!("↑ {}", text(tx))
    };
    (down, up)
}

/// "Recording now, since Tuesday 14:10".
fn since_text(since: i64, source: &dyn DataSource) -> String {
    let tz = source.tz();
    let Ok(t) = jiff::Timestamp::from_second(since) else {
        return "Recording now".into();
    };
    let z = t.to_zoned_datetime(tz);
    let today = source.today();
    let days = (today - z.date()).get_days();
    let when = if days == 0 {
        z.strftime("%H:%M").to_string()
    } else if (1..7).contains(&days) {
        z.strftime("%A %H:%M").to_string()
    } else {
        z.strftime("%-d %B").to_string()
    };
    format!("Recording now, since {when}")
}

fn background_row(source: Rc<dyn DataSource>) -> adw::SwitchRow {
    let row = adw::SwitchRow::builder()
        .title("Record in Background")
        .subtitle("…")
        .build();
    let show = {
        let row = row.downgrade();
        let source = source.clone();
        move |b: Result<Background, String>| {
            let Some(row) = row.upgrade() else { return };
            match b {
                Ok(b) => {
                    row.set_sensitive(true);
                    row.set_active(b.enabled);
                    row.set_subtitle(&match (b.running, b.since) {
                        (true, Some(since)) => since_text(since, source.as_ref()),
                        (true, None) => "Recording now".into(),
                        (false, _) if b.enabled => "Starts at the next login".into(),
                        (false, _) => "Not recording".into(),
                    });
                }
                Err(_) => {
                    row.set_sensitive(false);
                    row.set_subtitle("Unavailable without systemd");
                }
            }
        }
    };
    let ask = source.background();
    glib::spawn_future_local({
        let show = show.clone();
        async move { show(ask.await) }
    });
    row.connect_active_notify(move |row| {
        let on = row.is_active();
        let change = source.set_background(on);
        let ask = {
            let source = source.clone();
            move || source.background()
        };
        let show = show.clone();
        glib::spawn_future_local(async move {
            let _ = change.await;
            show(ask().await);
        });
    });
    row
}

/// "Wi-Fi and Ethernet".
fn members(scopes: &[Scope]) -> String {
    let names: Vec<&str> = scopes
        .iter()
        .filter(|s| s.id != "all" && s.in_all)
        .map(|s| s.name.as_str())
        .collect();
    match names.as_slice() {
        [] => "None".into(),
        [one] => (*one).into(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// The subpage: one switch per device and per tunnel, present or not.
fn networks_page(
    settings: Option<&gio::Settings>,
    scopes: &[Scope],
    source: &dyn DataSource,
) -> adw::NavigationPage {
    let page = adw::PreferencesPage::new();
    let devices = adw::PreferencesGroup::builder().title("Devices").build();
    let tunnels = adw::PreferencesGroup::builder()
        .title("Tunnels")
        .description("A tunnel carries traffic that also crosses a device above. Counting both would add the same bytes twice.")
        .build();
    let device_name = scopes
        .iter()
        .find(|s| s.id != "all" && !s.tunnel && s.in_all)
        .map(|s| s.name.clone());
    for s in scopes.iter().filter(|s| s.id != "all") {
        let subtitle = if let (false, Some(t)) = (s.connected, s.last_seen) {
            crate::model::last_seen(t, source.today(), &source.tz(), true)
        } else if s.tunnel {
            match &device_name {
                Some(d) => format!("{}. Its traffic is already counted on {d}", s.iface),
                None => s.iface.clone(),
            }
        } else {
            s.iface.clone()
        };
        let row = adw::SwitchRow::builder()
            .title(&s.name)
            .subtitle(subtitle)
            .active(s.in_all)
            .build();
        match settings {
            Some(settings) => {
                let name = s.iface.clone();
                let settings = settings.clone();
                row.connect_active_notify(move |row| {
                    let mut map: HashMap<String, bool> = settings
                        .value(keys::COUNTED_IN_ALL)
                        .get()
                        .unwrap_or_default();
                    map.insert(name.clone(), row.is_active());
                    let _ = settings.set_value(keys::COUNTED_IN_ALL, &map.to_variant());
                });
            }
            None => row.set_sensitive(false),
        }
        if s.tunnel {
            tunnels.add(&row)
        } else {
            devices.add(&row)
        }
    }
    page.add(&devices);
    if scopes.iter().any(|s| s.tunnel) {
        page.add(&tunnels);
    }
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&page));
    adw::NavigationPage::builder()
        .title("Networks Counted in All")
        .child(&view)
        .build()
}

/// Opens the "Networks Counted in All" subpage, once the networks are known.
pub fn push_networks(dialog: &adw::PreferencesDialog, source: Rc<dyn DataSource>) {
    let scopes = source.scopes();
    let dialog = dialog.downgrade();
    glib::spawn_future_local(async move {
        if let (Ok(scopes), Some(dialog)) = (scopes.await, dialog.upgrade()) {
            dialog.push_subpage(&networks_page(
                settings().as_ref(),
                &scopes,
                source.as_ref(),
            ));
        }
    });
}

/// "2.4 MB".
fn size_text(size: Option<u64>) -> String {
    size.map_or_else(|| "–".into(), units::total)
}

/// Opens the preferences over a window, on a page ("top-bar" or "history").
pub fn present(
    parent: &impl IsA<gtk::Widget>,
    source: Rc<dyn DataSource>,
    page_name: &str,
) -> adw::PreferencesDialog {
    let settings = settings();
    let s = settings.as_ref();
    let dialog = adw::PreferencesDialog::new();
    dialog.set_search_enabled(false);

    // Top Bar.
    let bar = adw::PreferencesPage::builder()
        .name("top-bar")
        .title("Top Bar")
        .icon_name("network-transmit-receive-symbolic")
        .build();
    let preview = adw::PreferencesGroup::builder().title("Preview").build();
    let pill = gtk::Box::builder()
        .spacing(14)
        .halign(gtk::Align::Start)
        .build();
    pill.add_css_class("netglance-preview");
    let down = gtk::Label::new(None);
    let up = gtk::Label::new(None);
    pill.append(&down);
    pill.append(&up);
    preview.add(&pill);
    let refresh = {
        let (down, up, source) = (down.downgrade(), up.downgrade(), source.clone());
        let settings = settings.clone();
        move || {
            let (rx, tx) = source.live().map_or((1_234_567.0, 45_600.0), |l| {
                (l.rx_bps as f64, l.tx_bps as f64)
            });
            let (d, u) = preview_text(settings.as_ref(), rx, tx);
            if let (Some(down), Some(up)) = (down.upgrade(), up.upgrade()) {
                down.set_visible(!d.is_empty());
                up.set_visible(!u.is_empty());
                down.set_label(&d);
                up.set_label(&u);
            }
        }
    };
    refresh();
    if let Some(settings) = s {
        let refresh = refresh.clone();
        settings.connect_changed(None, move |_, _| refresh());
    }
    let display = adw::PreferencesGroup::builder().title("Display").build();
    display.add(&choice(
        s,
        keys::SHOW,
        "Show",
        "",
        &[
            ("both", "Download and Upload"),
            ("down", "Download Only"),
            ("up", "Upload Only"),
        ],
    ));
    let network = adw::ComboRow::builder()
        .title("Network")
        .subtitle("The card in the top bar can change this too")
        .build();
    display.add(&network);
    display.add(&switch(
        s,
        keys::CARD_OPEN_ON_HOVER,
        "Open the Card on Hover",
        "A click always opens it and keeps it open",
    ));
    let unit_group = adw::PreferencesGroup::builder().title("Units").build();
    unit_group.add(&choice(
        s,
        keys::UNIT_FAMILY,
        "Units",
        "",
        &[
            ("bytes", "Bytes, kB and MB"),
            ("binary-bytes", "Bytes, KiB and MiB"),
            ("bits", "Bits, kbit and Mbit"),
        ],
    ));
    let unit = adw::ComboRow::builder()
        .title("Unit")
        .subtitle("Automatic picks the unit that fits the speed")
        .build();
    unit_group.add(&unit);
    let updates = adw::PreferencesGroup::builder().title("Updates").build();
    updates.add(&number(
        s,
        keys::UPDATE_INTERVAL_MS,
        "Update Interval",
        "Under 1 second some network cards report uneven speeds",
        &[
            (500, "Half a second"),
            (1000, "1 second"),
            (2000, "2 seconds"),
            (5000, "5 seconds"),
        ],
    ));
    bar.add(&preview);
    bar.add(&display);
    bar.add(&unit_group);
    bar.add(&updates);

    // The unit names follow the family. The row keeps one list, changed in
    // place: a new model in the middle of the row's own signal would free
    // the one GTK is still notifying.
    let unit_keys: [&str; 4] = ["auto", "kilo", "mega", "giga"];
    let unit_names = gtk::StringList::new(&[]);
    unit.set_model(Some(&unit_names));
    // Set while the row is moved to match the key, so that it is not written.
    let filling = Rc::new(std::cell::Cell::new(false));
    let select_unit = {
        let (unit, settings, filling) = (unit.downgrade(), settings.clone(), filling.clone());
        move || {
            let Some(unit) = unit.upgrade() else { return };
            let current = settings
                .as_ref()
                .map(|s| s.string(keys::UNIT).to_string())
                .unwrap_or_default();
            let i = unit_keys.iter().position(|k| *k == current).unwrap_or(0) as u32;
            if unit.selected() != i {
                filling.set(true);
                unit.set_selected(i);
                filling.set(false);
            }
        }
    };
    let fill_units = {
        let (settings, filling, select_unit) =
            (settings.clone(), filling.clone(), select_unit.clone());
        move || {
            let family = settings
                .as_ref()
                .and_then(|s| Family::from_key(&s.string(keys::UNIT_FAMILY)))
                .unwrap_or(Family::Bytes);
            let names = family.rate_units();
            filling.set(true);
            unit_names.splice(
                0,
                unit_names.n_items(),
                &["Automatic", names[0], names[1], names[2]],
            );
            filling.set(false);
            select_unit();
        }
    };
    fill_units();
    match s {
        Some(settings) => {
            settings.connect_changed(Some(keys::UNIT_FAMILY), move |_, _| fill_units());
            settings.connect_changed(Some(keys::UNIT), move |_, _| select_unit());
            unit.connect_selected_notify({
                let settings = settings.clone();
                move |row| {
                    if filling.get() {
                        return;
                    }
                    if let Some(k) = unit_keys.get(row.selected() as usize)
                        && settings.string(keys::UNIT) != *k
                    {
                        let _ = settings.set_string(keys::UNIT, k);
                    }
                }
            });
        }
        None => unit.set_sensitive(false),
    }

    // History.
    let history = adw::PreferencesPage::builder()
        .name("history")
        .title("History")
        .icon_name("document-open-recent-symbolic")
        .build();
    let recording = adw::PreferencesGroup::builder().title("Recording").build();
    recording.add(&background_row(source.clone()));
    recording.add(&switch(
        s,
        keys::RECORD_NETWORK_NAMES,
        "Store Network Names",
        "Names such as your Wi-Fi’s are kept on this computer only",
    ));
    let networks = adw::PreferencesGroup::builder().title("Networks").build();
    let counted = adw::ActionRow::builder()
        .title("Networks Counted in All")
        .activatable(true)
        .build();
    counted.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    networks.add(&counted);
    let storage = adw::PreferencesGroup::builder().title("Storage").build();
    storage.add(&number(
        s,
        keys::DETAIL_RETENTION_DAYS,
        "Keep Detailed History",
        "Daily totals are kept for ever",
        &[
            (30, "30 days"),
            (90, "90 days"),
            (400, "400 days"),
            (730, "2 years"),
            (-1, "For ever"),
        ],
    ));
    let size = adw::ActionRow::builder()
        .title("History Size")
        .subtitle(if netglance_core::PROFILE == "release" {
            "In your home folder, under .local/share/netglance"
        } else {
            "In your home folder, under .local/share/netglance-devel"
        })
        .build();
    size.add_suffix(&gtk::Label::new(Some(&size_text(source.history_size()))));
    storage.add(&size);
    let clear_group = adw::PreferencesGroup::new();
    let clear = adw::ButtonRow::builder().title("Clear History…").build();
    clear.add_css_class("destructive-action");
    clear_group.add(&clear);
    history.add(&recording);
    history.add(&networks);
    history.add(&storage);
    history.add(&clear_group);

    dialog.add(&bar);
    dialog.add(&history);
    dialog.set_visible_page_name(page_name);

    // The networks: the picker's list and the subpage's switches.
    let scopes = source.scopes();
    glib::spawn_future_local({
        let network = network.downgrade();
        let counted = counted.downgrade();
        let dialog = dialog.downgrade();
        let page_source = source.clone();
        let settings = settings.clone();
        async move {
            let Ok(scopes) = scopes.await else { return };
            if let Some(counted) = counted.upgrade() {
                counted.set_subtitle(&members(&scopes));
                counted.connect_activated({
                    let scopes = scopes.clone();
                    let settings = settings.clone();
                    let source = page_source.clone();
                    move |_| {
                        if let Some(dialog) = dialog.upgrade() {
                            dialog.push_subpage(&networks_page(
                                settings.as_ref(),
                                &scopes,
                                source.as_ref(),
                            ));
                        }
                    }
                });
            }
            let Some(network) = network.upgrade() else {
                return;
            };
            // The bar shows what is present; an unplugged device has no speed.
            let scopes: Vec<Scope> = scopes.into_iter().filter(|s| s.connected).collect();
            let names: Vec<String> = scopes
                .iter()
                .map(|s| {
                    if s.id == "all" {
                        "All Networks".to_owned()
                    } else {
                        s.name.clone()
                    }
                })
                .collect();
            let refs: Vec<&str> = names.iter().map(String::as_str).collect();
            network.set_model(Some(&gtk::StringList::new(&refs)));
            let Some(settings) = settings else {
                network.set_sensitive(false);
                return;
            };
            let ids: Vec<String> = scopes.iter().map(|s| s.id.clone()).collect();
            let select = {
                let network = network.downgrade();
                let ids = ids.clone();
                move |s: &gio::Settings| {
                    let v = s.string(keys::SOURCE);
                    if let (Some(n), Some(i)) =
                        (network.upgrade(), ids.iter().position(|x| *x == v))
                    {
                        n.set_selected(i as u32);
                    }
                }
            };
            settings.connect_changed(Some(keys::SOURCE), {
                let select = select.clone();
                move |s, _| select(s)
            });
            select(&settings);
            network.connect_selected_notify(move |row| {
                if let Some(id) = ids.get(row.selected() as usize)
                    && settings.string(keys::SOURCE) != id.as_str()
                {
                    let _ = settings.set_string(keys::SOURCE, id);
                }
            });
        }
    });

    clear.connect_activated({
        let dialog = dialog.downgrade();
        let source = source.clone();
        move |_| {
            if let Some(dialog) = dialog.upgrade() {
                confirm_clear(&dialog, source.clone());
            }
        }
    });

    dialog.present(Some(parent));
    dialog
}

/// "Clear History?": a backup is kept first (task 5.2).
pub fn confirm_clear(
    dialog: &adw::PreferencesDialog,
    source: Rc<dyn DataSource>,
) -> adw::AlertDialog {
    let alert = adw::AlertDialog::builder()
        .heading("Clear History?")
        .body("All recorded usage will be removed from this computer. A backup is kept in the data folder first.")
        .close_response("cancel")
        .default_response("cancel")
        .build();
    alert.add_responses(&[("cancel", "Cancel"), ("clear", "Clear")]);
    alert.set_response_appearance("clear", adw::ResponseAppearance::Destructive);
    alert.connect_response(Some("clear"), {
        let dialog = dialog.downgrade();
        move |_, _| {
            let clear = source.clear_history();
            let dialog = dialog.clone();
            glib::spawn_future_local(async move {
                let message = match clear.await {
                    Ok(()) => "History cleared. A backup is in the data folder".to_owned(),
                    Err(e) => format!("Could not clear the history: {e}"),
                };
                if let Some(dialog) = dialog.upgrade() {
                    dialog.add_toast(adw::Toast::new(&message));
                }
            });
        }
    });
    alert.present(Some(dialog));
    alert
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_settings_the_preview_uses_the_defaults() {
        assert_eq!(
            preview_text(None, 1_234_567.0, 45_600.0),
            ("↓ 1.23 MB/s".to_owned(), "↑ 45.6 kB/s".to_owned())
        );
    }
}
