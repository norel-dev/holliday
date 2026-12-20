//! The command line of holliday.

pub mod commands;

use std::path::PathBuf;

use clap::{ArgAction, Args, Parser, Subcommand};
use reqwest::Url;

#[derive(Debug, Parser)]
#[command(
    name = "holliday",
    version,
    about,
    arg_required_else_help = true
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

/// What to do.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run the task of a config, and print its log to
    /// stdout as it ends.
    Run(RunArgs),
    /// Verify a config is valid.
    Verify {
        /// The path to the config to verify.
        config: PathBuf,
    },
    /// Print the JSON schema of the TOML used for the
    /// config.
    Schema,
    /// Explain, for a person to read, what a part of a
    /// config takes.
    Explain {
        /// The key path of the part to explain, e.g.
        /// `tools.shell` or `task.pre.action`; the whole
        /// config if not given.
        key_path: Option<String>,
    },
}

#[derive(Debug, Args)]
pub struct RunArgs {
    /// The path to the config to run.
    pub config: PathBuf,

    /// Display the run on the terminal as it goes.
    #[arg(short, long)]
    pub watch: bool,

    /// Show more traces on stderr: `-v` for every logged
    /// entry, `-vv` for debugging traces too. RUST_LOG, if
    /// set, takes precedence.
    #[arg(short, long, action = ArgAction::Count, conflicts_with = "watch")]
    pub verbose: u8,

    /// Write the log of the run to this file as it
    /// ends.
    #[arg(long, value_name = "PATH")]
    pub log_file: Option<PathBuf>,

    /// Write the run log to this file as CSV as the run
    /// goes: a row for each action as it starts, and
    /// another as it ends.
    #[arg(long, value_name = "PATH")]
    pub csv: Option<PathBuf>,

    /// Send the rows of the run log to this URL as the run
    /// goes, each as JSON in a POST request of its own.
    /// HOLLIDAY_WEBHOOK_TOKEN, if set, is sent as a bearer
    /// token.
    #[arg(long, value_name = "URL", value_parser = http_url)]
    pub webhook: Option<Url>,
}

fn http_url(url: &str) -> Result<Url, String> {
    let url = Url::parse(url)
        .map_err(|error| error.to_string())?;
    match url.scheme() {
        "http" | "https" => Ok(url),
        scheme => {
            Err(format!(
                "it must be an http or https URL, not {scheme}"
            ))
        }
    }
}
