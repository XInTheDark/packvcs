//! The native `packvcs` command.

mod cli;
mod commands;
#[cfg(test)]
mod reference_check;
mod target;
mod units;

use std::io::IsTerminal;
use std::process::ExitCode;

use clap::Parser;
use packvcs::env::Env;

use cli::Cli;

fn main() -> ExitCode {
    let cli = Cli::parse();
    let outcome = Env::system().and_then(|env| {
        env.reporter.show_progress(std::io::stderr().is_terminal());
        commands::run(&env, cli.command)
    });
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("packvcs: {error}");
            ExitCode::from(error.exit_code())
        }
    }
}
