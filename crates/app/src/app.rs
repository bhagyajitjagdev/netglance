//! The application: one instance, which D-Bus can start, with the actions
//! the top bar's card calls (`show-history`, `preferences`).

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use crate::client::RecorderSource;
use crate::window::{self, Window};

thread_local! {
    /// The one window, made on first use.
    static WINDOW: RefCell<Option<Window>> = const { RefCell::new(None) };
}

/// The window's stylesheet, for the app and for dumps.
pub fn load_css() {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(include_str!("style.css"));
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

fn present(app: &adw::Application) {
    let existing = WINDOW.with(|w| w.borrow().as_ref().map(|w| w.window.clone()));
    if let Some(window) = existing {
        window.present();
        return;
    }
    let source: Rc<dyn crate::source::DataSource> = RecorderSource::new();
    let window = window::new(Some(app), source);
    window.window.present();
    WINDOW.with(|w| w.replace(Some(window)));
}

/// Runs `f` on the window, showing it first.
fn with_window(app: &adw::Application, f: impl FnOnce(&Window)) {
    present(app);
    WINDOW.with(|w| {
        if let Some(w) = w.borrow().as_ref() {
            f(w);
        }
    });
}

/// The dialog of this type already open over the window, if any: the card's
/// Settings or a shortcut pressed twice shows it again rather than a second.
fn open_dialog<T: IsA<adw::Dialog>>(w: &Window) -> Option<T> {
    w.window.visible_dialog().and_downcast::<T>()
}

/// Preferences on their Top Bar page: the open dialog if there is one.
pub fn show_preferences(w: &Window) {
    match open_dialog::<adw::PreferencesDialog>(w) {
        Some(d) => {
            d.pop_subpage();
            d.set_visible_page_name("top-bar");
        }
        None => {
            crate::prefs::present(&w.window, w.source(), "top-bar");
        }
    }
}

/// Export, for the network and period the window shows.
pub fn show_export(w: &Window) {
    let open = w
        .window
        .visible_dialog()
        .is_some_and(|d| d.title() == "Export Usage");
    if !open {
        crate::export::present(&w.window, w.source(), &w.scope_id(), &w.span());
    }
}

pub fn show_shortcuts(w: &Window) {
    if open_dialog::<adw::ShortcutsDialog>(w).is_none() {
        shortcuts_dialog().present(Some(&w.window));
    }
}

pub fn show_about(w: &Window) {
    if open_dialog::<adw::AboutDialog>(w).is_none() {
        about_dialog().present(Some(&w.window));
    }
}

/// The keyboard shortcuts dialog.
pub fn shortcuts_dialog() -> adw::ShortcutsDialog {
    let dialog = adw::ShortcutsDialog::new();
    let general = adw::ShortcutsSection::new(Some("General"));
    for (title, accel) in [
        ("Preferences", "<Control>comma"),
        ("Export Usage", "<Control>e"),
        ("Keyboard Shortcuts", "<Control>question"),
        ("Close Window", "<Control>w"),
        ("Quit", "<Control>q"),
    ] {
        general.add(adw::ShortcutsItem::new(title, accel));
    }
    let chart = adw::ShortcutsSection::new(Some("Chart"));
    for (title, accel) in [
        ("Previous and next bar", "Left Right"),
        ("First and last bar", "Home End"),
        ("Open the bar's day or month", "Return"),
    ] {
        chart.add(adw::ShortcutsItem::new(title, accel));
    }
    dialog.add(general);
    dialog.add(chart);
    dialog
}

/// The app's icon, or a symbolic one until the app icon is installed
/// (task 8.2).
fn app_icon() -> &'static str {
    let installed = gtk::gdk::Display::default()
        .map(|d| gtk::IconTheme::for_display(&d).has_icon(netglance_core::APP_ID))
        .unwrap_or(false);
    if installed {
        netglance_core::APP_ID
    } else {
        "network-transmit-receive-symbolic"
    }
}

/// The about dialog.
pub fn about_dialog() -> adw::AboutDialog {
    adw::AboutDialog::builder()
        .application_name("Netglance")
        .application_icon(app_icon())
        .developer_name("Bhagyajit Jagdev")
        .version(netglance_core::VERSION)
        .website("https://github.com/bhagyajitjagdev/netglance")
        .license_type(gtk::License::MitX11)
        .comments("Network speed in the top bar, with a usage history.")
        .build()
}

pub fn run() -> glib::ExitCode {
    let app = adw::Application::builder()
        .application_id(netglance_core::APP_ID)
        .build();
    app.connect_startup(|app| {
        load_css();
        let action = |name: &str, f: fn(&adw::Application)| {
            let a = gio::SimpleAction::new(name, None);
            a.connect_activate({
                let app = app.clone();
                move |_, _| f(&app)
            });
            app.add_action(&a);
        };
        action("show-history", present);
        action("preferences", |app| with_window(app, show_preferences));
        action("export", |app| with_window(app, show_export));
        action("shortcuts", |app| with_window(app, show_shortcuts));
        action("about", |app| with_window(app, show_about));
        action("quit", |app| app.quit());
        app.set_accels_for_action("app.preferences", &["<Control>comma"]);
        app.set_accels_for_action("app.export", &["<Control>e"]);
        app.set_accels_for_action("app.shortcuts", &["<Control>question"]);
        app.set_accels_for_action("app.quit", &["<Control>q"]);
        app.set_accels_for_action("window.close", &["<Control>w"]);
    });
    app.connect_activate(present);
    app.run()
}
