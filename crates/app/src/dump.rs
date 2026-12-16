//! `--dump-ui SURFACE OUT.png`: renders one surface with fixture data to a PNG.
//!
//! Meant to run inside `tools/headless.sh`, which provides a private headless
//! compositor, so nothing appears on the desktop. It also works on a real
//! display, where the window shows briefly. Phase 0 has one surface, `test`;
//! the history window's surfaces show the mockup's fixture
//! (`fixture.rs`), each with `-dark`, `-light` or `-hc` (high contrast)
//! after its name: `window-month-light`.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib, graphene};

/// Every surface that can be dumped, before its style suffix.
pub const SURFACES: &[&str] = &[
    "test",
    "window",
    "window-day",
    "window-month",
    "window-year",
    "window-february",
    "window-dst",
    "window-narrow",
    "window-medium",
    "window-wide",
    "window-empty",
    "window-off",
    "window-notice",
    "window-extension-missing",
    "window-extension-login",
    "window-extension-off",
    "prefs-top-bar",
    "prefs-history",
    "prefs-networks",
    "prefs-clear",
    "export",
    "about",
    "shortcuts",
    // The real recorder client, against whatever recorder the session bus has.
    "window-recorder",
];

/// The style suffixes.
pub const STYLES: &[&str] = &["dark", "light", "hc"];

thread_local! {
    /// The dumped window's state, kept alive while it renders.
    static KEEP: std::cell::RefCell<Option<crate::window::Window>> = const { std::cell::RefCell::new(None) };
}

pub fn run(surface: &str, out: &Path) -> glib::ExitCode {
    if let Err(err) = gtk::init() {
        eprintln!("netglance: cannot open a display: {err}");
        return glib::ExitCode::FAILURE;
    }
    let (base, style) = match surface.rsplit_once('-') {
        Some((base, style)) if STYLES.contains(&style) => (base, style),
        _ => (surface, "dark"),
    };
    if style == "hc" {
        // Without a settings portal, libadwaita reads this setting.
        gtk::gio::Settings::new("org.gnome.desktop.a11y.interface")
            .set_boolean("high-contrast", true)
            .ok();
    }
    if let Err(err) = adw::init() {
        eprintln!("netglance: cannot start libadwaita: {err}");
        return glib::ExitCode::FAILURE;
    }
    adw::StyleManager::default().set_color_scheme(if style == "light" {
        adw::ColorScheme::ForceLight
    } else {
        adw::ColorScheme::ForceDark
    });
    crate::app::load_css();
    // The app's icon from the source tree, so a dump does not depend on
    // what is installed on this machine.
    if let Some(display) = gdk::Display::default() {
        gtk::IconTheme::for_display(&display)
            .add_search_path(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/icons"));
    }
    // Dialogs slide in; a dump wants them in place.
    if let Some(s) = gtk::Settings::default() {
        s.set_gtk_enable_animations(false);
    }
    let Some(window) = build(base) else {
        eprintln!(
            "netglance: no surface called {surface:?}; known: {}",
            SURFACES.join(", ")
        );
        return glib::ExitCode::from(2);
    };
    // The recorder answers over D-Bus a moment after the window shows.
    let settle = if base == "window-recorder" { 1500 } else { 0 };
    match dump(&window, out, settle) {
        Ok((w, h)) => {
            println!("{surface}: {w}x{h} -> {}", out.display());
            glib::ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("netglance: {surface}: {err}");
            glib::ExitCode::FAILURE
        }
    }
}

fn build(surface: &str) -> Option<gtk::Window> {
    use crate::fixture::TODAY;
    use crate::model::Period;
    use crate::source::{FixtureSource, FixtureState};
    use jiff::civil::date;
    use jiff::tz::TimeZone;

    if surface == "test" {
        return Some(test_window());
    }
    if matches!(
        surface,
        "prefs-top-bar"
            | "prefs-history"
            | "prefs-networks"
            | "prefs-clear"
            | "export"
            | "about"
            | "shortcuts"
    ) {
        let window =
            crate::window::new(None, FixtureSource::new(FixtureState::Data, TimeZone::UTC));
        window.show(Period::Week, TODAY);
        let surface = surface.to_owned();
        let inner = Rc::downgrade(&window);
        window.window.connect_map(move |_| {
            let Some(w) = inner.upgrade() else { return };
            match surface.as_str() {
                "prefs-top-bar" => {
                    crate::prefs::present(&w.window, w.source(), "top-bar");
                }
                "prefs-history" => {
                    crate::prefs::present(&w.window, w.source(), "history");
                }
                "prefs-networks" => {
                    let d = crate::prefs::present(&w.window, w.source(), "history");
                    crate::prefs::push_networks(&d, w.source());
                }
                "prefs-clear" => {
                    let d = crate::prefs::present(&w.window, w.source(), "history");
                    crate::prefs::confirm_clear(&d, w.source());
                }
                "export" => {
                    crate::export::present(&w.window, w.source(), "all", &w.span());
                }
                "about" => crate::app::about_dialog().present(Some(&w.window)),
                _ => crate::app::shortcuts_dialog().present(Some(&w.window)),
            }
        });
        let gtk_window: gtk::Window = window.window.clone().upcast();
        KEEP.with(|k| k.replace(Some(window)));
        return Some(gtk_window);
    }
    if surface == "window-recorder" {
        let window = crate::window::new(None, crate::client::RecorderSource::new());
        let gtk_window: gtk::Window = window.window.clone().upcast();
        KEEP.with(|k| k.replace(Some(window)));
        return Some(gtk_window);
    }
    let state = match surface {
        "window-empty" => FixtureState::Empty,
        "window-off" => FixtureState::Off,
        "window-notice" => FixtureState::Notice,
        "window-extension-missing" => FixtureState::ExtensionMissing,
        "window-extension-login" => FixtureState::ExtensionNeedsLogin,
        "window-extension-off" => FixtureState::ExtensionOff,
        _ => FixtureState::Data,
    };
    let (period, anchor, tz) = match surface {
        "window"
        | "window-narrow"
        | "window-medium"
        | "window-wide"
        | "window-empty"
        | "window-off"
        | "window-notice"
        | "window-extension-missing"
        | "window-extension-login"
        | "window-extension-off" => (Period::Week, TODAY, TimeZone::UTC),
        "window-day" => (Period::Day, TODAY, TimeZone::UTC),
        "window-month" => (Period::Month, TODAY, TimeZone::UTC),
        "window-year" => (Period::Year, TODAY, TimeZone::UTC),
        "window-february" => (Period::Month, date(2026, 2, 10), TimeZone::UTC),
        // A day that gained an hour: 25 October in Berlin's zone.
        "window-dst" => (
            Period::Day,
            date(2026, 10, 25),
            TimeZone::posix("CET-1CEST,M3.5.0,M10.5.0/3").ok()?,
        ),
        _ => return None,
    };
    let window = crate::window::new(None, FixtureSource::new(state, tz));
    window.show(period, anchor);
    if surface == "window-medium" {
        window.window.set_default_size(900, 760);
    }
    if surface == "window-wide" {
        window.window.set_default_size(1590, 820);
    }
    if surface == "window-narrow" {
        window.window.set_default_size(400, 900);
        window.show_content();
    }
    let gtk_window: gtk::Window = window.window.clone().upcast();
    KEEP.with(|k| k.replace(Some(window)));
    Some(gtk_window)
}

/// A plain libadwaita window, to prove the dump method itself.
fn test_window() -> gtk::Window {
    let page = adw::StatusPage::builder()
        .icon_name("network-transmit-receive-symbolic")
        .title("Netglance")
        .description("Window dump test")
        .build();
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&page));
    adw::Window::builder()
        .default_width(640)
        .default_height(400)
        .content(&view)
        .build()
        .upcast()
}

type DumpResult = Result<(i32, i32), String>;

/// Shows the window, waits for its second painted frame (so anything placed
/// on map has been laid out), renders it and saves a PNG.
fn dump(window: &gtk::Window, out: &Path, settle_ms: u64) -> DumpResult {
    let main_loop = glib::MainLoop::new(None, false);
    let result: Rc<RefCell<Option<DumpResult>>> = Rc::default();

    window.connect_map({
        let main_loop = main_loop.clone();
        let result = result.clone();
        let out = out.to_path_buf();
        move |window| {
            let Some(clock) = window.frame_clock() else {
                result.replace(Some(Err("the window has no frame clock".into())));
                main_loop.quit();
                return;
            };
            let frames = Rc::new(Cell::new(0u32));
            let handler: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::default();
            let id = clock.connect_after_paint({
                let window = window.clone();
                let main_loop = main_loop.clone();
                let result = result.clone();
                let out = out.clone();
                let handler = handler.clone();
                move |clock| {
                    frames.set(frames.get() + 1);
                    if frames.get() < 2 {
                        clock.request_phase(gdk::FrameClockPhase::PAINT);
                        return;
                    }
                    if let Some(id) = handler.take() {
                        clock.disconnect(id);
                    }
                    let window = window.clone();
                    let main_loop = main_loop.clone();
                    let result = result.clone();
                    let out = out.clone();
                    glib::timeout_add_local_once(
                        std::time::Duration::from_millis(settle_ms),
                        move || {
                            result.replace(Some(render(&window, &out)));
                            main_loop.quit();
                        },
                    );
                }
            });
            handler.replace(Some(id));
        }
    });

    window.present();
    // The timeout clears its own id when it fires, so only a pending one is removed.
    let timeout: Rc<RefCell<Option<glib::SourceId>>> = Rc::default();
    let id = glib::timeout_add_local_once(std::time::Duration::from_secs(10), {
        let main_loop = main_loop.clone();
        let result = result.clone();
        let timeout = timeout.clone();
        move || {
            timeout.take();
            result.replace(Some(Err("timed out waiting for the first frame".into())));
            main_loop.quit();
        }
    });
    timeout.replace(Some(id));
    main_loop.run();
    if let Some(id) = timeout.take() {
        id.remove();
    }
    window.destroy();
    result.take().unwrap_or_else(|| Err("no result".into()))
}

fn render(window: &gtk::Window, out: &Path) -> DumpResult {
    let (w, h) = (window.width(), window.height());
    if w <= 0 || h <= 0 {
        return Err(format!("the window has no size ({w}x{h})"));
    }
    let paintable = gtk::WidgetPaintable::new(Some(window));
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(&snapshot, f64::from(w), f64::from(h));
    let node = snapshot.to_node().ok_or("nothing was drawn")?;
    let renderer = window.renderer().ok_or("the window has no renderer")?;
    let viewport = graphene::Rect::new(0.0, 0.0, w as f32, h as f32);
    let texture = renderer.render_texture(&node, Some(&viewport));
    if let Some(dir) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    texture
        .save_to_png(out)
        .map_err(|e| format!("cannot write {}: {e}", out.display()))?;
    Ok((w, h))
}

/// `--check-ui`: the chart and the table, driven as a user would, on the
/// fixture's week (tasks 4.6 and 4.7). Prints each check; fails if one fails.
pub fn check() -> glib::ExitCode {
    use crate::fixture::TODAY;
    use crate::model::Period;
    use crate::source::{DataSource, FixtureSource, FixtureState};
    use futures_util::FutureExt;
    use netglance_core::units::total;

    if gtk::init().is_err() || adw::init().is_err() {
        eprintln!("netglance: cannot open a display");
        return glib::ExitCode::FAILURE;
    }
    crate::app::load_css();
    let source = FixtureSource::new(FixtureState::Data, jiff::tz::TimeZone::UTC);
    let window = crate::window::new(None, source.clone());
    window.show(Period::Week, TODAY);
    window.window.present();
    let settle = |until: &dyn Fn() -> bool| {
        let context = glib::MainContext::default();
        let start = std::time::Instant::now();
        while !until() && start.elapsed() < std::time::Duration::from_secs(5) {
            context.iteration(false);
        }
    };
    settle(&|| window.bars() == 7);
    let mut failed = 0;
    let mut check = |name: &str, ok: bool, detail: String| {
        println!(
            "{} {name}{}",
            if ok { "ok  " } else { "FAIL" },
            if ok {
                String::new()
            } else {
                format!(": {detail}")
            }
        );
        if !ok {
            failed += 1;
        }
    };
    let chart = window.chart.clone();
    let press = |key: gtk::gdk::Key| {
        chart.key(key);
    };
    press(gtk::gdk::Key::Right);
    check(
        "Right highlights the first day",
        chart.description() == "Thu 10 Dec: 4.82 GB down, 610 MB up",
        chart.description(),
    );
    press(gtk::gdk::Key::Right);
    check(
        "Right again moves to the next day",
        chart.description() == "Fri 11 Dec: 2.14 GB down, 330 MB up",
        chart.description(),
    );
    press(gtk::gdk::Key::Left);
    check(
        "Left moves back",
        chart.highlight() == Some(0),
        format!("{:?}", chart.highlight()),
    );
    press(gtk::gdk::Key::End);
    check(
        "End goes to today",
        chart.description() == "Today: 2.26 GB down, 410 MB up",
        chart.description(),
    );

    let week = source
        .daily("all", 7)
        .now_or_never()
        .and_then(Result::ok)
        .unwrap_or_default();
    let tile = week
        .iter()
        .fold((0u64, 0u64), |s, d| (s.0 + d.1, s.1 + d.2));
    let sums = window.table_sums();
    check(
        "the table's sums equal the Last 7 days tile",
        sums == tile,
        format!(
            "table {} / {}, tile {} / {}",
            total(sums.0),
            total(sums.1),
            total(tile.0),
            total(tile.1)
        ),
    );

    press(gtk::gdk::Key::Return);
    settle(&|| window.bars() >= 24);
    check(
        "Enter opens that day by the hour",
        window.period() == Period::Day && window.anchor() == TODAY && window.bars() == 24,
        format!(
            "{:?} {} with {} bars",
            window.period(),
            window.anchor(),
            window.bars()
        ),
    );
    window.window.close();
    if failed == 0 {
        glib::ExitCode::SUCCESS
    } else {
        glib::ExitCode::FAILURE
    }
}

/// Every descendant of a widget, depth first.
fn descendants(root: &gtk::Widget) -> Vec<gtk::Widget> {
    let mut out = Vec::new();
    let mut child = root.first_child();
    while let Some(c) = child {
        out.push(c.clone());
        out.extend(descendants(&c));
        child = c.next_sibling();
    }
    out
}

/// The preferences row with this title, of this type.
fn row<T: IsA<gtk::Widget>>(root: &impl IsA<gtk::Widget>, title: &str) -> Option<T> {
    descendants(root.upcast_ref())
        .into_iter()
        .filter(|w| {
            w.downcast_ref::<adw::PreferencesRow>()
                .is_some_and(|r| r.title() == title)
        })
        .find_map(|w| w.downcast::<T>().ok())
}

fn settle_for(ms: u64) {
    let context = glib::MainContext::default();
    let start = std::time::Instant::now();
    while start.elapsed() < std::time::Duration::from_millis(ms) {
        context.iteration(false);
    }
}

/// `gsettings get` of the app's own key, as the user would check it.
fn gsettings_get(key: &str) -> String {
    std::process::Command::new("gsettings")
        .args(["get", netglance_core::APP_ID, key])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_default()
}

/// `--check-prefs`: every preferences row changes its key (task 5.1).
pub fn check_prefs() -> glib::ExitCode {
    use crate::fixture::TODAY;
    use crate::model::Period;
    use crate::source::{FixtureSource, FixtureState};

    if gtk::init().is_err() || adw::init().is_err() {
        eprintln!("netglance: cannot open a display");
        return glib::ExitCode::FAILURE;
    }
    crate::app::load_css();
    if crate::prefs::settings().is_none() {
        println!(
            "FAIL the settings schema {} is not installed",
            netglance_core::APP_ID
        );
        return glib::ExitCode::FAILURE;
    }
    let window = crate::window::new(
        None,
        FixtureSource::new(FixtureState::Data, jiff::tz::TimeZone::UTC),
    );
    window.show(Period::Week, TODAY);
    window.window.present();
    settle_for(500);
    let dialog = crate::prefs::present(&window.window, window.source(), "top-bar");
    settle_for(700);
    let mut failed = 0;
    let mut check = |name: &str, key: &str, want: &str| {
        settle_for(150);
        let got = gsettings_get(key);
        let ok = got == want;
        println!("{} {name}: {key} = {got}", if ok { "ok  " } else { "FAIL" });
        if !ok {
            failed += 1;
        }
    };
    let combo = |title: &str, index: u32| match row::<adw::ComboRow>(&dialog, title) {
        Some(r) => r.set_selected(index),
        None => println!("FAIL no row {title:?}"),
    };
    let toggle =
        |root: &gtk::Widget, title: &str, on: bool| match row::<adw::SwitchRow>(root, title) {
            Some(r) => r.set_active(on),
            None => println!("FAIL no row {title:?}"),
        };
    combo("Show", 1);
    check("Show: Download Only", "show", "'down'");
    combo("Network", 1);
    check("Network: Wi-Fi", "source", "'iface:wlp0s20f3'");
    toggle(dialog.upcast_ref(), "Open the Card on Hover", false);
    check("Open the Card on Hover: off", "card-open-on-hover", "false");
    combo("Units", 2);
    check("Units: bits", "unit-family", "'bits'");
    combo("Unit", 2);
    check("Unit: Mbit/s", "unit", "'mega'");
    combo("Units", 0);
    check("Units: back to bytes, the unit stays", "unit", "'mega'");
    combo("Update Interval", 0);
    check(
        "Update Interval: half a second",
        "update-interval-ms",
        "uint32 500",
    );
    dialog.set_visible_page_name("history");
    settle_for(200);
    toggle(dialog.upcast_ref(), "Store Network Names", false);
    check("Store Network Names: off", "record-network-names", "false");
    combo("Keep Detailed History", 4);
    check(
        "Keep Detailed History: for ever",
        "detail-retention-days",
        "-1",
    );
    crate::prefs::push_networks(&dialog, window.source());
    settle_for(500);
    toggle(dialog.upcast_ref(), "VPN", true);
    check(
        "Networks Counted in All: VPN on",
        "counted-in-all",
        "{'wg0': true}",
    );
    // The card's Settings or a shortcut, again: no second dialog.
    let dialogs = |w: &crate::window::Window| {
        descendants(w.window.upcast_ref())
            .iter()
            .filter(|d| d.is::<adw::Dialog>())
            .count()
    };
    let mut count = |name: &str, want: usize| {
        settle_for(300);
        let got = dialogs(&window);
        println!(
            "{} {name}: {got} dialogs open",
            if got == want { "ok  " } else { "FAIL" }
        );
        if got != want {
            failed += 1;
        }
    };
    crate::app::show_preferences(&window);
    count("Preferences again shows the open one", 1);
    crate::app::show_export(&window);
    crate::app::show_export(&window);
    count("Export twice opens one, over the preferences", 2);
    crate::app::show_shortcuts(&window);
    crate::app::show_shortcuts(&window);
    count("Shortcuts twice opens one", 3);
    // Back to the defaults, for whatever runs next in this session.
    if let Some(settings) = crate::prefs::settings()
        && let Some(schema) = settings.settings_schema()
    {
        for key in schema.list_keys() {
            settings.reset(&key);
        }
        gtk::gio::Settings::sync();
    }
    if failed == 0 {
        glib::ExitCode::SUCCESS
    } else {
        glib::ExitCode::FAILURE
    }
}

/// `--check-recorder OUT_DIR`: export and clear against the recorder on the
/// session bus (tasks 5.2, 5.3). Writes export.csv, export.json and
/// totals.txt (received and sent before the clear) for tools/export-check.py.
pub fn check_recorder(out: &Path) -> glib::ExitCode {
    use crate::source::DataSource;

    let source = crate::client::RecorderSource::new();
    let main = glib::MainContext::default();
    let code = main.block_on(async {
        source.attach(true);
        // The trace is short: let it run out, so the figures hold still.
        glib::timeout_future(std::time::Duration::from_secs(7)).await;
        let tz = source.tz();
        let today = source.today();
        let span = crate::model::span(crate::model::Period::Week, today, &tz);
        let points = match source
            .series("all", span.from_utc, span.to_utc, "hour")
            .await
        {
            Ok(p) => p,
            Err(e) => {
                println!("FAIL GetSeries: {e}");
                return 1;
            }
        };
        let rows = crate::export::rows(&points, span.to_utc);
        let bus = match zbus::Connection::session().await {
            Ok(b) => b,
            Err(e) => {
                println!("FAIL session bus: {e}");
                return 1;
            }
        };
        let totals: Result<(u64, u64), String> = async {
            let reply = bus
                .call_method(
                    Some(netglance_core::contract::BUS_NAME),
                    netglance_core::contract::object_path().as_str(),
                    Some(netglance_core::contract::HISTORY),
                    "GetTotals",
                    &("all", span.from_utc, span.to_utc),
                )
                .await
                .map_err(|e| e.to_string())?;
            reply
                .body()
                .deserialize::<(u64, u64)>()
                .map_err(|e| e.to_string())
        }
        .await;
        let Ok(totals) = totals else {
            println!("FAIL GetTotals");
            return 1;
        };
        let _ = std::fs::create_dir_all(out);
        let csv = crate::export::csv(&rows, &tz);
        let json = crate::export::json(&rows, &tz, "All networks", "all", "hour");
        let sums = csv.lines().skip(1).fold((0u64, 0u64), |s, l| {
            let f: Vec<&str> = l.split(',').collect();
            (
                s.0 + f[2].parse::<u64>().unwrap_or(0),
                s.1 + f[3].parse::<u64>().unwrap_or(0),
            )
        });
        let wrote = std::fs::write(out.join("export.csv"), &csv)
            .and_then(|()| std::fs::write(out.join("export.json"), &json))
            .and_then(|()| {
                std::fs::write(
                    out.join("totals.txt"),
                    format!("{} {}\n", totals.0, totals.1),
                )
            });
        if wrote.is_err() {
            println!("FAIL cannot write into {}", out.display());
            return 1;
        }
        let mut failed = 0;
        let ok = sums == totals && totals.0 > 0;
        println!(
            "{} the CSV's sums equal GetTotals: {} / {} against {} / {}",
            if ok { "ok  " } else { "FAIL" },
            sums.0,
            sums.1,
            totals.0,
            totals.1
        );
        failed += u32::from(!ok);

        if let Err(e) = source.clear_history().await {
            println!("FAIL ClearHistory: {e}");
            return 1;
        }
        let after = source.daily("all", 7).await.unwrap_or_default();
        let zero = after.iter().all(|d| d.1 == 0 && d.2 == 0);
        println!(
            "{} after clearing, the last week is empty",
            if zero { "ok  " } else { "FAIL" }
        );
        failed += u32::from(!zero);
        source.attach(false);
        i32::from(failed > 0)
    });
    if code == 0 {
        glib::ExitCode::SUCCESS
    } else {
        glib::ExitCode::FAILURE
    }
}
