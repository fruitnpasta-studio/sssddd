pub mod schema_cache;
pub mod schema_spec;

use std::fs;
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};

use crate::error::Result;

pub const SCHEMA_VERSION: i32 = 4;

/// Open the Git-tracked canonical spec database (`s3d3.db`).
///
/// Uses `PRAGMA journal_mode = DELETE;` so closing the connection leaves a
/// single self-contained database file with no `-wal`/`-shm` sidecars in Git.
pub fn open_spec_db(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let conn = Connection::open(path)?;
    conn.busy_timeout(Duration::from_millis(5000))?;
    conn.execute_batch(
        "PRAGMA journal_mode = DELETE;
         PRAGMA foreign_keys = ON;",
    )?;
    migrate_spec_db(&conn)?;
    Ok(conn)
}

/// Open an existing spec database read-only (e.g. for `git-textconv` or temp commit snapshots).
pub fn open_spec_db_readonly(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(Duration::from_millis(5000))?;
    Ok(conn)
}

fn migrate_spec_db(conn: &Connection) -> Result<()> {
    conn.execute_batch(schema_spec::SPEC_SCHEMA_SQL)?;
    let version: i32 = conn.query_row("PRAGMA user_version;", [], |row| row.get(0))?;
    if version < 2 {
        let has_spec_kind = has_column(conn, "specs", "spec_kind")?;
        if !has_spec_kind {
            conn.execute_batch(
                "ALTER TABLE specs ADD COLUMN spec_kind TEXT NOT NULL DEFAULT 'spec';",
            )?;
        }
    }
    if version < 3 {
        if !has_column(conn, "pending_ops", "confidence")? {
            conn.execute_batch(
                "ALTER TABLE pending_ops ADD COLUMN confidence TEXT NOT NULL DEFAULT 'EXTRACTED';",
            )?;
        }
        if !has_column(conn, "pending_ops", "confidence_score")? {
            conn.execute_batch(
                "ALTER TABLE pending_ops ADD COLUMN confidence_score REAL NOT NULL DEFAULT 1.0;",
            )?;
        }
        if !has_column(conn, "code_bindings", "confidence")? {
            conn.execute_batch(
                "ALTER TABLE code_bindings ADD COLUMN confidence TEXT NOT NULL DEFAULT 'EXTRACTED';",
            )?;
        }
        if !has_column(conn, "code_bindings", "confidence_score")? {
            conn.execute_batch(
                "ALTER TABLE code_bindings ADD COLUMN confidence_score REAL NOT NULL DEFAULT 1.0;",
            )?;
        }
    }
    if version < 4 && !has_column(conn, "pending_ops", "title")? {
        conn.execute_batch(
            "ALTER TABLE pending_ops ADD COLUMN title TEXT NOT NULL DEFAULT '';",
        )?;
    }
    if version < SCHEMA_VERSION {
        conn.execute_batch(&format!(
            "PRAGMA user_version = {SCHEMA_VERSION};
             INSERT OR REPLACE INTO meta(key, value) VALUES ('schema_version', '{SCHEMA_VERSION}');"
        ))?;
    }
    Ok(())
}

pub fn has_column(conn: &Connection, table: &str, column: &str) -> Result<bool> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table});"))?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
    for r in rows {
        if r? == column {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn has_table(conn: &Connection, table: &str) -> Result<bool> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [table],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

/// Open the local gitignored cache database (`.s3d3/cache.db`).
///
/// Uses `PRAGMA journal_mode = WAL;` for fast concurrent reads across CLI/MCP/UI.
pub fn open_cache_db(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let conn = Connection::open(path)?;
    conn.busy_timeout(Duration::from_millis(5000))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA foreign_keys = ON;",
    )?;
    conn.execute_batch(schema_cache::CACHE_SCHEMA_SQL)?;
    Ok(conn)
}
