//! Git runs this for `packvcs::<address>` remotes.

use std::process::ExitCode;

use packvcs::env::Env;

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let outcome = Env::system().and_then(|env| {
        let stdin = std::io::stdin();
        let stdout = std::io::stdout();
        packvcs::helper::serve_cli(env, &arguments, &mut stdin.lock(), &mut stdout.lock())
    });
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("packvcs: {error}");
            ExitCode::from(error.exit_code())
        }
    }
}
