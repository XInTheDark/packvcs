//! The native `packvcs` command.

mod cli;
mod commands;
#[cfg(test)]
mod reference_check;
mod target;
mod units;

use std::process::ExitCode;

use clap::Parser;
use packvcs::env::Env;

use cli::Cli;

fn main() -> ExitCode {
    let cli = Cli::parse();
    match Env::system().and_then(|env| commands::run(&env, cli.command)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("packvcs: {error}");
            ExitCode::from(error.exit_code())
        }
    }
}
