//! The serialized form of a task's log, in JSON: the shape
//! the log is exported in, imported from, and told to a
//! controller that speaks JSON in.
//!
//! The tool data of an entry belongs to the tool its action
//! runs, which an outcome does not name: it is found by the
//! outcome's `action_id`, among the actions of the log the
//! entry is in (see [`Actions`]).

use std::{collections::HashMap, sync::Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    ToolData,
    ToolDecoder,
    ToolEncoder,
    action::ActionForm,
};
use crate::core::{
    action::{ContinueActionType, EndActionType, Ending},
    decision::{Decision, DecisionType, Identified},
    log::LogEntry,
    outcome::{
        ActionResult,
        Conclusion,
        Outcome,
        OutcomeStatus,
    },
};
use crate::runner::Observer;

/// A log entry. See [`LogEntry`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum EntryForm {
    Decision(DecisionForm),
    Outcome(OutcomeForm),
    PreAction {
        id:       Uuid,
        action:   ActionForm<Value>,
        optional: bool,
    },
    PostAction {
        id:     Uuid,
        action: ActionForm<Value>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none"
        )]
        when:   Option<Vec<Ending>>,
    },
}

/// A decision. See [`Decision`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecisionForm {
    pub controller:    String,
    pub decision_type: Identified<
        DecisionType<
            Identified<ActionForm<Value>>,
            Identified<EndActionType>,
        >,
    >,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub invocation:    Option<Uuid>,
    #[serde(default)]
    pub metadata:      Value,
}

/// An outcome. See [`Outcome`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutcomeForm {
    pub action_id: Uuid,
    pub status:    StatusForm,
}

/// See [`OutcomeStatus`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum StatusForm {
    Progressing {
        progress: Option<Value>,
    },
    Done(ConclusionForm),
}

/// See [`Conclusion`]. A result is written as the kind of
/// action it is the result of has it: a tool's output, a
/// subtask's log as an array of entries, an invocation's
/// `{"decision", "actions"}`, or null.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ConclusionForm {
    Finished {
        result: Value,
    },
    Failed {
        error: String,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none"
        )]
        log:   Option<Value>,
    },
    Cancelled {
        by: Uuid,
    },
}

/// What kind of action each action of a log is, by id: what
/// says whose data an outcome holds. It knows the actions
/// of the subtask logs the log holds too, however deep.
#[derive(Debug, Default, Clone)]
pub struct Actions(HashMap<Uuid, Started>);

/// What an action is, as far as its outcomes go.
#[derive(Debug, Clone)]
enum Started {
    /// It runs the tool registered under this name.
    Tool(String),
    Task,
    Invoke,
    /// A cancel, a wait or a message: its result is
    /// nothing.
    Other,
}

impl Started {
    fn of(action: &ContinueActionType) -> Self {
        match action {
            ContinueActionType::Tool {
                tool,
                ..
            } => Started::Tool(tool.clone()),
            ContinueActionType::Task {
                ..
            } => Started::Task,
            ContinueActionType::Invoke {
                ..
            } => Started::Invoke,
            ContinueActionType::Cancel {
                ..
            }
            | ContinueActionType::Wait {
                ..
            }
            | ContinueActionType::Message {
                ..
            } => Started::Other,
        }
    }
}

impl Actions {
    /// The actions of `entries`, and of the subtask logs
    /// they hold.
    pub fn of(entries: &[LogEntry]) -> Self {
        let mut actions = Actions::default();
        actions.note_all(entries);
        actions
    }

    fn note_all(
        &mut self,
        entries: &[LogEntry],
    ) {
        for entry in entries {
            self.note(entry);
        }
    }

    /// Notes the actions `entry` starts, and those of the
    /// subtask log it holds, if any.
    pub fn note(
        &mut self,
        entry: &LogEntry,
    ) {
        match entry {
            LogEntry::Decision(decision) => {
                if let DecisionType::Continue {
                    actions,
                    ..
                } = &decision.decision_type.data
                {
                    for action in actions {
                        self.0.insert(
                            action.id,
                            Started::of(&action.data),
                        );
                    }
                }
            }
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
                self.0.insert(*id, Started::of(action));
            }
            LogEntry::Outcome(Outcome {
                status: OutcomeStatus::Done(conclusion),
                ..
            }) => {
                match conclusion {
                    Conclusion::Finished {
                        result:
                            ActionResult::Task {
                                log,
                            },
                    }
                    | Conclusion::Failed {
                        log: Some(log),
                        ..
                    } => self.note_all(log),
                    _ => {}
                }
            }
            LogEntry::Outcome(_) => {}
        }
    }

    /// The tool the action `id` runs, if it runs one.
    pub fn tool(
        &self,
        id: &Uuid,
    ) -> Option<&str> {
        match self.0.get(id) {
            Some(Started::Tool(tool)) => Some(tool),
            _ => None,
        }
    }
}

/// Writes log entries in their JSON form, with tool data
/// written by `tools`.
pub struct LogEncoder<E> {
    tools:   E,
    actions: Actions,
}

impl<E: ToolEncoder<Value>> LogEncoder<E> {
    /// An encoder for entries of `log`: of all of it or of
    /// any part. An outcome is only written if its action
    /// is in `log`, or was [`noted`](LogEncoder::note)
    /// since.
    pub fn new(
        tools: E,
        log: &[LogEntry],
    ) -> Self {
        LogEncoder {
            tools,
            actions: Actions::of(log),
        }
    }

    /// Notes the actions `entry` starts, for entries that
    /// come after it, as they come one at a time.
    pub fn note(
        &mut self,
        entry: &LogEntry,
    ) {
        self.actions.note(entry);
    }

    pub fn entries(
        &self,
        entries: &[LogEntry],
    ) -> Result<Vec<EntryForm>, String> {
        entries
            .iter()
            .map(|entry| self.entry(entry))
            .collect()
    }

    pub fn entry(
        &self,
        entry: &LogEntry,
    ) -> Result<EntryForm, String> {
        let action = |action| self.action(action);
        Ok(match entry {
            LogEntry::Decision(Decision {
                controller,
                decision_type,
                invocation,
                metadata,
            }) => {
                let data = match &decision_type.data {
                    DecisionType::Continue {
                        sequential,
                        actions,
                    } => DecisionType::Continue {
                        sequential: *sequential,
                        actions:    actions
                            .iter()
                            .map(|identified| {
                                Ok(Identified {
                                    id:        identified
                                        .id,
                                    data:      action(
                                        &identified.data,
                                    )?,
                                    reasoning: identified
                                        .reasoning
                                        .clone(),
                                })
                            })
                            .collect::<Result<_, String>>(
                            )?,
                    },
                    DecisionType::End {
                        action,
                    } => {
                        DecisionType::End {
                            action: action.clone(),
                        }
                    }
                };
                EntryForm::Decision(DecisionForm {
                    controller:    controller.clone(),
                    decision_type: Identified {
                        id: decision_type.id,
                        data,
                        reasoning: decision_type
                            .reasoning
                            .clone(),
                    },
                    invocation:    *invocation,
                    metadata:      metadata.clone(),
                })
            }
            LogEntry::Outcome(outcome) => {
                EntryForm::Outcome(self.outcome(outcome)?)
            }
            LogEntry::PreAction {
                id,
                action: pre,
                optional,
            } => {
                EntryForm::PreAction {
                    id:       *id,
                    action:   action(pre)?,
                    optional: *optional,
                }
            }
            LogEntry::PostAction {
                id,
                action: post,
                when,
            } => {
                EntryForm::PostAction {
                    id:     *id,
                    action: action(post)?,
                    when:   when.clone(),
                }
            }
        })
    }

    pub fn action(
        &self,
        action: &ContinueActionType,
    ) -> Result<ActionForm<Value>, String> {
        ActionForm::encode(action, &self.tools)
    }

    fn outcome(
        &self,
        Outcome {
            action_id,
            status,
        }: &Outcome,
    ) -> Result<OutcomeForm, String> {
        let status = match status {
            OutcomeStatus::Progressing {
                progress,
            } => {
                StatusForm::Progressing {
                    progress: progress
                        .as_ref()
                        .map(|progress| {
                            self.progress(
                                action_id, progress,
                            )
                        })
                        .transpose()?,
                }
            }
            OutcomeStatus::Done(conclusion) => {
                StatusForm::Done(match conclusion {
                    Conclusion::Finished {
                        result,
                    } => {
                        ConclusionForm::Finished {
                            result: self.result(
                                action_id, result,
                            )?,
                        }
                    }
                    Conclusion::Failed {
                        error,
                        log,
                    } => {
                        ConclusionForm::Failed {
                            error: error.clone(),
                            log:   log
                                .as_deref()
                                .map(|log| self.log(log))
                                .transpose()?,
                        }
                    }
                    Conclusion::Cancelled {
                        by,
                    } => {
                        ConclusionForm::Cancelled {
                            by: *by,
                        }
                    }
                })
            }
        };
        Ok(OutcomeForm {
            action_id: *action_id,
            status,
        })
    }

    /// What the action `action` reported, written by its
    /// tool. Only a tool reports anything.
    pub fn progress(
        &self,
        action: &Uuid,
        progress: &crate::core::tool::ToolValue,
    ) -> Result<Value, String> {
        let tool = self.tool_of(action)?;
        self.tools.encode(
            tool,
            ToolData::Progress,
            progress,
        )
    }

    /// The result the action `action` finished with.
    pub fn result(
        &self,
        action: &Uuid,
        result: &ActionResult,
    ) -> Result<Value, String> {
        Ok(match result {
            ActionResult::Tool(output) => {
                let tool = self.tool_of(action)?;
                self.tools.encode(
                    tool,
                    ToolData::Output,
                    output,
                )?
            }
            ActionResult::Task {
                log,
            } => self.log(log)?,
            ActionResult::Invoked {
                decision,
                actions,
            } => {
                json!({ "decision": decision, "actions": actions })
            }
            ActionResult::None => Value::Null,
        })
    }

    /// A subtask's log, as an array of entries.
    pub fn log(
        &self,
        log: &[LogEntry],
    ) -> Result<Value, String> {
        serde_json::to_value(self.entries(log)?)
            .map_err(|error| error.to_string())
    }

    fn tool_of(
        &self,
        action: &Uuid,
    ) -> Result<&str, String> {
        self.actions.tool(action).ok_or_else(|| {
            format!(
                "The action {action} has tool data, but runs no tool in the log."
            )
        })
    }
}

/// The entries `entries` are the form of, with tool data
/// read by `tools`. Each outcome's action must come before
/// it, in `entries` or in a log holding them.
pub fn decode(
    entries: Vec<EntryForm>,
    tools: &dyn ToolDecoder<Value>,
) -> Result<Vec<LogEntry>, String> {
    LogDecoder {
        tools,
        actions: Actions::default(),
    }
    .entries(entries)
}

/// Reads log entries, noting the actions they start as it
/// goes.
struct LogDecoder<'a> {
    tools:   &'a dyn ToolDecoder<Value>,
    actions: Actions,
}

impl LogDecoder<'_> {
    fn entries(
        &mut self,
        entries: Vec<EntryForm>,
    ) -> Result<Vec<LogEntry>, String> {
        entries
            .into_iter()
            .map(|entry| {
                let entry = self.entry(entry)?;
                self.actions.note(&entry);
                Ok(entry)
            })
            .collect()
    }

    fn entry(
        &mut self,
        entry: EntryForm,
    ) -> Result<LogEntry, String> {
        Ok(match entry {
            EntryForm::Decision(DecisionForm {
                controller,
                decision_type,
                invocation,
                metadata,
            }) => {
                let data = match decision_type.data {
                    DecisionType::Continue {
                        sequential,
                        actions,
                    } => DecisionType::Continue {
                        sequential,
                        actions: actions
                            .into_iter()
                            .map(|action| {
                                Ok(Identified {
                                    id:        action.id,
                                    data:      action
                                        .data
                                        .decode(
                                            self.tools,
                                        )?,
                                    reasoning: action
                                        .reasoning,
                                })
                            })
                            .collect::<Result<_, String>>(
                            )?,
                    },
                    DecisionType::End {
                        action,
                    } => {
                        DecisionType::End {
                            action,
                        }
                    }
                };
                LogEntry::Decision(Decision {
                    controller,
                    decision_type: Identified {
                        id: decision_type.id,
                        data,
                        reasoning: decision_type.reasoning,
                    },
                    invocation,
                    metadata,
                })
            }
            EntryForm::Outcome(outcome) => {
                LogEntry::Outcome(self.outcome(outcome)?)
            }
            EntryForm::PreAction {
                id,
                action,
                optional,
            } => {
                LogEntry::PreAction {
                    id,
                    action: action.decode(self.tools)?,
                    optional,
                }
            }
            EntryForm::PostAction {
                id,
                action,
                when,
            } => {
                LogEntry::PostAction {
                    id,
                    action: action.decode(self.tools)?,
                    when,
                }
            }
        })
    }

    fn outcome(
        &mut self,
        OutcomeForm {
            action_id,
            status,
        }: OutcomeForm,
    ) -> Result<Outcome, String> {
        let status = match status {
            StatusForm::Progressing {
                progress,
            } => {
                OutcomeStatus::Progressing {
                    progress: progress
                        .map(|progress| {
                            let tool =
                                self.tool_of(&action_id)?;
                            self.tools.decode(
                                &tool,
                                ToolData::Progress,
                                progress,
                            )
                        })
                        .transpose()?,
                }
            }
            StatusForm::Done(
                ConclusionForm::Finished {
                    result,
                },
            ) => {
                OutcomeStatus::Done(Conclusion::Finished {
                    result: self
                        .result(&action_id, result)?,
                })
            }
            StatusForm::Done(ConclusionForm::Failed {
                error,
                log,
            }) => {
                OutcomeStatus::Done(Conclusion::Failed {
                    error,
                    log: log
                        .map(|log| self.log(log))
                        .transpose()?,
                })
            }
            StatusForm::Done(
                ConclusionForm::Cancelled {
                    by,
                },
            ) => {
                OutcomeStatus::Done(Conclusion::Cancelled {
                    by,
                })
            }
        };
        Ok(Outcome {
            action_id,
            status,
        })
    }

    fn result(
        &mut self,
        action: &Uuid,
        result: Value,
    ) -> Result<ActionResult, String> {
        #[derive(Deserialize)]
        struct Invoked {
            decision: Uuid,
            #[serde(default)]
            actions:  Vec<Uuid>,
        }

        Ok(match self.actions.0.get(action).cloned() {
            Some(Started::Tool(tool)) => {
                ActionResult::Tool(self.tools.decode(
                    &tool,
                    ToolData::Output,
                    result,
                )?)
            }
            Some(Started::Task) => {
                ActionResult::Task {
                    log: self.log(result)?,
                }
            }
            Some(Started::Invoke) => {
                let Invoked {
                    decision,
                    actions,
                } = serde_json::from_value(result).map_err(
                    |error| {
                        format!(
                            "The result of the invocation {action} is not one: {error}"
                        )
                    },
                )?;
                ActionResult::Invoked {
                    decision,
                    actions,
                }
            }
            Some(Started::Other) | None
                if result.is_null() =>
            {
                ActionResult::None
            }
            Some(Started::Other) | None => {
                return Err(format!(
                    "The action {action} finished with a result, but it is not in the log, or is not one that \
                     has a result."
                ));
            }
        })
    }

    /// A subtask's log, from an array of entries.
    fn log(
        &mut self,
        log: Value,
    ) -> Result<Vec<LogEntry>, String> {
        let entries: Vec<EntryForm> =
            serde_json::from_value(log).map_err(|error| {
                format!("A subtask's log is not one: {error}")
            })?;
        self.entries(entries)
    }

    fn tool_of(
        &self,
        action: &Uuid,
    ) -> Result<String, String> {
        self.actions
            .tool(action)
            .map(String::from)
            .ok_or_else(|| {
                format!(
                    "The action {action} reported progress, but runs no tool in the log."
                )
            })
    }
}

/// Traces each entry logged on a run, in its JSON form, as
/// an event at `info` with the target
/// [`TRACE_TARGET`](crate::core::log::TRACE_TARGET) and the
/// entry in its `entry` field. The runner tells it of each
/// entry in the span of the task it is logged on, so the
/// event is traced under that span.
pub struct Tracer<E>(Mutex<LogEncoder<E>>);

impl<E: ToolEncoder<Value>> Tracer<E> {
    /// For a run of a task whose log starts as `log`, with
    /// tool data written by `tools`.
    pub fn new(
        tools: E,
        log: &[LogEntry],
    ) -> Self {
        Tracer(Mutex::new(LogEncoder::new(tools, log)))
    }
}

impl<E: ToolEncoder<Value> + Send> Observer for Tracer<E> {
    fn logged(
        &self,
        _task: Uuid,
        entry: &LogEntry,
    ) {
        let mut log = self.0.lock().unwrap();
        log.note(entry);
        let written = log
            .entry(entry)
            .and_then(|entry| {
                serde_json::to_string(&entry)
                    .map_err(|error| error.to_string())
            })
            .unwrap_or_else(|error| {
                format!("<not written: {error}>")
            });
        tracing::info!(
            target: crate::core::log::TRACE_TARGET,
            entry = %written,
        );
    }
}
