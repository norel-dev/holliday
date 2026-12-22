//! The command line of holliday.

pub mod commands;

use std::path::PathBuf;

use clap::{
    ArgAction,
    Args,
    Parser,
    Subcommand,
    ValueEnum,
};
use reqwest::Url;
use serde_json::Value;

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
    /// Run the task of a config.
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

    /// Write what happens on the run to this file as it
    /// goes: each decision, and each action as it starts,
    /// makes progress and ends.
    #[arg(
        long,
        value_name = "PATH",
        requires = "export_format"
    )]
    pub export_path: Option<PathBuf>,

    /// The format of the file at --export-path.
    #[arg(long, value_enum, requires = "export_path")]
    pub export_format: Option<ExportFormat>,

    /// Send what --export-path writes to this URL as the
    /// run goes, each event as JSON in a POST request of
    /// its own. HOLLIDAY_WEBHOOK_TOKEN, if set, is sent as
    /// a bearer token.
    #[arg(long, value_name = "URL")]
    pub webhook: Option<Url>,

    /// Label the run with this JSON object, which is
    /// exported, as it is, in the `labels` of each event:
    /// to tell runs apart, or to tie them to what they
    /// were run for. The controllers are not shown it.
    #[arg(long, value_name = "JSON", value_parser = json_object)]
    pub export_labels: Option<Value>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum ExportFormat {
    /// A row for each event.
    Csv,
    /// A line for each event, each a JSON object.
    Json,
}

fn json_object(text: &str) -> Result<Value, String> {
    match serde_json::from_str(text) {
        Ok(object @ Value::Object(_)) => Ok(object),
        Ok(_) => {
            Err(String::from(
                "it must be a JSON object, such as '{\"ticket\": \"ABC-12\"}'",
            ))
        }
        Err(error) => {
            Err(format!("it is not JSON: {error}"))
        }
    }
}
