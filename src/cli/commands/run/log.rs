//! Writing the log of a run as it ends.

use std::{
    fs::File,
    io::Write,
    path::PathBuf,
    process::ExitCode,
};

use holliday::{
    config::BuiltTools,
    core::log::LogEntry,
    runner::RunError,
};

/// The file the log of a run is written to as it ends.
pub(super) struct LogFile {
    path: PathBuf,
    file: File,
}

impl LogFile {
    /// Makes the file, or empties it if it exists.
    pub(super) fn create(
        path: PathBuf
    ) -> Result<Self, String> {
        match File::create(&path) {
            Ok(file) => {
                Ok(Self {
                    path,
                    file,
                })
            }
            Err(error) => {
                Err(format!(
                    "The log cannot be written to {}: {error}",
                    path.display()
                ))
            }
        }
    }

    /// Writes the log, as a line of text.
    fn write(
        mut self,
        log: &str,
    ) -> Result<(), String> {
        writeln!(self.file, "{log}").map_err(|error| {
            format!(
                "The task ran, but its log could not be written to {}: {error}",
                self.path.display()
            )
        })
    }
}

/// Writes the log of a run to `log_file` if given, and to
/// `stdout` unless the run failed having logged nothing,
/// and how it failed on stderr if it did. Tool data is
/// written through the log views of `tools`, as JSON. Only
/// a run that completed, and whose log was written
/// everywhere it was to be, succeeds.
pub(super) fn report(
    ended: Result<Vec<LogEntry>, RunError>,
    tools: &BuiltTools,
    log_file: Option<LogFile>,
    stdout: &mut impl Write,
) -> ExitCode {
    // What happened before the run failed is still its log.
    let log = match &ended {
        Ok(log) => log.as_slice(),
        Err(error) => error.log(),
    };
    let mut problems = Vec::new();
    let written = tools.export_log(log).and_then(|log| {
        serde_json::to_string_pretty(&log)
            .map_err(|error| error.to_string())
    });
    match written {
        Ok(log_text) => {
            if let Some(log_file) = log_file
                && let Err(error) = log_file.write(&log_text)
            {
                problems.push(error);
            }
            if (ended.is_ok() || !log.is_empty())
                && let Err(error) = writeln!(stdout, "{log_text}")
            {
                problems.push(format!(
                    "The task ran, but its log could not be printed: {error}"
                ));
            }
        }
        Err(error) => problems.push(format!(
            "The task ran, but its log could not be printed: {error}"
        )),
    }
    for problem in &problems {
        eprintln!("{problem}");
    }
    if let Err(error) = &ended {
        eprintln!("The task failed: {error}");
    }
    if ended.is_ok() && problems.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
