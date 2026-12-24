//! Exporting what happens on a run, as it happens.

mod csv;
mod json;
#[cfg(test)]
mod tests;
mod webhook;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use holliday::{
    config::LogCodecs,
    core::{
        action::{
            ContinueActionType,
            EndActionType,
            Ending,
        },
        decision::{Decision, DecisionType},
        log::LogEntry,
        outcome::{
            ActionResult,
            Conclusion,
            Outcome,
            OutcomeStatus,
        },
    },
    runner::{Observer, Run, RunError, StartedBy},
    serial::{
        ToolEncoder,
        action::ActionForm,
        log::LogEncoder,
    },
};
use reqwest::Url;
use serde::{Serialize, Serializer};
use serde_json::Value;
use tokio::{
    fs::File,
    io::AsyncWriteExt,
    sync::mpsc::{UnboundedSender, unbounded_channel},
    task::JoinHandle,
};
use uuid::Uuid;

use self::{
    csv::CsvExporter,
    json::JsonExporter,
    webhook::WebhookExporter,
};
use crate::cli::ExportFormat;

/// The exporter trait defines how
/// run events are sent to external
/// sources
#[async_trait]
pub(super) trait Exporter: Send + 'static {
    /// The name of the exporter
    fn name(&self) -> String;

    async fn export(
        &mut self,
        event: &RunEvent,
    ) -> Result<(), String>;
}

/// Creates the required exporters
pub(super) fn exporter_factory(
    file: Option<(PathBuf, ExportFormat)>,
    webhook: Option<Url>,
) -> Result<Vec<Box<dyn Exporter>>, String> {
    let mut exporters: Vec<Box<dyn Exporter>> = Vec::new();
    match file {
        Some((path, ExportFormat::Csv)) => {
            exporters
                .push(Box::new(CsvExporter::create(path)?));
        }
        Some((path, ExportFormat::Json)) => {
            exporters.push(Box::new(JsonExporter::create(
                path,
            )?));
        }
        None => {}
    }
    if let Some(url) = webhook {
        exporters
            .push(Box::new(WebhookExporter::new(url)?));
    }
    Ok(exporters)
}

struct ExportFile {
    path: PathBuf,
    file: File,
}

impl ExportFile {
    fn create(path: PathBuf) -> Result<Self, String> {
        match std::fs::File::create(&path) {
            Ok(file) => {
                Ok(ExportFile {
                    path,
                    file: File::from_std(file),
                })
            }
            Err(error) => Err(cannot_write(&path, error)),
        }
    }

    /// Flushes, so that a run that is killed leaves the
    /// events it had until then.
    async fn write(
        &mut self,
        text: &[u8],
    ) -> Result<(), String> {
        let written = match self.file.write_all(text).await
        {
            Ok(()) => self.file.flush().await,
            Err(error) => Err(error),
        };
        written.map_err(|error| {
            cannot_write(&self.path, error)
        })
    }
}

fn cannot_write(
    path: &Path,
    error: std::io::Error,
) -> String {
    format!(
        "The run cannot be exported to {}: {error}",
        path.display()
    )
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct RunEvent {
    run_id:           Uuid,
    event:            EventKind,
    #[serde(serialize_with = "write_time")]
    at:               DateTime<Utc>,
    /// `None` for a decision.
    action_id:        Option<Uuid>,
    /// The action of the task this happened in: `None`
    /// only for the run.
    parent_action_id: Option<Uuid>,
    /// `None` for the run, and for pre and post actions.
    decision_id:      Option<Uuid>,
    run_name:         String,
    task_name:        String,
    controller:       Option<String>,
    action_type:      Option<&'static str>,
    tool:             Option<String>,
    /// Of the action, or of the decision as a whole.
    reasoning:        Option<String>,
    input:            Option<Value>,
    status:           Option<Status>,
    progress:         Option<Value>,
    output:           Option<Value>,
    error:            Option<String>,
    #[serde(serialize_with = "write_optional_time")]
    started_at:       Option<DateTime<Utc>>,
    #[serde(serialize_with = "write_optional_time")]
    ended_at:         Option<DateTime<Utc>>,
    /// What the controller had to say about the decision.
    metadata:         Option<Value>,
    /// The labels of the run, the same for each event.
    labels:           Option<Value>,
    /// Whether the actions of the decision run one after
    /// another.
    sequential:       Option<bool>,
    /// The invoke action the decision answers.
    invocation_id:    Option<Uuid>,
    /// The action that cancelled this one.
    cancelled_by:     Option<Uuid>,
    stage:            Option<Stage>,
    /// Whether the task goes on if the pre action fails.
    optional:         Option<bool>,
    /// The endings the post action runs at, `None` if at
    /// every one.
    endings:          Option<Vec<Ending>>,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize,
)]
#[serde(rename_all = "snake_case")]
enum EventKind {
    Decision,
    ActionStarted,
    ActionProgress,
    ActionEnded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Status {
    Running,
    Finished,
    Failed,
    Cancelled,
    /// Only of a task, the run included: a controller
    /// rejected it.
    Rejected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Stage {
    Pre,
    Post,
}

/// The time in UTC, to the microsecond.
fn time(at: &DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S%.6f").to_string()
}

fn write_time<S: Serializer>(
    at: &DateTime<Utc>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&time(at))
}

fn write_optional_time<S: Serializer>(
    at: &Option<DateTime<Utc>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    at.as_ref().map(time).serialize(serializer)
}

impl RunEvent {
    fn ended(
        self,
        at: DateTime<Utc>,
        status: Status,
        output: Option<Value>,
        error: Option<String>,
    ) -> Self {
        RunEvent {
            event: EventKind::ActionEnded,
            at,
            status: Some(status),
            output,
            error,
            ended_at: Some(at),
            ..self
        }
    }
}

pub(super) struct ExportObserver<E = LogCodecs> {
    state:   Mutex<State<E>>,
    workers: Mutex<Vec<Worker>>,
}

struct State<E> {
    /// The event of the run's start.
    run:     RunEvent,
    log:     LogEncoder<E>,
    tasks:   HashMap<Uuid, TaskOf>,
    running: HashMap<Uuid, RunEvent>,
    /// Emptied as the run ends, which is how the workers
    /// know that no more events are to come.
    queues:  Vec<UnboundedSender<Arc<RunEvent>>>,
}

struct TaskOf {
    name:   String,
    /// The action that the task is.
    action: Uuid,
}

struct Worker {
    name:    String,
    working: JoinHandle<Result<(), String>>,
}

impl Worker {
    fn start(
        mut exporter: Box<dyn Exporter>
    ) -> (UnboundedSender<Arc<RunEvent>>, Self) {
        let (queue, mut events) =
            unbounded_channel::<Arc<RunEvent>>();
        let name = exporter.name();
        let working = tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                exporter.export(&event).await?;
            }
            Ok(())
        });
        let worker = Worker {
            name,
            working,
        };
        (queue, worker)
    }
}

impl<E: ToolEncoder<Value>> ExportObserver<E> {
    pub(super) fn start(
        exporters: Vec<Box<dyn Exporter>>,
        name: &str,
        input: Value,
        labels: Option<Value>,
        tools: E,
    ) -> Self {
        let (queues, workers) = exporters
            .into_iter()
            .map(Worker::start)
            .unzip();
        let id = Uuid::new_v4();
        let at = Utc::now();
        let run = RunEvent {
            run_id: id,
            event: EventKind::ActionStarted,
            at,
            action_id: Some(id),
            parent_action_id: None,
            decision_id: None,
            run_name: name.to_string(),
            task_name: name.to_string(),
            controller: None,
            action_type: Some("task"),
            tool: None,
            reasoning: None,
            input: Some(input),
            status: Some(Status::Running),
            progress: None,
            output: None,
            error: None,
            started_at: Some(at),
            ended_at: None,
            metadata: None,
            labels,
            sequential: None,
            invocation_id: None,
            cancelled_by: None,
            stage: None,
            optional: None,
            endings: None,
        };
        let mut state = State {
            run: run.clone(),
            log: LogEncoder::new(tools, &[]),
            tasks: HashMap::new(),
            running: HashMap::new(),
            queues,
        };
        state.send(run);
        ExportObserver {
            state:   Mutex::new(state),
            workers: Mutex::new(workers),
        }
    }

    /// Only the first end counts.
    pub(super) fn end(
        &self,
        status: Status,
        error: Option<String>,
    ) {
        let mut state = self.state.lock().unwrap();
        let ended = state.run.clone().ended(
            Utc::now(),
            status,
            None,
            error,
        );
        state.send(ended);
        state.queues.clear();
    }

    /// Only call this after [`end`](Self::end).
    pub(super) async fn finish(
        &self
    ) -> Result<(), String> {
        let workers = std::mem::take(
            &mut *self.workers.lock().unwrap(),
        );
        let mut finished = Ok(());
        for Worker {
            name,
            working,
        } in workers
        {
            finished = finished.and(
                working.await.unwrap_or_else(|error| {
                    Err(format!(
                        "The run could not be exported to {name}: {error}"
                    ))
                }),
            );
        }
        finished
    }
}

impl<E: ToolEncoder<Value> + Send + 'static>
    ExportObserver<E>
{
    pub(super) fn follow(
        self: Arc<Self>,
        run: Run,
    ) -> Run {
        Box::pin(async move {
            let ended = run.await;
            let (status, error) = match &ended {
                Ok(_) => (Status::Finished, None),
                Err(error) => {
                    let status = match error {
                        RunError::Rejected {
                            ..
                        } => Status::Rejected,
                        RunError::Cancelled {
                            ..
                        } => Status::Cancelled,
                        _ => Status::Failed,
                    };
                    (status, Some(error.to_string()))
                }
            };
            self.end(status, error);
            ended
        })
    }
}

impl<E: ToolEncoder<Value> + Send> Observer
    for ExportObserver<E>
{
    fn task_started(
        &self,
        task: Uuid,
        name: &str,
        by: Option<StartedBy>,
    ) {
        let mut state = self.state.lock().unwrap();
        let action = match by {
            Some(by) => by.action,
            None => state.run.run_id,
        };
        state.tasks.insert(
            task,
            TaskOf {
                name: name.to_string(),
                action,
            },
        );
    }

    fn logged(
        &self,
        task: Uuid,
        entry: &LogEntry,
    ) {
        let mut state = self.state.lock().unwrap();
        // The time is read under the lock, so that events
        // are in order of it.
        let at = Utc::now();
        state.log.note(entry);
        match entry {
            LogEntry::Decision(decision) => {
                state.decided(at, task, decision);
            }
            LogEntry::Outcome(outcome) => {
                state.came_out(at, outcome);
            }
            LogEntry::PreAction {
                id,
                action,
                optional,
            } => {
                let event = RunEvent {
                    stage: Some(Stage::Pre),
                    optional: Some(*optional),
                    ..state.event(at, task)
                };
                state.started(event, *id, action);
            }
            LogEntry::PostAction {
                id,
                action,
                when,
            } => {
                let event = RunEvent {
                    stage: Some(Stage::Post),
                    endings: when.clone(),
                    ..state.event(at, task)
                };
                state.started(event, *id, action);
            }
        }
    }
}

impl<E: ToolEncoder<Value>> State<E> {
    /// Does nothing once the run has ended.
    fn send(
        &mut self,
        event: RunEvent,
    ) {
        if self.queues.is_empty() {
            return;
        }
        let event = Arc::new(event);
        for queue in &self.queues {
            // A worker that is gone tells why as the export
            // finishes.
            let _ = queue.send(event.clone());
        }
    }

    /// An event in the task, with nothing yet of what
    /// happened.
    fn event(
        &self,
        at: DateTime<Utc>,
        task: Uuid,
    ) -> RunEvent {
        let task = &self.tasks[&task];
        RunEvent {
            at,
            action_id: None,
            parent_action_id: Some(task.action),
            task_name: task.name.clone(),
            action_type: None,
            input: None,
            status: None,
            started_at: None,
            ..self.run.clone()
        }
    }

    fn decided(
        &mut self,
        at: DateTime<Utc>,
        task: Uuid,
        Decision {
            controller,
            decision_type,
            invocation,
            metadata,
        }: &Decision,
    ) {
        let decision = RunEvent {
            event: EventKind::Decision,
            decision_id: Some(decision_type.id),
            controller: Some(controller.clone()),
            metadata: (!metadata.is_null())
                .then(|| metadata.clone()),
            ..self.event(at, task)
        };
        self.send(RunEvent {
            reasoning: Some(
                decision_type.reasoning.clone(),
            ),
            sequential: match &decision_type.data {
                DecisionType::Continue {
                    sequential,
                    ..
                } => Some(*sequential),
                DecisionType::End {
                    ..
                } => None,
            },
            invocation_id: *invocation,
            ..decision.clone()
        });
        match &decision_type.data {
            DecisionType::Continue {
                actions,
                ..
            } => {
                for action in actions {
                    let event = RunEvent {
                        reasoning: Some(
                            action.reasoning.clone(),
                        ),
                        ..decision.clone()
                    };
                    self.started(
                        event,
                        action.id,
                        &action.data,
                    );
                }
            }
            // It is over as it is decided.
            DecisionType::End {
                action,
            } => {
                let event = RunEvent {
                    action_id: Some(action.id),
                    action_type: Some(match action.data {
                        EndActionType::Complete => {
                            "complete"
                        }
                        EndActionType::Reject => "reject",
                    }),
                    reasoning: Some(
                        action.reasoning.clone(),
                    ),
                    started_at: Some(at),
                    ..decision
                };
                self.send(event.ended(
                    at,
                    Status::Finished,
                    None,
                    None,
                ));
            }
        }
    }

    /// `event` says where and why the action started.
    fn started(
        &mut self,
        event: RunEvent,
        id: Uuid,
        action: &ContinueActionType,
    ) {
        let (action_type, tool) = match action {
            ContinueActionType::Tool {
                tool,
                ..
            } => ("tool", Some(tool.clone())),
            ContinueActionType::Task {
                ..
            } => ("task", None),
            ContinueActionType::Cancel {
                ..
            } => ("cancel", None),
            ContinueActionType::Wait {
                ..
            } => ("wait", None),
            ContinueActionType::Message {
                ..
            } => ("message", None),
            ContinueActionType::Invoke {
                ..
            } => ("invoke", None),
        };
        let event = RunEvent {
            event: EventKind::ActionStarted,
            action_id: Some(id),
            action_type: Some(action_type),
            tool,
            input: written(
                self.log.action(action).and_then(input_of),
            ),
            status: Some(Status::Running),
            started_at: Some(event.at),
            ..event
        };
        self.running.insert(id, event.clone());
        self.send(event);
    }

    fn came_out(
        &mut self,
        at: DateTime<Utc>,
        Outcome {
            action_id: id,
            status,
        }: &Outcome,
    ) {
        let event = match status {
            OutcomeStatus::Progressing {
                progress,
            } => {
                let Some(started) = self.running.get(id)
                else {
                    return;
                };
                RunEvent {
                    event: EventKind::ActionProgress,
                    at,
                    progress: progress.as_ref().and_then(
                        |progress| {
                            written(
                                self.log
                                    .progress(id, progress),
                            )
                        },
                    ),
                    ..started.clone()
                }
            }
            OutcomeStatus::Done(conclusion) => {
                let Some(started) = self.running.remove(id)
                else {
                    return;
                };
                self.concluded(at, id, started, conclusion)
            }
        };
        self.send(event);
    }

    fn concluded(
        &self,
        at: DateTime<Utc>,
        id: &Uuid,
        started: RunEvent,
        conclusion: &Conclusion,
    ) -> RunEvent {
        match conclusion {
            // What happened in a subtask has events of its
            // own.
            Conclusion::Finished {
                result:
                    ActionResult::Task {
                        ..
                    },
            } => {
                started.ended(
                    at,
                    Status::Finished,
                    None,
                    None,
                )
            }
            Conclusion::Finished {
                result,
            } => {
                let output =
                    written(self.log.result(id, result))
                        .filter(|output| !output.is_null());
                started.ended(
                    at,
                    Status::Finished,
                    output,
                    None,
                )
            }
            Conclusion::Failed {
                error,
                log,
            } => {
                let rejected =
                    log.as_ref().is_some_and(|log| {
                        log.iter().any(LogEntry::rejects)
                    });
                let status = match rejected {
                    true => Status::Rejected,
                    false => Status::Failed,
                };
                started.ended(
                    at,
                    status,
                    None,
                    Some(error.clone()),
                )
            }
            Conclusion::Cancelled {
                by,
            } => {
                RunEvent {
                    cancelled_by: Some(*by),
                    ..started.ended(
                        at,
                        Status::Cancelled,
                        None,
                        None,
                    )
                }
            }
        }
    }
}

fn input_of(
    action: ActionForm<Value>
) -> Result<Value, String> {
    if let ActionForm::Tool {
        input,
        ..
    } = action
    {
        return Ok(input);
    }
    // Written as an object whose one key is its kind.
    match serde_json::to_value(action) {
        Ok(Value::Object(kinds)) => {
            Ok(kinds
                .into_iter()
                .next()
                .map_or(Value::Null, |(_, input)| input))
        }
        Ok(other) => Ok(other),
        Err(error) => Err(error.to_string()),
    }
}

fn written(value: Result<Value, String>) -> Option<Value> {
    value
        .inspect_err(|error| {
            tracing::warn!(
                "Part of an event could not be exported: {error}"
            );
        })
        .ok()
}
