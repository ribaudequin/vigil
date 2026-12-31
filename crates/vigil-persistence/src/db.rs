//! SQLite store: WAL, transactional migrations, quote cache, bars and retention helpers.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension, Row, params};
use vigil_core::{Bar, INTERVAL_1H, Quote, normalize_key};

/// Current database schema version.
pub const SCHEMA_VERSION: i64 = 2;

/// Bar retention: 400 days.
pub const BAR_RETENTION_SECONDS: i64 = 400 * 86_400;
/// Latest quote retention: 7 days.
pub const QUOTE_RETENTION_SECONDS: i64 = 7 * 86_400;
/// Snapshot and alert history retention: 30 days.
pub const HISTORY_RETENTION_SECONDS: i64 = 30 * 86_400;

const BUSY_TIMEOUT: Duration = Duration::from_millis(5000);

/// Initial schema (version 1), created transactionally on first open.
const SCHEMA_V1: &str = "CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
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
     );";

/// Schema step 2: indexes for alert history and snapshot lookups.
const SCHEMA_V2: &str = "CREATE INDEX IF NOT EXISTS idx_alerts_ts ON alerts(ts);
     CREATE INDEX IF NOT EXISTS idx_snapshots_ts ON snapshots(ts);";

/// One alert history row as stored; the UI localizes from the kind and values.
#[derive(Clone, Debug, PartialEq)]
pub struct StoredAlert {
    /// Uppercase asset key at firing time.
    pub asset: String,
    /// Stored rule key (`price_above`, ...).
    pub kind: String,
    /// Observed value.
    pub value: Option<f64>,
    /// Threshold at firing time.
    pub threshold_value: Option<f64>,
    /// Fired-language message used as fallback.
    pub message: String,
    /// Firing time (Unix seconds).
    pub ts: i64,
}

/// SQLite errors with context.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// Underlying SQLite failure.
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// Database schema version is not supported by this build.
    #[error("unsupported database schema version {found} (supported: {supported})")]
    UnsupportedSchema {
        /// Version found in the database.
        found: i64,
        /// Version this build understands.
        supported: i64,
    },
    /// Database file does not exist; the read-only opener never creates one.
    #[error("database not found: {}", .0.display())]
    MissingDatabase(PathBuf),
    /// JSON encode/decode failure for the sparkline column.
    #[error("sparkline json: {0}")]
    Json(#[from] serde_json::Error),
    /// Filesystem failure while creating the data folder.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// One SQLite connection behind the store. The app owns it on one thread and shares results through the service.
#[derive(Debug)]
pub struct Store {
    conn: Connection,
}

impl Store {
    /// Open or create the database at `path`, apply pragmas and migrate in a transaction.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        Self::from_conn(Connection::open(path)?)
    }

    /// Open an existing database read-only for the backtest CLI.
    ///
    /// Never creates a file or folder. Enables `query_only` so writes fail,
    /// and refuses a missing or unsupported schema.
    pub fn open_read_only(path: &Path) -> Result<Self, StoreError> {
        if !path.exists() {
            return Err(StoreError::MissingDatabase(path.to_path_buf()));
        }
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        conn.pragma_update(None, "query_only", "ON")?;
        let found = Self::schema_version_in(&conn)?.unwrap_or(0);
        if found != SCHEMA_VERSION {
            return Err(StoreError::UnsupportedSchema {
                found,
                supported: SCHEMA_VERSION,
            });
        }
        Ok(Self { conn })
    }

    /// Open an in-memory store (tests and fallback).
    pub fn open_in_memory() -> Result<Self, StoreError> {
        Self::from_conn(Connection::open_in_memory()?)
    }

    fn from_conn(mut conn: Connection) -> Result<Self, StoreError> {
        Self::configure(&conn)?;
        Self::migrate(&mut conn)?;
        Ok(Self { conn })
    }

    fn configure(conn: &Connection) -> Result<(), StoreError> {
        conn.busy_timeout(BUSY_TIMEOUT)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        Ok(())
    }

    fn migrate(conn: &mut Connection) -> Result<(), StoreError> {
        let tx = conn.transaction()?;
        let version = Self::schema_version_in(&tx)?.unwrap_or(0);
        if version > SCHEMA_VERSION {
            return Err(StoreError::UnsupportedSchema {
                found: version,
                supported: SCHEMA_VERSION,
            });
        }
        if version < 1 {
            tx.execute_batch(SCHEMA_V1)?;
        }
        if version < 2 {
            tx.execute_batch(SCHEMA_V2)?;
        }
        // Future schema versions add their stepwise migration here.
        if version < SCHEMA_VERSION {
            Self::record_version(&tx, SCHEMA_VERSION)?;
        }
        tx.commit()?;
        Ok(())
    }

    fn schema_version_in(conn: &Connection) -> Result<Option<i64>, StoreError> {
        let has_meta: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'meta')",
            [],
            |row| row.get(0),
        )?;
        if !has_meta {
            return Ok(None);
        }
        let text: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'schema_version'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        Ok(text.and_then(|value| value.parse::<i64>().ok()))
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
        Ok(Self::schema_version_in(&self.conn)?.unwrap_or(0))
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

    /// Insert or update bars in one transaction, keyed by `(asset, interval_seconds, ts)`.
    ///
    /// The stored `close` keeps its value while the row's `adj_close` stays the same. Yahoo
    /// reports splits only inside the requested range, so a repeated backfill can see bars
    /// without their split event and offer an already adjusted `close`; rewriting it would
    /// silently change the raw close of a bar that did not change. A real correction (or a
    /// new split) moves `adj_close` and is written.
    pub fn save_bars(&mut self, bars: &[Bar]) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO bars (asset, interval_seconds, ts, open, high, low, close, adj_close, volume, currency, source)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                 ON CONFLICT(asset, interval_seconds, ts) DO UPDATE SET
                     open = excluded.open, high = excluded.high, low = excluded.low,
                     close = CASE
                         WHEN bars.adj_close = excluded.adj_close THEN bars.close
                         ELSE excluded.close
                     END,
                     adj_close = excluded.adj_close, volume = excluded.volume,
                     currency = excluded.currency, source = excluded.source",
            )?;
            for bar in bars {
                stmt.execute(params![
                    bar.asset,
                    bar.interval_seconds,
                    bar.ts,
                    bar.open,
                    bar.high,
                    bar.low,
                    bar.close,
                    bar.adj_close,
                    bar.volume,
                    bar.currency,
                    bar.source,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn map_bar(row: &Row<'_>) -> rusqlite::Result<Bar> {
        Ok(Bar {
            asset: row.get(0)?,
            interval_seconds: row.get(1)?,
            ts: row.get(2)?,
            open: row.get(3)?,
            high: row.get(4)?,
            low: row.get(5)?,
            close: row.get(6)?,
            adj_close: row.get(7)?,
            volume: row.get(8)?,
            currency: row.get(9)?,
            source: row.get(10)?,
        })
    }

    /// Load a completed bar series for one asset and interval, oldest bar first.
    pub fn load_bars(&self, asset: &str, interval_seconds: i64) -> Result<Vec<Bar>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT asset, interval_seconds, ts, open, high, low, close, adj_close, volume, currency, source
             FROM bars WHERE asset = ?1 AND interval_seconds = ?2 ORDER BY ts ASC",
        )?;
        let bars = stmt
            .query_map(params![asset, interval_seconds], Self::map_bar)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(bars)
    }

    /// Load only complete 3600-second bars for the backtest CLI; 900 s and 86400 s bars are ignored.
    ///
    /// `since_ts` is inclusive and `until_ts` is exclusive; `None` leaves that bound open.
    pub fn load_completed_hourly_bars(
        &self,
        asset: &str,
        since_ts: Option<i64>,
        until_ts: Option<i64>,
    ) -> Result<Vec<Bar>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT asset, interval_seconds, ts, open, high, low, close, adj_close, volume, currency, source
             FROM bars
             WHERE asset = ?1 AND interval_seconds = ?2
               AND (?3 IS NULL OR ts >= ?3)
               AND (?4 IS NULL OR ts < ?4)
             ORDER BY ts ASC",
        )?;
        let bars = stmt
            .query_map(
                params![asset, INTERVAL_1H, since_ts, until_ts],
                Self::map_bar,
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(bars)
    }

    /// Assets that have at least one 3600-second bar, sorted by key.
    pub fn assets_with_hourly_bars(&self) -> Result<Vec<String>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT DISTINCT asset FROM bars WHERE interval_seconds = ?1 ORDER BY asset ASC",
        )?;
        let assets = stmt
            .query_map(params![INTERVAL_1H], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(assets)
    }

    /// Delete bars opened before `now_ts - retention_seconds`.
    pub fn prune_bars(&mut self, now_ts: i64, retention_seconds: i64) -> Result<usize, StoreError> {
        let removed = self.conn.execute(
            "DELETE FROM bars WHERE ts < ?1",
            params![now_ts - retention_seconds],
        )?;
        Ok(removed)
    }

    /// Remove cached quotes, snapshots and alert state for assets absent from
    /// `watchlist`.
    ///
    /// Keys are normalized to uppercase. Historical bars and alert history stay
    /// in the database; removed assets keep their stored uppercased key in history.
    pub fn remove_assets_not_in_watchlist(
        &mut self,
        watchlist: &[String],
    ) -> Result<(), StoreError> {
        let keep: BTreeSet<String> = watchlist.iter().map(|key| normalize_key(key)).collect();
        let tx = self.conn.transaction()?;
        let mut stale = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT asset FROM latest_quotes
                 UNION SELECT asset FROM snapshots
                 UNION SELECT asset FROM alert_state",
            )?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            for row in rows {
                let asset = row?;
                if !keep.contains(&asset) {
                    stale.push(asset);
                }
            }
        }
        for asset in &stale {
            tx.execute("DELETE FROM latest_quotes WHERE asset = ?1", params![asset])?;
            tx.execute("DELETE FROM snapshots WHERE asset = ?1", params![asset])?;
            tx.execute("DELETE FROM alert_state WHERE asset = ?1", params![asset])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Insert or replace the snapshot of one asset at `ts`.
    #[allow(clippy::too_many_arguments)]
    pub fn save_snapshot(
        &mut self,
        asset: &str,
        ts: i64,
        signal: &str,
        score: i64,
        close: f64,
        rsi: Option<f64>,
        ema_gap: Option<f64>,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT INTO snapshots (asset, ts, signal, score, close, rsi, ema_gap)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(asset, ts) DO UPDATE SET
                 signal = excluded.signal, score = excluded.score, close = excluded.close,
                 rsi = excluded.rsi, ema_gap = excluded.ema_gap",
            params![asset, ts, signal, score, close, rsi, ema_gap],
        )?;
        Ok(())
    }

    /// Timestamp of the newest snapshot for `asset`, if any.
    pub fn latest_snapshot_ts(&self, asset: &str) -> Result<Option<i64>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT MAX(ts) FROM snapshots WHERE asset = ?1",
                params![asset],
                |row| row.get::<_, Option<i64>>(0),
            )
            .optional()?
            .flatten())
    }

    /// Load all stored alert states for one asset as `(kind, active, last_fired_at)`.
    pub fn load_alert_state(
        &self,
        asset: &str,
    ) -> Result<Vec<(String, bool, Option<i64>)>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT kind, active, last_fired_at FROM alert_state WHERE asset = ?1 ORDER BY kind",
        )?;
        let rows = stmt.query_map(params![asset], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)? != 0,
                row.get::<_, Option<i64>>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Insert or replace one alert state row.
    pub fn save_alert_state(
        &mut self,
        asset: &str,
        kind: &str,
        active: bool,
        last_fired_at: Option<i64>,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT INTO alert_state (asset, kind, active, last_fired_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(asset, kind) DO UPDATE SET
                 active = excluded.active, last_fired_at = excluded.last_fired_at",
            params![asset, kind, i64::from(active), last_fired_at],
        )?;
        Ok(())
    }

    /// Store fired alert events in one transaction.
    pub fn insert_alerts(
        &mut self,
        events: &[vigil_core::alerts::AlertEvent],
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO alerts (asset, kind, value, threshold_value, message, ts)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for event in events {
                stmt.execute(params![
                    event.asset,
                    event.rule.as_str(),
                    event.value,
                    event.threshold,
                    event.message,
                    event.fired_at,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Load alert history, newest first, capped at `limit` rows.
    pub fn load_alert_history(&self, limit: usize) -> Result<Vec<StoredAlert>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT asset, kind, value, threshold_value, message, ts
             FROM alerts ORDER BY ts DESC, id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |row| {
            Ok(StoredAlert {
                asset: row.get(0)?,
                kind: row.get(1)?,
                value: row.get(2)?,
                threshold_value: row.get(3)?,
                message: row.get(4)?,
                ts: row.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Read one metadata value from `meta`.
    pub fn get_meta(&self, key: &str) -> Result<Option<String>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Insert or replace one metadata value in `meta`.
    pub fn set_meta(&mut self, key: &str, value: &str) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// Prune expired quotes, bars, snapshots and alert history, then checkpoint WAL.
    ///
    /// Alert state is kept. Runs at startup and every 24 hours in the service.
    pub fn prune(&mut self, now_ts: i64) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "DELETE FROM latest_quotes WHERE saved_at < ?1",
            params![now_ts - QUOTE_RETENTION_SECONDS],
        )?;
        tx.execute(
            "DELETE FROM bars WHERE ts < ?1",
            params![now_ts - BAR_RETENTION_SECONDS],
        )?;
        tx.execute(
            "DELETE FROM snapshots WHERE ts < ?1",
            params![now_ts - HISTORY_RETENTION_SECONDS],
        )?;
        tx.execute(
            "DELETE FROM alerts WHERE ts < ?1",
            params![now_ts - HISTORY_RETENTION_SECONDS],
        )?;
        tx.commit()?;
        self.checkpoint()?;
        Ok(())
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
    use vigil_core::{INTERVAL_1D, INTERVAL_15M};

    struct TempDb {
        dir: PathBuf,
        path: PathBuf,
    }

    impl TempDb {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("vigil-db-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("dir");
            let path = dir.join("vigil.db");
            Self { dir, path }
        }
    }

    impl Drop for TempDb {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn count(conn: &Connection, sql: &str) -> i64 {
        conn.query_row(sql, [], |row| row.get(0)).expect("count")
    }

    fn snapshot(conn: &Connection, asset: &str, ts: i64) {
        conn.execute(
            "INSERT INTO snapshots (asset, ts, signal, score, close, rsi, ema_gap)
             VALUES (?1, ?2, 'HOLD', 0, 1.0, NULL, NULL)",
            params![asset, ts],
        )
        .expect("snapshot");
    }

    fn table_names(conn: &Connection) -> Vec<String> {
        let mut stmt = conn
            .prepare(
                "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
            )
            .expect("prepare");
        stmt.query_map([], |row| row.get::<_, String>(0))
            .expect("query")
            .collect::<rusqlite::Result<Vec<_>>>()
            .expect("collect")
    }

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

    fn stock_bar(asset: &str, interval_seconds: i64, ts: i64, close: f64) -> Bar {
        Bar {
            asset: asset.to_owned(),
            interval_seconds,
            ts,
            open: Some(close - 0.2),
            high: Some(close + 0.5),
            low: Some(close - 0.5),
            close,
            adj_close: close * 0.9,
            volume: Some(1_500.0),
            currency: "EUR".to_owned(),
            source: "yahoo".to_owned(),
        }
    }

    fn crypto_bar(asset: &str, ts: i64, close: f64) -> Bar {
        Bar {
            asset: asset.to_owned(),
            interval_seconds: INTERVAL_1H,
            ts,
            open: None,
            high: None,
            low: None,
            close,
            adj_close: close,
            volume: None,
            currency: "USD".to_owned(),
            source: "coingecko".to_owned(),
        }
    }

    #[test]
    fn fresh_database_records_schema_version() {
        let store = Store::open_in_memory().expect("open");
        assert_eq!(store.schema_version().expect("version"), SCHEMA_VERSION);
        assert_eq!(
            table_names(&store.conn),
            vec![
                "alert_state".to_owned(),
                "alerts".to_owned(),
                "bars".to_owned(),
                "latest_quotes".to_owned(),
                "meta".to_owned(),
                "snapshots".to_owned(),
            ]
        );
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
    fn bar_roundtrip_preserves_fields_and_upserts() {
        let mut store = Store::open_in_memory().expect("open");
        let stock_late = stock_bar("EDP", INTERVAL_1H, 7_200, 4.25);
        let stock_early = stock_bar("EDP", INTERVAL_1H, 3_600, 4.0);
        let crypto = crypto_bar("BTC", 3_600, 95_000.0);
        store
            .save_bars(&[stock_late.clone(), crypto.clone(), stock_early.clone()])
            .expect("save");

        // Series are ordered by ts ascending and keep all fields.
        let edp = store.load_bars("EDP", INTERVAL_1H).expect("load");
        assert_eq!(edp, vec![stock_early.clone(), stock_late.clone()]);
        let btc = store.load_bars("BTC", INTERVAL_1H).expect("load");
        assert_eq!(btc, vec![crypto]);
        assert_eq!(btc[0].open, None);
        assert_eq!(btc[0].volume, None);

        // Upsert replaces the row with the same key instead of duplicating it.
        let mut updated = stock_early;
        updated.open = Some(3.9);
        updated.close = 4.5;
        updated.adj_close = 4.4;
        updated.volume = None;
        updated.source = "coinbase".to_owned();
        store.save_bars(&[updated.clone()]).expect("upsert");
        let edp = store.load_bars("EDP", INTERVAL_1H).expect("load");
        assert_eq!(edp, vec![updated, stock_late]);
    }

    #[test]
    fn upsert_keeps_raw_close_while_adj_close_is_unchanged() {
        let mut store = Store::open_in_memory().expect("open");
        // First write sees the split event and stores the raw close (adjusted 102.5 x 4).
        let mut pre_split = stock_bar("NVDA", INTERVAL_1D, 1_700_000_000, 410.0);
        pre_split.adj_close = 102.5;
        store.save_bars(&[pre_split.clone()]).expect("save");

        // A repeated backfill without the split event offers an adjusted close; it must not
        // overwrite the raw close of the unchanged bar.
        let mut replayed = pre_split.clone();
        replayed.close = 102.5;
        store.save_bars(&[replayed]).expect("replay");
        let stored = store.load_bars("NVDA", INTERVAL_1D).expect("load");
        assert_eq!(stored[0].close, 410.0);
        assert_eq!(stored[0].adj_close, 102.5);

        // A real correction moves adj_close and is written with its own close.
        let mut corrected = pre_split;
        corrected.adj_close = 103.0;
        corrected.close = 103.0;
        store.save_bars(&[corrected]).expect("corrected");
        let stored = store.load_bars("NVDA", INTERVAL_1D).expect("load");
        assert_eq!(stored[0].close, 103.0);
        assert_eq!(stored[0].adj_close, 103.0);
    }

    #[test]
    fn bar_series_and_hourly_reads_filter_interval_and_range() {
        let mut store = Store::open_in_memory().expect("open");
        store
            .save_bars(&[
                stock_bar("EDP", INTERVAL_15M, 10_000, 4.0),
                stock_bar("EDP", INTERVAL_1H, 10_800, 4.2),
                stock_bar("EDP", INTERVAL_1H, 3_600, 4.0),
                stock_bar("EDP", INTERVAL_1D, 86_400, 4.5),
                stock_bar("EDP", INTERVAL_1H, 7_200, 4.1),
                stock_bar("GALP", INTERVAL_1D, 3_600, 15.0),
                stock_bar("GALP", INTERVAL_1H, 3_600, 15.0),
            ])
            .expect("save");

        // 1h series for charts: only 3600 s bars, ascending.
        let hourly = store.load_bars("EDP", INTERVAL_1H).expect("1h");
        assert_eq!(
            hourly.iter().map(|bar| bar.ts).collect::<Vec<_>>(),
            vec![3_600, 7_200, 10_800]
        );
        assert!(hourly.iter().all(|bar| bar.interval_seconds == INTERVAL_1H));

        // 1d series for charts: only 86400 s bars.
        let daily = store.load_bars("EDP", INTERVAL_1D).expect("1d");
        assert_eq!(daily.len(), 1);
        assert_eq!(daily[0].ts, 86_400);
        assert_eq!(daily[0].interval_seconds, INTERVAL_1D);

        // CLI read: only 3600 s bars, since inclusive and until exclusive.
        let range = store
            .load_completed_hourly_bars("EDP", Some(7_200), Some(10_800))
            .expect("hourly range");
        assert_eq!(
            range.iter().map(|bar| bar.ts).collect::<Vec<_>>(),
            vec![7_200]
        );
        assert!(range.iter().all(|bar| bar.interval_seconds == INTERVAL_1H));
        let all = store
            .load_completed_hourly_bars("EDP", None, None)
            .expect("hourly all");
        assert_eq!(all.len(), 3);
        assert_eq!(
            store
                .load_completed_hourly_bars("GALP", None, None)
                .expect("galp")
                .len(),
            1
        );
        assert!(
            store
                .load_completed_hourly_bars("MISSING", None, None)
                .expect("missing")
                .is_empty()
        );
        assert_eq!(
            store.assets_with_hourly_bars().expect("assets"),
            vec!["EDP".to_owned(), "GALP".to_owned()]
        );
    }

    #[test]
    fn save_bars_is_transactional() {
        let mut store = Store::open_in_memory().expect("open");
        store
            .conn
            .execute_batch(
                "CREATE TRIGGER fail_bar BEFORE INSERT ON bars WHEN NEW.ts = 999
                 BEGIN SELECT RAISE(ABORT, 'boom'); END;",
            )
            .expect("trigger");
        let err = store
            .save_bars(&[
                stock_bar("EDP", INTERVAL_1H, 100, 1.0),
                stock_bar("EDP", INTERVAL_1H, 999, 2.0),
            ])
            .expect_err("must fail");
        assert!(matches!(err, StoreError::Sqlite(_)));
        assert!(
            store
                .load_bars("EDP", INTERVAL_1H)
                .expect("load")
                .is_empty()
        );

        store
            .conn
            .execute_batch("DROP TRIGGER fail_bar;")
            .expect("drop trigger");
        store
            .save_bars(&[
                stock_bar("EDP", INTERVAL_1H, 100, 1.0),
                stock_bar("EDP", INTERVAL_1H, 999, 2.0),
            ])
            .expect("save");
        assert_eq!(store.load_bars("EDP", INTERVAL_1H).expect("load").len(), 2);
    }

    #[test]
    fn prune_bars_removes_only_old_bars_and_keeps_other_tables() {
        let mut store = Store::open_in_memory().expect("open");
        let now = 1_700_000_000_i64;
        let cutoff = now - BAR_RETENTION_SECONDS;
        store
            .save_bars(&[
                stock_bar("EDP", INTERVAL_1H, cutoff - 1, 1.0),
                stock_bar("EDP", INTERVAL_1H, cutoff, 2.0),
                stock_bar("EDP", INTERVAL_1D, cutoff - INTERVAL_1D, 3.0),
                crypto_bar("BTC", now - 3_600, 4.0),
            ])
            .expect("save bars");
        store.save_quotes(&[quote("BTC")], now).expect("save quote");
        snapshot(&store.conn, "OLD", now);

        assert_eq!(
            store.prune_bars(now, BAR_RETENTION_SECONDS).expect("prune"),
            2
        );
        assert_eq!(
            store
                .load_bars("EDP", INTERVAL_1H)
                .expect("load")
                .iter()
                .map(|bar| bar.ts)
                .collect::<Vec<_>>(),
            vec![cutoff]
        );
        assert!(
            store
                .load_bars("EDP", INTERVAL_1D)
                .expect("load")
                .is_empty()
        );
        assert_eq!(store.load_bars("BTC", INTERVAL_1H).expect("load").len(), 1);
        assert_eq!(store.load_quotes().expect("quotes").len(), 1);
        assert_eq!(count(&store.conn, "SELECT COUNT(*) FROM snapshots"), 1);

        // Pruning old quotes does not touch bars.
        assert_eq!(
            store
                .prune_latest_quotes(now + 7 * 86_400 + 1, 7 * 86_400)
                .expect("prune quotes"),
            1
        );
        assert_eq!(store.load_bars("BTC", INTERVAL_1H).expect("load").len(), 1);
    }

    #[test]
    fn remove_assets_not_in_watchlist_prunes_cache_snapshots_and_state_keeps_history() {
        let mut store = Store::open_in_memory().expect("open");
        store
            .save_quotes(&[quote("BTC"), quote("OLD")], 1_000)
            .expect("quotes");
        store
            .save_bars(&[
                stock_bar("OLD", INTERVAL_1H, 3_600, 1.0),
                crypto_bar("BTC", 3_600, 2.0),
            ])
            .expect("bars");
        for asset in ["BTC", "OLD", "GHOST"] {
            snapshot(&store.conn, asset, 10);
        }
        store
            .conn
            .execute(
                "INSERT INTO alerts (asset, kind, value, threshold_value, message, ts)
                 VALUES ('OLD', 'price_above', 1.0, 1.0, 'msg', 10)",
                [],
            )
            .expect("alert");
        store
            .conn
            .execute(
                "INSERT INTO alert_state (asset, kind, active, last_fired_at)
                 VALUES ('OLD', 'price_above', 1, 10)",
                [],
            )
            .expect("alert state");

        store
            .remove_assets_not_in_watchlist(&[" btc ".to_owned()])
            .expect("remove");
        let quotes = store.load_quotes().expect("quotes");
        assert_eq!(quotes.len(), 1);
        assert_eq!(quotes[0].asset, "BTC");
        let mut stmt = store
            .conn
            .prepare("SELECT asset FROM snapshots ORDER BY asset")
            .expect("prepare");
        let snapshot_assets = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .expect("query")
            .collect::<rusqlite::Result<Vec<_>>>()
            .expect("collect");
        assert_eq!(snapshot_assets, vec!["BTC".to_owned()]);
        drop(stmt);
        assert_eq!(store.load_bars("OLD", INTERVAL_1H).expect("bars").len(), 1);
        assert_eq!(
            count(
                &store.conn,
                "SELECT COUNT(*) FROM alerts WHERE asset = 'OLD'"
            ),
            1
        );
        assert_eq!(
            count(
                &store.conn,
                "SELECT COUNT(*) FROM alert_state WHERE asset = 'OLD'"
            ),
            0
        );
        assert_eq!(
            count(
                &store.conn,
                "SELECT COUNT(*) FROM alerts WHERE asset = 'OLD'"
            ),
            1,
            "history keeps the removed asset's stored key"
        );

        // An empty watchlist removes the remaining cache but keeps bars.
        store.save_quotes(&[quote("NEW")], 2_000).expect("quote");
        snapshot(&store.conn, "NEW", 20);
        store
            .remove_assets_not_in_watchlist(&[])
            .expect("remove all");
        assert!(store.load_quotes().expect("quotes").is_empty());
        assert_eq!(count(&store.conn, "SELECT COUNT(*) FROM snapshots"), 0);
        assert_eq!(store.load_bars("OLD", INTERVAL_1H).expect("bars").len(), 1);
    }

    #[test]
    fn read_only_open_does_not_create_missing_database() {
        let db = TempDb::new("read-only-missing");
        let missing_dir = db.dir.join("missing");
        let path = missing_dir.join("vigil.db");
        let err = Store::open_read_only(&path).expect_err("must fail");
        assert!(matches!(err, StoreError::MissingDatabase(_)));
        assert!(!path.exists());
        assert!(!missing_dir.exists());
    }

    #[test]
    fn read_only_store_reads_and_refuses_writes() {
        let db = TempDb::new("read-only-writes");
        {
            let mut store = Store::open(&db.path).expect("open");
            store.save_quotes(&[quote("BTC")], 1_000).expect("quote");
            store
                .save_bars(&[stock_bar("EDP", INTERVAL_1H, 3_600, 4.0)])
                .expect("bar");
        }

        let mut store = Store::open_read_only(&db.path).expect("read-only open");
        assert_eq!(store.schema_version().expect("version"), SCHEMA_VERSION);
        let query_only: i64 = store
            .conn
            .query_row("PRAGMA query_only", [], |row| row.get(0))
            .expect("pragma");
        assert_eq!(query_only, 1);
        assert_eq!(store.load_quotes().expect("quotes").len(), 1);
        assert_eq!(store.load_bars("EDP", INTERVAL_1H).expect("bars").len(), 1);
        assert_eq!(
            store
                .load_completed_hourly_bars("EDP", None, None)
                .expect("hourly")
                .len(),
            1
        );
        assert_eq!(
            store.assets_with_hourly_bars().expect("assets"),
            vec!["EDP".to_owned()]
        );

        assert!(matches!(
            store.save_bars(&[stock_bar("EDP", INTERVAL_1H, 7_200, 5.0)]),
            Err(StoreError::Sqlite(_))
        ));
        assert!(matches!(
            store.save_quotes(&[quote("ETH")], 2_000),
            Err(StoreError::Sqlite(_))
        ));
        assert!(matches!(
            store.prune_bars(10_000, BAR_RETENTION_SECONDS),
            Err(StoreError::Sqlite(_))
        ));
        assert!(matches!(
            store.remove_assets_not_in_watchlist(&[]),
            Err(StoreError::Sqlite(_))
        ));
        // Data is unchanged after the refused writes.
        assert_eq!(store.load_bars("EDP", INTERVAL_1H).expect("bars").len(), 1);
        assert_eq!(store.load_quotes().expect("quotes").len(), 1);
    }

    #[test]
    fn newer_schema_is_refused_by_writable_and_read_only_openers() {
        let db = TempDb::new("schema-newer");
        {
            let conn = Connection::open(&db.path).expect("raw open");
            conn.execute_batch(
                "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 INSERT INTO meta VALUES ('schema_version', '99');",
            )
            .expect("seed");
        }
        let err = Store::open(&db.path).expect_err("must refuse newer schema");
        assert!(matches!(
            err,
            StoreError::UnsupportedSchema {
                found: 99,
                supported: SCHEMA_VERSION
            }
        ));
        let err = Store::open_read_only(&db.path).expect_err("read-only must refuse newer schema");
        assert!(matches!(
            err,
            StoreError::UnsupportedSchema {
                found: 99,
                supported: SCHEMA_VERSION
            }
        ));

        let conn = Connection::open(&db.path).expect("raw open");
        assert_eq!(table_names(&conn), vec!["meta".to_owned()]);
        let version: String = conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'schema_version'",
                [],
                |row| row.get(0),
            )
            .expect("version");
        assert_eq!(version, "99");
    }

    #[test]
    fn meta_roundtrip_and_full_prune_keep_alert_state() {
        let mut store = Store::open_in_memory().expect("open");
        assert_eq!(store.get_meta("stock_seed:AAPL").expect("get"), None);
        store.set_meta("stock_seed:AAPL", "1").expect("set");
        store.set_meta("stock_seed:AAPL", "2").expect("upsert");
        assert_eq!(
            store.get_meta("stock_seed:AAPL").expect("get"),
            Some("2".to_owned())
        );

        let now = 1_700_000_000_i64;
        let old = now - HISTORY_RETENTION_SECONDS - 1;
        store
            .save_quotes(&[quote("OLD")], now - QUOTE_RETENTION_SECONDS - 1)
            .expect("old quote");
        store.save_quotes(&[quote("ETH")], now).expect("new quote");
        store
            .save_bars(&[
                stock_bar("EDP", INTERVAL_1H, now - BAR_RETENTION_SECONDS - 1, 1.0),
                stock_bar("EDP", INTERVAL_1H, now - 3_600, 2.0),
            ])
            .expect("bars");
        snapshot(&store.conn, "OLD_SNAPSHOT", old);
        snapshot(&store.conn, "NEW_SNAPSHOT", now);
        store
            .conn
            .execute_batch(
                "INSERT INTO alerts (asset, kind, value, threshold_value, message, ts)
                 VALUES ('EDP', 'price_above', 1.0, 1.0, 'old', 1),
                        ('EDP', 'price_above', 2.0, 2.0, 'new', 2);
                 INSERT INTO alert_state (asset, kind, active, last_fired_at)
                 VALUES ('EDP', 'price_above', 1, 1);",
            )
            .expect("seed rows");
        store
            .conn
            .execute(
                "UPDATE alerts SET ts = ?1 WHERE message = 'old'",
                params![old],
            )
            .expect("old alert");
        store
            .conn
            .execute(
                "UPDATE alerts SET ts = ?1 WHERE message = 'new'",
                params![now],
            )
            .expect("new alert");

        store.prune(now).expect("prune");
        let quotes = store.load_quotes().expect("quotes");
        assert_eq!(quotes.len(), 1);
        assert_eq!(quotes[0].asset, "ETH");
        let bars = store.load_bars("EDP", INTERVAL_1H).expect("bars");
        assert_eq!(bars.len(), 1);
        assert_eq!(bars[0].ts, now - 3_600);
        let snapshot_assets: Vec<String> = store
            .conn
            .prepare("SELECT asset FROM snapshots ORDER BY asset")
            .expect("prepare")
            .query_map([], |row| row.get(0))
            .expect("query")
            .collect::<rusqlite::Result<Vec<_>>>()
            .expect("collect");
        assert_eq!(snapshot_assets, vec!["NEW_SNAPSHOT".to_owned()]);
        assert_eq!(count(&store.conn, "SELECT COUNT(*) FROM alerts"), 1);
        assert_eq!(count(&store.conn, "SELECT COUNT(*) FROM alert_state"), 1);
    }

    #[test]
    fn alert_state_history_and_snapshots_roundtrip() {
        use vigil_core::alerts::{AlertEvent, AlertRule};
        let mut store = Store::open_in_memory().expect("open");
        store
            .save_alert_state("BTC", "price_above", true, Some(1_000))
            .expect("state");
        store
            .save_alert_state("BTC", "price_above", false, Some(2_000))
            .expect("state update");
        store
            .save_alert_state("BTC", "rsi_high", true, None)
            .expect("state 2");
        let state = store.load_alert_state("BTC").expect("load state");
        assert_eq!(
            state,
            vec![
                ("price_above".to_owned(), false, Some(2_000)),
                ("rsi_high".to_owned(), true, None),
            ]
        );
        assert!(store.load_alert_state("ETH").expect("empty").is_empty());

        store
            .insert_alerts(&[
                AlertEvent {
                    asset: "BTC".to_owned(),
                    rule: AlertRule::PriceAbove,
                    value: Some(101.0),
                    threshold: 100.0,
                    fired_at: 1_500,
                    message: "BTC price 101.00 rose above 100.00".to_owned(),
                },
                AlertEvent {
                    asset: "AAPL".to_owned(),
                    rule: AlertRule::RsiLow,
                    value: Some(25.0),
                    threshold: 30.0,
                    fired_at: 1_400,
                    message: "AAPL RSI 25.0 dropped to 30.0".to_owned(),
                },
            ])
            .expect("insert alerts");
        let history = store.load_alert_history(50).expect("history");
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].asset, "BTC");
        assert_eq!(history[0].kind, "price_above");
        assert_eq!(history[0].value, Some(101.0));
        assert_eq!(history[0].threshold_value, Some(100.0));
        assert_eq!(history[0].ts, 1_500);
        assert_eq!(history[1].asset, "AAPL");
        let limited = store.load_alert_history(1).expect("limit");
        assert_eq!(limited.len(), 1);
        assert_eq!(limited[0].asset, "BTC");

        assert_eq!(store.latest_snapshot_ts("BTC").expect("none"), None);
        store
            .save_snapshot("BTC", 1_000, "BUY", 2, 100.0, Some(55.0), Some(0.1))
            .expect("snap");
        store
            .save_snapshot("BTC", 2_000, "HOLD", 0, 101.0, None, None)
            .expect("snap 2");
        assert_eq!(
            store.latest_snapshot_ts("BTC").expect("latest"),
            Some(2_000)
        );
        assert_eq!(store.latest_snapshot_ts("ETH").expect("none"), None);
    }

    #[test]
    fn alert_history_and_state_survive_reopen() {
        use vigil_core::alerts::{AlertEvent, AlertRule};
        let db = TempDb::new("restart");
        {
            let mut store = Store::open(&db.path).expect("open");
            store
                .insert_alerts(&[AlertEvent {
                    asset: "BTC".to_owned(),
                    rule: AlertRule::PriceAbove,
                    value: Some(101.0),
                    threshold: 100.0,
                    fired_at: 1_500,
                    message: "BTC price 101.00 rose above 100.00".to_owned(),
                }])
                .expect("insert alerts");
            store
                .save_alert_state("BTC", "price_above", true, Some(1_500))
                .expect("state");
        }
        // New store on the same file: simulates an app restart.
        let store = Store::open(&db.path).expect("reopen");
        let history = store.load_alert_history(50).expect("history");
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].asset, "BTC");
        assert_eq!(history[0].kind, "price_above");
        assert_eq!(history[0].value, Some(101.0));
        assert_eq!(history[0].threshold_value, Some(100.0));
        assert_eq!(history[0].ts, 1_500);
        assert_eq!(
            store.load_alert_state("BTC").expect("state"),
            vec![("price_above".to_owned(), true, Some(1_500))]
        );
    }

    #[test]
    fn migration_from_v1_adds_indexes_and_keeps_data() {
        let db = TempDb::new("migrate-v1");
        {
            let conn = Connection::open(&db.path).expect("raw open");
            conn.execute_batch(SCHEMA_V1).expect("v1 schema");
            conn.execute_batch(
                "INSERT INTO meta (key, value) VALUES ('schema_version', '1');
                 INSERT INTO latest_quotes (
                     asset, source, symbol, name, currency, price, change_24h, change_percent_24h,
                     quote_ts, delay_minutes, volume, day_high, day_low, sparkline_json,
                     sparkline_fetched_at, saved_at
                 ) VALUES ('BTC', 'coingecko', 'BTC', 'Bitcoin', 'EUR', 100.0, NULL, NULL,
                     1000, 0, NULL, NULL, NULL, '[]', NULL, 1000);
                 INSERT INTO alerts (asset, kind, value, threshold_value, message, ts)
                 VALUES ('BTC', 'price_above', 101.0, 100.0, 'm', 1000);
                 INSERT INTO alert_state (asset, kind, active, last_fired_at)
                 VALUES ('BTC', 'price_above', 1, 1000);
                 INSERT INTO snapshots (asset, ts, signal, score, close, rsi, ema_gap)
                 VALUES ('BTC', 1000, 'HOLD', 0, 100.0, NULL, NULL);",
            )
            .expect("seed v1");
        }
        let store = Store::open(&db.path).expect("migrate");
        assert_eq!(store.schema_version().expect("version"), 2);
        assert_eq!(store.load_quotes().expect("quotes").len(), 1);
        assert_eq!(store.load_alert_state("BTC").expect("state").len(), 1);
        assert_eq!(store.load_alert_history(50).expect("history").len(), 1);
        assert_eq!(store.latest_snapshot_ts("BTC").expect("snap"), Some(1_000));
        let conn = Connection::open(&db.path).expect("raw reopen");
        let indexes: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'index' AND name LIKE 'idx_%' ORDER BY name")
            .expect("prepare")
            .query_map([], |row| row.get(0))
            .expect("query")
            .collect::<rusqlite::Result<Vec<_>>>()
            .expect("collect");
        assert_eq!(
            indexes,
            vec!["idx_alerts_ts".to_owned(), "idx_snapshots_ts".to_owned()]
        );
    }

    #[test]
    fn failed_migration_rolls_back_partial_schema() {
        let db = TempDb::new("migration-tx");
        {
            let conn = Connection::open(&db.path).expect("raw open");
            conn.execute_batch(
                "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL, extra TEXT NOT NULL);",
            )
            .expect("seed");
        }
        let err = Store::open(&db.path).expect_err("migration must fail");
        assert!(matches!(err, StoreError::Sqlite(_)));

        let conn = Connection::open(&db.path).expect("raw open");
        assert_eq!(table_names(&conn), vec!["meta".to_owned()]);
        let version: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'schema_version'",
                [],
                |row| row.get(0),
            )
            .optional()
            .expect("version");
        assert_eq!(version, None);
    }
}
