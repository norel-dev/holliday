/// Module for the explain command
use std::process::ExitCode;

use holliday::config;

/// Prints, for a person to read, what the part of a config
/// at `key_path` (or the whole config, if empty) takes.
///
/// Example usage:
/// ```bash
/// holliday --explain task
/// ```
pub fn explain(key_path: &str) -> ExitCode {
    let schema = config::schema(
        &config::tool_kinds(),
        &config::controller_kinds(),
    );
    match config::explain::explain(&schema, key_path) {
        Ok(explained) => {
            print!("{explained}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
