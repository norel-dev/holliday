//! A run as rows of a table, one or two for each action: a
//! row as it starts, and another as it ends, which repeats
//! the first and says how it went. The run is itself an
//! action, whose id is that of the run.
//!
//! What rows are written as (JSON, or a line of CSV) holds
//! the same columns, so that all of them can end up in one
//! table.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::{Serialize, Serializer};
use serde_json::Value;
use uuid::Uuid;

use super::{
    ToolEncoder,
    action::ActionForm,
    log::LogEncoder,
};
use crate::core::{
    action::{ContinueActionType, EndActionType},
    decision::{Decision, DecisionType},
    log::LogEntry,
    outcome::{
        ActionResult,
        Conclusion,
        Outcome,
        OutcomeStatus,
    },
};

/// Where an action is, as of a row.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Serialize,
    strum::IntoStaticStr,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum Status {
    Running,
    Finished,
    Failed,
    Cancelled,
    /// Only of a task, the run included: a controller
    /// rejected it.
    Rejected,
}

/// A row: an action of a run, as it started or as it ended.
#[derive(Debug, Clone, Serialize)]
pub struct Row {
    pub run_id:           Uuid,
    pub action_id:        Uuid,
    /// The action of the task this one is in: `None` only
    /// for the run.
    pub parent_action_id: Option<Uuid>,
    /// `None` for the run, and for pre and post actions.
    pub decision_id:      Option<Uuid>,
    /// The name of the task that was run.
    pub run_name:         String,
    /// The name of the task the action is in.
    pub task_name:        String,
    /// Who decided on it, if anyone did.
    pub controller:       Option<String>,
    pub action_type:      &'static str,
    /// The name of the tool it runs, if it runs one.
    pub tool:             Option<String>,
    pub reasoning:        Option<String>,
    pub input:            Option<Value>,
    pub status:           Status,
    pub output:           Option<Value>,
    pub error:            Option<String>,
    #[serde(serialize_with = "write_time")]
    pub started_at:       DateTime<Utc>,
    #[serde(serialize_with = "write_optional_time")]
    pub ended_at:         Option<DateTime<Utc>>,
    /// What the controller had to say about the decision
    /// the action is of, the same for each of its actions.
    pub metadata:         Option<Value>,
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

impl Row {
    /// The names of the columns, in the order
    /// [`Row::csv`] has them.
    pub const COLUMNS: [&'static str; 17] = [
        "run_id",
        "action_id",
        "parent_action_id",
        "decision_id",
        "run_name",
        "task_name",
        "controller",
        "action_type",
        "tool",
        "reasoning",
        "input",
        "status",
        "output",
        "error",
        "started_at",
        "ended_at",
        "metadata",
    ];

    /// The line of CSV that names the columns.
    pub fn csv_header() -> String {
        csv_line(
            Self::COLUMNS.map(|name| Some(name.into())),
        )
    }

    /// The row as a line of CSV.
    pub fn csv(&self) -> String {
        let id = |id: &Option<Uuid>| {
            id.as_ref().map(Uuid::to_string)
        };
        let json = |value: &Option<Value>| {
            value.as_ref().map(Value::to_string)
        };
        let status: &'static str = self.status.into();
        let values: [Option<String>; 17] = [
            Some(self.run_id.to_string()),
            Some(self.action_id.to_string()),
            id(&self.parent_action_id),
            id(&self.decision_id),
            Some(self.run_name.clone()),
            Some(self.task_name.clone()),
            self.controller.clone(),
            Some(self.action_type.to_string()),
            self.tool.clone(),
            self.reasoning.clone(),
            json(&self.input),
            Some(status.to_string()),
            json(&self.output),
            self.error.clone(),
            Some(time(&self.started_at)),
            self.ended_at.as_ref().map(time),
            json(&self.metadata),
        ];
        csv_line(values)
    }

    /// The row of the action's end, from that of its start.
    fn ended(
        self,
        at: DateTime<Utc>,
        status: Status,
        output: Option<Value>,
        error: Option<String>,
    ) -> Self {
        Row {
            status,
            output,
            error,
            ended_at: Some(at),
            ..self
        }
    }
}

/// A line of CSV, as RFC 4180 has it, with every value
/// quoted. One that is null is left empty, without quotes,
/// which tells it from an empty text.
fn csv_line(values: [Option<String>; 17]) -> String {
    let values = values.map(|value| {
        value.map_or_else(String::new, |text| {
            format!("\"{}\"", text.replace('"', "\"\""))
        })
    });
    format!("{}\r\n", values.join(","))
}

/// A task of the run, as far as the rows of its actions go.
struct TaskOf {
    name:   String,
    /// The action that the task is.
    action: Uuid,
}

/// Who decided on an action, and why: nothing for a pre or
/// post action.
#[derive(Default)]
struct Decided {
    decision:   Option<Uuid>,
    controller: Option<String>,
    reasoning:  Option<String>,
    metadata:   Option<Value>,
}

/// Turns what happens on one run into rows, as it happens.
pub struct RowBuilder<E> {
    /// The row of the run's start.
    run:     Row,
    log:     LogEncoder<E>,
    /// The tasks of the run, by the key the runner tells
    /// them by.
    tasks:   HashMap<Uuid, TaskOf>,
    /// The row of the start of each action still going.
    running: HashMap<Uuid, Row>,
}

impl<E: ToolEncoder<Value>> RowBuilder<E> {
    /// For a run, starting at `at`, of the task `name`,
    /// which is given `input`. Tool data is written by
    /// `tools`.
    pub fn new(
        name: &str,
        input: Value,
        tools: E,
        at: DateTime<Utc>,
    ) -> Self {
        let id = Uuid::new_v4();
        RowBuilder {
            run:     Row {
                run_id:           id,
                action_id:        id,
                parent_action_id: None,
                decision_id:      None,
                run_name:         name.to_string(),
                task_name:        name.to_string(),
                controller:       None,
                action_type:      "task",
                tool:             None,
                reasoning:        None,
                input:            Some(input),
                status:           Status::Running,
                output:           None,
                error:            None,
                started_at:       at,
                ended_at:         None,
                metadata:         None,
            },
            log:     LogEncoder::new(tools, &[]),
            tasks:   HashMap::new(),
            running: HashMap::new(),
        }
    }

    /// The row of the run's start.
    pub fn run_started(&self) -> Row { self.run.clone() }

    /// The row of the run's end.
    pub fn run_ended(
        &self,
        at: DateTime<Utc>,
        status: Status,
        error: Option<String>,
    ) -> Row {
        self.run.clone().ended(at, status, None, error)
    }

    /// Notes a task the runner started: see
    /// [`Observer::task_started`](crate::runner::Observer::task_started).
    pub fn task_started(
        &mut self,
        task: Uuid,
        name: &str,
        action: Option<Uuid>,
    ) {
        self.tasks.insert(
            task,
            TaskOf {
                name:   name.to_string(),
                action: action
                    .unwrap_or(self.run.action_id),
            },
        );
    }

    /// The rows of an entry logged at `at` on the task
    /// `task`, which must have been noted. There are none
    /// for an action that only made progress.
    pub fn logged(
        &mut self,
        at: DateTime<Utc>,
        task: Uuid,
        entry: &LogEntry,
    ) -> Vec<Row> {
        match entry {
            LogEntry::Outcome(Outcome {
                action_id,
                status: OutcomeStatus::Done(conclusion),
            }) => {
                self.concluded(at, action_id, conclusion)
                    .into_iter()
                    .collect()
            }
            LogEntry::Outcome(_) => Vec::new(),
            LogEntry::PreAction {
                id,
                action,
                ..
            }
            | LogEntry::PostAction {
                id,
                action,
                ..
            } => {
                self.log.note(entry);
                vec![self.started(
                    at,
                    task,
                    *id,
                    action,
                    Decided::default(),
                )]
            }
            LogEntry::Decision(decision) => {
                self.log.note(entry);
                self.decided(at, task, decision)
            }
        }
    }

    fn decided(
        &mut self,
        at: DateTime<Utc>,
        task: Uuid,
        Decision {
            controller,
            decision_type,
            metadata,
            ..
        }: &Decision,
    ) -> Vec<Row> {
        let why = |reasoning: &str| {
            Decided {
                decision:   Some(decision_type.id),
                controller: Some(controller.clone()),
                reasoning:  Some(reasoning.to_string()),
                metadata:   (!metadata.is_null())
                    .then(|| metadata.clone()),
            }
        };
        match &decision_type.data {
            DecisionType::Continue {
                actions,
                ..
            } => {
                actions
                    .iter()
                    .map(|action| {
                        self.started(
                            at,
                            task,
                            action.id,
                            &action.data,
                            why(&action.reasoning),
                        )
                    })
                    .collect()
            }
            // It is over as it is decided.
            DecisionType::End {
                action,
            } => {
                let action_type = match action.data {
                    EndActionType::Complete => "complete",
                    EndActionType::Reject => "reject",
                };
                let row = self.row(
                    at,
                    task,
                    action.id,
                    action_type,
                    why(&action.reasoning),
                );
                vec![row.ended(
                    at,
                    Status::Finished,
                    None,
                    None,
                )]
            }
        }
    }

    /// The row of the start of an action, which is kept for
    /// that of its end.
    fn started(
        &mut self,
        at: DateTime<Utc>,
        task: Uuid,
        id: Uuid,
        action: &ContinueActionType,
        decided: Decided,
    ) -> Row {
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
        let row = Row {
            tool,
            input: written(
                self.log.action(action).and_then(input_of),
            ),
            ..self.row(at, task, id, action_type, decided)
        };
        self.running.insert(id, row.clone());
        row
    }

    /// The row of an action that is starting, without what
    /// depends on what it does.
    fn row(
        &self,
        at: DateTime<Utc>,
        task: Uuid,
        id: Uuid,
        action_type: &'static str,
        Decided {
            decision,
            controller,
            reasoning,
            metadata,
        }: Decided,
    ) -> Row {
        let task = &self.tasks[&task];
        Row {
            action_id: id,
            parent_action_id: Some(task.action),
            decision_id: decision,
            task_name: task.name.clone(),
            controller,
            action_type,
            reasoning,
            input: None,
            started_at: at,
            metadata,
            ..self.run.clone()
        }
    }

    /// The row of the end of an action, if it started on
    /// this run.
    fn concluded(
        &mut self,
        at: DateTime<Utc>,
        id: &Uuid,
        conclusion: &Conclusion,
    ) -> Option<Row> {
        let row = self.running.remove(id)?;
        let (status, output, error) = match conclusion {
            // The actions of a subtask have rows of their
            // own.
            Conclusion::Finished {
                result:
                    ActionResult::Task {
                        ..
                    },
            } => (Status::Finished, None, None),
            Conclusion::Finished {
                result,
            } => {
                let output =
                    written(self.log.result(id, result))
                        .filter(|output| !output.is_null());
                (Status::Finished, output, None)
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
                (status, None, Some(error.clone()))
            }
            Conclusion::Cancelled {
                ..
            } => (Status::Cancelled, None, None),
        };
        Some(row.ended(at, status, output, error))
    }
}

/// What the action is given, without its kind or the name
/// of its tool, which have columns of their own.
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

/// The value, or nothing if it could not be written, which
/// is warned of: the rest of the row still stands.
fn written(value: Result<Value, String>) -> Option<Value> {
    value
        .inspect_err(|error| {
            tracing::warn!(
                "Part of the run log could not be written: {error}"
            );
        })
        .ok()
}
