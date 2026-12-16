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
        _ => FixtureState::Data,
    };
    let (period, anchor, tz) = match surface {
        "window" | "window-narrow" | "window-medium" | "window-wide" | "window-empty"
        | "window-off" | "window-notice" => (Period::Week, TODAY, TimeZone::UTC),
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
