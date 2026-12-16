//! The running recorder without its main loop: samples go into `Live`, and
//! every commit interval the bytes, the counter state, the interfaces and
//! the events are written in one transaction. A crash between commits loses
//! nothing: on the next start the saved counters give the bytes of the gap.

use std::path::{Path, PathBuf};
use std::time::Duration;

use jiff::civil::Date;
use jiff::tz::TimeZone;
use netglance_core::contract::{self, Health};
use netglance_core::days::{day_bounds, day_key, last_days, local_date};
use netglance_core::engine::{Engine, Event};
use netglance_core::interfaces::Role;
use netglance_core::queries::{self, Cover};
use netglance_core::scope::{Membership, Scope};
use netglance_core::store::{self, Batch, EventRow, IfaceInfo, NetworkInfo, RecordedIface, Store};

use crate::live::{Display, Live, Outcome};
use crate::log;
use crate::nm;
use crate::sources::Source;

/// Time between commits unless the settings say otherwise.
pub const COMMIT_EVERY: Duration = Duration::from_secs(60);

/// Most points one series answer may hold.
pub const MAX_POINTS: i64 = 20_000;

/// Most days one daily answer may cover: ten years.
pub const MAX_DAYS: u32 = 3_660;

/// One day of the card: label ("Thu 10 Dec", "Today"), short label
/// ("Thu"), received and sent text, received and sent bar heights (0 to 1).
pub type CardDay = (String, String, String, String, f64, f64);

/// Everything the card shows, ready to display.
#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    pub today: (String, String),
    pub days: Vec<CardDay>,
    pub total: (String, String),
}

/// Why a client's request was not answered.
#[derive(Debug)]
pub enum QueryError {
    /// The request itself is wrong.
    Invalid(String),
    Store(store::Error),
    Backup(std::io::Error),
    /// The history cannot be used now.
    Unavailable(String),
}

impl std::fmt::Display for QueryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            QueryError::Invalid(why) => write!(f, "{why}"),
            QueryError::Store(e) => write!(f, "{e}"),
            QueryError::Backup(e) => {
                write!(f, "no backup could be made, so nothing was cleared: {e}")
            }
            QueryError::Unavailable(why) => write!(f, "{why}"),
        }
    }
}

impl From<store::Error> for QueryError {
    fn from(e: store::Error) -> Self {
        QueryError::Store(e)
    }
}

fn invalid(why: impl Into<String>) -> QueryError {
    QueryError::Invalid(why.into())
}

fn parse_scope(text: &str) -> Result<Scope, QueryError> {
    contract::parse_scope(text).ok_or_else(|| invalid(format!("not a scope: {text}")))
}

/// The first local day that starts at or after `before`: a clear removes
/// the days before it whole.
fn first_kept_day(before: i64, tz: &TimeZone) -> String {
    let Some(day) = local_date(before, tz) else {
        return if before > 0 {
            "9999-12-31"
        } else {
            "0000-01-01"
        }
        .to_owned();
    };
    if day_bounds(day, tz).map(|b| b.0) == Some(before) {
        day_key(day)
    } else {
        day.tomorrow()
            .map_or_else(|_| "9999-12-31".to_owned(), day_key)
    }
}

/// Every day from `first` to `last`, at most `MAX_DAYS`.
fn days_between(first: Date, last: Date) -> Result<Vec<Date>, QueryError> {
    let mut days = Vec::new();
    let mut day = first;
    while day <= last {
        if days.len() >= MAX_DAYS as usize {
            return Err(invalid("too many days for one answer"));
        }
        days.push(day);
        day = day.tomorrow().map_err(|e| invalid(e.to_string()))?;
    }
    Ok(days)
}

/// A free name for a backup in `dir`, from the time.
fn backup_path(dir: &Path, utc_s: i64) -> PathBuf {
    let stamp = jiff::Timestamp::from_second(utc_s)
        .map(|t| t.strftime("%Y%m%d-%H%M%S").to_string())
        .unwrap_or_else(|_| utc_s.to_string());
    let mut path = dir.join(format!("history-{stamp}.sqlite3"));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("history-{stamp}-{n}.sqlite3"));
        n += 1;
    }
    path
}

fn event_row(ts: i64, event: &Event) -> EventRow {
    let (kind, name, detail) = match event {
        Event::Reset { name } => ("reset", name, "the counter went down".to_owned()),
        Event::Wrapped { name } => ("wrapped", name, "the 32-bit counter wrapped".to_owned()),
        Event::Recreated { name } => ("recreated", name, "the interface was made again".to_owned()),
        Event::Dropped { name, rx, tx } => (
            "dropped",
            name,
            format!("{rx} bytes in and {tx} out left out: more than the link could carry"),
        ),
        Event::Gap {
            name,
            rx,
            tx,
            seconds,
        } => (
            "gap",
            name,
            format!(
                "{rx} bytes in and {tx} out while the recorder was not running ({seconds:.0} s)"
            ),
        ),
        Event::SinceBoot { name, rx, tx } => (
            "since-boot",
            name,
            format!("{rx} bytes in and {tx} out since the machine started"),
        ),
    };
    EventRow {
        ts,
        kind: kind.to_owned(),
        iface: Some(name.clone()),
        detail,
    }
}

pub struct Service {
    source: Box<dyn Source>,
    live: Live,
    /// The history, or an in-memory stand-in while it cannot be used.
    store: Store,
    /// The interfaces the history holds (see `reload_recorded`).
    recorded: Vec<RecordedIface>,
    /// Interfaces seen since the last write, so one unplugged before it is
    /// still written with its own kind.
    unwritten: std::collections::BTreeMap<String, IfaceInfo>,
    /// What "All" covers in history queries (see `refresh_history_all`).
    history_all: std::collections::BTreeSet<String>,
    /// `store` is the real history.
    persistent: bool,
    /// Where the real history is, to try again while it cannot be used.
    reopen: Option<PathBuf>,
    /// Events since the last commit.
    events: Vec<EventRow>,
    commit_every: Duration,
    /// Monotonic time of the last successful commit.
    committed_at: Option<u64>,
    /// Monotonic and wall-clock time of the last sample.
    mono_ns: u64,
    utc_s: i64,
    read_failing: bool,
    /// What `History1.Health` reports: the last write's outcome.
    health: Health,
    /// The local day of a write not yet announced with `HistoryChanged`.
    changed_day: Option<String>,
    /// Where a backup goes before history is cleared.
    backup_dir: Option<PathBuf>,
    /// Days of 5-minute detail to keep; -1 keeps it for ever.
    retention_days: i32,
    /// Monotonic time of the last prune.
    pruned_at: Option<u64>,
    /// What NetworkManager said last; empty without it.
    devices: nm::Devices,
    /// Networks seen since the last commit, to write with it.
    seen: std::collections::BTreeMap<String, NetworkInfo>,
    /// Whether network names are stored.
    record_names: bool,
    /// Monotonic time of the last look at the time zone.
    zone_checked_at: Option<u64>,
}

/// How often the time zone is looked at again.
const ZONE_EVERY_NS: u64 = 60 * 1_000_000_000;

/// How often old detail is pruned.
const PRUNE_EVERY_NS: u64 = 86_400 * 1_000_000_000;

impl Service {
    /// Starts from what the history saved, takes the first sample and
    /// writes the counter state at once, so even a crash in the first
    /// minute loses nothing.
    ///
    /// A history that cannot be opened (an unwritable folder, a damaged or
    /// newer file) is never touched: counts are kept in memory, every query
    /// still answers, `Health` says what is wrong, and the file is tried
    /// again at each commit (see `set_reopen`). Fails only when not even
    /// the in-memory stand-in can be made.
    pub fn start(
        source: Box<dyn Source>,
        opened: Result<Store, store::Error>,
        tz: TimeZone,
    ) -> Result<Self, store::Error> {
        let read = opened.and_then(|store| {
            let first_run = !store.has_history()?;
            let saved = store.saved()?;
            let newest = store.newest_bucket()?;
            Ok((store, first_run, saved, newest))
        });
        let (store, persistent, health, first_run, saved, newest) = match read {
            Ok((store, first_run, saved, newest)) => {
                (store, true, Health::Ok, first_run, saved, newest)
            }
            Err(e) => {
                log::error(&format!(
                    "cannot use the history: {e}; counting in memory and trying again every interval"
                ));
                (
                    Store::open_in_memory()?,
                    false,
                    e.health(),
                    true,
                    Vec::new(),
                    None,
                )
            }
        };
        let engine = Engine::new(source.boot_id(), saved, first_run);
        let mut service = Self {
            source,
            live: Live::new(engine, tz),
            store,
            persistent,
            reopen: None,
            events: Vec::new(),
            commit_every: COMMIT_EVERY,
            committed_at: None,
            mono_ns: 0,
            utc_s: 0,
            read_failing: false,
            health,
            changed_day: None,
            backup_dir: None,
            retention_days: -1,
            pruned_at: None,
            devices: nm::Devices::new(),
            seen: std::collections::BTreeMap::new(),
            record_names: true,
            zone_checked_at: None,
            recorded: Vec::new(),
            unwritten: std::collections::BTreeMap::new(),
            history_all: std::collections::BTreeSet::new(),
        };
        service.reload_recorded();
        if let Some(newest) = newest {
            service.live.set_latest(newest);
        }
        service.wake();
        service.commit();
        Ok(service)
    }

    pub fn live(&self) -> &Live {
        &self.live
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn source(&self) -> &dyn Source {
        self.source.as_ref()
    }

    pub fn set_commit_every(&mut self, every: Duration) {
        self.commit_every = every;
    }

    pub fn set_display(&mut self, display: Display) {
        self.live.set_display(display);
    }

    /// The user's switches for "All".
    pub fn set_membership(&mut self, membership: Membership) {
        let known = self.source.known();
        self.live.set_membership(membership, &known);
        self.refresh_history_all();
    }

    /// The interfaces the history holds, read again after a write that may
    /// have added one.
    fn reload_recorded(&mut self) {
        if self.persistent
            && let Ok(recorded) = self.store.recorded_interfaces()
        {
            self.recorded = recorded;
        }
        self.refresh_history_all();
    }

    /// What "All" covers in the history: every recorded interface that
    /// counts, present or gone (a phone unplugged keeps its bytes in All),
    /// and those present now, whose newest bytes may not be written yet.
    fn refresh_history_all(&mut self) {
        let mut all = self.live.all().clone();
        all.extend(
            self.live
                .membership()
                .all_of(self.recorded.iter().map(|r| &r.iface)),
        );
        self.history_all = all;
    }

    /// Days of 5-minute detail to keep (-1: for ever). Pruning runs at the
    /// next wake-up, then once a day.
    pub fn set_retention(&mut self, days: i32) {
        self.retention_days = days;
        self.pruned_at = None;
    }

    fn maybe_prune(&mut self) {
        if self.retention_days < 0
            || self
                .pruned_at
                .is_some_and(|at| self.mono_ns.saturating_sub(at) < PRUNE_EVERY_NS)
        {
            return;
        }
        self.pruned_at = Some(self.mono_ns);
        let cutoff = self.utc_s - i64::from(self.retention_days) * 86_400;
        match self.store.prune(cutoff, self.utc_s) {
            Ok(0) => {}
            Ok(n) => log::info(&format!(
                "removed {n} five-minute rows older than {} days; daily totals are kept",
                self.retention_days
            )),
            Err(e) => log::warning(&format!("cannot remove old detail: {e}")),
        }
    }

    /// What NetworkManager says now. Bytes from here on are recorded under
    /// each interface's connection.
    pub fn set_devices(&mut self, devices: nm::Devices) {
        let networks = devices
            .iter()
            .filter_map(|(iface, d)| Some((iface.clone(), d.network.as_ref()?.uuid.clone())))
            .collect();
        self.live.set_networks(networks);
        self.devices = devices;
        self.note_networks();
    }

    pub fn devices(&self) -> &nm::Devices {
        &self.devices
    }

    /// Lists the current networks for the next commit, with their names
    /// only when names are stored.
    fn note_networks(&mut self) {
        for network in self.devices.values().filter_map(|d| d.network.as_ref()) {
            self.seen.insert(
                network.uuid.clone(),
                NetworkInfo {
                    uuid: network.uuid.clone(),
                    name: self.record_names.then(|| network.name.clone()),
                    kind: Some(network.kind.clone()),
                    metered: network.metered,
                },
            );
        }
    }

    /// Whether network names are stored. Turning it off also removes the
    /// names already stored.
    pub fn set_record_names(&mut self, on: bool) {
        let was = std::mem::replace(&mut self.record_names, on);
        if was && !on {
            for info in self.seen.values_mut() {
                info.name = None;
            }
            match self.store.forget_network_names(self.utc_s) {
                Ok(n) if n > 0 => log::info(&format!("removed {n} stored network names")),
                Ok(_) => {}
                Err(e) => log::warning(&format!("cannot remove the stored network names: {e}")),
            }
        }
        if on && !was {
            self.note_networks();
        }
    }

    /// Where to open the history again while it cannot be used.
    pub fn set_reopen(&mut self, path: PathBuf) {
        self.reopen = Some(path);
    }

    pub fn set_backup_dir(&mut self, dir: PathBuf) {
        self.backup_dir = Some(dir);
    }

    /// Writing problems first, then a clock too wrong to record by.
    pub fn health(&self) -> Health {
        match self.health {
            Health::Ok if self.live.clock_wrong() => Health::ClockUnsynced,
            health => health,
        }
    }

    /// The machine has resumed from sleep.
    pub fn resumed(&mut self) {
        self.live.resumed();
    }

    /// Looks at the time zone again, at most once a minute.
    fn check_zone(&mut self) {
        if self
            .zone_checked_at
            .is_some_and(|at| self.mono_ns.saturating_sub(at) < ZONE_EVERY_NS)
        {
            return;
        }
        self.zone_checked_at = Some(self.mono_ns);
        let tz = self.source.zone();
        if &tz != self.live.tz() {
            let name = |z: &TimeZone| z.iana_name().unwrap_or("an unnamed zone").to_owned();
            let detail = format!("{} to {}", name(self.live.tz()), name(&tz));
            log::info(&format!("the time zone changed: {detail}"));
            // In the history too: days written before and after a change
            // are each in the zone of their time.
            self.events.push(EventRow {
                ts: self.utc_s,
                kind: "zone".into(),
                iface: None,
                detail,
            });
            self.live.set_tz(tz);
        }
    }

    /// The local day of the last write, once per write: for `HistoryChanged`.
    pub fn take_changed_day(&mut self) -> Option<String> {
        self.changed_day.take()
    }

    fn today(&self) -> Option<Date> {
        local_date(self.utc_s, self.live.tz())
    }

    fn cover<'a>(&'a self, scope: &'a Scope) -> Cover<'a> {
        Cover {
            scope,
            all: &self.history_all,
            pending: Some(self.live.pending()),
        }
    }

    /// Interfaces the history holds that are not present now: name, kind,
    /// label, counted in All, last seen (UTC seconds). Gone ones keep their
    /// place in All (`refresh_history_all`), so the app lists them too.
    pub fn absent(&self) -> Vec<(String, String, String, bool, i64)> {
        let present: std::collections::BTreeSet<String> = self
            .source
            .known()
            .iter()
            .map(|k| k.iface.name.clone())
            .collect();
        self.recorded
            .iter()
            .filter(|r| !present.contains(&r.iface.name))
            .map(|r| {
                (
                    r.iface.name.clone(),
                    r.iface.kind.key().to_owned(),
                    r.iface.label().to_owned(),
                    self.live.membership().in_all(&r.iface),
                    r.last_seen,
                )
            })
            .collect()
    }

    /// Every recorded interface present now: name, kind, label, up, in All.
    pub fn interfaces(&self) -> Vec<(String, String, String, bool, bool)> {
        self.source
            .known()
            .into_iter()
            .map(|k| &k.iface)
            .filter(|i| i.role() != Role::Ignored)
            .map(|i| {
                (
                    i.name.clone(),
                    i.kind.key().to_owned(),
                    i.label().to_owned(),
                    self.source.is_up(&i.name),
                    self.live.all().contains(&i.name),
                )
            })
            .collect()
    }

    /// The last `days` local days for a scope, oldest first.
    pub fn daily(&self, scope: &str, days: u32) -> Result<Vec<(String, u64, u64)>, QueryError> {
        if !(1..=MAX_DAYS).contains(&days) {
            return Err(invalid(format!("days must be from 1 to {MAX_DAYS}")));
        }
        let scope = parse_scope(scope)?;
        let today = self
            .today()
            .ok_or_else(|| invalid("the clock is out of range"))?;
        Ok(self
            .store
            .daily(&last_days(today, days as usize), self.cover(&scope))?
            .into_iter()
            .map(|(day, c)| (day_key(day), c.rx, c.tx))
            .collect())
    }

    /// Bytes between two moments, from the 5-minute rows.
    pub fn totals(&self, scope: &str, from: i64, to: i64) -> Result<(u64, u64), QueryError> {
        if from > to {
            return Err(invalid("the range ends before it starts"));
        }
        let scope = parse_scope(scope)?;
        let c = self.store.totals(from, to, self.cover(&scope))?;
        Ok((c.rx, c.tx))
    }

    /// A series between two moments: `5min`, `hour` (local hours), `day`
    /// (local days) or `month`. Each point is the UTC start of its step.
    pub fn series(
        &self,
        scope: &str,
        from: i64,
        to: i64,
        step: &str,
    ) -> Result<Vec<(i64, u64, u64)>, QueryError> {
        if from >= to {
            return Ok(Vec::new());
        }
        let scope = parse_scope(scope)?;
        let tz = self.live.tz();
        let cover = self.cover(&scope);
        let fine = |seconds: i64, step| -> Result<Vec<(i64, u64, u64)>, QueryError> {
            if (to - from) / seconds > MAX_POINTS {
                return Err(invalid("too long a range for this step"));
            }
            Ok(self
                .store
                .series(from, to, step, tz, cover)?
                .into_iter()
                .map(|(t, c)| (t, c.rx, c.tx))
                .collect())
        };
        let start = |d: Date| day_bounds(d, tz).map_or(0, |b| b.0);
        match step {
            "5min" => fine(
                netglance_core::days::BUCKET_SECONDS,
                queries::Step::FiveMinutes,
            ),
            "hour" => fine(3600, queries::Step::Hour),
            "day" | "month" => {
                let first =
                    local_date(from, tz).ok_or_else(|| invalid("the range is out of range"))?;
                let last =
                    local_date(to - 1, tz).ok_or_else(|| invalid("the range is out of range"))?;
                if step == "day" {
                    let days = days_between(first, last)?;
                    return Ok(self
                        .store
                        .daily(&days, cover)?
                        .into_iter()
                        .map(|(d, c)| (start(d), c.rx, c.tx))
                        .collect());
                }
                let months = (i64::from(last.year()) * 12 + i64::from(last.month()))
                    - (i64::from(first.year()) * 12 + i64::from(first.month()))
                    + 1;
                let keys =
                    queries::last_months(last, usize::try_from(months).unwrap_or(0).min(1200));
                Ok(self
                    .store
                    .monthly(&keys, cover)?
                    .into_iter()
                    .map(|(key, c)| {
                        let first_day =
                            jiff::civil::Date::strptime("%Y-%m-%d", format!("{key}-01")).ok();
                        (first_day.map_or(0, start), c.rx, c.tx)
                    })
                    .collect())
            }
            _ => Err(invalid(format!("not a step: {step}"))),
        }
    }

    /// The live buffer, for the bar's scope.
    pub fn recent(&self, seconds: u32) -> Vec<(u64, u64, u64)> {
        self.live.recent(seconds)
    }

    /// Deletes a scope's history from before a moment, after writing a
    /// backup; `all` here means every interface. Returns the rows deleted.
    pub fn clear_history(&mut self, scope: &str, before: i64) -> Result<usize, QueryError> {
        if !self.persistent {
            return Err(QueryError::Unavailable(format!(
                "the history cannot be used now ({})",
                self.health().key()
            )));
        }
        let names = match parse_scope(scope)? {
            Scope::All => None,
            Scope::One(name) => Some(vec![name]),
            Scope::Set(_) => return Err(invalid("one interface or all")),
        };
        // Everything counted goes into the file first, so the backup holds it.
        if !self.commit() {
            return Err(QueryError::Unavailable(format!(
                "the history cannot be written now ({})",
                self.health().key()
            )));
        }
        if let Some(dir) = &self.backup_dir {
            crate::saving::make_private_dir(dir).map_err(QueryError::Backup)?;
            self.store
                .backup(&backup_path(dir, self.utc_s))
                .map_err(|e| QueryError::Backup(std::io::Error::other(e.to_string())))?;
        }
        let first_kept = first_kept_day(before, self.live.tz());
        let deleted = self
            .store
            .clear(names.as_deref(), before, &first_kept, self.utc_s)?;
        self.live
            .forget_pending(names.as_deref(), before, &first_kept);
        self.changed_day = self.today().map(day_key);
        Ok(deleted)
    }

    /// Changes what the bar shows.
    pub fn set_scope(&mut self, scope: Scope) {
        self.live.set_scope(scope);
    }

    /// The bar's scope over the last seven local days, oldest first, with
    /// the bytes not written yet: the card's figures.
    pub fn week(&self) -> Result<Vec<(String, u64, u64)>, store::Error> {
        let Some(today) = local_date(self.utc_s, self.live.tz()) else {
            return Ok(Vec::new());
        };
        let cover = Cover {
            scope: self.live.scope(),
            all: &self.history_all,
            pending: Some(self.live.pending()),
        };
        Ok(self
            .store
            .daily(&last_days(today, 7), cover)?
            .into_iter()
            .map(|(day, c)| (day_key(day), c.rx, c.tx))
            .collect())
    }

    /// The card's figures for the bar's scope: today, the last seven days
    /// with their bar heights against the chart's rounded top, and the
    /// week's total; all formatted as the mockup formats totals.
    pub fn card(&self) -> Result<Card, store::Error> {
        use netglance_core::units::total;
        let Some(today) = self.today() else {
            return Ok(Card {
                today: (total(0), total(0)),
                days: Vec::new(),
                total: (total(0), total(0)),
            });
        };
        let cover = Cover {
            scope: self.live.scope(),
            all: &self.history_all,
            pending: Some(self.live.pending()),
        };
        let rows = self.store.daily(&last_days(today, 7), cover)?;
        let top = netglance_core::chart::scale(
            rows.iter().map(|(_, c)| c.rx.max(c.tx)).max().unwrap_or(0),
        )
        .top;
        let height = |v: u64| {
            if top > 0.0 {
                (v as f64 / top).min(1.0)
            } else {
                0.0
            }
        };
        let last = rows.len().saturating_sub(1);
        let days = rows
            .iter()
            .enumerate()
            .map(|(i, (day, c))| {
                let label = if i == last {
                    "Today".to_owned()
                } else {
                    day.strftime("%a %-d %b").to_string()
                };
                (
                    label,
                    day.strftime("%a").to_string(),
                    total(c.rx),
                    total(c.tx),
                    height(c.rx),
                    height(c.tx),
                )
            })
            .collect();
        let sum = rows.iter().fold((0u64, 0u64), |s, (_, c)| {
            (s.0.saturating_add(c.rx), s.1.saturating_add(c.tx))
        });
        let now = rows.last().map(|(_, c)| *c).unwrap_or_default();
        Ok(Card {
            today: (total(now.rx), total(now.tx)),
            days,
            total: (total(sum.0), total(sum.1)),
        })
    }

    /// One wake-up: one sample, whatever time has passed since the last,
    /// and a commit when one is due.
    pub fn wake(&mut self) -> Option<Outcome> {
        let sample = match self.source.sample() {
            Ok(sample) => sample,
            Err(e) => {
                if !self.read_failing {
                    log::error(&format!("cannot read the network counters: {e}"));
                    self.read_failing = true;
                }
                return None;
            }
        };
        if self.read_failing {
            log::info("reading the network counters works again");
            self.read_failing = false;
        }
        let known = self.source.known();
        let outcome = self.live.step(&sample, &known);
        if sample.refreshed {
            for k in known.iter().filter(|k| k.iface.role() != Role::Ignored) {
                self.unwritten.insert(
                    k.iface.name.clone(),
                    IfaceInfo {
                        name: k.iface.name.clone(),
                        kind: k.iface.kind,
                        usb: k.iface.usb,
                    },
                );
            }
            self.refresh_history_all();
        }
        self.mono_ns = sample.clock.mono_ns;
        self.utc_s = sample.utc_ms.div_euclid(1000);
        for event in &outcome.step.events {
            self.events.push(event_row(self.utc_s, event));
        }
        let due = self.committed_at.is_none_or(|at| {
            self.mono_ns.saturating_sub(at)
                >= u64::try_from(self.commit_every.as_nanos()).unwrap_or(u64::MAX)
        });
        if due && self.committed_at.is_some() {
            self.commit();
        }
        self.maybe_prune();
        self.check_zone();
        Some(outcome)
    }

    /// Writes everything held in memory. On failure it is all kept, to try
    /// again at the next commit.
    /// Empties the history's write-ahead log into the file, on the way out.
    pub fn checkpoint(&self) {
        if self.persistent
            && let Err(e) = self.store.checkpoint()
        {
            crate::log::warning(&format!("cannot fold the log into the history: {e}"));
        }
    }

    pub fn commit(&mut self) -> bool {
        if !self.persistent {
            match self.reopen.as_deref().map(Store::open) {
                Some(Ok(store)) => {
                    if let Ok(Some(newest)) = store.newest_bucket() {
                        self.live.set_latest(newest);
                    }
                    self.store = store;
                    self.persistent = true;
                }
                Some(Err(e)) => {
                    self.health = e.health();
                    self.committed_at = Some(self.mono_ns);
                    return false;
                }
                None => {
                    self.committed_at = Some(self.mono_ns);
                    return false;
                }
            }
        }
        // Present ones as they are now, then any gone since the last write.
        let mut ifaces: Vec<IfaceInfo> = self
            .source
            .known()
            .into_iter()
            .filter(|k| k.iface.role() != Role::Ignored)
            .map(|k| IfaceInfo {
                name: k.iface.name.clone(),
                kind: k.iface.kind,
                usb: k.iface.usb,
            })
            .collect();
        for (name, info) in &self.unwritten {
            if !ifaces.iter().any(|i| &i.name == name) {
                ifaces.push(info.clone());
            }
        }
        let state = self.live.snapshot();
        let networks: Vec<NetworkInfo> = self.seen.values().cloned().collect();
        let batch = Batch {
            now: self.utc_s,
            pending: Some(self.live.pending()),
            state: &state,
            ifaces: &ifaces,
            networks: &networks,
            events: &self.events,
        };
        match self.store.commit(&batch) {
            Ok(()) => {
                self.live.clear_pending();
                self.unwritten.clear();
                self.reload_recorded();
                self.events.clear();
                self.seen.clear();
                self.committed_at = Some(self.mono_ns);
                self.changed_day = self.today().map(day_key);
                if self.health != Health::Ok {
                    log::info("the history can be written again");
                    self.health = Health::Ok;
                }
                true
            }
            Err(e) => {
                if self.health == Health::Ok {
                    log::error(&format!("cannot write the history: {e}"));
                }
                self.health = e.health();
                // A damaged file is let go, so that it is left as it is and
                // a file put in its place is opened at the next try. A full
                // disk or a failed write keeps the file: space can come back.
                if self.health == Health::Damaged
                    && let Ok(stand_in) = Store::open_in_memory()
                {
                    log::error(
                        "the history is damaged; counting in memory and trying again every interval",
                    );
                    self.store = stand_in;
                    self.persistent = false;
                }
                // Try again after another interval, not at every sample.
                self.committed_at = Some(self.mono_ns);
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::Sources;
    use crate::sources::tests::FakeRoot;
    use netglance_core::counters::Counters;

    fn totals(store: &Store) -> Counters {
        store
            .daily_rows()
            .expect("days")
            .iter()
            .fold(Counters::default(), |sum, r| Counters {
                rx: sum.rx + r.bytes.rx,
                tx: sum.tx + r.bytes.tx,
            })
    }

    fn start(root: &FakeRoot) -> Service {
        let store = Store::open(&root.0.join("history.sqlite3")).expect("store");
        let source = Sources::open(&root.0).expect("sources");
        Service::start(Box::new(source), Ok(store), TimeZone::UTC).expect("start")
    }

    #[test]
    fn a_time_zone_change_is_written_as_an_event() {
        if std::env::var_os("TZ").is_some_and(|v| !v.is_empty()) {
            return; // TZ overrides the fake root's zone
        }
        let root = FakeRoot::new();
        root.iface("eth0", 2, true);
        root.counters(&[("eth0", 1_000, 100)]);
        let set_zone = |name: &str| {
            let etc = root.0.join("etc");
            std::fs::create_dir_all(&etc).expect("etc");
            let link = etc.join("localtime");
            let _ = std::fs::remove_file(&link);
            std::os::unix::fs::symlink(format!("/usr/share/zoneinfo/{name}"), &link).expect("link");
        };
        set_zone("Asia/Kolkata");
        let mut service = start(&root);
        set_zone("Europe/London");
        // The zone is looked at once a minute; the test does not wait.
        service.zone_checked_at = None;
        service.wake();
        assert!(service.commit());
        let zones: Vec<String> = service
            .store()
            .events()
            .expect("events")
            .into_iter()
            .filter(|e| e.kind == "zone")
            .map(|e| e.detail)
            .collect();
        // (The test's service starts in UTC, so its first look also finds a
        // change; the recorder starts in the zone it reads.)
        assert_eq!(
            zones.last().map(String::as_str),
            Some("Asia/Kolkata to Europe/London")
        );
    }

    #[test]
    fn a_device_that_goes_keeps_its_bytes_in_all() {
        let root = FakeRoot::new();
        root.iface("eth0", 2, true).iface("usb0", 3, true);
        let (mut e, mut u) = ((1_000_000u64, 50_000u64), (2_000_000u64, 80_000u64));
        root.counters(&[("eth0", e.0, e.1), ("usb0", u.0, u.1)]);
        let mut service = start(&root);
        for _ in 0..3 {
            e = (e.0 + 10_000, e.1 + 1_000);
            u = (u.0 + 5_000, u.1 + 500);
            root.counters(&[("eth0", e.0, e.1), ("usb0", u.0, u.1)]);
            service.wake();
        }
        assert!(service.commit());
        // The phone is unplugged: its folder and its counters go.
        std::fs::remove_dir_all(root.0.join("sys/class/net/usb0")).expect("unplug");
        e = (e.0 + 10_000, e.1 + 1_000);
        root.counters(&[("eth0", e.0, e.1)]);
        service.wake();
        let now = jiff::Timestamp::now().as_second();
        let window = (now - 86_400, now + 86_400);
        let all = |s: &Service| s.totals("all", window.0, window.1).expect("all");
        assert_eq!(
            service
                .totals("iface:usb0", window.0, window.1)
                .expect("usb0"),
            (15_000, 1_500)
        );
        assert_eq!(
            service
                .totals("iface:eth0", window.0, window.1)
                .expect("eth0"),
            (40_000, 4_000)
        );
        assert_eq!(
            all(&service),
            (55_000, 5_500),
            "the phone's bytes stay in All"
        );
        // Listed as absent, still counted in All, seen at the last write.
        let absent = service.absent();
        assert_eq!(absent.len(), 1);
        assert_eq!(
            (
                absent[0].0.as_str(),
                absent[0].1.as_str(),
                absent[0].2.as_str(),
                absent[0].3
            ),
            ("usb0", "ethernet", "Ethernet", true)
        );
        assert!((now - absent[0].4).abs() < 60, "last seen {}", absent[0].4);
        // And from the file alone, after a restart without the phone.
        assert!(service.commit());
        drop(service);
        let mut service = start(&root);
        assert_eq!(all(&service), (55_000, 5_500));
        assert_eq!(service.absent().len(), 1);

        // A device unplugged before any write is still written as what it
        // was, not as a nameless virtual interface.
        root.iface("usb1", 4, true);
        root.counters(&[("eth0", e.0, e.1), ("usb1", 1_000, 100)]);
        service.wake();
        std::fs::remove_dir_all(root.0.join("sys/class/net/usb1")).expect("unplug");
        root.counters(&[("eth0", e.0, e.1)]);
        service.wake();
        assert!(service.commit());
        let kinds: Vec<(String, &str)> = service
            .store()
            .recorded_interfaces()
            .expect("recorded")
            .into_iter()
            .map(|r| (r.iface.name, r.iface.kind.key()))
            .collect();
        assert!(
            kinds.contains(&("usb1".to_owned(), "ethernet")),
            "{kinds:?}"
        );
    }

    #[test]
    fn a_crash_between_commits_loses_nothing_and_counts_nothing_twice() {
        let root = FakeRoot::new();
        root.iface("eth0", 2, true).iface("lo", 1, false);
        let mut c = (1_000_000u64, 50_000u64);
        root.counters(&[("eth0", c.0, c.1), ("lo", 9, 9)]);

        let mut service = start(&root);
        for _ in 0..5 {
            c = (c.0 + 10_000, c.1 + 1_000);
            root.counters(&[("eth0", c.0, c.1), ("lo", 9, 9)]);
            service.wake();
        }
        // Killed: nothing after the first commit was written.
        let store_after_crash = Store::open(&root.0.join("history.sqlite3")).expect("store");
        assert_eq!(totals(&store_after_crash), Counters::default());
        drop(store_after_crash);
        drop(service);

        // Traffic while it was down, then a new start and more traffic.
        c = (c.0 + 70_000, c.1 + 7_000);
        root.counters(&[("eth0", c.0, c.1), ("lo", 9, 9)]);
        let mut service = start(&root);
        for _ in 0..5 {
            c = (c.0 + 10_000, c.1 + 1_000);
            root.counters(&[("eth0", c.0, c.1), ("lo", 9, 9)]);
            service.wake();
        }
        assert!(service.commit());
        assert_eq!(
            totals(service.store()),
            Counters {
                rx: 170_000,
                tx: 17_000
            }
        );
        let gap = service.store().events().expect("events");
        assert!(
            gap.iter()
                .any(|e| e.kind == "gap" && e.iface.as_deref() == Some("eth0"))
        );
    }

    #[test]
    fn the_first_run_counts_nothing_before_it_started() {
        let root = FakeRoot::new();
        root.iface("eth0", 2, true);
        root.counters(&[("eth0", 5_000_000, 500_000)]);
        let mut service = start(&root);
        root.counters(&[("eth0", 5_000_100, 500_010)]);
        service.wake();
        service.commit();
        assert_eq!(totals(service.store()), Counters { rx: 100, tx: 10 });
        assert!(service.store().has_history().expect("history"));
    }

    #[test]
    fn network_names_are_not_kept_once_turned_off() {
        let root = FakeRoot::new();
        root.iface("eth0", 2, true);
        root.counters(&[("eth0", 0, 0)]);
        let mut service = start(&root);
        let devices = nm::Devices::from([(
            "eth0".to_owned(),
            nm::Device {
                network: Some(nm::Network {
                    uuid: "u-1".into(),
                    name: "Home".into(),
                    kind: "802-3-ethernet".into(),
                    metered: None,
                }),
            },
        )]);
        let names = |s: &Service| s.store().networks().expect("networks");
        service.set_devices(devices.clone());
        root.counters(&[("eth0", 100, 1)]);
        service.wake();
        assert!(service.commit());
        assert_eq!(
            names(&service),
            [("u-1".to_owned(), Some("Home".to_owned()))]
        );
        let rows = service.store().bucket_rows().expect("buckets");
        assert_eq!(rows[0].network.as_deref(), Some("u-1"));

        service.set_record_names(false);
        assert_eq!(names(&service), [("u-1".to_owned(), None)], "erased");
        service.set_devices(devices);
        root.counters(&[("eth0", 200, 2)]);
        service.wake();
        assert!(service.commit());
        assert_eq!(
            names(&service),
            [("u-1".to_owned(), None)],
            "not stored again"
        );
    }

    #[test]
    fn a_history_that_cannot_be_written_is_tried_again() {
        use std::os::unix::fs::PermissionsExt;
        let root = FakeRoot::new();
        root.iface("eth0", 2, true);
        root.counters(&[("eth0", 0, 0)]);
        let data = root.0.join("data");
        std::fs::create_dir(&data).expect("dir");
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o500)).expect("chmod");
        // As root (a CI container or a package build) the folder can still
        // be written: nothing to test.
        if std::fs::write(data.join("probe"), b"").is_ok() {
            std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).expect("chmod");
            return;
        }
        let path = data.join("history.sqlite3");
        let source = Sources::open(&root.0).expect("sources");
        let mut service =
            Service::start(Box::new(source), Store::open(&path), TimeZone::UTC).expect("start");
        service.set_reopen(path.clone());
        assert_eq!(service.health(), Health::ReadOnly);

        // Still counting, and still answering.
        root.counters(&[("eth0", 4000, 40)]);
        service.wake();
        let today = service.daily("all", 1).expect("daily");
        assert_eq!((today[0].1, today[0].2), (4000, 40));
        assert!(!service.commit());
        assert_eq!(service.health(), Health::ReadOnly);

        // The folder can be written again: the held bytes go in.
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).expect("chmod");
        assert!(service.commit());
        assert_eq!(service.health(), Health::Ok);
        let written = Store::open(&path).expect("open");
        assert_eq!(totals(&written), Counters { rx: 4000, tx: 40 });
    }

    #[test]
    fn a_damaged_history_is_left_as_it_is() {
        let root = FakeRoot::new();
        root.iface("eth0", 2, true);
        root.counters(&[("eth0", 0, 0)]);
        let path = root.0.join("history.sqlite3");
        let damaged = b"SQLite format 3\0 but cut short".to_vec();
        std::fs::write(&path, &damaged).expect("write");
        let source = Sources::open(&root.0).expect("sources");
        let mut service =
            Service::start(Box::new(source), Store::open(&path), TimeZone::UTC).expect("start");
        service.set_reopen(path.clone());
        assert_eq!(service.health(), Health::Damaged);
        root.counters(&[("eth0", 500, 5)]);
        service.wake();
        assert!(!service.commit());
        assert_eq!(std::fs::read(&path).expect("read"), damaged, "untouched");
        assert!(service.clear_history("all", 0).is_err(), "nothing to clear");
    }

    #[test]
    fn the_card_is_ready_to_show() {
        let root = FakeRoot::new();
        root.iface("eth0", 2, true);
        root.counters(&[("eth0", 0, 0)]);
        let mut service = start(&root);
        // Within what the fake gigabit card could carry, so it is counted.
        root.counters(&[("eth0", 226_000_000, 41_000_000)]);
        service.wake();
        let card = service.card().expect("card");
        assert_eq!(card.today, ("226 MB".to_owned(), "41.0 MB".to_owned()));
        assert_eq!(card.days.len(), 7);
        let today = &card.days[6];
        assert_eq!(
            (today.0.as_str(), today.2.as_str(), today.3.as_str()),
            ("Today", "226 MB", "41.0 MB")
        );
        // Scaled to the chart's rounded top (300 MB), not to the largest day.
        assert!((today.4 - 226.0 / 300.0).abs() < 1e-9, "{}", today.4);
        assert!((today.5 - 41.0 / 300.0).abs() < 1e-9, "{}", today.5);
        assert!(card.days[..6].iter().all(|d| d.4 == 0.0 && d.2 == "0 B"));
        // Labels like the mockup's: "Thu 10 Dec" and "Thu".
        let first = &card.days[0];
        assert_eq!(first.0.split(' ').count(), 3, "{}", first.0);
        assert_eq!(first.1.len(), 3, "{}", first.1);
        assert!(first.0.starts_with(&first.1));
        assert_eq!(card.total, ("226 MB".to_owned(), "41.0 MB".to_owned()));
        // Row for row, the card is GetWeek's figures, formatted.
        let week = service.week().expect("week");
        for (day, (_, rx, tx)) in card.days.iter().zip(&week) {
            assert_eq!(day.2, netglance_core::units::total(*rx));
            assert_eq!(day.3, netglance_core::units::total(*tx));
        }
    }

    #[test]
    fn commits_follow_the_interval() {
        let root = FakeRoot::new();
        root.iface("eth0", 2, true);
        root.counters(&[("eth0", 0, 0)]);
        let mut service = start(&root);
        // An hour: whatever the machine's speed, the next wake is not due.
        service.set_commit_every(Duration::from_secs(3600));
        root.counters(&[("eth0", 100, 1)]);
        service.wake();
        assert_eq!(totals(service.store()).rx, 0, "not due yet");
        // A millisecond, then a little more: due.
        service.set_commit_every(Duration::from_millis(1));
        std::thread::sleep(Duration::from_millis(5));
        root.counters(&[("eth0", 300, 3)]);
        service.wake();
        assert_eq!(totals(service.store()).rx, 300, "due: written");
        assert!(service.live().pending().is_empty());
    }
}
