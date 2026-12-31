//! Golden output test for the pure backtest engine.
//!
//! Reads the shared fixture bars in `testdata/backtest/bars.csv`, runs the
//! engine with a fixed configuration and timestamp, and compares CSV, JSON and
//! EN/PT text output with the committed golden files byte for byte. Set
//! `UPDATE_GOLDEN=1` to rewrite the golden files after a deliberate change.

use std::path::PathBuf;

use vigil_core::backtest::{
    AssetSeries, BacktestConfig, BacktestLanguage, BacktestReport, RowStatus, run,
};
use vigil_core::{Bar, INTERVAL_1H};

fn testdata(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/backtest")
        .join(name)
}

fn fixture_bars() -> Vec<Bar> {
    let text = std::fs::read_to_string(testdata("bars.csv")).expect("read bars.csv");
    let mut bars = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if index == 0 {
            assert_eq!(line, "ts,open,high,low,close");
            continue;
        }
        let columns: Vec<&str> = line.split(',').collect();
        assert_eq!(columns.len(), 5, "line {}", index + 1);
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
    assert_eq!(bars.len(), 120);
    bars
}

#[test]
fn backtest_output_matches_golden_files() {
    let config = BacktestConfig::new(1, &[1, 4]).unwrap();
    let rows = run(
        &[AssetSeries {
            asset: "AAA".to_owned(),
            bars: fixture_bars(),
        }],
        &config,
    );
    let report = BacktestReport::new(&config, rows, "2026-12-30T12:00:00Z".to_owned());

    // The fixture must exercise both valid and insufficient rows.
    assert!(report.rows.iter().any(|row| row.status == RowStatus::Ok));
    assert!(
        report
            .rows
            .iter()
            .any(|row| row.status == RowStatus::InsufficientSample)
    );
    assert!(report.rows.iter().any(|row| row.asset == "ALL"));

    let outputs = [
        ("golden.csv", report.to_csv()),
        ("golden.json", report.to_json()),
        ("golden_en.txt", report.to_text(BacktestLanguage::En)),
        ("golden_pt.txt", report.to_text(BacktestLanguage::PtPt)),
    ];
    let update = std::env::var("UPDATE_GOLDEN").as_deref() == Ok("1");
    for (name, actual) in outputs {
        let path = testdata(name);
        if update {
            std::fs::write(&path, &actual).expect("write golden");
            continue;
        }
        // Git on Windows may check the golden files out with CRLF; the engine
        // always writes LF, so normalize the fixture before comparing.
        let expected = std::fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
            .replace("\r\n", "\n");
        assert_eq!(actual, expected, "golden mismatch in {name}");
    }
}
