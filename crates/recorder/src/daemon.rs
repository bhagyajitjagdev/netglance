//! The running recorder's main-thread side: the sampling timer, the
//! settings, and the signals sent after each wake-up.
//!
//! GLib sets each next wake-up from the moment the last one ran, so a late
//! tick is followed by a full interval, never by a burst to catch up; the
//! engine measures the time that really passed. A new interval replaces the
//! timer.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::Duration;

use gio::glib;
use gio::prelude::*;
use netglance_core::contract::{self, Health};
use netglance_core::settings as keys;
use zbus::object_server::SignalEmitter;

use crate::bus::{self, Changes, Panel, Shared};
use crate::log;
use crate::settings::{self, Values};

pub struct App {
    shared: Shared,
    conn: Option<zbus::Connection>,
    emitter: Option<SignalEmitter<'static>>,
    settings: Option<gio::Settings>,
    values: Values,
    /// The health last announced.
    health: Health,
    timer: Option<glib::SourceId>,
    /// The timer's interval now.
    interval: Duration,
}

pub type AppRef = Rc<RefCell<App>>;

impl App {
    fn wanted_interval(&self) -> Duration {
        self.values.interval
    }
}

/// Applies the settings and starts the timer. `conn` is `None` when there
/// is no bus to serve on; `settings` is `None` when no schema is installed.
pub fn start(
    shared: Shared,
    conn: Option<zbus::Connection>,
    settings: Option<gio::Settings>,
) -> AppRef {
    let emitter = conn.as_ref().and_then(|c| {
        SignalEmitter::new(c, contract::object_path())
            .ok()
            .map(SignalEmitter::into_owned)
    });
    let health = bus::lock(&shared).service.health();
    let app = Rc::new(RefCell::new(App {
        shared,
        conn,
        emitter,
        settings: settings.clone(),
        values: Values::default(),
        health,
        timer: None,
        interval: Duration::ZERO,
    }));
    if let Some(settings) = &settings {
        settings::keep(settings);
        // GSettings reports a key's changes only after it was read with a
        // handler connected, so connect first, then read.
        let weak = Rc::downgrade(&app);
        settings.connect_changed(None, move |_, key| {
            if let Some(app) = weak.upgrade() {
                on_setting(&app, key);
            }
        });
        app.borrow_mut().values = settings::read(settings);
    }
    {
        let a = app.borrow();
        let v = &a.values;
        let mut state = bus::lock(&a.shared);
        state.service.set_display(v.display);
        state.service.set_scope(v.source.clone());
        state.service.set_membership(v.membership.clone());
        state.service.set_commit_every(v.commit_every);
        state.service.set_retention(v.retention_days);
    }
    schedule(&app);
    app
}

fn schedule(app: &AppRef) {
    let interval = app.borrow().wanted_interval();
    let weak: Weak<RefCell<App>> = Rc::downgrade(app);
    let id = glib::timeout_add_local(interval, move || match weak.upgrade() {
        Some(app) => tick(&app),
        None => glib::ControlFlow::Break,
    });
    let mut a = app.borrow_mut();
    a.timer = Some(id);
    a.interval = interval;
}

/// Replaces the timer from outside its own callback.
fn reschedule(app: &AppRef) {
    let old = app.borrow_mut().timer.take();
    if let Some(id) = old {
        id.remove();
    }
    schedule(app);
}

fn tick(app: &AppRef) -> glib::ControlFlow {
    let (bar, mut changes) = {
        let mut a = app.borrow_mut();
        let (bar, refreshed, day, health) = {
            let mut state = bus::lock(&a.shared);
            let outcome = state.service.wake();
            let refreshed = outcome.as_ref().is_some_and(|o| o.refreshed);
            (
                outcome.and_then(|o| o.bar),
                refreshed,
                state.service.take_changed_day(),
                state.service.health(),
            )
        };
        let health_changed = std::mem::replace(&mut a.health, health) != health;
        (
            bar,
            Changes {
                day,
                health: health_changed,
                interfaces: refreshed,
                ..Changes::default()
            },
        )
    };
    if let (Some(bar), Some(emitter)) = (bar, app.borrow().emitter.clone()) {
        glib::spawn_future_local(async move {
            let sent = Panel::tick(
                &emitter,
                bar.rx_bps,
                bar.tx_bps,
                &bar.rx_number,
                &bar.rx_unit,
                &bar.tx_number,
                &bar.tx_unit,
            )
            .await;
            if let Err(e) = sent {
                log::warning(&format!("cannot send a Tick: {e}"));
            }
        });
    }
    announce(app, std::mem::take(&mut changes));
    let (want, now) = {
        let a = app.borrow();
        (a.wanted_interval(), a.interval)
    };
    if want != now {
        // Returning Break removes this timer; a new one takes over.
        app.borrow_mut().timer = None;
        schedule(app);
        return glib::ControlFlow::Break;
    }
    glib::ControlFlow::Continue
}

fn announce(app: &AppRef, changes: Changes) {
    if !changes.any() {
        return;
    }
    if let Some(conn) = app.borrow().conn.clone() {
        glib::spawn_future_local(bus::announce(conn, changes));
    }
}

/// A key changed: apply it and say what changed on the bus.
fn on_setting(app: &AppRef, key: &str) {
    let mut changes = Changes::default();
    let interval_changed = {
        let mut a = app.borrow_mut();
        let Some(settings) = a.settings.clone() else {
            return;
        };
        settings::read_key(&settings, key, &mut a.values);
        let v = a.values.clone();
        let mut state = bus::lock(&a.shared);
        match key {
            keys::SHOW | keys::UNIT_FAMILY | keys::UNIT => {
                state.service.set_display(v.display);
                changes.show = true;
                changes.units = true;
            }
            keys::SOURCE => {
                state.service.set_scope(v.source);
                changes.source = true;
            }
            keys::COUNTED_IN_ALL => {
                state.service.set_membership(v.membership);
                changes.interfaces = true;
            }
            keys::COMMIT_INTERVAL_S => state.service.set_commit_every(v.commit_every),
            keys::DETAIL_RETENTION_DAYS => state.service.set_retention(v.retention_days),
            _ => {}
        }
        drop(state);
        a.wanted_interval() != a.interval
    };
    if interval_changed {
        reschedule(app);
    }
    announce(app, changes);
}

/// A last sample and a last write. Returns whether everything was saved.
pub fn shutdown(app: &AppRef) -> bool {
    let a = app.borrow();
    let mut state = bus::lock(&a.shared);
    state.service.wake();
    state.service.commit()
}
