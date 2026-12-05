//! `--help` and the command reference in the docs must cover every command and
//! option.

use clap::{Command, CommandFactory};

use crate::cli::Cli;

const REFERENCE: &str = include_str!("../../../docs/src/reference/cli.md");

/// The part of the reference under `## packvcs <command>`.
fn section(command: &str) -> Option<&'static str> {
    let heading = format!("packvcs {command}\n");
    REFERENCE.split("\n## ").find(|s| s.starts_with(&heading))
}

fn undocumented(command: &Command, path: &str, text: &str) -> Vec<String> {
    let mut missing: Vec<String> = command
        .get_arguments()
        .filter_map(|argument| argument.get_long())
        .map(|long| format!("--{long}"))
        .filter(|flag| flag != "--help" && !text.contains(flag.as_str()))
        .map(|flag| format!("{path} {flag}"))
        .collect();
    for child in command.get_subcommands() {
        let child_path = format!("{path} {}", child.get_name());
        if child.get_name() != "help" && !text.contains(&format!("packvcs {child_path}")) {
            missing.push(child_path.clone());
        }
        missing.extend(undocumented(child, &child_path, text));
    }
    missing
}

/// Commands and arguments that `--help` would list with nothing beside them.
fn undescribed(command: &Command, path: &str) -> Vec<String> {
    let mut missing: Vec<String> = command
        .get_arguments()
        .filter(|argument| argument.get_help().is_none())
        .map(|argument| format!("{path} {}", argument.get_id()))
        .collect();
    for child in command.get_subcommands() {
        let child_path = format!("{path} {}", child.get_name());
        if child.get_about().is_none() {
            missing.push(child_path.clone());
        }
        missing.extend(undescribed(child, &child_path));
    }
    missing
}

#[test]
fn every_command_and_argument_has_help() {
    let missing = undescribed(&Cli::command(), "packvcs");
    assert!(missing.is_empty(), "describe these in cli.rs: {missing:?}");
}

#[test]
fn every_command_and_option_is_in_the_reference() {
    let mut missing = Vec::new();
    for command in Cli::command().get_subcommands() {
        let name = command.get_name();
        match section(name) {
            Some(text) => missing.extend(undocumented(command, name, text)),
            None if name == "help" => {}
            None => missing.push(name.to_string()),
        }
    }
    assert!(
        missing.is_empty(),
        "add these to docs/src/reference/cli.md: {missing:?}"
    );
}
