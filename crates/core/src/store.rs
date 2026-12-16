//! The history, in one SQLite file.
//!
//! Bytes are kept in 5-minute UTC buckets and, written in the same
//! transaction, in daily totals keyed by the local date in force when they
//! were written. The last counter seen for each interface is saved in that
//! same transaction too: if a commit never happens, the next run counts from
//! the previous one, so nothing is lost or counted twice. Evidence: storage
//! 2.2 to 2.4.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::time::Duration;

use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Transaction, params, params_from_iter};

use crate::counters::Counters;
use crate::engine::Saved;
use crate::interfaces::{Interface, Kind};

/// The schema this build writes: version 1, then each step of
/// `MIGRATIONS`. A file with a higher number is refused.
pub const SCHEMA_VERSION: i64 = latest(MIGRATIONS);

/// One step from the version before it to `to`: SQL run inside the
/// migration's single transaction. A step adds tables, columns or indexes,
/// or moves rows; it never drops a total.
#[derive(Debug, Clone, Copy)]
pub struct Migration {
    pub to: i64,
    pub sql: &'static str,
}

/// The steps after schema 1, oldest first. None yet: task 7.6 drills the
/// machinery with a dummy step (`examples/migration_drill.rs`).
pub const MIGRATIONS: &[Migration] = &[];

/// The version a list of steps ends at.
pub const fn latest(steps: &[Migration]) -> i64 {
    match steps.last() {
        Some(step) => step.to,
        None => 1,
    }
}

const SCHEMA_V1: &str = "
BEGIN;
CREATE TABLE iface (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    kind TEXT NOT NULL,
    usb INTEGER NOT NULL DEFAULT 0,
    first_seen INTEGER NOT NULL,
    last_seen INTEGER NOT NULL
) STRICT;
CREATE TABLE network (
    id INTEGER PRIMARY KEY,
    uuid TEXT NOT NULL UNIQUE,
    name TEXT,
    type TEXT,
    metered INTEGER,
    first_seen INTEGER NOT NULL,
    last_seen INTEGER NOT NULL
) STRICT;
CREATE TABLE bucket (
    ts INTEGER NOT NULL,
    iface_id INTEGER NOT NULL REFERENCES iface(id),
    net_id INTEGER NOT NULL DEFAULT 0,
    rx INTEGER NOT NULL,
    tx INTEGER NOT NULL,
    PRIMARY KEY (ts, iface_id, net_id)
) STRICT, WITHOUT ROWID;
CREATE TABLE daily (
    day TEXT NOT NULL,
    iface_id INTEGER NOT NULL REFERENCES iface(id),
    net_id INTEGER NOT NULL DEFAULT 0,
    source INTEGER NOT NULL DEFAULT 0,
    rx INTEGER NOT NULL,
    tx INTEGER NOT NULL,
    PRIMARY KEY (day, iface_id, net_id, source)
) STRICT, WITHOUT ROWID;
CREATE TABLE counter_state (
    name TEXT PRIMARY KEY,
    boot_id TEXT NOT NULL,
    ifindex INTEGER,
    rx INTEGER NOT NULL,
    tx INTEGER NOT NULL,
    boot_ns INTEGER NOT NULL
) STRICT;
CREATE TABLE event (
    ts INTEGER NOT NULL,
    kind TEXT NOT NULL,
    iface TEXT,
    detail TEXT NOT NULL
) STRICT;
CREATE INDEX event_ts ON event(ts);
PRAGMA user_version = 1;
COMMIT;
";

#[derive(Debug)]
pub enum Error {
    Sqlite(rusqlite::Error),
    /// The file was written by a newer Netglance; it is left as it is.
    NewerSchema {
        found: i64,
        known: i64,
    },
    /// A path SQLite cannot be given (not valid UTF-8).
    BadPath(std::path::PathBuf),
    /// SQLite's quick check found damage (its first finding); the file is
    /// left as it is.
    Damaged(String),
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Sqlite(e)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Sqlite(e) => write!(f, "{e}"),
            Error::NewerSchema { found, known } => write!(
                f,
                "the history was written by a newer Netglance (schema {found}, this one knows {known})"
            ),
            Error::BadPath(p) => write!(f, "cannot use the path {}", p.display()),
            Error::Damaged(found) => write!(f, "the history is damaged ({found})"),
        }
    }
}

impl std::error::Error for Error {}

impl Error {
    /// What `History1.Health` reports for this error.
    pub fn health(&self) -> crate::contract::Health {
        use crate::contract::Health;
        use rusqlite::ErrorCode;
        match self {
            Error::NewerSchema { .. } => Health::NewerHistory,
            Error::BadPath(_) => Health::WriteFailed,
            Error::Damaged(_) => Health::Damaged,
            Error::Sqlite(e) => match e.sqlite_error_code() {
                Some(ErrorCode::DiskFull) => Health::DiskFull,
                Some(ErrorCode::ReadOnly | ErrorCode::PermissionDenied | ErrorCode::CannotOpen) => {
                    Health::ReadOnly
                }
                Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase) => Health::Damaged,
                _ => Health::WriteFailed,
            },
        }
    }
}

/// An interface the history holds, and the last write that saw it (UTC
/// seconds).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedIface {
    pub iface: Interface,
    pub last_seen: i64,
}

/// Where bytes belong: an interface, and the network it was connected to
/// (a NetworkManager connection UUID), when known.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Slot {
    pub iface: String,
    pub network: Option<String>,
}

impl Slot {
    pub fn new(iface: impl Into<String>, network: Option<String>) -> Self {
        Self {
            iface: iface.into(),
            network,
        }
    }
}

fn add(sum: &mut Counters, more: Counters) {
    sum.rx = sum.rx.saturating_add(more.rx);
    sum.tx = sum.tx.saturating_add(more.tx);
}

/// Bytes counted but not written yet. Queries add them in, so the screen is
/// never behind the commit interval.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pending {
    pub buckets: BTreeMap<(i64, Slot), Counters>,
    pub days: BTreeMap<(String, Slot), Counters>,
}

impl Pending {
    /// Adds bytes seen at `utc` (any second; the bucket is worked out) on the
    /// local day `day` (a `days::day_key`).
    pub fn add(&mut self, utc: i64, day: &str, slot: &Slot, bytes: Counters) {
        if bytes == Counters::default() {
            return;
        }
        let bucket = crate::days::bucket_start(utc);
        add(
            self.buckets.entry((bucket, slot.clone())).or_default(),
            bytes,
        );
        add(
            self.days.entry((day.to_owned(), slot.clone())).or_default(),
            bytes,
        );
    }

    pub fn is_empty(&self) -> bool {
        self.buckets.is_empty() && self.days.is_empty()
    }

    pub fn clear(&mut self) {
        self.buckets.clear();
        self.days.clear();
    }
}

/// An interface as the history describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IfaceInfo {
    pub name: String,
    pub kind: Kind,
    pub usb: bool,
}

/// A network (NetworkManager connection) as the history describes it. The
/// name is left out when the user turns off storing network names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkInfo {
    pub uuid: String,
    pub name: Option<String>,
    pub kind: Option<String>,
    pub metered: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventRow {
    pub ts: i64,
    pub kind: String,
    pub iface: Option<String>,
    pub detail: String,
}

/// Everything one commit writes, in one transaction.
#[derive(Debug, Clone, Default)]
pub struct Batch<'a> {
    pub now: i64,
    pub pending: Option<&'a Pending>,
    pub state: &'a [Saved],
    pub ifaces: &'a [IfaceInfo],
    pub networks: &'a [NetworkInfo],
    pub events: &'a [EventRow],
}

/// One row of the daily table, with names instead of ids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DayRow {
    pub day: String,
    pub iface: String,
    pub network: Option<String>,
    pub bytes: Counters,
}

/// One row of the bucket table, with names instead of ids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BucketRow {
    pub ts: i64,
    pub iface: String,
    pub network: Option<String>,
    pub bytes: Counters,
}

fn int(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

fn uint(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

pub struct Store {
    conn: Connection,
}

impl Store {
    /// Opens the history file, creating it on first use.
    pub fn open(path: &Path) -> Result<Self, Error> {
        Self::open_with(path, MIGRATIONS)
    }

    /// Opens a file with these migration steps instead of the build's own:
    /// for the migration drill and its tests.
    pub fn open_with(path: &Path, migrations: &[Migration]) -> Result<Self, Error> {
        Self::setup(Connection::open(path)?, Some(path), migrations)
    }

    /// A history kept in memory, for tests and for runs with no usable file.
    pub fn open_in_memory() -> Result<Self, Error> {
        Self::setup(Connection::open_in_memory()?, None, MIGRATIONS)
    }

    fn setup(
        mut conn: Connection,
        file: Option<&Path>,
        migrations: &[Migration],
    ) -> Result<Self, Error> {
        let wal = file.is_some();
        let known = latest(migrations);
        conn.busy_timeout(Duration::from_secs(5))?;
        let found: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        // Checked before anything writes, so a newer file stays as it is.
        if found > known {
            return Err(Error::NewerSchema { found, known });
        }
        if wal {
            // Damage is found here, before anything writes to the file, and
            // not at whichever later commit first touches the broken page.
            let verdict: String = conn.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
            if verdict != "ok" {
                // One line, without SQLite's "*** in database main ***".
                let found: Vec<&str> = verdict
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty() && !l.starts_with("***"))
                    .collect();
                return Err(Error::Damaged(found.join("; ")));
            }
        }
        if found == 0 {
            // Only takes effect before the first table exists.
            conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
        }
        if wal {
            conn.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get::<_, String>(0))?;
        }
        conn.pragma_update(None, "synchronous", "FULL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "journal_size_limit", 1_048_576)?;
        if found == 0 {
            conn.execute_batch(SCHEMA_V1)?;
        }
        let from = found.max(1);
        if from < known {
            // A file that already held history is copied first; a new one
            // has nothing to lose.
            let backup = match file {
                Some(path) if found > 0 => Some(Self::backup_before_migration(&conn, path, found)?),
                _ => None,
            };
            Self::migrate(&mut conn, from, migrations, backup.as_deref())?;
        }
        Ok(Self { conn })
    }

    /// `backup/history-v{version}-{time}.sqlite3` beside the history.
    fn backup_before_migration(
        conn: &Connection,
        path: &Path,
        version: i64,
    ) -> Result<std::path::PathBuf, Error> {
        use std::os::unix::fs::DirBuilderExt;
        let dir = path.with_file_name("backup");
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .map_err(|_| Error::BadPath(dir.clone()))?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let mut target = dir.join(format!("history-v{version}-{now}.sqlite3"));
        let mut n = 1;
        while target.exists() {
            target = dir.join(format!("history-v{version}-{now}-{n}.sqlite3"));
            n += 1;
        }
        let text = target
            .to_str()
            .ok_or_else(|| Error::BadPath(target.clone()))?;
        conn.execute("VACUUM INTO ?1", [text])?;
        Ok(target)
    }

    /// Every step after `from`, and an event saying so, in one transaction:
    /// a step that fails leaves the file at `from`.
    fn migrate(
        conn: &mut Connection,
        from: i64,
        migrations: &[Migration],
        backup: Option<&Path>,
    ) -> Result<(), Error> {
        let tx = conn.transaction()?;
        for step in migrations.iter().filter(|m| m.to > from) {
            tx.execute_batch(step.sql)?;
            tx.pragma_update(None, "user_version", step.to)?;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
        let detail = match backup.and_then(Path::file_name) {
            Some(name) => format!(
                "{from} to {}; backup {}",
                latest(migrations),
                name.to_string_lossy()
            ),
            None => format!("{from} to {}", latest(migrations)),
        };
        tx.execute(
            "INSERT INTO event (ts, kind, iface, detail) VALUES (?1, 'migration', NULL, ?2)",
            params![now, detail],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The schema version of the open file.
    pub fn schema_version(&self) -> Result<i64, Error> {
        Ok(self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))?)
    }

    /// Whether anything was ever saved. The counter engine's first run
    /// (nothing counted) is a run with no history at all.
    pub fn has_history(&self) -> Result<bool, Error> {
        let state: i64 = self
            .conn
            .query_row("SELECT count(*) FROM counter_state", [], |r| r.get(0))?;
        let buckets: i64 = self
            .conn
            .query_row("SELECT count(*) FROM bucket", [], |r| r.get(0))?;
        Ok(state > 0 || buckets > 0)
    }

    /// The last counters the previous run saved.
    pub fn saved(&self) -> Result<Vec<Saved>, Error> {
        let mut stmt = self.conn.prepare(
            "SELECT name, boot_id, ifindex, rx, tx, boot_ns FROM counter_state ORDER BY name",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(Saved {
                name: r.get(0)?,
                boot_id: r.get(1)?,
                ifindex: r
                    .get::<_, Option<i64>>(2)?
                    .and_then(|i| u32::try_from(i).ok()),
                counters: Counters {
                    rx: uint(r.get(3)?),
                    tx: uint(r.get(4)?),
                },
                boot_ns: uint(r.get(5)?),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Writes the bytes, the interfaces and networks seen, the counters to
    /// continue from, and any events, all in one transaction.
    pub fn commit(&mut self, batch: &Batch<'_>) -> Result<(), Error> {
        let tx = self.conn.transaction()?;
        for i in batch.ifaces {
            tx.execute(
                "INSERT INTO iface (name, kind, usb, first_seen, last_seen) VALUES (?1, ?2, ?3, ?4, ?4)
                 ON CONFLICT (name) DO UPDATE SET kind = excluded.kind, usb = excluded.usb,
                     last_seen = max(last_seen, excluded.last_seen)",
                params![i.name, i.kind.key(), i.usb, batch.now],
            )?;
        }
        for n in batch.networks {
            tx.execute(
                "INSERT INTO network (uuid, name, type, metered, first_seen, last_seen)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5)
                 ON CONFLICT (uuid) DO UPDATE SET name = excluded.name, type = excluded.type,
                     metered = excluded.metered, last_seen = max(last_seen, excluded.last_seen)",
                params![n.uuid, n.name, n.kind, n.metered, batch.now],
            )?;
        }
        if let Some(pending) = batch.pending {
            for ((ts, slot), bytes) in &pending.buckets {
                let (iface, net) = ids(&tx, slot, batch.now)?;
                tx.execute(
                    "INSERT INTO bucket (ts, iface_id, net_id, rx, tx) VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT (ts, iface_id, net_id) DO UPDATE SET rx = rx + excluded.rx, tx = tx + excluded.tx",
                    params![ts, iface, net, int(bytes.rx), int(bytes.tx)],
                )?;
            }
            for ((day, slot), bytes) in &pending.days {
                let (iface, net) = ids(&tx, slot, batch.now)?;
                tx.execute(
                    "INSERT INTO daily (day, iface_id, net_id, source, rx, tx) VALUES (?1, ?2, ?3, 0, ?4, ?5)
                     ON CONFLICT (day, iface_id, net_id, source) DO UPDATE SET rx = rx + excluded.rx, tx = tx + excluded.tx",
                    params![day, iface, net, int(bytes.rx), int(bytes.tx)],
                )?;
            }
        }
        for s in batch.state {
            tx.execute(
                "INSERT OR REPLACE INTO counter_state (name, boot_id, ifindex, rx, tx, boot_ns)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    s.name,
                    s.boot_id,
                    s.ifindex,
                    int(s.counters.rx),
                    int(s.counters.tx),
                    int(s.boot_ns)
                ],
            )?;
        }
        for e in batch.events {
            tx.execute(
                "INSERT INTO event (ts, kind, iface, detail) VALUES (?1, ?2, ?3, ?4)",
                params![e.ts, e.kind, e.iface, e.detail],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Deletes 5-minute rows from before `cutoff` (UTC seconds) and gives
    /// the space back. Daily totals are kept. Returns the rows deleted.
    pub fn prune(&mut self, cutoff: i64, now: i64) -> Result<usize, Error> {
        let tx = self.conn.transaction()?;
        let deleted = tx.execute("DELETE FROM bucket WHERE ts < ?1", [cutoff])?;
        if deleted > 0 {
            tx.execute(
                "INSERT INTO event (ts, kind, iface, detail) VALUES (?1, 'prune', NULL, ?2)",
                params![
                    now,
                    format!("{deleted} five-minute rows from before {cutoff}")
                ],
            )?;
        }
        tx.commit()?;
        // Hands the freed pages back to the file system (auto_vacuum is
        // INCREMENTAL), outside the transaction. The pragma frees pages one
        // step at a time, so it is stepped until it is done.
        let mut stmt = self.conn.prepare("PRAGMA incremental_vacuum")?;
        let mut rows = stmt.query([])?;
        while rows.next()?.is_some() {}
        Ok(deleted)
    }

    /// Deletes the history of some interfaces (`None`: all of them) from
    /// before a moment: 5-minute rows from before `before` (UTC seconds) and
    /// daily rows of local days before `first_kept_day` (a `days::day_key`),
    /// which the caller sets to the first day that starts at or after
    /// `before`. Counter state stays, so nothing is counted again. Returns
    /// the rows deleted.
    pub fn clear(
        &mut self,
        names: Option<&[String]>,
        before: i64,
        first_kept_day: &str,
        now: i64,
    ) -> Result<usize, Error> {
        let tx = self.conn.transaction()?;
        let (filter, mut values): (String, Vec<Value>) = match names {
            None => (String::new(), Vec::new()),
            Some(names) => (
                format!(
                    " AND iface_id IN (SELECT id FROM iface WHERE name IN ({}))",
                    vec!["?"; names.len().max(1)].join(", ")
                ),
                names.iter().cloned().map(Value::Text).collect(),
            ),
        };
        values.insert(0, Value::Integer(before));
        let mut deleted = tx.execute(
            &format!("DELETE FROM bucket WHERE ts < ?{filter}"),
            params_from_iter(values.iter()),
        )?;
        values[0] = Value::Text(first_kept_day.to_owned());
        deleted += tx.execute(
            &format!("DELETE FROM daily WHERE day < ?{filter}"),
            params_from_iter(values.iter()),
        )?;
        let which = names.map_or_else(|| "every interface".to_owned(), |n| n.join(", "));
        tx.execute(
            "INSERT INTO event (ts, kind, iface, detail) VALUES (?1, 'clear', NULL, ?2)",
            params![
                now,
                format!("{deleted} rows of {which} from before {before} removed")
            ],
        )?;
        tx.commit()?;
        let mut stmt = self.conn.prepare("PRAGMA incremental_vacuum")?;
        let mut rows = stmt.query([])?;
        while rows.next()?.is_some() {}
        Ok(deleted)
    }

    /// Removes every stored network name, for when the user turns off
    /// storing them. The networks stay, without names, so the history still
    /// tells them apart.
    pub fn forget_network_names(&mut self, now: i64) -> Result<usize, Error> {
        let tx = self.conn.transaction()?;
        let forgotten = tx.execute("UPDATE network SET name = NULL WHERE name IS NOT NULL", [])?;
        if forgotten > 0 {
            tx.execute(
                "INSERT INTO event (ts, kind, iface, detail) VALUES (?1, 'forget-names', NULL, ?2)",
                params![now, format!("{forgotten} network names removed")],
            )?;
        }
        tx.commit()?;
        Ok(forgotten)
    }

    /// The start of the newest 5-minute row, if any: a clock far behind it
    /// is wrong.
    pub fn newest_bucket(&self) -> Result<Option<i64>, Error> {
        Ok(self
            .conn
            .query_row("SELECT max(ts) FROM bucket", [], |r| r.get(0))?)
    }

    /// The stored networks: UUID and name, if kept.
    pub fn networks(&self) -> Result<Vec<(String, Option<String>)>, Error> {
        let mut stmt = self
            .conn
            .prepare("SELECT uuid, name FROM network ORDER BY uuid")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Copies the write-ahead log into the history file and empties it.
    /// SQLite does this itself when its last connection closes; the
    /// recorder calls it on the way out, where the connection may outlive
    /// `main` (the bus still holds the store).
    pub fn checkpoint(&self) -> Result<(), Error> {
        self.conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        Ok(())
    }

    /// Writes a consistent copy to `path`, which must not exist yet. Unlike
    /// copying the file, this includes commits still in the write-ahead log.
    pub fn backup(&self, path: &Path) -> Result<(), Error> {
        let target = path
            .to_str()
            .ok_or_else(|| Error::BadPath(path.to_path_buf()))?;
        self.conn.execute("VACUUM INTO ?1", [target])?;
        Ok(())
    }

    /// Every interface the history has recorded, gone or present, by name,
    /// with when it was last seen. A kind this build does not know is skipped.
    pub fn recorded_interfaces(&self) -> Result<Vec<RecordedIface>, Error> {
        let mut stmt = self
            .conn
            .prepare("SELECT name, kind, usb, last_seen FROM iface ORDER BY name")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (name, kind, usb, last_seen) = row?;
            if let Some(kind) = Kind::from_key(&kind) {
                out.push(RecordedIface {
                    iface: Interface::recorded(name, kind, usb != 0),
                    last_seen,
                });
            }
        }
        Ok(out)
    }

    /// Every daily row, oldest first.
    pub fn daily_rows(&self) -> Result<Vec<DayRow>, Error> {
        let mut stmt = self.conn.prepare(
            "SELECT d.day, i.name, n.uuid, d.rx, d.tx FROM daily d
             JOIN iface i ON i.id = d.iface_id LEFT JOIN network n ON n.id = d.net_id
             ORDER BY d.day, i.name, n.uuid",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(DayRow {
                day: r.get(0)?,
                iface: r.get(1)?,
                network: r.get(2)?,
                bytes: Counters {
                    rx: uint(r.get(3)?),
                    tx: uint(r.get(4)?),
                },
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Every bucket row, oldest first.
    pub fn bucket_rows(&self) -> Result<Vec<BucketRow>, Error> {
        let mut stmt = self.conn.prepare(
            "SELECT b.ts, i.name, n.uuid, b.rx, b.tx FROM bucket b
             JOIN iface i ON i.id = b.iface_id LEFT JOIN network n ON n.id = b.net_id
             ORDER BY b.ts, i.name, n.uuid",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(BucketRow {
                ts: r.get(0)?,
                iface: r.get(1)?,
                network: r.get(2)?,
                bytes: Counters {
                    rx: uint(r.get(3)?),
                    tx: uint(r.get(4)?),
                },
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The events logged, oldest first.
    pub fn events(&self) -> Result<Vec<EventRow>, Error> {
        let mut stmt = self
            .conn
            .prepare("SELECT ts, kind, iface, detail FROM event ORDER BY ts, rowid")?;
        let rows = stmt.query_map([], |r| {
            Ok(EventRow {
                ts: r.get(0)?,
                kind: r.get(1)?,
                iface: r.get(2)?,
                detail: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub(crate) fn conn(&self) -> &Connection {
        &self.conn
    }
}

/// The ids for a slot, adding an interface or network the batch did not
/// describe (its kind is not known then, so it is stored as virtual).
fn ids(tx: &Transaction<'_>, slot: &Slot, now: i64) -> Result<(i64, i64), Error> {
    tx.execute(
        "INSERT INTO iface (name, kind, first_seen, last_seen) VALUES (?1, ?2, ?3, ?3) ON CONFLICT (name) DO NOTHING",
        params![slot.iface, Kind::Virtual.key(), now],
    )?;
    let iface: i64 = tx.query_row("SELECT id FROM iface WHERE name = ?1", [&slot.iface], |r| {
        r.get(0)
    })?;
    let net = match &slot.network {
        None => 0,
        Some(uuid) => {
            tx.execute(
                "INSERT INTO network (uuid, first_seen, last_seen) VALUES (?1, ?2, ?2) ON CONFLICT (uuid) DO NOTHING",
                params![uuid, now],
            )?;
            tx.query_row("SELECT id FROM network WHERE uuid = ?1", [uuid], |r| {
                r.get(0)
            })
            .optional()?
            .unwrap_or(0)
        }
    };
    Ok((iface, net))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::days::{day_bounds, day_key, local_date};
    use crate::engine::{Clock, Engine, Reading};
    use jiff::tz::TimeZone;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A throwaway folder, removed when dropped.
    pub(crate) struct Folder(pub PathBuf);

    impl Folder {
        pub(crate) fn new() -> Self {
            static N: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "netglance-store-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).expect("folder");
            Folder(dir)
        }

        pub(crate) fn file(&self) -> PathBuf {
            self.0.join("history.sqlite3")
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A tiny deterministic random source, so tests need no extra crate.
    pub(crate) struct Rng(pub u64);

    impl Rng {
        pub(crate) fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        pub(crate) fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    fn india() -> TimeZone {
        TimeZone::posix("IST-5:30").expect("zone")
    }

    fn sum_days(store: &Store) -> Counters {
        let mut sum = Counters::default();
        for r in store.daily_rows().expect("rows") {
            add(&mut sum, r.bytes);
        }
        sum
    }

    #[test]
    fn a_commit_survives_closing_and_opening_again() {
        let folder = Folder::new();
        let mut pending = Pending::default();
        let wifi = Slot::new("wlan0", Some("uuid-home".into()));
        pending.add(
            1_797_000_000,
            "2026-12-16",
            &wifi,
            Counters { rx: 5000, tx: 300 },
        );
        pending.add(
            1_797_000_400,
            "2026-12-16",
            &wifi,
            Counters { rx: 1000, tx: 100 },
        );
        let state = [Saved {
            name: "wlan0".into(),
            boot_id: "b".into(),
            ifindex: Some(3),
            counters: Counters { rx: 9, tx: 8 },
            boot_ns: 77,
        }];
        let ifaces = [IfaceInfo {
            name: "wlan0".into(),
            kind: Kind::Wifi,
            usb: false,
        }];
        let networks = [NetworkInfo {
            uuid: "uuid-home".into(),
            name: Some("Home".into()),
            kind: Some("802-11-wireless".into()),
            metered: Some(false),
        }];
        {
            let mut store = Store::open(&folder.file()).expect("open");
            store
                .commit(&Batch {
                    now: 1_797_000_500,
                    pending: Some(&pending),
                    state: &state,
                    ifaces: &ifaces,
                    networks: &networks,
                    events: &[],
                })
                .expect("commit");
        }
        let store = Store::open(&folder.file()).expect("open again");
        assert_eq!(store.schema_version().expect("version"), SCHEMA_VERSION);
        assert_eq!(sum_days(&store), Counters { rx: 6000, tx: 400 });
        assert_eq!(store.bucket_rows().expect("buckets").len(), 2);
        assert_eq!(store.saved().expect("saved"), state);
        assert_eq!(
            store.daily_rows().expect("rows")[0].network.as_deref(),
            Some("uuid-home")
        );
        assert!(store.has_history().expect("history"));
    }

    /// Feeds readings through an engine into pending bytes, as the recorder will.
    fn run(
        engine: &mut Engine,
        pending: &mut Pending,
        readings: &[(u64, u64, u64)],
        tz: &TimeZone,
    ) {
        for &(second, rx, tx) in readings {
            let clock = Clock {
                mono_ns: second * 1_000_000_000,
                boot_ns: (second + 100) * 1_000_000_000,
            };
            let reading = Reading {
                name: "wlan0".into(),
                ifindex: Some(3),
                counters: Counters { rx, tx },
                link_bytes_per_sec: None,
            };
            let step = engine.step(clock, &[reading]);
            let utc = 1_797_000_000 + second as i64;
            let day = day_key(local_date(utc, tz).expect("date"));
            for c in step.changes {
                pending.add(utc, &day, &Slot::new(c.name, None), c.bytes);
            }
        }
    }

    fn commit_all(store: &mut Store, engine: &Engine, pending: &mut Pending) {
        let state = engine.snapshot();
        store
            .commit(&Batch {
                now: 1_797_000_000,
                pending: Some(pending),
                state: &state,
                ..Default::default()
            })
            .expect("commit");
        pending.clear();
    }

    #[test]
    fn a_crash_before_a_commit_neither_loses_nor_counts_twice() {
        let tz = india();
        let readings: Vec<(u64, u64, u64)> = (0..12)
            .map(|s| (s, 1000 + s * s * 700, 50 + s * 90))
            .collect();

        // Uninterrupted: commit at second 5 and at the end.
        let whole = Folder::new();
        let mut store = Store::open(&whole.file()).expect("open");
        let mut engine = Engine::new(
            "boot-a",
            store.saved().expect("saved"),
            !store.has_history().expect("history"),
        );
        let mut pending = Pending::default();
        run(&mut engine, &mut pending, &readings[..6], &tz);
        commit_all(&mut store, &engine, &mut pending);
        run(&mut engine, &mut pending, &readings[6..], &tz);
        commit_all(&mut store, &engine, &mut pending);
        let expected = sum_days(&store);
        assert_eq!(
            expected,
            Counters {
                rx: 11 * 11 * 700,
                tx: 11 * 90
            }
        );

        // Interrupted: the process dies at second 9, after the commit at 5.
        let crashed = Folder::new();
        {
            let mut store = Store::open(&crashed.file()).expect("open");
            let mut engine = Engine::new(
                "boot-a",
                store.saved().expect("saved"),
                !store.has_history().expect("history"),
            );
            let mut pending = Pending::default();
            run(&mut engine, &mut pending, &readings[..6], &tz);
            commit_all(&mut store, &engine, &mut pending);
            run(&mut engine, &mut pending, &readings[6..9], &tz);
            // No commit: the pending bytes and the engine are lost here.
        }
        let mut store = Store::open(&crashed.file()).expect("open again");
        let mut engine = Engine::new(
            "boot-a",
            store.saved().expect("saved"),
            !store.has_history().expect("history"),
        );
        let mut pending = Pending::default();
        run(&mut engine, &mut pending, &readings[9..], &tz);
        commit_all(&mut store, &engine, &mut pending);
        assert_eq!(sum_days(&store), expected);
    }

    #[test]
    fn the_buckets_of_a_local_day_always_add_up_to_its_total() {
        let tz = india();
        let mut store = Store::open_in_memory().expect("open");
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        let start = 1_796_900_000; // three local days of samples
        for _batch in 0..6 {
            let mut pending = Pending::default();
            for _ in 0..400 {
                let utc = start + rng.below(3 * 86_400) as i64;
                let day = day_key(local_date(utc, &tz).expect("date"));
                let iface = ["wlan0", "eth0", "wg0"][rng.below(3) as usize];
                let net = (rng.below(2) == 0).then(|| "uuid-home".to_owned());
                let bytes = Counters {
                    rx: rng.below(5_000_000),
                    tx: rng.below(500_000),
                };
                pending.add(utc, &day, &Slot::new(iface, net), bytes);
            }
            store
                .commit(&Batch {
                    now: start,
                    pending: Some(&pending),
                    ..Default::default()
                })
                .expect("commit");
        }
        let buckets = store.bucket_rows().expect("buckets");
        let days = store.daily_rows().expect("days");
        assert!(days.len() >= 3 * 3);
        for d in &days {
            let date: jiff::civil::Date = d.day.parse().expect("date");
            let (from, to) = day_bounds(date, &tz).expect("bounds");
            let mut sum = Counters::default();
            for b in buckets.iter().filter(|b| {
                b.ts >= from && b.ts < to && b.iface == d.iface && b.network == d.network
            }) {
                add(&mut sum, b.bytes);
            }
            assert_eq!(sum, d.bytes, "{} {} {:?}", d.day, d.iface, d.network);
        }
    }

    #[test]
    fn a_file_from_a_newer_version_is_refused_and_left_as_it_is() {
        let folder = Folder::new();
        {
            let store = Store::open(&folder.file()).expect("open");
            store
                .conn()
                .pragma_update(None, "user_version", 2)
                .expect("bump");
            store
                .conn()
                .pragma_update_and_check(None, "journal_mode", "DELETE", |r| r.get::<_, String>(0))
                .expect("leave WAL");
        }
        let before = std::fs::read(folder.file()).expect("read");
        match Store::open(&folder.file()) {
            Err(Error::NewerSchema { found: 2, known: 1 }) => {}
            other => panic!("expected a refusal, got {:?}", other.map(|_| ())),
        }
        assert_eq!(std::fs::read(folder.file()).expect("read"), before);
    }

    #[test]
    fn failures_say_what_is_wrong() {
        use crate::contract::Health;
        use std::os::unix::fs::PermissionsExt;
        let folder = Folder::new();
        // A folder that cannot be written.
        let locked = folder.0.join("locked");
        std::fs::create_dir(&locked).expect("dir");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).expect("chmod");
        // As root (a CI container) the folder can still be written: skip.
        if std::fs::write(locked.join("probe"), b"").is_err() {
            let err = Store::open(&locked.join("history.sqlite3"))
                .err()
                .expect("refused");
            assert_eq!(err.health(), Health::ReadOnly, "{err}");
        }
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).expect("chmod");
        // A file cut short.
        let cut = folder.0.join("cut.sqlite3");
        std::fs::write(&cut, b"SQLite format 3\0 and then nothing").expect("write");
        let err = Store::open(&cut).err().expect("refused");
        assert_eq!(err.health(), Health::Damaged, "{err}");
        // Written by a newer Netglance.
        let newer = Error::NewerSchema { found: 2, known: 1 };
        assert_eq!(newer.health(), Health::NewerHistory);
    }

    #[test]
    fn a_new_history_has_nothing_and_says_so() {
        let store = Store::open_in_memory().expect("open");
        assert!(!store.has_history().expect("history"));
        assert!(store.saved().expect("saved").is_empty());
    }

    #[test]
    fn the_files_settings_are_the_durable_ones() {
        let folder = Folder::new();
        let store = Store::open(&folder.file()).expect("open");
        let get = |p: &str| -> String {
            store
                .conn()
                .query_row(&format!("PRAGMA {p}"), [], |r| {
                    r.get::<_, rusqlite::types::Value>(0)
                })
                .map(|v| format!("{v:?}"))
                .expect("pragma")
        };
        assert_eq!(get("journal_mode"), "Text(\"wal\")");
        assert_eq!(get("synchronous"), "Integer(2)"); // FULL
        assert_eq!(get("auto_vacuum"), "Integer(2)"); // INCREMENTAL
        assert_eq!(get("foreign_keys"), "Integer(1)");
    }

    /// A history with `days` days of 5-minute buckets for one interface.
    fn filled(store: &mut Store, first: i64, days: i64) {
        let mut pending = Pending::default();
        let slot = Slot::new("wlan0", None);
        for b in 0..(days * 288) {
            let ts = first + b * 300;
            let day = format!("day-{}", b / 288);
            pending.add(
                ts,
                &day,
                &slot,
                Counters {
                    rx: 1000 + b as u64,
                    tx: 10,
                },
            );
        }
        store
            .commit(&Batch {
                now: first,
                pending: Some(&pending),
                ..Default::default()
            })
            .expect("commit");
    }

    fn pragma(store: &Store, name: &str) -> i64 {
        store
            .conn()
            .query_row(&format!("PRAGMA {name}"), [], |r| r.get(0))
            .expect("pragma")
    }

    #[test]
    fn pruning_keeps_daily_totals_and_gives_the_space_back() {
        let folder = Folder::new();
        let mut store = Store::open(&folder.file()).expect("open");
        let first = 1_760_000_100; // on a 5-minute mark
        assert_eq!(first % crate::days::BUCKET_SECONDS, 0);
        filled(&mut store, first, 30);
        let days_before = store.daily_rows().expect("days");
        let pages_before = pragma(&store, "page_count");
        let cutoff = first + 20 * 86_400;
        let deleted = store.prune(cutoff, cutoff).expect("prune");
        assert_eq!(deleted, 20 * 288);
        assert_eq!(store.daily_rows().expect("days"), days_before);
        let buckets = store.bucket_rows().expect("buckets");
        assert_eq!(buckets.len(), 10 * 288);
        assert!(buckets.iter().all(|b| b.ts >= cutoff));
        assert_eq!(pragma(&store, "freelist_count"), 0);
        assert!(pragma(&store, "page_count") < pages_before);
        assert_eq!(store.events().expect("events")[0].kind, "prune");
    }

    #[test]
    fn clearing_removes_only_the_scope_before_the_moment() {
        let folder = Folder::new();
        let mut store = Store::open(&folder.file()).expect("open");
        let first = 1_760_000_100;
        let mut pending = Pending::default();
        for (iface, d) in [("wlan0", 0), ("wlan0", 1), ("wlan0", 2), ("wg0", 0)] {
            let ts = first + d * 86_400;
            let day = format!("2025-10-{:02}", 9 + d);
            pending.add(
                ts,
                &day,
                &Slot::new(iface, None),
                Counters { rx: 10, tx: 1 },
            );
        }
        store
            .commit(&Batch {
                now: first,
                pending: Some(&pending),
                ..Default::default()
            })
            .expect("commit");
        // wlan0 before the third day: two days of buckets and daily rows.
        let names = ["wlan0".to_owned()];
        let deleted = store
            .clear(
                Some(&names),
                first + 2 * 86_400,
                "2025-10-11",
                first + 3 * 86_400,
            )
            .expect("clear");
        assert_eq!(deleted, 4);
        let days: Vec<(String, String)> = store
            .daily_rows()
            .expect("days")
            .into_iter()
            .map(|r| (r.day, r.iface))
            .collect();
        assert_eq!(
            days,
            [
                ("2025-10-09".to_owned(), "wg0".to_owned()),
                ("2025-10-11".to_owned(), "wlan0".to_owned())
            ]
        );
        assert_eq!(store.bucket_rows().expect("buckets").len(), 2);
        // Everything.
        store
            .clear(None, i64::MAX, "9999-12-31", 0)
            .expect("clear all");
        assert!(store.daily_rows().expect("days").is_empty());
        assert!(store.bucket_rows().expect("buckets").is_empty());
        assert_eq!(store.events().expect("events").len(), 2);
    }

    #[test]
    fn the_newest_bucket_is_known() {
        let mut store = Store::open_in_memory().expect("open");
        assert_eq!(store.newest_bucket().expect("newest"), None);
        let mut pending = Pending::default();
        for ts in [1_800_000_000, 1_800_000_900] {
            pending.add(ts, "d", &Slot::new("eth0", None), Counters { rx: 1, tx: 1 });
        }
        store
            .commit(&Batch {
                now: 1,
                pending: Some(&pending),
                ..Default::default()
            })
            .expect("commit");
        assert_eq!(store.newest_bucket().expect("newest"), Some(1_800_000_900));
    }

    #[test]
    fn network_names_can_be_forgotten() {
        let mut store = Store::open_in_memory().expect("open");
        let networks = [NetworkInfo {
            uuid: "u-1".into(),
            name: Some("Home".into()),
            kind: Some("802-11-wireless".into()),
            metered: Some(false),
        }];
        store
            .commit(&Batch {
                now: 1,
                networks: &networks,
                ..Default::default()
            })
            .expect("commit");
        assert_eq!(
            store.networks().expect("networks"),
            [("u-1".to_owned(), Some("Home".to_owned()))]
        );
        assert_eq!(store.forget_network_names(2).expect("forget"), 1);
        assert_eq!(
            store.networks().expect("networks"),
            [("u-1".to_owned(), None)]
        );
        assert_eq!(store.forget_network_names(3).expect("again"), 0);
        assert_eq!(store.events().expect("events").len(), 1);
    }

    #[test]
    fn pruning_nothing_writes_no_event() {
        let mut store = Store::open_in_memory().expect("open");
        assert_eq!(store.prune(1_000, 1_000).expect("prune"), 0);
        assert!(store.events().expect("events").is_empty());
    }

    #[test]
    fn a_backup_opens_with_the_same_history() {
        let folder = Folder::new();
        let mut store = Store::open(&folder.file()).expect("open");
        filled(&mut store, 1_760_000_000, 3);
        let state = [Saved {
            name: "wlan0".into(),
            boot_id: "b".into(),
            ifindex: Some(3),
            counters: Counters { rx: 5, tx: 6 },
            boot_ns: 7,
        }];
        store
            .commit(&Batch {
                now: 1,
                state: &state,
                ..Default::default()
            })
            .expect("commit");
        let copy = folder.0.join("backup.sqlite3");
        store.backup(&copy).expect("backup");
        let restored = Store::open(&copy).expect("open the copy");
        assert_eq!(
            restored.daily_rows().expect("days"),
            store.daily_rows().expect("days")
        );
        assert_eq!(
            restored.bucket_rows().expect("buckets"),
            store.bucket_rows().expect("buckets")
        );
        assert_eq!(restored.saved().expect("saved"), state);
        assert!(
            store.backup(&copy).is_err(),
            "an existing file is not overwritten"
        );
    }

    #[test]
    fn events_are_kept_in_order() {
        let mut store = Store::open_in_memory().expect("open");
        let events = [
            EventRow {
                ts: 10,
                kind: "reset".into(),
                iface: Some("eth0".into()),
                detail: String::new(),
            },
            EventRow {
                ts: 20,
                kind: "gap".into(),
                iface: Some("wlan0".into()),
                detail: "60 s, 5000 B".into(),
            },
        ];
        store
            .commit(&Batch {
                now: 30,
                events: &events,
                ..Default::default()
            })
            .expect("commit");
        assert_eq!(store.events().expect("events"), events);
    }

    /// A schema 1 file holding a day of Wi-Fi; returns its totals.
    fn v1_with_history(folder: &Folder) -> Counters {
        let mut pending = Pending::default();
        let wifi = Slot::new("wlan0", None);
        pending.add(
            1_797_000_000,
            "2026-12-16",
            &wifi,
            Counters { rx: 5000, tx: 300 },
        );
        pending.add(
            1_797_000_300,
            "2026-12-16",
            &wifi,
            Counters { rx: 7000, tx: 900 },
        );
        let ifaces = [IfaceInfo {
            name: "wlan0".into(),
            kind: Kind::Wifi,
            usb: false,
        }];
        let mut store = Store::open_with(&folder.file(), &[]).expect("open");
        store
            .commit(&Batch {
                now: 1_797_000_400,
                pending: Some(&pending),
                state: &[],
                ifaces: &ifaces,
                networks: &[],
                events: &[],
            })
            .expect("commit");
        assert_eq!(store.schema_version().expect("version"), 1);
        sum_days(&store)
    }

    const DUMMY: &[Migration] = &[Migration {
        to: 2,
        sql: "ALTER TABLE event ADD COLUMN drill TEXT; CREATE TABLE drill (id INTEGER PRIMARY KEY) STRICT;",
    }];

    fn backups(folder: &Folder) -> Vec<PathBuf> {
        std::fs::read_dir(folder.0.join("backup"))
            .map(|d| {
                d.filter_map(|e| e.ok().map(|e| e.path()))
                    .filter(|p| p.extension().is_some_and(|x| x == "sqlite3"))
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn a_migration_backs_up_first_and_keeps_every_total() {
        let folder = Folder::new();
        let before = v1_with_history(&folder);
        let store = Store::open_with(&folder.file(), DUMMY).expect("migrate");
        assert_eq!(store.schema_version().expect("version"), 2);
        assert_eq!(sum_days(&store), before);
        let detail: String = store
            .conn
            .query_row(
                "SELECT detail FROM event WHERE kind = 'migration'",
                [],
                |r| r.get(0),
            )
            .expect("event");
        assert!(detail.starts_with("1 to 2; backup history-v1-"), "{detail}");
        // The backup is the file as it was, at schema 1.
        let found = backups(&folder);
        assert_eq!(found.len(), 1);
        let copy =
            Connection::open_with_flags(&found[0], rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .expect("backup");
        let version: i64 = copy
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .expect("version");
        assert_eq!(version, 1);
        let (rx, tx): (i64, i64) = copy
            .query_row("SELECT sum(rx), sum(tx) FROM daily", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .expect("sums");
        let as_u64 = |v: i64| u64::try_from(v).expect("positive");
        assert_eq!(
            Counters {
                rx: as_u64(rx),
                tx: as_u64(tx)
            },
            before
        );
        // Opened again, nothing more happens.
        drop(store);
        let again = Store::open_with(&folder.file(), DUMMY).expect("again");
        assert_eq!(sum_days(&again), before);
        assert_eq!(backups(&folder).len(), 1);
    }

    #[test]
    fn a_failed_migration_leaves_the_file_as_it_was() {
        let folder = Folder::new();
        let before = v1_with_history(&folder);
        let broken = [
            Migration {
                to: 2,
                sql: "CREATE TABLE drill (id INTEGER PRIMARY KEY) STRICT;",
            },
            Migration {
                to: 3,
                sql: "ALTER TABLE no_such_table ADD COLUMN x TEXT;",
            },
        ];
        assert!(Store::open_with(&folder.file(), &broken).is_err());
        let store = Store::open_with(&folder.file(), &[]).expect("open");
        assert_eq!(store.schema_version().expect("version"), 1);
        assert_eq!(sum_days(&store), before);
        let tables: i64 = store
            .conn
            .query_row(
                "SELECT count(*) FROM sqlite_schema WHERE name = 'drill'",
                [],
                |r| r.get(0),
            )
            .expect("tables");
        assert_eq!(tables, 0, "the first step was rolled back too");
        assert_eq!(backups(&folder).len(), 1, "the backup was made first");
    }

    #[test]
    fn a_new_file_starts_at_the_latest_version_without_a_backup() {
        let folder = Folder::new();
        let store = Store::open_with(&folder.file(), DUMMY).expect("new");
        assert_eq!(store.schema_version().expect("version"), 2);
        assert!(backups(&folder).is_empty());
        // And a build that knows only schema 1 leaves it alone.
        drop(store);
        let Err(e) = Store::open_with(&folder.file(), &[]) else {
            panic!("a newer file opened");
        };
        assert_eq!(e.health(), crate::contract::Health::NewerHistory);
    }

    #[test]
    fn a_damaged_page_is_found_at_open_and_the_file_is_left_alone() {
        let folder = Folder::new();
        {
            let mut pending = Pending::default();
            pending.add(
                1_797_000_000,
                "2026-12-16",
                &Slot::new("wlan0", None),
                Counters { rx: 5000, tx: 300 },
            );
            let ifaces = [IfaceInfo {
                name: "wlan0".into(),
                kind: Kind::Wifi,
                usb: false,
            }];
            let mut store = Store::open(&folder.file()).expect("open");
            store
                .commit(&Batch {
                    now: 1_797_000_100,
                    pending: Some(&pending),
                    state: &[],
                    ifaces: &ifaces,
                    networks: &[],
                    events: &[],
                })
                .expect("commit");
            store.checkpoint().expect("checkpoint");
        }
        // Every page after the first (the header and the schema) overwritten.
        let mut bytes = std::fs::read(folder.file()).expect("read");
        assert!(bytes.len() > 4096);
        bytes[4096..].fill(0xA5);
        std::fs::write(folder.file(), &bytes).expect("write");
        let Err(e) = Store::open(&folder.file()) else {
            panic!("a damaged file opened");
        };
        assert_eq!(e.health(), crate::contract::Health::Damaged, "{e}");
        assert_eq!(std::fs::read(folder.file()).expect("again"), bytes);
    }

    #[test]
    fn a_checkpoint_empties_the_log_into_the_file() {
        let folder = Folder::new();
        let wal = folder.0.join("history.sqlite3-wal");
        let size = |p: &Path| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        let mut pending = Pending::default();
        let wifi = Slot::new("wlan0", None);
        pending.add(
            1_797_000_000,
            "2026-12-16",
            &wifi,
            Counters { rx: 5000, tx: 300 },
        );
        let ifaces = [IfaceInfo {
            name: "wlan0".into(),
            kind: Kind::Wifi,
            usb: false,
        }];
        let mut store = Store::open(&folder.file()).expect("open");
        store
            .commit(&Batch {
                now: 1_797_000_100,
                pending: Some(&pending),
                state: &[],
                ifaces: &ifaces,
                networks: &[],
                events: &[],
            })
            .expect("commit");
        assert!(size(&wal) > 0, "the commit went to the log");
        store.checkpoint().expect("checkpoint");
        assert_eq!(size(&wal), 0, "the log is empty");
        assert!(size(&folder.file()) > 4096, "the file holds the history");
        // Left open, as the recorder leaves it: a reader sees everything.
        let other = Store::open(&folder.file()).expect("second");
        assert_eq!(sum_days(&other), Counters { rx: 5000, tx: 300 });
    }
}
