//! Task 7.6, the migration drill: opens a COPY of a history with a dummy
//! second schema version and checks that a backup was made first and that
//! every total is intact, in the migrated file and in the backup.
//!
//!   cargo run -p netglance-core --example migration_drill -- COPY.sqlite3
//!
//! It refuses the live histories under ~/.local/share. Discard the copy
//! (and the `backup/` folder beside it) afterwards.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use netglance_core::store::{Migration, Store};
use rusqlite::{Connection, OpenFlags};

/// Adds a column to an old table and a new table: the kinds of change a
/// real step makes, and nothing a real build ships.
const DUMMY: &[Migration] = &[Migration {
    to: 2,
    sql: "ALTER TABLE event ADD COLUMN drill TEXT; CREATE TABLE drill (id INTEGER PRIMARY KEY) STRICT;",
}];

/// What is compared before and after: the version, the totals per
/// interface from the daily table and from the 5-minute table, and each
/// table's row count.
#[derive(Debug, PartialEq, Eq)]
struct Figures {
    version: i64,
    daily: Vec<(String, i64, i64)>,
    buckets: Vec<(String, i64, i64)>,
    rows: Vec<(String, i64)>,
}

fn figures(path: &Path) -> rusqlite::Result<Figures> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let version = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let sums = |table: &str| -> rusqlite::Result<Vec<(String, i64, i64)>> {
        let mut stmt = db.prepare(&format!(
            "SELECT i.name, sum(t.rx), sum(t.tx) FROM {table} t JOIN iface i ON i.id = t.iface_id GROUP BY i.name ORDER BY i.name"
        ))?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect()
    };
    let mut rows = Vec::new();
    for table in ["iface", "network", "bucket", "daily", "counter_state"] {
        let n: i64 = db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))?;
        rows.push((table.to_owned(), n));
    }
    Ok(Figures {
        version,
        daily: sums("daily")?,
        buckets: sums("bucket")?,
        rows,
    })
}

/// The live histories, which the drill never opens.
fn live(path: &Path) -> bool {
    let Ok(path) = path.canonicalize() else {
        return false;
    };
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return false;
    };
    ["netglance", "netglance-devel"]
        .iter()
        .any(|d| path.starts_with(home.join(".local/share").join(d)))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [copy] = args.as_slice() else {
        eprintln!("usage: migration_drill COPY.sqlite3");
        return ExitCode::from(2);
    };
    let copy = Path::new(copy);
    if live(copy) {
        eprintln!(
            "migration_drill: {} is a live history; give it a copy",
            copy.display()
        );
        return ExitCode::from(2);
    }
    let before = match figures(copy) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("migration_drill: cannot read {}: {e}", copy.display());
            return ExitCode::FAILURE;
        }
    };
    println!("before: schema {}, rows {:?}", before.version, before.rows);
    for (name, rx, tx) in &before.daily {
        println!("        {name}: {rx} / {tx} bytes");
    }
    if before.version != 1 {
        eprintln!(
            "migration_drill: the copy is at schema {}, not 1",
            before.version
        );
        return ExitCode::FAILURE;
    }

    if let Err(e) = Store::open_with(copy, DUMMY) {
        eprintln!("migration_drill: FAIL: the migration failed: {e}");
        return ExitCode::FAILURE;
    }

    let mut failed = false;
    let mut check = |ok: bool, what: &str| {
        println!("{} {what}", if ok { "ok  " } else { "FAIL" });
        failed |= !ok;
    };
    let backups: Vec<PathBuf> = std::fs::read_dir(copy.with_file_name("backup"))
        .map(|d| {
            d.filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|x| x == "sqlite3"))
                .collect()
        })
        .unwrap_or_default();
    check(backups.len() == 1, "one backup was made");
    if let Some(backup) = backups.first() {
        let kept = figures(backup);
        check(
            kept.as_ref().is_ok_and(|k| *k == before),
            "the backup is the copy as it was, at schema 1",
        );
    }
    match figures(copy) {
        Ok(after) => {
            check(after.version == 2, "the copy is at schema 2");
            check(after.daily == before.daily, "every daily total is intact");
            check(
                after.buckets == before.buckets,
                "every 5-minute total is intact",
            );
            check(after.rows == before.rows, "every table holds the same rows");
        }
        Err(e) => check(false, &format!("the migrated copy reads back ({e})")),
    }
    let event =
        Connection::open_with_flags(copy, OpenFlags::SQLITE_OPEN_READ_ONLY).and_then(|db| {
            db.query_row(
                "SELECT detail FROM event WHERE kind = 'migration' ORDER BY ts DESC LIMIT 1",
                [],
                |r| r.get::<_, String>(0),
            )
        });
    match event {
        Ok(detail) => check(true, &format!("an event records it: {detail}")),
        Err(_) => check(false, "an event records it"),
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
