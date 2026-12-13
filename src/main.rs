/*!
Main binary for jsongrep.
*/

mod cli;

use std::process::ExitCode;

use clap::Parser as _;

/// Entry point for main binary.
///
/// Exit codes follow grep/ripgrep conventions:
/// * 0 = at least one match
/// * 1 = no match
/// * 2 = error.
fn main() -> ExitCode {
    match cli::run(cli::Args::parse()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(err) => {
            eprintln!("Error: {err:?}");
            ExitCode::from(2)
        }
    }
}
