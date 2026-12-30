//! Vigil desktop application entry point.

mod app;
mod icon;
mod notifier;
mod update;

use std::path::PathBuf;

use clap::Parser;
use vigil_persistence::{CliPaths, Paths};

/// Command-line options. Path precedence and isolation follow `PLAN.md`.
#[derive(Debug, Parser)]
#[command(
    name = "vigil",
    version,
    about = "Vigil: local-first market watch for crypto and stocks"
)]
struct Args {
    /// Configuration folder (overrides VIGIL_CONFIG_DIR; empty disables configuration).
    #[arg(long, value_name = "DIR")]
    config_dir: Option<PathBuf>,
    /// Data folder for SQLite and session state (overrides VIGIL_DATA_DIR; empty disables data).
    #[arg(long, value_name = "DIR")]
    data_dir: Option<PathBuf>,
    /// Log folder (overrides VIGIL_LOG_DIR; empty disables logging to file).
    #[arg(long, value_name = "DIR")]
    log_dir: Option<PathBuf>,
    /// Disable all persistence: configuration, SQLite, UI state and logs.
    #[arg(long)]
    isolated: bool,
    /// Validate startup, render one headless frame and exit without opening a window or network.
    #[arg(long)]
    smoke_test: bool,
}

fn main() -> std::process::ExitCode {
    let args = Args::parse();
    let cli = CliPaths {
        config_dir: args.config_dir.clone(),
        data_dir: args.data_dir.clone(),
        log_dir: args.log_dir.clone(),
        isolated: args.isolated,
    };
    let paths = Paths::resolve(&cli);

    // Install logging after argument parsing so `--version` and usage errors leave no file.
    let logger = craft::platform::logs::install(craft::platform::logs::LogNames::new("vigil"));
    if let Some(logger) = logger
        && let Some(dir) = &paths.log_dir
    {
        let result = std::fs::create_dir_all(dir)
            .map_err(|err| err.to_string())
            .and_then(|()| logger.attach_dir(dir));
        if let Err(err) = result {
            eprintln!("vigil: could not attach log folder: {err}");
        }
    }

    if args.smoke_test {
        match app::run_smoke(&paths) {
            Ok(summary) => {
                println!("{summary}");
                return std::process::ExitCode::SUCCESS;
            }
            Err(err) => {
                eprintln!("vigil smoke test failed: {err}");
                return std::process::ExitCode::FAILURE;
            }
        }
    }

    match app::run(paths) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("vigil: {err}");
            std::process::ExitCode::FAILURE
        }
    }
}
