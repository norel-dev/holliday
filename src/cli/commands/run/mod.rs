/// Module for executing the run command, the main
/// loop of the harness
mod export;

use std::{process::ExitCode, sync::Arc};

use holliday::{
    config::{self, Loaded},
    core::log::LogEntry,
    runner::{Observer, Observers, RunError},
    serial::log::Tracer,
    tui::{
        Event,
        TuiLayer,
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

use self::export::{ExportObserver, Status};
use super::trace_to_stderr;
use crate::cli::RunArgs;

/// The events of a run that is watched, to draw on the
/// terminal, and the observer to give the runner for them.
type Events = (UnboundedReceiver<Event>, Arc<dyn Observer>);

/// How a run ended: its log, or why it failed.
type Ended = Result<Vec<LogEntry>, RunError>;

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
        export_path,
        export_format,
        webhook,
        export_labels,
    }: RunArgs
) -> Result<ExitCode, String> {
    let watching = start_tracing(watch, verbose)?;
    let config = config::load(&path).map_err(|error| {
        format!("{}: {error}", path.display())
    })?;
    let exporters = export::exporter_factory(
        export_path.zip(export_format),
        webhook,
    )?;
    let export = (!exporters.is_empty()).then(|| {
        Arc::new(ExportObserver::start(
            exporters,
            &config.task.name,
            json!({
                "goal": config.task.goal,
                "config_hash": hash(&config.text),
                "holliday_version": env!("CARGO_PKG_VERSION"),
            }),
            export_labels,
            config.tools.log_codecs(),
        ))
    });

    let ran = run_task(
        config,
        watching,
        verbose > 0,
        export.clone(),
    )
    .await;
    let exported = match export {
        Some(export) => {
            if let Err(why) = &ran {
                export
                    .end(Status::Failed, Some(why.clone()));
            }
            export.finish().await
        }
        None => Ok(()),
    };

    let ended = ran?;
    if let Err(error) = &ended {
        eprintln!("The task failed: {error}");
    }
    exported?;
    Ok(match ended {
        Ok(_) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    })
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
/// terminal instead (see `holliday::tui`), and written to
/// stderr once the terminal is given back.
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
    let (layer, events) = TuiLayer::new();
    let observer = layer.observer();
    tracing_subscriber::registry()
        .with(layer.with_filter(TuiLayer::filter()))
        .init();
    Ok(Some((events, observer)))
}

async fn run_task(
    Loaded {
        runner,
        task,
        tools,
        ..
    }: Loaded,
    watching: Option<Events>,
    verbose: bool,
    export: Option<Arc<ExportObserver>>,
) -> Result<Ended, String> {
    let controllers = task.controllers.clone();
    let displays = tools.displays();
    let log = task.log.entries.clone();
    let mut observers: Vec<Arc<dyn Observer>> = Vec::new();
    if let Some(export) = &export {
        observers.push(export.clone());
    }
    let start = |observers| {
        let run =
            Arc::new(runner.observed_by(Arc::new(
                Observers(observers),
            )))
            .run(task);
        match export {
            Some(export) => export.follow(run),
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
        return Ok(start(observers).await);
    };
    observers.push(observer);
    let run = start(observers);
    match app::watch(events, controllers, displays, run)
        .await
    {
        Ok(Watched::Ended(ended)) => Ok(ended),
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
