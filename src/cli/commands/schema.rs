use std::process::ExitCode;

use holliday::config;

/// Prints the JSON schema of a config.
pub fn schema() -> ExitCode {
    let schema = config::schema(
        &config::tool_kinds(),
        &config::controller_kinds(),
    );
    match serde_json::to_string_pretty(&schema) {
        Ok(schema) => {
            println!("{schema}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!(
                "The schema could not be printed: {error}"
            );
            ExitCode::FAILURE
        }
    }
}
