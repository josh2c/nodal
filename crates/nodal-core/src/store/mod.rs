//! SQLite WAL registry holding all Nodal domain tables.

pub mod migrations;
pub mod row;
mod tables;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::Connection;

pub use crate::store::migrations::SCHEMA_VERSION;
pub use crate::store::tables::{
    bases, environments, events, leases, locks, port_allocations, port_blocks, projects, sessions,
    templates, trash, units,
};
use crate::workspace::{shared, sharing};
use crate::{Error, Result};

/// Default SQLite registry filename inside the state directory.
pub const FILE_NAME: &str = "registry.db";

const PRAGMAS: &str = "PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON; PRAGMA temp_store = MEMORY; PRAGMA cache_size = -16000;";

const BUSY_TIMEOUT: Duration = Duration::from_secs(30);
const WAL_BACKOFF_START: Duration = Duration::from_millis(1);
const WAL_BACKOFF_MAX: Duration = Duration::from_millis(64);
const WAL: &str = "wal";

/// Handle to an open SQLite WAL registry connection.
#[derive(Debug)]
pub struct Store {
    conn: Connection,
    path: PathBuf,
    opened_at: u32,
}

impl Store {
    /// Open or create the registry at `path`, engaging WAL mode and running pending migrations.
    ///
    /// # Errors
    /// [`Error::Io`], [`Error::Store`], [`Error::StoreJournalMode`], [`Error::StoreMigration`],
    /// or [`Error::StoreTooNew`].
    pub fn open(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
            let made = !parent.is_dir();
            std::fs::create_dir_all(parent).map_err(Error::io(parent))?;
            if made {
                drop(sharing::Sharing::ensure(parent));
            }
        }
        let conn = Connection::open(&path)
            .map_err(|source| Error::Store { path: path.clone(), source: Box::new(source) })?;
        let mut store = Self { conn, path, opened_at: SCHEMA_VERSION };
        store.configure()?;
        store.opened_at = migrations::run(&mut store)?;
        shared::adopt(&store.path);
        Ok(store)
    }

    /// Whether this open migrated the schema across `version`.
    #[must_use]
    pub const fn upgraded_past(&self, version: u32) -> bool {
        self.opened_at < version && version <= SCHEMA_VERSION
    }

    /// Filesystem path of this registry.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Underlying SQLite connection.
    #[must_use]
    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    /// Begin an `IMMEDIATE` write transaction so contention uses the busy handler.
    ///
    /// # Errors
    /// [`Error::Store`] if the write lock cannot be acquired within the busy timeout.
    pub fn transaction(&mut self) -> Result<rusqlite::Transaction<'_>> {
        let path = self.path.clone();
        self.conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(move |source| Error::Store { path, source: Box::new(source) })
    }

    fn configure(&self) -> Result<()> {
        self.conn.busy_timeout(BUSY_TIMEOUT).map_err(row::store_error(&self.conn))?;
        self.conn.execute_batch(PRAGMAS).map_err(row::store_error(&self.conn))?;
        self.engage_wal()
    }

    fn engage_wal(&self) -> Result<()> {
        let deadline = Instant::now() + BUSY_TIMEOUT;
        let mut backoff = WAL_BACKOFF_START;
        let mut found = self.journal_mode()?;
        loop {
            if found.eq_ignore_ascii_case(WAL) {
                return Ok(());
            }
            match self.set_journal_mode_wal() {
                Ok(mode) => found = mode,
                Err(error) if is_busy(&error) => {}
                Err(source) => return Err(row::store_error(&self.conn)(source)),
            }
            if found.eq_ignore_ascii_case(WAL) {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(Error::StoreJournalMode { path: self.path.clone(), found });
            }
            std::thread::sleep(backoff);
            backoff = (backoff * 2).min(WAL_BACKOFF_MAX);
            found = self.journal_mode()?;
        }
    }

    fn set_journal_mode_wal(&self) -> std::result::Result<String, rusqlite::Error> {
        self.conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
    }

    fn journal_mode(&self) -> Result<String> {
        self.conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .map_err(row::store_error(&self.conn))
    }
}

fn is_busy(error: &rusqlite::Error) -> bool {
    matches!(
        error,
        rusqlite::Error::SqliteFailure(failure, _)
            if matches!(
                failure.code,
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
            )
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

    use std::sync::Barrier;
    use std::time::Duration;

    use rusqlite::Connection;
    use tempfile::TempDir;

    use super::{Store, WAL};

    const HELD: Duration = Duration::from_millis(300);

    #[test]
    fn opening_waits_out_a_reserved_lock_the_busy_handler_does_not_cover() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("registry.db");
        let holder = Connection::open(&path).unwrap();
        holder.execute_batch("PRAGMA journal_mode = DELETE; CREATE TABLE held (a);").unwrap();

        let barrier = Barrier::new(2);
        std::thread::scope(|scope| {
            let barrier = &barrier;
            scope.spawn(move || {
                holder.execute_batch("BEGIN; INSERT INTO held VALUES (1);").unwrap();
                barrier.wait();
                std::thread::sleep(HELD);
                holder.execute_batch("COMMIT;").unwrap();
            });
            barrier.wait();
            let store = Store::open(&path).unwrap();
            assert_eq!(store.journal_mode().unwrap(), WAL);
        });
    }
}
