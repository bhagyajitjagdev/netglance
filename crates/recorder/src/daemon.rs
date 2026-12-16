//! The running recorder's main-thread side: the sampling timer, the
//! settings, and the signals sent after each wake-up.
//!
//! GLib sets each next wake-up from the moment the last one ran, so a late
//! tick is followed by a full interval, never by a burst to catch up; the
//! engine measures the time that really passed. A new interval replaces the
//! timer.
//!
//! While no top bar is attached, the timer runs every 5 seconds (or at the
//! set interval when that is slower): nobody is looking at the speed, and
//! the totals do not depend on the rate, since each sample counts every
//! byte since the last.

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
    /// Since when the machine is about to sleep: no sampling until it
    /// resumes, so traffic from around the sleep never shows as a speed.
    asleep_since: Option<std::time::Instant>,
}

pub type AppRef = Rc<RefCell<App>>;

/// The interval while nothing is attached.
pub const UNWATCHED: Duration = Duration::from_secs(5);

impl App {
    fn wanted_interval(&self) -> Duration {
        let attached = !bus::lock(&self.shared).attached.is_empty();
        if attached {
            self.values.interval
        } else {
            self.values.interval.max(UNWATCHED)
        }
    }
}

thread_local! {
    /// The running app, on the main thread only.
    static APP: RefCell<Weak<RefCell<App>>> = const { RefCell::new(Weak::new()) };
}

/// Something attached or detached: the main loop sets the rate at once,
/// rather than at the next (slow) tick. Callable from any thread.
pub fn attachments_changed() {
    glib::MainContext::default().invoke(|| {
        let Some(app) = APP.with(|a| a.borrow().upgrade()) else {
            return;
        };
        let (want, now) = {
            let a = app.borrow();
            (a.wanted_interval(), a.interval)
        };
        if want != now {
            reschedule(&app);
            // Sample now: a bar that just attached should not wait.
            if want < now {
                tick_now(&app);
            }
        }
    });
}

/// One wake-up outside the timer, keeping the timer as it is.
fn tick_now(app: &AppRef) {
    let (bar, changes) = wake(app);
    send(app, bar, changes);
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
        asleep_since: None,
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
        let mut state = bus::lock(&a.shared);
        state.open_on_hover = a.values.open_on_hover;
        apply(&mut state.service, &a.values);
    }
    follow_system_bus(&app);
    APP.with(|a| *a.borrow_mut() = Rc::downgrade(&app));
    schedule(&app);
    app
}

/// Applies every setting to the service. Done once before the recorder
/// appears on the bus, and again once the change handler is connected.
pub fn apply(service: &mut crate::service::Service, v: &Values) {
    service.set_display(v.display);
    service.set_scope(v.source.clone());
    service.set_membership(v.membership.clone());
    service.set_commit_every(v.commit_every);
    service.set_retention(v.retention_days);
    service.set_record_names(v.record_names);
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

/// One sample: the bar's update and what changed.
fn wake(app: &AppRef) -> (Option<crate::live::Bar>, Changes) {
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
}

/// Sends the Tick and the change signals.
fn send(app: &AppRef, bar: Option<crate::live::Bar>, changes: Changes) {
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
    announce(app, changes);
}

/// If no resume is announced within this, sampling starts again anyway: the
/// sleep may have failed. (The monotonic clock stops during a real sleep.)
const SLEEP_LIMIT: Duration = Duration::from_secs(60);

fn tick(app: &AppRef) -> glib::ControlFlow {
    let asleep = app.borrow().asleep_since;
    match asleep {
        Some(since) if since.elapsed() < SLEEP_LIMIT => {}
        Some(_) => {
            log::warning("no resume was announced after a sleep; sampling again");
            app.borrow_mut().asleep_since = None;
            bus::lock(&app.borrow().shared).service.resumed();
        }
        None => {
            let (bar, changes) = wake(app);
            send(app, bar, changes);
        }
    }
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
            keys::RECORD_NETWORK_NAMES => state.service.set_record_names(v.record_names),
            keys::CARD_OPEN_ON_HOVER => {
                state.open_on_hover = v.open_on_hover;
                changes.open_on_hover = true;
            }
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

/// Follows NetworkManager and logind on the system bus, when there is one.
fn follow_system_bus(app: &AppRef) {
    let shared = app.borrow().shared.clone();
    let weak = Rc::downgrade(app);
    glib::spawn_future_local(async move {
        let conn = match bus::system() {
            Ok(builder) => builder.build().await,
            Err(e) => Err(e),
        };
        let conn = match conn {
            Ok(conn) => conn,
            Err(e) => {
                return log::info(&format!(
                    "no system bus ({e}): recording by interface, without network names or a sleep inhibitor"
                ));
            }
        };
        glib::spawn_future_local(crate::sleep::follow(conn.clone(), move |power| {
            if let Some(app) = weak.upgrade() {
                on_power(&app, power);
            }
        }));
        crate::nm::follow(conn, |devices| {
            bus::lock(&shared).service.set_devices(devices);
        })
        .await;
    });
}

/// logind's news. Runs, and writes, before the inhibitor is let go.
fn on_power(app: &AppRef, power: crate::sleep::Power) {
    use crate::sleep::Power;
    match power {
        Power::Sleeping | Power::ShuttingDown => {
            if power == Power::Sleeping {
                app.borrow_mut().asleep_since = Some(std::time::Instant::now());
            }
            let a = app.borrow();
            let mut state = bus::lock(&a.shared);
            state.service.wake();
            if !state.service.commit() {
                log::warning("could not save before sleep or shutdown");
            }
        }
        Power::Resumed => {
            app.borrow_mut().asleep_since = None;
            bus::lock(&app.borrow().shared).service.resumed();
            tick_now(app);
        }
        Power::ShutdownCancelled => {}
    }
}

/// A last sample and a last write. Returns whether everything was saved.
pub fn shutdown(app: &AppRef) -> bool {
    let a = app.borrow();
    let mut state = bus::lock(&a.shared);
    state.service.wake();
    let saved = state.service.commit();
    // The store outlives `main` (the bus holds it), so SQLite's own
    // checkpoint at close never comes.
    state.service.checkpoint();
    saved
}
