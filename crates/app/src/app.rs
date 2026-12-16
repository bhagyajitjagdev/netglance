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

fn about(app: &adw::Application) {
    let dialog = adw::AboutDialog::builder()
        .application_name("Netglance")
        .application_icon(netglance_core::APP_ID)
        .developer_name("Bhagyajit Jagdev")
        .version(netglance_core::VERSION)
        .website("https://github.com/bhagyajitjagdev/netglance")
        .license_type(gtk::License::MitX11)
        .comments("Network speed in the top bar, with a usage history.")
        .build();
    let parent = app.active_window();
    dialog.present(parent.as_ref());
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
        // Preferences arrive in Phase 5; until then the action shows the window.
        action("preferences", present);
        action("about", about);
        action("quit", |app| app.quit());
        app.set_accels_for_action("app.quit", &["<Control>q"]);
        app.set_accels_for_action("window.close", &["<Control>w"]);
    });
    app.connect_activate(present);
    app.run()
}
