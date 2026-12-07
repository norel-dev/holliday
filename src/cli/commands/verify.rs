use std::{path::Path, process::ExitCode};

use holliday::config;

use super::trace_to_stderr;

/// Reads the config at `path` as a run would, but runs
/// nothing.
pub fn verify(path: &Path) -> ExitCode {
    trace_to_stderr(0);
    match config::load(path) {
        Ok(_) => {
            println!(
                "{}: Successfully verified, ready to run",
                path.display()
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!(
                "{}: Not verified! Error: {error}",
                path.display()
            );
            ExitCode::FAILURE
        }
    }
}
