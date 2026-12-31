//! Argument handling and output for `vigil-backtest` (`PLAN.md` §3.7).
//!
//! The CLI opens the database read-only, loads completed 1h bars in range,
//! calls the pure engine in `vigil_core::backtest` and prints text, CSV or
//! JSON to stdout. Diagnostics go to stderr with distinct exit codes.

use std::fmt;
use std::path::PathBuf;

use chrono::{NaiveDate, NaiveDateTime, NaiveTime, Utc};
use clap::{Parser, ValueEnum};
use vigil_core::backtest::{
    AssetSeries, BacktestConfig, BacktestLanguage, BacktestReport, DEFAULT_HORIZON_HOURS,
    DEFAULT_STEP_HOURS, run as run_engine,
};
use vigil_persistence::{CliPaths, Paths, Store};

/// Exit code for a successful run, including insufficient-sample rows.
pub const EXIT_OK: u8 = 0;
/// Exit code for invalid arguments.
pub const EXIT_ARGUMENTS: u8 = 2;
/// Exit code for a missing, unreadable or unsupported database.
pub const EXIT_DATABASE: u8 = 3;
/// Exit code when no 1h bars exist in range.
pub const EXIT_NO_BARS: u8 = 4;

/// Output format.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Format {
    /// Localized text table (default).
    Text,
    /// English-key CSV with a header row.
    Csv,
    /// Pretty-printed JSON with English keys.
    Json,
}

/// Output language for text mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Lang {
    /// English.
    En,
    /// European Portuguese.
    PtPt,
}

/// Command-line options. No threshold, flat-band or ATR flags: those are fixed.
#[derive(Debug, Parser)]
#[command(
    name = "vigil-backtest",
    version,
    about = "Vigil offline backtest on stored completed 1h bars",
    long_about = "Vigil offline backtest on stored completed 1h bars.\n\n\
Reads the app SQLite database read-only, never writes or creates it and never \
uses the network. Crypto history is limited by CoinGecko to about 90 days; stock \
history is limited by backfill (1 year) and retention (400 days). Short samples \
are labelled insufficient_sample."
)]
pub struct Args {
    /// SQLite database file (default: app data folder, respecting --data-dir and VIGIL_DATA_DIR).
    #[arg(long, value_name = "FILE")]
    db: Option<PathBuf>,
    /// Data folder used when --db is not given (overrides VIGIL_DATA_DIR).
    #[arg(long, value_name = "DIR")]
    data_dir: Option<PathBuf>,
    /// Asset key to test (repeatable; default: every asset with 1h bars).
    #[arg(long = "asset", value_name = "KEY")]
    assets: Vec<String>,
    /// Start UTC date, inclusive (YYYY-MM-DD).
    #[arg(long, value_name = "DATE")]
    since: Option<String>,
    /// End UTC date, exclusive (YYYY-MM-DD).
    #[arg(long, value_name = "DATE")]
    until: Option<String>,
    /// Grid step in hours (1-168).
    #[arg(long, value_name = "HOURS", default_value_t = DEFAULT_STEP_HOURS)]
    step_hours: i64,
    /// One to three horizons in hours, each 1-168 (for example 24 or 24,72 or 24 72).
    #[arg(
        long,
        value_name = "HOURS",
        num_args = 1..=3,
        value_delimiter = ',',
        default_values_t = [DEFAULT_HORIZON_HOURS]
    )]
    horizon_hours: Vec<i64>,
    /// Output format.
    #[arg(long, value_enum, default_value_t = Format::Text)]
    format: Format,
    /// Output language for text mode (default: system locale).
    #[arg(long, value_enum)]
    lang: Option<Lang>,
}

/// Failure with its process exit code.
#[derive(Debug, PartialEq, Eq)]
pub enum CliError {
    /// Invalid arguments (exit 2).
    Arguments(String),
    /// Missing, unreadable or unsupported database (exit 3).
    Database(String),
    /// No completed 1h bars in range (exit 4).
    NoBars(String),
}

impl CliError {
    /// Process exit code for this failure.
    pub const fn exit_code(&self) -> u8 {
        match self {
            Self::Arguments(_) => EXIT_ARGUMENTS,
            Self::Database(_) => EXIT_DATABASE,
            Self::NoBars(_) => EXIT_NO_BARS,
        }
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Arguments(message) | Self::Database(message) | Self::NoBars(message) => {
                write!(f, "vigil-backtest: {message}")
            }
        }
    }
}

impl std::error::Error for CliError {}

/// Run the CLI with the process environment and the current UTC time.
pub fn run(args: &Args) -> Result<String, CliError> {
    let generated_at = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    run_with(args, &|key| std::env::var(key).ok(), generated_at)
}

fn run_with(
    args: &Args,
    env: &impl Fn(&str) -> Option<String>,
    generated_at: String,
) -> Result<String, CliError> {
    let config = BacktestConfig::new(args.step_hours, &args.horizon_hours)
        .map_err(|err| CliError::Arguments(err.to_string()))?;
    let since = parse_date(args.since.as_deref(), "--since")?;
    let until = parse_date(args.until.as_deref(), "--until")?;
    if let (Some(since), Some(until)) = (since, until)
        && since >= until
    {
        return Err(CliError::Arguments(
            "--since must be earlier than --until".to_owned(),
        ));
    }
    let db_path = database_path(args, env)?;
    let store =
        Store::open_read_only(&db_path).map_err(|err| CliError::Database(err.to_string()))?;

    let mut assets = if args.assets.is_empty() {
        store
            .assets_with_hourly_bars()
            .map_err(|err| CliError::Database(err.to_string()))?
    } else {
        args.assets
            .iter()
            .map(|asset| asset.trim().to_uppercase())
            .filter(|asset| !asset.is_empty())
            .collect()
    };
    assets.sort();
    assets.dedup();
    if assets.is_empty() && !args.assets.is_empty() {
        return Err(CliError::Arguments("--asset must not be empty".to_owned()));
    }
    if assets.is_empty() {
        return Err(CliError::NoBars(
            "the database has no completed 1h bars".to_owned(),
        ));
    }
    let mut series = Vec::new();
    for asset in &assets {
        let bars = store
            .load_completed_hourly_bars(asset, since, until)
            .map_err(|err| CliError::Database(err.to_string()))?;
        if !bars.is_empty() {
            series.push(AssetSeries {
                asset: asset.clone(),
                bars,
            });
        }
    }
    if series.is_empty() {
        return Err(CliError::NoBars(format!(
            "no completed 1h bars found for {} in the selected range",
            assets.join(", ")
        )));
    }

    let rows = run_engine(&series, &config);
    let report = BacktestReport::new(&config, rows, generated_at);
    Ok(match args.format {
        Format::Text => report.to_text(language(args.lang, env)),
        Format::Csv => report.to_csv(),
        Format::Json => report.to_json(),
    })
}

fn parse_date(value: Option<&str>, flag: &str) -> Result<Option<i64>, CliError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let date = NaiveDate::parse_from_str(value, "%Y-%m-%d").map_err(|_| {
        CliError::Arguments(format!(
            "{flag} must be a UTC date (YYYY-MM-DD), got {value:?}"
        ))
    })?;
    Ok(Some(
        NaiveDateTime::new(date, NaiveTime::MIN)
            .and_utc()
            .timestamp(),
    ))
}

fn database_path(args: &Args, env: &impl Fn(&str) -> Option<String>) -> Result<PathBuf, CliError> {
    if let Some(db) = &args.db {
        return Ok(db.clone());
    }
    let cli = CliPaths {
        data_dir: args.data_dir.clone(),
        ..CliPaths::default()
    };
    Paths::resolve_with(&cli, env)
        .db_file
        .ok_or_else(|| CliError::Database("no database path: data folder is disabled".to_owned()))
}

fn language(choice: Option<Lang>, env: &impl Fn(&str) -> Option<String>) -> BacktestLanguage {
    match choice {
        Some(Lang::En) => BacktestLanguage::En,
        Some(Lang::PtPt) => BacktestLanguage::PtPt,
        None => {
            let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
                .iter()
                .find_map(|key| env(key).filter(|value| !value.is_empty()))
                .unwrap_or_default()
                .to_lowercase();
            if locale.starts_with("pt") {
                BacktestLanguage::PtPt
            } else {
                BacktestLanguage::En
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use std::sync::atomic::{AtomicU32, Ordering};
    use vigil_core::{Bar, INTERVAL_1D, INTERVAL_1H, INTERVAL_15M};
    use vigil_persistence::StoreError;

    static NEXT: AtomicU32 = AtomicU32::new(0);
    /// 2026-01-01T00:00:00Z; fixture bars start here so dates read naturally.
    const START_TS: i64 = 1_767_225_600;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "vigil-backtest-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn bar(asset: &str, interval: i64, ts: i64, close: f64) -> Bar {
        let spread = close * 0.001;
        Bar {
            asset: asset.to_owned(),
            interval_seconds: interval,
            ts,
            open: Some(close - spread),
            high: Some(close + spread),
            low: Some(close - spread),
            close,
            adj_close: close,
            volume: Some(1000.0),
            currency: "USD".to_owned(),
            source: "test".to_owned(),
        }
    }

    fn wave(asset: &str, count: usize, start_ts: i64) -> Vec<Bar> {
        let mut bars = Vec::with_capacity(count);
        let mut price = 100.0f64;
        for index in 0..count {
            let i = index as f64;
            let trend = (i * 0.42).sin() * 0.035 + (i * 0.11).cos() * 0.02 + 0.0007;
            price *= 1.0 + trend;
            bars.push(bar(
                asset,
                INTERVAL_1H,
                start_ts + index as i64 * INTERVAL_1H,
                price,
            ));
        }
        bars
    }

    /// Fixture database: AAA and BBB have 1h bars, CCC only has 15m and 1d bars.
    fn fixture_db(name: &str) -> (PathBuf, PathBuf) {
        let dir = temp_dir(name);
        let path = dir.join("vigil.db");
        let mut store = Store::open(&path).expect("open");
        let mut bars = wave("AAA", 600, START_TS);
        bars.extend(wave("BBB", 500, START_TS));
        bars.push(bar("CCC", INTERVAL_15M, START_TS, 50.0));
        bars.push(bar("CCC", INTERVAL_1D, START_TS, 50.0));
        store.save_bars(&bars).expect("save bars");
        drop(store);
        (dir, path)
    }

    fn args_from(argv: &[&str]) -> Args {
        Args::try_parse_from(std::iter::once("vigil-backtest").chain(argv.iter().copied()))
            .expect("valid args")
    }

    const NO_ENV: fn(&str) -> Option<String> = |_| None;

    fn run_fixture(
        argv: &[&str],
        env: &impl Fn(&str) -> Option<String>,
    ) -> Result<String, CliError> {
        let args = args_from(argv);
        run_with(&args, env, "2026-12-30T12:00:00Z".to_owned())
    }

    /// Split CSV output into header names and rows.
    fn csv_table(output: &str) -> (Vec<&str>, Vec<Vec<&str>>) {
        let mut lines = output.lines();
        let headers = lines.next().expect("header").split(',').collect();
        let rows = lines.map(|line| line.split(',').collect()).collect();
        (headers, rows)
    }

    fn field<'a>(headers: &[&str], row: &[&'a str], name: &str) -> &'a str {
        let index = headers
            .iter()
            .position(|header| *header == name)
            .unwrap_or_else(|| panic!("missing column {name}"));
        row[index]
    }

    #[test]
    fn text_output_works_in_both_languages() {
        let (_dir, db) = fixture_db("text");
        let db = db.to_str().unwrap();
        let en = run_fixture(&["--db", db], &NO_ENV).expect("en run");
        assert!(en.contains("Generated at: 2026-12-30T12:00:00Z"));
        assert!(en.contains("Step: 24 h"));
        assert!(en.contains("Horizons: 24 h"));
        assert!(en.contains("Asset | Sample | Horizon"));
        assert!(en.contains("AAA | in_sample | 24 h | 1 |"));
        assert!(en.ends_with('\n'));

        let pt = run_fixture(&["--db", db, "--lang", "pt-pt"], &NO_ENV).expect("pt run");
        assert!(pt.contains("Gerado em: 2026-12-30T12:00:00Z"));
        assert!(pt.contains("Ativo | Amostra | Horizonte"));
        assert!(pt.contains("amostra interna"));

        let auto_pt = run_fixture(&["--db", db], &|key| {
            (key == "LANG").then(|| "pt_PT.UTF-8".to_owned())
        })
        .expect("auto pt");
        assert!(auto_pt.contains("Ativo | Amostra | Horizonte"));
        let forced_en = run_fixture(&["--db", db, "--lang", "en"], &|key| {
            (key == "LANG").then(|| "pt_PT.UTF-8".to_owned())
        })
        .expect("forced en");
        assert!(forced_en.contains("Asset | Sample | Horizon"));
    }

    #[test]
    fn csv_and_json_use_schema_v1_and_ignore_non_hourly_bars() {
        let (_dir, db) = fixture_db("formats");
        let db = db.to_str().unwrap();
        let csv = run_fixture(&["--db", db, "--format", "csv"], &NO_ENV).expect("csv");
        let (headers, rows) = csv_table(&csv);
        assert_eq!(
            headers,
            [
                "schema_version",
                "generated_at",
                "bar_interval_seconds",
                "step_hours",
                "horizon_hours",
                "threshold",
                "asset",
                "sample",
                "n",
                "hits",
                "hit_rate_pct",
                "wilson_low_pct",
                "wilson_high_pct",
                "avg_return_pct",
                "median_return_pct",
                "best_return_pct",
                "worst_return_pct",
                "mae_pct",
                "status",
            ]
        );
        // 2 assets x 2 samples x 3 thresholds + 3 ALL rows.
        assert_eq!(rows.len(), 2 * 2 * 3 + 3);
        for row in &rows {
            assert_eq!(field(&headers, row, "schema_version"), "1");
            assert_eq!(field(&headers, row, "generated_at"), "2026-12-30T12:00:00Z");
            assert_eq!(field(&headers, row, "bar_interval_seconds"), "3600");
            assert_eq!(field(&headers, row, "step_hours"), "24");
            assert_eq!(field(&headers, row, "horizon_hours"), "24");
            assert_eq!(field(&headers, row, "hit_rate_pct"), "");
            // The fixture has fewer than 20 directional points per sample.
            assert_eq!(field(&headers, row, "status"), "insufficient_sample");
        }
        let assets: Vec<&str> = rows
            .iter()
            .map(|row| field(&headers, row, "asset"))
            .collect();
        assert!(assets.contains(&"AAA") && assets.contains(&"BBB"));
        assert!(!assets.contains(&"CCC"), "15m and 1d bars must be ignored");
        assert!(rows.iter().any(|row| {
            field(&headers, row, "asset") == "ALL"
                && field(&headers, row, "sample") == "out_of_sample"
        }));

        let json = run_fixture(&["--db", db, "--format", "json"], &NO_ENV).expect("json");
        assert!(json.starts_with("{\n  \"schema_version\": 1,\n"));
        assert!(json.contains("\"generated_at\": \"2026-12-30T12:00:00Z\""));
        assert!(json.contains("\"bar_interval_seconds\": 3600"));
        assert!(json.contains("\"step_hours\": 24"));
        assert!(json.contains("\"horizon_hours\": [24]"));
        assert!(json.contains("\"asset\": \"AAA\""));
        assert!(json.contains("\"asset\": \"ALL\""));
        assert!(!json.contains("\"asset\": \"CCC\""));
        assert_eq!(
            json.matches("\"status\": \"insufficient_sample\"").count(),
            rows.len()
        );
        // Deterministic apart from generated_at: two runs are identical.
        let again = run_fixture(&["--db", db, "--format", "json"], &NO_ENV).expect("json 2");
        assert_eq!(json, again);
    }

    #[test]
    fn asset_date_and_horizon_filters_apply() {
        let (_dir, db) = fixture_db("filters");
        let db = db.to_str().unwrap();
        let csv = run_fixture(
            &[
                "--db",
                db,
                "--asset",
                "aaa",
                "--step-hours",
                "6",
                "--horizon-hours",
                "1,4",
                "--format",
                "csv",
            ],
            &NO_ENV,
        )
        .expect("filtered");
        let (headers, rows) = csv_table(&csv);
        // 1 asset x 2 samples x 2 horizons x 3 thresholds + 2 horizons x 3 ALL.
        assert_eq!(rows.len(), 12 + 6);
        assert!(rows.iter().all(|row| {
            let asset = field(&headers, row, "asset");
            asset == "AAA" || asset == "ALL"
        }));
        assert!(
            rows.iter()
                .all(|row| field(&headers, row, "step_hours") == "6")
        );
        assert!(rows.iter().any(|row| {
            let asset = field(&headers, row, "asset");
            asset == "AAA"
                && field(&headers, row, "sample") == "in_sample"
                && field(&headers, row, "horizon_hours") == "1"
                && field(&headers, row, "threshold") == "1"
        }));
        assert!(rows.iter().any(|row| {
            let asset = field(&headers, row, "asset");
            asset == "AAA"
                && field(&headers, row, "sample") == "out_of_sample"
                && field(&headers, row, "horizon_hours") == "4"
                && field(&headers, row, "threshold") == "3"
        }));
        assert!(rows.iter().any(|row| {
            field(&headers, row, "asset") == "ALL"
                && field(&headers, row, "sample") == "out_of_sample"
                && field(&headers, row, "horizon_hours") == "1"
                && field(&headers, row, "threshold") == "1"
        }));

        // Two horizons passed as separate values also work; the asset key is
        // matched case-insensitively.
        let text = run_fixture(
            &["--db", db, "--horizon-hours", "1", "4", "--asset", "AAA"],
            &NO_ENV,
        )
        .expect("two values");
        assert!(text.contains("Horizons: 1, 4 h"));
        assert!(text.contains("AAA | in_sample"));
        assert!(!text.contains("BBB |"));

        // A date range inside the series keeps the bars; a range after it has none.
        let csv = run_fixture(
            &[
                "--db",
                db,
                "--asset",
                "AAA",
                "--since",
                "2026-01-02",
                "--until",
                "2026-01-03",
                "--format",
                "csv",
            ],
            &NO_ENV,
        )
        .expect("date range");
        let (headers, rows) = csv_table(&csv);
        assert!(!rows.is_empty());
        assert!(rows.iter().all(|row| {
            let asset = field(&headers, row, "asset");
            asset == "AAA" || asset == "ALL"
        }));
        assert!(
            rows.iter()
                .any(|row| field(&headers, row, "asset") == "AAA")
        );

        let args = args_from(&["--db", db, "--since", "2030-01-01"]);
        let err = run_with(&args, &NO_ENV, "t".to_owned()).expect_err("no bars");
        assert_eq!(err.exit_code(), EXIT_NO_BARS);
        assert!(
            err.to_string()
                .starts_with("vigil-backtest: no completed 1h bars")
        );
    }

    #[test]
    fn invalid_arguments_exit_with_code_2() {
        let (_dir, db) = fixture_db("args");
        let db = db.to_str().unwrap();
        for argv in [
            vec!["--db", db, "--step-hours", "0"],
            vec!["--db", db, "--step-hours", "169"],
            vec!["--db", db, "--horizon-hours", "0"],
            vec!["--db", db, "--horizon-hours", "169"],
            vec!["--db", db, "--since", "30-12-2026"],
            vec!["--db", db, "--until", "not-a-date"],
            vec!["--db", db, "--since", "2026-01-02", "--until", "2026-01-02"],
            vec!["--db", db, "--asset", ""],
        ] {
            let args = args_from(&argv);
            let err = run_with(&args, &NO_ENV, "t".to_owned())
                .expect_err(&format!("expected error for {argv:?}"));
            assert_eq!(err.exit_code(), EXIT_ARGUMENTS, "{argv:?}: {err}");
        }
        // Clap rejects empty paths and four horizons with usage code 2.
        for argv in [
            vec!["vigil-backtest", "--db", ""],
            vec!["vigil-backtest", "--data-dir", ""],
            vec!["vigil-backtest", "--horizon-hours", "1", "2", "3", "4"],
        ] {
            let err = Args::try_parse_from(&argv).expect_err(&format!("{argv:?}"));
            assert_eq!(err.exit_code(), 2, "{argv:?}");
        }
    }

    #[test]
    fn missing_unreadable_and_unsupported_databases_exit_with_code_3() {
        let dir = temp_dir("db");
        let missing = dir.join("absent").join("vigil.db");
        let args = args_from(&["--db", missing.to_str().unwrap()]);
        let err = run_with(&args, &NO_ENV, "t".to_owned()).expect_err("missing");
        assert_eq!(err.exit_code(), EXIT_DATABASE);
        assert!(err.to_string().contains("database not found"));
        assert!(!missing.exists(), "the CLI must not create the database");

        // Unsupported schema version.
        let path = dir.join("old.db");
        let mut store = Store::open(&path).expect("open");
        store.set_meta("schema_version", "99").expect("meta");
        drop(store);
        let args = args_from(&["--db", path.to_str().unwrap()]);
        let err = run_with(&args, &NO_ENV, "t".to_owned()).expect_err("unsupported");
        assert_eq!(err.exit_code(), EXIT_DATABASE);
        assert!(
            path.exists(),
            "the CLI must not remove or recreate the database"
        );

        // Not a database file at all.
        let junk = dir.join("junk.db");
        std::fs::write(&junk, b"not sqlite").expect("write");
        let args = args_from(&["--db", junk.to_str().unwrap()]);
        let err = run_with(&args, &NO_ENV, "t".to_owned()).expect_err("junk");
        assert_eq!(err.exit_code(), EXIT_DATABASE);
    }

    #[test]
    fn data_dir_env_resolves_the_default_database() {
        let (dir, _path) = fixture_db("env");
        let args = args_from(&[]);
        let dir_string = dir.to_str().unwrap().to_owned();
        let env = move |key: &str| (key == "VIGIL_DATA_DIR").then(|| dir_string.clone());
        let resolved = database_path(&args, &env).expect("resolve");
        assert_eq!(resolved, dir.join("vigil.db"));
        let out = run_with(&args, &env, "2026-12-30T12:00:00Z".to_owned()).expect("run");
        assert!(out.contains("AAA | in_sample"));

        // --data-dir wins over the environment; an empty data folder is an error.
        let other = temp_dir("other");
        let args = args_from(&["--data-dir", other.to_str().unwrap()]);
        assert_eq!(database_path(&args, &env).unwrap(), other.join("vigil.db"));
        // An empty VIGIL_DATA_DIR disables the data layer, so there is no default DB.
        let args = args_from(&[]);
        let err = database_path(&args, &|key| (key == "VIGIL_DATA_DIR").then(String::new))
            .expect_err("disabled");
        assert_eq!(err.exit_code(), EXIT_DATABASE);
    }

    fn testdata(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../testdata/backtest")
            .join(name)
    }

    /// Golden fixtures may be checked out with CRLF on Windows; the CLI writes LF.
    fn normalize_golden(text: String) -> String {
        text.replace("\r\n", "\n")
    }

    #[test]
    fn golden_comparison_ignores_crlf() {
        assert_eq!(normalize_golden("a\r\nb\r\n".to_owned()), "a\nb\n");
    }

    fn golden_bars() -> Vec<Bar> {
        let text = std::fs::read_to_string(testdata("bars.csv")).expect("read bars.csv");
        let mut bars = Vec::new();
        for (index, line) in text.lines().enumerate() {
            if index == 0 {
                assert_eq!(line, "ts,open,high,low,close");
                continue;
            }
            let columns: Vec<&str> = line.split(',').collect();
            let ts: i64 = columns[0].parse().expect("ts");
            let open: f64 = columns[1].parse().expect("open");
            let high: f64 = columns[2].parse().expect("high");
            let low: f64 = columns[3].parse().expect("low");
            let close: f64 = columns[4].parse().expect("close");
            bars.push(Bar {
                asset: "AAA".to_owned(),
                interval_seconds: INTERVAL_1H,
                ts,
                open: Some(open),
                high: Some(high),
                low: Some(low),
                close,
                adj_close: close,
                volume: Some(1000.0),
                currency: "USD".to_owned(),
                source: "fixture".to_owned(),
            });
        }
        bars
    }

    #[test]
    fn cli_output_matches_shared_golden_files() {
        let dir = temp_dir("golden");
        let db = dir.join("vigil.db");
        let mut store = Store::open(&db).expect("open");
        store.save_bars(&golden_bars()).expect("save bars");
        drop(store);
        let db = db.to_str().unwrap();
        let base = [
            "--db",
            db,
            "--asset",
            "AAA",
            "--step-hours",
            "1",
            "--horizon-hours",
            "1,4",
        ];
        let expected =
            |name: &str| normalize_golden(std::fs::read_to_string(testdata(name)).expect(name));

        let csv =
            run_fixture(&[base.as_slice(), &["--format", "csv"]].concat(), &NO_ENV).expect("csv");
        assert_eq!(csv, expected("golden.csv"));
        let json =
            run_fixture(&[base.as_slice(), &["--format", "json"]].concat(), &NO_ENV).expect("json");
        assert_eq!(json, expected("golden.json"));
        let en =
            run_fixture(&[base.as_slice(), &["--lang", "en"]].concat(), &NO_ENV).expect("text en");
        assert_eq!(en, expected("golden_en.txt"));
        let pt = run_fixture(&[base.as_slice(), &["--lang", "pt-pt"]].concat(), &NO_ENV)
            .expect("text pt");
        assert_eq!(pt, expected("golden_pt.txt"));
    }

    #[test]
    fn read_only_run_leaves_the_database_untouched() {
        let (dir, db) = fixture_db("readonly");
        let before = std::fs::read(&db).expect("read before");
        let db_string = db.to_str().unwrap();
        run_fixture(&["--db", db_string, "--format", "csv"], &NO_ENV).expect("run");
        let after = std::fs::read(&db).expect("read after");
        assert_eq!(before, after);
        // SQLite may add -wal/-shm sidecars for a WAL database; no new
        // database file appears and the database bytes stay the same.
        let names: Vec<String> = std::fs::read_dir(&dir)
            .expect("dir")
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| !(name.ends_with("-wal") || name.ends_with("-shm")))
            .collect();
        assert_eq!(names, vec!["vigil.db"]);

        // The read-only store refuses writes.
        let mut store = Store::open_read_only(&db).expect("open read only");
        assert!(matches!(
            store.set_meta("probe", "1"),
            Err(StoreError::Sqlite(_))
        ));
    }
}
