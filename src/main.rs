use std::process::ExitCode;

mod cli;

use clap::Parser;
use cli::{Cli, Command, commands};

#[tokio::main]
async fn main() -> ExitCode {
    match Cli::parse().command {
        Command::Run(run_args) => {
            commands::run(run_args).await
        }
        Command::Verify {
            config,
        } => commands::verify(&config),
        Command::Schema => commands::schema(),
        Command::Explain {
            key_path,
        } => {
            commands::explain(
                key_path.as_deref().unwrap_or_default(),
            )
        }
    }
}
