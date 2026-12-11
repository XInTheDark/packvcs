//! One handler per subcommand.

mod create;
mod inspect;
mod maintain;
mod settings;

use packvcs::Result;
use packvcs::env::Env;

use crate::cli::Command;

pub fn run(env: &Env, command: Command) -> Result<()> {
    match command {
        Command::Init(arguments) => create::init(env, &arguments),
        Command::Clone {
            repository,
            directory,
            git_options,
        } => create::clone(&repository, directory, &git_options),
        Command::SetupRemote { name, repository } => create::setup_remote(&name, &repository),
        Command::Status { repository } => inspect::status(env, &repository),
        Command::Compact(arguments) => maintain::compact(env, &arguments),
        Command::Gc(arguments) => maintain::gc(env, &arguments),
        Command::Dedupe { repository } => maintain::dedupe(env, &repository),
        Command::SetHead { repository, branch } => settings::set_head(env, &repository, &branch),
        Command::Policy(command) => settings::policy(env, command),
        Command::Conflicts(command) => settings::conflicts(env, command),
        Command::Restore {
            repository,
            commit,
            reference,
        } => settings::restore(env, &repository, commit.zip(reference)),
        Command::Verify { repository } => inspect::verify(env, &repository),
        Command::Doctor {
            repository,
            reset_watermarks,
        } => inspect::doctor(env, &repository, reset_watermarks),
        Command::ClientId => {
            println!("{}", env.client_id);
            Ok(())
        }
    }
}
