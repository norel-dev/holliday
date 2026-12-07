//! The command line of holliday.

pub mod commands;

use std::path::PathBuf;

use clap::{ArgAction, Args, Parser, Subcommand};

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
}
