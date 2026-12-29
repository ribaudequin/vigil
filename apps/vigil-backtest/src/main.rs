//! Vigil backtest CLI. Phase 4 ships the sidecar contract; the engine lands in Phase 5.

use clap::Parser;

/// Contract flags reserved for the Phase 5 backtest engine.
#[derive(Debug, Parser)]
#[command(
    name = "vigil-backtest",
    version,
    about = "Vigil backtest CLI (engine arrives in Phase 5)"
)]
struct Args {
    /// Asset key to backtest (for example BTC).
    #[arg(long, value_name = "ASSET")]
    asset: Option<String>,
    /// Start date (YYYY-MM-DD).
    #[arg(long, value_name = "DATE")]
    from: Option<String>,
    /// End date (YYYY-MM-DD).
    #[arg(long, value_name = "DATE")]
    to: Option<String>,
    /// Output file (JSON).
    #[arg(long, value_name = "FILE")]
    out: Option<String>,
}

fn main() -> std::process::ExitCode {
    let args = Args::parse();
    let _ = (&args.asset, &args.from, &args.to, &args.out);
    eprintln!(
        "vigil-backtest: the backtest engine arrives in Phase 5; this Phase 4 build is a contract stub."
    );
    std::process::ExitCode::from(2)
}
