//! Vigil offline backtest CLI.

mod cli;

use std::io::Write;

use clap::Parser;
use cli::{Args, EXIT_OK, run};

fn main() -> std::process::ExitCode {
    let args = Args::parse();
    match run(&args) {
        Ok(output) => match write_output(&output) {
            Ok(()) => std::process::ExitCode::from(EXIT_OK),
            Err(err) => {
                eprintln!("vigil-backtest: could not write output: {err}");
                std::process::ExitCode::FAILURE
            }
        },
        Err(err) => {
            eprintln!("{err}");
            std::process::ExitCode::from(err.exit_code())
        }
    }
}

/// Write the full output to stdout; a closed pipe (for example `| head`) is not an error.
fn write_output(text: &str) -> std::io::Result<()> {
    let mut stdout = std::io::stdout().lock();
    match stdout
        .write_all(text.as_bytes())
        .and_then(|()| stdout.flush())
    {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        Err(err) => Err(err),
    }
}
