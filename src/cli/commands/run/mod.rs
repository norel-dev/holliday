/// Module for executing the run command, the main
/// loop of the harness
mod log;

use std::{process::ExitCode, sync::Arc};

use holliday::{
    config::{self, BuiltTools, Loaded},
    core::log::LogEntry,
    runner::{Observer, RunError},
    serial::log::Tracer,
    tui::{
        Event,
        WatchLayer,
        app::{self, Watched},
    },
};
use tokio::sync::mpsc::UnboundedReceiver;
use tracing_subscriber::{
    Layer,
    layer::SubscriberExt,
    util::SubscriberInitExt,
};

use self::log::{LogFile, report};
use super::trace_to_stderr;
use crate::cli::RunArgs;

/// The events of a run that is watched, to draw on the
/// terminal, and the observer to give the runner for them.
type Events = (UnboundedReceiver<Event>, Arc<dyn Observer>);

/// How a run ended: its log, or why it failed.
type Ended = Result<Vec<LogEntry>, RunError>;

/// Runs the task of the config, drawing it on the terminal
/// as it goes if watched, and writes its log to stdout and
/// to the log file if given.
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
    let (ended, tools) =
        run_task(loaded, watching, verbose > 0).await?;
    Ok(report(
        ended,
        &tools,
        log_file,
        &mut std::io::stdout().lock(),
    ))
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
/// or else tracing each entry logged if `verbose`. Gives
/// back how it ended, and the tools it ran with, to write
/// its log with.
async fn run_task(
    Loaded {
        runner,
        task,
        tools,
    }: Loaded,
    watching: Option<Events>,
    verbose: bool,
) -> Result<(Ended, BuiltTools), String> {
    let controllers = task.controllers.clone();
    let displays = tools.displays();
    let Some((events, observer)) = watching else {
        let runner = match verbose {
            true => {
                let traced = Tracer::new(
                    tools.log_codecs(),
                    &task.log.entries,
                );
                runner.observed_by(Arc::new(traced))
            }
            false => runner,
        };
        return Ok((
            Arc::new(runner).run(task).await,
            tools,
        ));
    };
    let run =
        Arc::new(runner.observed_by(observer)).run(task);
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
