//! Where the window's figures come from: the recorder over D-Bus
//! (`client.rs`), or the mockup's fixture for dumps and tests. Every query
//! is a future run on the GLib main loop, so none blocks the window.

use std::cell::RefCell;
use std::rc::Rc;

use futures_util::future::{LocalBoxFuture, ready};
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use netglance_core::units::{AutoUnit, Family};

use crate::fixture::{self, Fixture, Net};

/// One entry of the sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    /// `all` or `iface:<name>`.
    pub id: String,
    /// "All networks", "Wi-Fi".
    pub name: String,
    /// "Wi-Fi and Ethernet", "wlp0s20f3, connected to Home".
    pub subtitle: String,
    pub icon: &'static str,
    /// Listed under "Not counted in All networks" when false.
    pub in_all: bool,
    /// A VPN tunnel: its traffic also crosses a device, so "All" leaves it
    /// out unless switched on.
    pub tunnel: bool,
    /// The kernel's name (empty for "all").
    pub iface: String,
    /// Today's received and sent bytes.
    pub today: (u64, u64),
    /// Present now. An unplugged device, or a VPN that is off, keeps its
    /// history and is listed under "Not connected".
    pub connected: bool,
    /// When an absent one was last seen (UTC seconds).
    pub last_seen: Option<i64>,
}

/// What the recorder is doing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Status {
    pub running: bool,
    /// One line when something is wrong, empty otherwise.
    pub notice: String,
}

/// The live speed: raw bytes a second and the text the bar shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Live {
    pub rx_bps: u64,
    pub tx_bps: u64,
    pub rx_text: String,
    pub tx_text: String,
}

/// The top bar extension, as the Shell sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Extension {
    /// Neither the Shell nor the disk has it.
    NotInstalled,
    /// On disk, but the Shell has not loaded it: a new login is needed.
    NeedsLogin,
    /// Loaded and switched off.
    Disabled,
    Active,
    /// No Shell to ask (another desktop), or it failed to load.
    Unknown,
}

/// Recording in the background: the recorder's systemd user unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Background {
    /// Starts at login.
    pub enabled: bool,
    pub running: bool,
    /// Running since, in UTC seconds.
    pub since: Option<i64>,
}

/// Something the window should react to.
#[derive(Debug, Clone)]
pub enum Event {
    Live(Live),
    /// The history was written: figures may have changed.
    HistoryChanged,
    Status(Status),
}

pub type Answer<T> = LocalBoxFuture<'static, Result<T, String>>;

/// A callback for events.
pub type Listener = Box<dyn Fn(Event)>;

pub trait DataSource {
    fn tz(&self) -> TimeZone;
    fn now(&self) -> Timestamp;
    fn today(&self) -> Date {
        self.now().to_zoned_datetime(self.tz()).date()
    }
    fn status(&self) -> Status;
    fn scopes(&self) -> Answer<Vec<Scope>>;
    /// The last `days` local days, oldest first, today last.
    fn daily(&self, scope: &str, days: u32) -> Answer<Vec<(Date, u64, u64)>>;
    /// One point per step between two moments: start (UTC seconds), received, sent.
    fn series(
        &self,
        scope: &str,
        from: i64,
        to: i64,
        step: &'static str,
    ) -> Answer<Vec<(i64, u64, u64)>>;
    /// The last `seconds` of speeds: time in ms, received and sent bytes a second.
    fn recent(&self, seconds: u32) -> Answer<Vec<(u64, u64, u64)>>;
    /// The latest speed, if any.
    fn live(&self) -> Option<Live>;
    /// Calls `on` for every event from now on.
    fn subscribe(&self, on: Box<dyn Fn(Event)>);
    /// While the window shows live figures it attaches, so the recorder
    /// samples at full rate.
    fn attach(&self, attached: bool);
    fn start_recorder(&self);
    /// The top bar extension's state.
    fn extension(&self) -> Answer<Extension>;
    fn enable_extension(&self) -> Answer<()>;
    /// The recorder's unit; an error where there is no systemd to ask.
    fn background(&self) -> Answer<Background>;
    /// Enables and starts, or disables and stops, the recorder's unit.
    fn set_background(&self, on: bool) -> Answer<()>;
    /// Removes all recorded usage; the recorder backs it up first.
    fn clear_history(&self) -> Answer<()>;
    /// The history file's size in bytes, if it can be seen.
    fn history_size(&self) -> Option<u64>;
}

/// Speed text as the bar shows it, for the fixture.
pub fn speed_text(rx: f64, tx: f64) -> (String, String) {
    let text = |v: f64| {
        let (n, u) = AutoUnit::new().format(v, Family::Bytes, 1.0);
        format!("{n} {u}")
    };
    (text(rx), text(tx))
}

/// Which fixture state a dump shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixtureState {
    Data,
    /// Nothing recorded yet.
    Empty,
    /// The recorder is not running.
    Off,
    /// A history problem.
    Notice,
    /// The top bar extension is missing, waits for a login, or is off.
    ExtensionMissing,
    ExtensionNeedsLogin,
    ExtensionOff,
}

/// The mockup's fixed usage. "Now" is Wednesday 16 December 2026, 14:02 UTC.
pub struct FixtureSource {
    fixture: Fixture,
    state: FixtureState,
    tz: TimeZone,
    listeners: RefCell<Vec<Listener>>,
}

impl FixtureSource {
    pub fn new(state: FixtureState, tz: TimeZone) -> Rc<Self> {
        Rc::new(Self {
            fixture: Fixture::new(),
            state,
            tz,
            listeners: RefCell::default(),
        })
    }

    fn nets(scope: &str) -> &'static [Net] {
        match scope {
            "iface:wlp0s20f3" => &[Net::Wifi],
            "iface:enp7s0f1" => &[Net::Ethernet],
            "iface:wg0" => &[Net::Vpn],
            // Unplugged, with no usage in the fixture's weeks.
            "iface:enp0s20f0u1" => &[],
            _ => &[Net::Wifi, Net::Ethernet],
        }
    }

    fn empty(&self) -> bool {
        self.state == FixtureState::Empty
    }

    /// One day's bytes, or nothing in the empty state.
    fn day(&self, date: Date, nets: &[Net]) -> (u64, u64) {
        if self.empty() {
            (0, 0)
        } else {
            self.fixture.day(date, nets)
        }
    }
}

impl DataSource for FixtureSource {
    fn tz(&self) -> TimeZone {
        self.tz.clone()
    }

    fn now(&self) -> Timestamp {
        fixture::TODAY
            .at(fixture::NOW_HOUR as i8, 2, 0, 0)
            .to_zoned_datetime(self.tz.clone())
            .map(|z| z.timestamp())
            .unwrap_or(Timestamp::UNIX_EPOCH)
    }

    fn status(&self) -> Status {
        Status {
            running: self.state != FixtureState::Off,
            notice: if self.state == FixtureState::Notice {
                netglance_core::contract::Health::DiskFull
                    .notice()
                    .to_owned()
            } else {
                String::new()
            },
        }
    }

    fn scopes(&self) -> Answer<Vec<Scope>> {
        let today = |nets: &[Net]| self.day(fixture::TODAY, nets);
        let scope = |id: &str, name: &str, subtitle: &str, icon, in_all| Scope {
            connected: id != "iface:enp0s20f0u1",
            // 2 December, 15:10 in India: the mockup's "Last seen 2 December".
            last_seen: (id == "iface:enp0s20f0u1").then_some(1_796_204_400),
            tunnel: id == "iface:wg0",
            iface: id.strip_prefix("iface:").unwrap_or("").to_owned(),
            id: id.to_owned(),
            name: name.to_owned(),
            subtitle: subtitle.to_owned(),
            icon,
            in_all,
            today: today(Self::nets(id)),
        };
        Box::pin(ready(Ok(vec![
            scope(
                "all",
                "All networks",
                "Wi-Fi and Ethernet",
                "network-transmit-receive-symbolic",
                true,
            ),
            scope(
                "iface:wlp0s20f3",
                "Wi-Fi",
                "wlp0s20f3, connected to Home",
                "network-wireless-symbolic",
                true,
            ),
            scope(
                "iface:enp7s0f1",
                "Ethernet",
                "enp7s0f1, not connected",
                "network-wired-symbolic",
                true,
            ),
            scope(
                "iface:wg0",
                "VPN",
                "wg0, not counted in All networks",
                "network-vpn-symbolic",
                false,
            ),
            scope(
                "iface:enp0s20f0u1",
                "USB tethering",
                "enp0s20f0u1, not connected",
                "phone-symbolic",
                true,
            ),
        ])))
    }

    fn daily(&self, scope: &str, days: u32) -> Answer<Vec<(Date, u64, u64)>> {
        let nets = Self::nets(scope);
        let rows = (0..days)
            .rev()
            .map(|back| {
                let d = fixture::TODAY.saturating_sub(jiff::Span::new().days(i64::from(back)));
                let (rx, tx) = self.day(d, nets);
                (d, rx, tx)
            })
            .collect();
        Box::pin(ready(Ok(rows)))
    }

    fn series(
        &self,
        scope: &str,
        from: i64,
        to: i64,
        step: &'static str,
    ) -> Answer<Vec<(i64, u64, u64)>> {
        let nets = Self::nets(scope);
        let tz = self.tz.clone();
        let local = |t: i64| Timestamp::from_second(t).map(|t| t.to_zoned_datetime(tz.clone()));
        let mut points = Vec::new();
        let mut t = from;
        while t < to {
            let Ok(z) = local(t) else { break };
            let (rx, tx, next) = match step {
                "hour" => {
                    let (rx, tx) = if self.empty() {
                        (0, 0)
                    } else {
                        self.fixture.hour(z.date(), z.hour() as u8, nets)
                    };
                    (rx, tx, t + 3600)
                }
                "month" => {
                    let first = z.date().first_of_month();
                    let mut sum = (0u64, 0u64);
                    let mut d = first;
                    while d.month() == first.month() {
                        let (r, x) = self.day(d, nets);
                        sum = (sum.0 + r, sum.1 + x);
                        d = d.tomorrow().unwrap_or(d);
                        if d == first {
                            break;
                        }
                    }
                    let next = netglance_core::days::day_bounds(first.last_of_month(), &tz)
                        .map_or(to, |b| b.1);
                    (sum.0, sum.1, next)
                }
                _ => {
                    let (rx, tx) = self.day(z.date(), nets);
                    let next = netglance_core::days::day_bounds(z.date(), &tz).map_or(to, |b| b.1);
                    (rx, tx, next)
                }
            };
            points.push((t, rx, tx));
            if next <= t {
                break;
            }
            t = next;
        }
        Box::pin(ready(Ok(points)))
    }

    fn recent(&self, seconds: u32) -> Answer<Vec<(u64, u64, u64)>> {
        // The mockup's trace, cycled so that the last second is its twelfth
        // step (9.40 MB/s down, 388 kB/s up), quiet between bursts.
        let end = u64::try_from(self.now().as_millisecond()).unwrap_or(0);
        let n = u64::from(seconds);
        let points = (0..n)
            .map(|i| {
                let back = n - 1 - i;
                // Counting back from step 11; past the trace's start it is quiet.
                let k = (11 + 120 - (back as usize % 120)) % 120;
                let (rx, tx) = fixture::TRACE.get(k).copied().unwrap_or((40e3, 12e3));
                (end - back * 1000, rx as u64, tx as u64)
            })
            .collect();
        Box::pin(ready(Ok(points)))
    }

    fn live(&self) -> Option<Live> {
        (self.state != FixtureState::Off).then(|| {
            let (rx, tx) = fixture::TRACE[11];
            let (rx_text, tx_text) = speed_text(rx, tx);
            Live {
                rx_bps: rx as u64,
                tx_bps: tx as u64,
                rx_text,
                tx_text,
            }
        })
    }

    fn subscribe(&self, on: Box<dyn Fn(Event)>) {
        self.listeners.borrow_mut().push(on);
    }

    fn attach(&self, _attached: bool) {}

    fn start_recorder(&self) {}

    fn extension(&self) -> Answer<Extension> {
        Box::pin(ready(Ok(match self.state {
            FixtureState::ExtensionMissing => Extension::NotInstalled,
            FixtureState::ExtensionNeedsLogin => Extension::NeedsLogin,
            FixtureState::ExtensionOff => Extension::Disabled,
            _ => Extension::Active,
        })))
    }

    fn enable_extension(&self) -> Answer<()> {
        Box::pin(ready(Ok(())))
    }

    fn background(&self) -> Answer<Background> {
        // Recording since Tuesday 14:10, as the mockup says.
        let since = fixture::TODAY
            .yesterday()
            .ok()
            .and_then(|d| d.at(14, 10, 0, 0).to_zoned_datetime(self.tz.clone()).ok())
            .map(|z| z.timestamp().as_second());
        let running = self.state != FixtureState::Off;
        Box::pin(ready(Ok(Background {
            enabled: true,
            running,
            since: since.filter(|_| running),
        })))
    }

    fn set_background(&self, _on: bool) -> Answer<()> {
        Box::pin(ready(Ok(())))
    }

    fn clear_history(&self) -> Answer<()> {
        Box::pin(ready(Ok(())))
    }

    fn history_size(&self) -> Option<u64> {
        Some(2_400_000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::FutureExt;
    use netglance_core::units::total;

    #[test]
    fn the_fixture_answers_like_the_recorder() {
        let src = FixtureSource::new(FixtureState::Data, TimeZone::UTC);
        assert_eq!(src.today(), fixture::TODAY);
        let scopes = src.scopes().now_or_never().expect("ready").expect("ok");
        assert_eq!(scopes.len(), 5);
        assert_eq!(total(scopes[0].today.0 + scopes[0].today.1), "2.67 GB");
        // The unplugged phone: listed, counted in All, no bytes today.
        let phone = &scopes[4];
        assert_eq!(
            (phone.name.as_str(), phone.connected, phone.in_all),
            ("USB tethering", false, true)
        );
        assert_eq!(phone.today, (0, 0));
        let week = src
            .daily("all", 7)
            .now_or_never()
            .expect("ready")
            .expect("ok");
        assert_eq!(week.last().map(|d| d.0), Some(fixture::TODAY));
        let span = crate::model::span(crate::model::Period::Month, fixture::TODAY, &TimeZone::UTC);
        let days = src
            .series("all", span.from_utc, span.to_utc, "day")
            .now_or_never()
            .expect("ready")
            .expect("ok");
        assert_eq!(days.len(), 31);
        let year = crate::model::span(crate::model::Period::Year, fixture::TODAY, &TimeZone::UTC);
        let months = src
            .series("all", year.from_utc, year.to_utc, "month")
            .now_or_never()
            .expect("ready")
            .expect("ok");
        assert_eq!(months.len(), 12);
        let recent = src.recent(300).now_or_never().expect("ready").expect("ok");
        assert_eq!(recent.len(), 300);
        assert_eq!((recent[299].1, recent[299].2), (9_400_000, 388_000));
        assert_eq!(src.live().map(|l| l.rx_text), Some("9.40 MB/s".to_owned()));
    }

    #[test]
    fn the_empty_state_has_no_figures() {
        let src = FixtureSource::new(FixtureState::Empty, TimeZone::UTC);
        let week = src
            .daily("all", 7)
            .now_or_never()
            .expect("ready")
            .expect("ok");
        assert!(week.iter().all(|d| d.1 == 0 && d.2 == 0));
    }
}
