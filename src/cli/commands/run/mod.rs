/// Module for executing the run command, the main
/// loop of the harness
mod log;
mod record;

use std::{process::ExitCode, sync::Arc};

use holliday::{
    config::{self, BuiltTools, Loaded},
    core::log::LogEntry,
    runner::{Observer, Observers, RunError},
    serial::{log::Tracer, rows::Status},
    tui::{
        Event,
        WatchLayer,
        app::{self, Watched},
    },
};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::sync::mpsc::UnboundedReceiver;
use tracing_subscriber::{
    Layer,
    layer::SubscriberExt,
    util::SubscriberInitExt,
};

use self::{
    log::{LogFile, report},
    record::{Outputs, Recorder},
};
use super::trace_to_stderr;
use crate::cli::RunArgs;

/// The events of a run that is watched, to draw on the
/// terminal, and the observer to give the runner for them.
type Events = (UnboundedReceiver<Event>, Arc<dyn Observer>);

/// How a run ended: its log, or why it failed.
type Ended = Result<Vec<LogEntry>, RunError>;

/// Runs the task of the config, drawing it on the terminal
/// as it goes if watched, and writes its log to stdout and
/// to the log file if given. Its run log is written as it
/// goes, where that was asked for.
pub async fn run(args: RunArgs) -> ExitCode {
    match try_run(args).await {
        Ok(code) => code,
        Err(why) => {
            eprintln!("{why}");
            ExitCode::FAILURE
        }
    }
}

/// Does what `run` does, giving back why it could not
/// instead of writing it.
async fn try_run(
    RunArgs {
        config: path,
        watch,
        verbose,
        log_file,
        csv,
        webhook,
    }: RunArgs
) -> Result<ExitCode, String> {
    let watching = start_tracing(watch, verbose)?;
    let loaded = config::load(&path).map_err(|error| {
        format!("{}: {error}", path.display())
    })?;
    // Made before the run, so that a path that cannot be
    // written fails before anything is spent.
    let log_file =
        log_file.map(LogFile::create).transpose()?;
    let recording = Outputs::open(csv, webhook)?.record(
        &loaded.task.name,
        json!({
            "goal": loaded.task.goal,
            "config_hash": hash(&loaded.text),
            "holliday_version": env!("CARGO_PKG_VERSION"),
        }),
        loaded.tools.log_codecs(),
    );
    let recorder = recording
        .as_ref()
        .map(|recording| recording.recorder());

    let ran =
        run_task(loaded, watching, verbose > 0, recorder)
            .await;
    let recorded = match recording {
        Some(recording) => {
            if let Err(why) = &ran {
                recording
                    .recorder()
                    .end(Status::Failed, Some(why.clone()));
            }
            recording.finish().await
        }
        None => Ok(()),
    };

    let (ended, tools) = ran?;
    let code = report(
        ended,
        &tools,
        log_file,
        &mut std::io::stdout().lock(),
    );
    // Only now, so that the log is printed all the same.
    recorded.map(|()| code)
}

/// The SHA-256 of the config as it was written, in hex,
/// which tells runs of the same config.
fn hash(config: &str) -> String {
    Sha256::digest(config)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Sends traces where they go: to the terminal to draw if
/// watched, whose events it gives back, and to stderr if
/// not.
///
/// A run that is watched has its traces drawn on the
/// terminal instead (see `holliday::tui`), and nothing
/// else written to stderr meanwhile.
fn start_tracing(
    watch: bool,
    verbose: u8,
) -> Result<Option<Events>, String> {
    if !watch {
        trace_to_stderr(verbose);
        return Ok(None);
    }
    app::check_terminal()
        .map_err(|why| format!("run --watch: {why}"))?;
    let (layer, events) = WatchLayer::new();
    let observer = layer.observer();
    tracing_subscriber::registry()
        .with(layer.with_filter(WatchLayer::filter()))
        .init();
    Ok(Some((events, observer)))
}

/// Runs the task, watching it if there are events to draw,
/// or else tracing each entry logged if `verbose`, and
/// telling `recorder`, if any, what happens. Gives
/// back how it ended, and the tools it ran with, to write
/// its log with.
async fn run_task(
    Loaded {
        runner,
        task,
        tools,
        ..
    }: Loaded,
    watching: Option<Events>,
    verbose: bool,
    recorder: Option<Arc<Recorder>>,
) -> Result<(Ended, BuiltTools), String> {
    let controllers = task.controllers.clone();
    let displays = tools.displays();
    let log = task.log.entries.clone();
    let mut observers: Vec<Arc<dyn Observer>> = Vec::new();
    if let Some(recorder) = &recorder {
        observers.push(recorder.clone());
    }
    let start = |observers| {
        let run =
            Arc::new(runner.observed_by(Arc::new(
                Observers(observers),
            )))
            .run(task);
        match recorder {
            Some(recorder) => recorder.record(run),
            None => run,
        }
    };
    let Some((events, observer)) = watching else {
        if verbose {
            observers.push(Arc::new(Tracer::new(
                tools.log_codecs(),
                &log,
            )));
        }
        return Ok((start(observers).await, tools));
    };
    observers.push(observer);
    let run = start(observers);
    match app::watch(events, controllers, displays, run)
        .await
    {
        Ok(Watched::Ended(ended)) => Ok((ended, tools)),
        Ok(Watched::Interrupted) => interrupted(),
        Err(error) => {
            Err(format!(
                "The run could not be watched: {error}"
            ))
        }
    }
}

/// Stops holliday as ctrl-c does when the run is not
/// watched: by SIGINT. A run that is watched gets ctrl-c as
/// a key, as the terminal is raw.
fn interrupted() -> ! {
    // SAFETY: only puts back the default action of SIGINT,
    // which ends the process, and raises it.
    unsafe {
        libc::signal(libc::SIGINT, libc::SIG_DFL);
        libc::raise(libc::SIGINT);
    }
    std::process::exit(130)
}
