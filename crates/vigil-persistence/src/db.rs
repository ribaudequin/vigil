//! SQLite store: WAL, migrations, latest-quote cache and retention primitives.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use vigil_core::Quote;

/// Current database schema version.
pub const SCHEMA_VERSION: i64 = 1;

/// SQLite errors with context.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// Underlying SQLite failure.
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// Database written by a newer Vigil schema.
    #[error("database schema version {found} is newer than supported version {supported}")]
    UnsupportedSchema {
        /// Version found in the database.
        found: i64,
        /// Version this build understands.
        supported: i64,
    },
    /// JSON encode/decode failure for the sparkline column.
    #[error("sparkline json: {0}")]
    Json(#[from] serde_json::Error),
    /// Filesystem failure while creating the data folder.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// One SQLite connection behind the store. The app owns it on one thread and shares results through the service.
pub struct Store {
    conn: Connection,
}

impl Store {
    /// Open or create the database at `path`, apply pragmas, migrate and prune old quotes.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        Self::from_conn(Connection::open(path)?)
    }

    /// Open an in-memory store (tests and fallback).
    pub fn open_in_memory() -> Result<Self, StoreError> {
        Self::from_conn(Connection::open_in_memory()?)
    }

    fn from_conn(conn: Connection) -> Result<Self, StoreError> {
        Self::configure(&conn)?;
        Self::migrate(&conn)?;
        Ok(Self { conn })
    }

    fn configure(conn: &Connection) -> Result<(), StoreError> {
        conn.busy_timeout(std::time::Duration::from_millis(5000))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        Ok(())
    }

    fn migrate(conn: &Connection) -> Result<(), StoreError> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS bars (
                 asset TEXT NOT NULL, interval_seconds INTEGER NOT NULL, ts INTEGER NOT NULL,
                 open REAL, high REAL, low REAL, close REAL NOT NULL, adj_close REAL NOT NULL,
                 volume REAL, currency TEXT NOT NULL, source TEXT NOT NULL,
                 PRIMARY KEY (asset, interval_seconds, ts)
             );
             CREATE TABLE IF NOT EXISTS latest_quotes (
                 asset TEXT PRIMARY KEY, source TEXT NOT NULL, symbol TEXT NOT NULL, name TEXT NOT NULL,
                 currency TEXT NOT NULL, price REAL NOT NULL, change_24h REAL, change_percent_24h REAL,
                 quote_ts INTEGER NOT NULL, delay_minutes INTEGER, volume REAL, day_high REAL, day_low REAL,
                 sparkline_json TEXT NOT NULL DEFAULT '[]', sparkline_fetched_at INTEGER, saved_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS snapshots (
                 asset TEXT NOT NULL, ts INTEGER NOT NULL, signal TEXT NOT NULL, score INTEGER NOT NULL,
                 close REAL NOT NULL, rsi REAL, ema_gap REAL, PRIMARY KEY (asset, ts)
             );
             CREATE TABLE IF NOT EXISTS alerts (
                 id INTEGER PRIMARY KEY AUTOINCREMENT, asset TEXT NOT NULL, kind TEXT NOT NULL,
                 value REAL, threshold_value REAL, message TEXT NOT NULL, ts INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS alert_state (
                 asset TEXT NOT NULL, kind TEXT NOT NULL, active INTEGER NOT NULL, last_fired_at INTEGER,
                 PRIMARY KEY (asset, kind)
             );",
        )?;
        let found: Option<i64> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'schema_version'",
                [],
                |row| {
                    let text: String = row.get(0)?;
                    Ok(text.parse::<i64>().ok())
                },
            )
            .optional()?
            .flatten();
        match found {
            Some(version) if version > SCHEMA_VERSION => Err(StoreError::UnsupportedSchema {
                found: version,
                supported: SCHEMA_VERSION,
            }),
            Some(version) if version < SCHEMA_VERSION => {
                // Only version 1 exists in Phase 4; future stepwise migrations go here.
                Self::record_version(conn, SCHEMA_VERSION)?;
                Ok(())
            }
            Some(_) => Ok(()),
            None => Self::record_version(conn, SCHEMA_VERSION),
        }
    }

    fn record_version(conn: &Connection, version: i64) -> Result<(), StoreError> {
        conn.execute(
            "INSERT INTO meta (key, value) VALUES ('schema_version', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![version.to_string()],
        )?;
        Ok(())
    }

    /// Read the stored schema version, which is always `SCHEMA_VERSION` after a successful open.
    pub fn schema_version(&self) -> Result<i64, StoreError> {
        let text: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'schema_version'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        Ok(text.and_then(|v| v.parse().ok()).unwrap_or(0))
    }

    /// Insert or replace latest quotes, stamping `saved_at = now_ts`.
    pub fn save_quotes(&mut self, quotes: &[Quote], now_ts: i64) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        for q in quotes {
            let sparkline = serde_json::to_string(&q.sparkline)?;
            tx.execute(
                "INSERT INTO latest_quotes (
                     asset, source, symbol, name, currency, price, change_24h, change_percent_24h, quote_ts,
                     delay_minutes, volume, day_high, day_low, sparkline_json, sparkline_fetched_at, saved_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
                 ON CONFLICT(asset) DO UPDATE SET
                     source = excluded.source, symbol = excluded.symbol, name = excluded.name,
                     currency = excluded.currency, price = excluded.price, change_24h = excluded.change_24h,
                     change_percent_24h = excluded.change_percent_24h, quote_ts = excluded.quote_ts,
                     delay_minutes = excluded.delay_minutes, volume = excluded.volume, day_high = excluded.day_high,
                     day_low = excluded.day_low, sparkline_json = excluded.sparkline_json,
                     sparkline_fetched_at = excluded.sparkline_fetched_at, saved_at = excluded.saved_at",
                params![
                    q.asset,
                    q.source,
                    q.symbol,
                    q.name,
                    q.currency,
                    q.price,
                    q.change_24h,
                    q.change_percent_24h,
                    q.quote_ts,
                    q.delay_minutes,
                    q.volume,
                    q.day_high,
                    q.day_low,
                    sparkline,
                    if q.sparkline.is_empty() { None } else { Some(now_ts) },
                    now_ts
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Load every cached latest quote, ordered by asset key.
    pub fn load_quotes(&self) -> Result<Vec<Quote>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT asset, source, symbol, name, currency, price, change_24h, change_percent_24h, quote_ts,
                    delay_minutes, volume, day_high, day_low, sparkline_json
             FROM latest_quotes ORDER BY asset",
        )?;
        let rows = stmt.query_map([], |row| {
            let sparkline_json: String = row.get(13)?;
            Ok((
                Quote {
                    asset: row.get(0)?,
                    source: row.get(1)?,
                    symbol: row.get(2)?,
                    name: row.get(3)?,
                    currency: row.get(4)?,
                    price: row.get(5)?,
                    change_24h: row.get(6)?,
                    change_percent_24h: row.get(7)?,
                    quote_ts: row.get(8)?,
                    delay_minutes: row.get(9)?,
                    volume: row.get(10)?,
                    day_high: row.get(11)?,
                    day_low: row.get(12)?,
                    sparkline: Vec::new(),
                },
                sparkline_json,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (mut quote, sparkline_json) = row?;
            quote.sparkline = serde_json::from_str(&sparkline_json).unwrap_or_default();
            out.push(quote);
        }
        Ok(out)
    }

    /// Delete latest quotes saved before `now_ts - retention_seconds`.
    pub fn prune_latest_quotes(
        &mut self,
        now_ts: i64,
        retention_seconds: i64,
    ) -> Result<usize, StoreError> {
        let removed = self.conn.execute(
            "DELETE FROM latest_quotes WHERE saved_at < ?1",
            params![now_ts - retention_seconds],
        )?;
        Ok(removed)
    }

    /// Run a WAL checkpoint (called after startup/periodic prune).
    pub fn checkpoint(&mut self) -> Result<(), StoreError> {
        self.conn.pragma_update(None, "wal_checkpoint", "PASSIVE")?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quote(asset: &str) -> Quote {
        Quote {
            asset: asset.to_owned(),
            source: "coingecko".to_owned(),
            symbol: asset.to_owned(),
            name: format!("{asset} Name"),
            currency: "USD".to_owned(),
            price: 123.45,
            change_24h: Some(1.2),
            change_percent_24h: Some(0.98),
            quote_ts: 1_700_000_000,
            delay_minutes: Some(0),
            volume: Some(999.0),
            day_high: Some(130.0),
            day_low: Some(120.0),
            sparkline: vec![1.0, 2.0, 3.0],
        }
    }

    #[test]
    fn fresh_database_records_schema_version() {
        let store = Store::open_in_memory().expect("open");
        assert_eq!(store.schema_version().expect("version"), SCHEMA_VERSION);
    }

    #[test]
    fn quote_roundtrip_preserves_fields_and_sparkline() {
        let mut store = Store::open_in_memory().expect("open");
        store
            .save_quotes(&[quote("BTC"), quote("ETH")], 1_000)
            .expect("save");
        let loaded = store.load_quotes().expect("load");
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].asset, "BTC");
        assert_eq!(loaded[0].price, 123.45);
        assert_eq!(loaded[0].sparkline, vec![1.0, 2.0, 3.0]);
        // Upsert replaces the existing row.
        let mut updated = quote("BTC");
        updated.price = 200.0;
        store.save_quotes(&[updated], 2_000).expect("upsert");
        let loaded = store.load_quotes().expect("load");
        assert_eq!(
            loaded.iter().find(|q| q.asset == "BTC").map(|q| q.price),
            Some(200.0)
        );
    }

    #[test]
    fn prune_removes_only_old_quotes() {
        let mut store = Store::open_in_memory().expect("open");
        store.save_quotes(&[quote("BTC")], 1_000).expect("save");
        assert_eq!(
            store
                .prune_latest_quotes(1_000 + 7 * 86_400 - 1, 7 * 86_400)
                .expect("prune"),
            0
        );
        assert_eq!(
            store
                .prune_latest_quotes(1_000 + 7 * 86_400 + 1, 7 * 86_400)
                .expect("prune"),
            1
        );
        assert!(store.load_quotes().expect("load").is_empty());
    }

    #[test]
    fn newer_schema_is_refused() {
        let dir = std::env::temp_dir().join(format!("vigil-db-schema-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("vigil.db");
        {
            let conn = Connection::open(&path).expect("raw open");
            conn.execute_batch("CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL); INSERT INTO meta VALUES ('schema_version', '99');").expect("seed");
        }
        let err = Store::open(&path).err().expect("must refuse newer schema");
        assert!(matches!(
            err,
            StoreError::UnsupportedSchema {
                found: 99,
                supported: 1
            }
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
