//! The commands of holliday, one module each.

mod explain;
mod run;
mod schema;
mod verify;

pub use explain::explain;
pub use run::run;
pub use schema::schema;
pub use verify::verify;

/// The traces shown when RUST_LOG does not say: warnings
/// and up, and with `-v` every entry logged on every task,
/// subtasks too, which `run` traces (see
/// `holliday::core::log::TRACE_TARGET`), and with `-vv`
/// debugging traces as well.
fn default_traces(verbosity: u8) -> &'static str {
    match verbosity {
        0 => "warn",
        1 => "warn,holliday=info",
        _ => "warn,holliday=debug",
    }
}

/// Sends traces to stderr, so that stdout carries nothing
/// but what was asked for. RUST_LOG (e.g.
/// `RUST_LOG=holliday=debug`), if set, says which, over -v.
fn trace_to_stderr(verbosity: u8) {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(default_traces(verbosity))),
        )
        .init();
}
