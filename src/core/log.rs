use std::collections::{BTreeSet, HashMap, HashSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::core::{
    action::{ContinueActionType, EndActionType, Ending},
    decision::{Decision, DecisionType, Identified},
    outcome::Outcome,
};

/// One thing that happened on a task.
#[derive(Debug, Clone)]
pub enum LogEntry {
    /// A controller decided something.
    Decision(Decision),
    /// An action made progress or ended.
    Outcome(Outcome),
    /// The task started one of its pre actions. No
    /// controller decided on it: the task says to run it.
    /// Its outcomes refer to it by `id`. `optional` is
    /// whether the task goes on if it fails.
    PreAction {
        id:       Uuid,
        action:   ContinueActionType,
        optional: bool,
    },
    /// The task started one of its post actions, as it
    /// started `PreAction`s. `when` is the endings it runs
    /// at, left out if it runs at every one.
    PostAction {
        id:     Uuid,
        action: ContinueActionType,
        when:   Option<Vec<Ending>>,
    },
}

impl LogEntry {
    /// The ids of the actions this entry starts: those of a
    /// decision, or the pre or post action it is.
    pub fn started(&self) -> Vec<Uuid> {
        match self {
            LogEntry::Decision(decision) => {
                match &decision.decision_type.data {
                    DecisionType::Continue {
                        actions,
                        ..
                    } => {
                        actions
                            .iter()
                            .map(|action| action.id)
                            .collect()
                    }
                    DecisionType::End {
                        ..
                    } => Vec::new(),
                }
            }
            LogEntry::PreAction {
                id,
                ..
            }
            | LogEntry::PostAction {
                id,
                ..
            } => vec![*id],
            LogEntry::Outcome(_) => Vec::new(),
        }
    }

    /// Whether this is a decision that ended a standing
    /// controller's part in the task. That of an invoked
    /// controller only answered its invocation.
    pub fn ends(&self) -> bool {
        matches!(
            self,
            LogEntry::Decision(Decision {
                decision_type: Identified {
                    data: DecisionType::End { .. },
                    ..
                },
                invocation: None,
                ..
            })
        )
    }

    /// Whether this is a decision by which a standing
    /// controller rejected the task. An invoked controller
    /// that rejects only fails its invocation.
    pub fn rejects(&self) -> bool {
        matches!(
            self,
            LogEntry::Decision(Decision {
                decision_type: Identified {
                    data: DecisionType::End {
                        action: Identified {
                            data: EndActionType::Reject,
                            ..
                        },
                    },
                    ..
                },
                invocation: None,
                ..
            })
        )
    }

    /// The part of the log this entry is in, unless it is
    /// an outcome, which is in the part of the action it is
    /// an outcome of.
    fn part(&self) -> Option<HistoryPart> {
        match self {
            LogEntry::PreAction {
                ..
            } => Some(HistoryPart::PreActions),
            LogEntry::Decision(_) if self.ends() => {
                Some(HistoryPart::Reports)
            }
            LogEntry::Decision(_) => {
                Some(HistoryPart::Decisions)
            }
            LogEntry::PostAction {
                ..
            } => Some(HistoryPart::PostActions),
            LogEntry::Outcome(_) => None,
        }
    }
}

/// A part of a task's log, which a subtask can inherit.
/// Each entry is in one part: an outcome is in the part of
/// the action it is an outcome of.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    JsonSchema,
)]
pub enum HistoryPart {
    /// The task's pre actions, with their outcomes.
    PreActions,
    /// What its controllers decided on before they ended
    /// it, with the outcomes of the actions they started:
    /// the tools they ran, the subtasks they started, their
    /// messages, waits, cancels and invocations, and the
    /// answers of the controllers they invoked.
    Decisions,
    /// The decisions that ended it, one from each standing
    /// controller that did, with who made it and its
    /// reasoning, which is what it reports.
    Reports,
    /// Its post actions, with their outcomes.
    PostActions,
}

impl HistoryPart {
    /// Every part, in the order they come in a run: all of
    /// a log.
    pub const ALL: [HistoryPart; 4] = [
        HistoryPart::PreActions,
        HistoryPart::Decisions,
        HistoryPart::Reports,
        HistoryPart::PostActions,
    ];
}

/// The target of the spans the runner traces each task and
/// each decision under. The runner does not trace log
/// entries itself: whoever watches a run is told of them as
/// the runner's observer (see `runner::Observer`), and
/// `serial::log::Tracer` is one that traces each entry
/// under this target, in the span of its task, with the
/// entry as JSON in its `entry` field.
pub const TRACE_TARGET: &str = "holliday::log";

/// The name of the span each task runs in, at `info` with
/// the target [`TRACE_TARGET`]. Its `name` field is the
/// task's name. A subtask's is inside the span of the task
/// that started it, with the id of the action that started
/// it in its `action` field.
pub const TASK_SPAN: &str = "task";

/// The name of the span a controller decides in, at `info`
/// with the target [`TRACE_TARGET`], inside the span of the
/// task it decides on. Its `controller` field is the
/// controller's name. It opens as the controller
/// is asked to decide, and closes once its decision is
/// logged, or once it failed or was stopped. So a decision
/// is traced before the span it was made in closes, and a
/// controller whose span closes with no decision of
/// its traced while it was open made none. The decision is
/// traced under the task's span, not this one.
pub const DECIDE_SPAN: &str = "decide";

/// Everything that happened on a task, in the order it
/// happened.
///
/// The log is append-only: entries are never changed or
/// removed, so an action's progress is a series of entries
/// rather than one that is updated. Anyone may read it;
/// only the crate (the runner) appends to it.
#[derive(Debug, Clone, Default)]
pub struct Log {
    pub entries: Vec<LogEntry>,
}

impl Log {
    /// The entries of the log that are in `parts`, in the
    /// order they are in it. An outcome of an action that
    /// is not in the log is in no part, so it is kept only
    /// when every part is.
    pub fn only(
        &self,
        parts: &BTreeSet<HistoryPart>,
    ) -> Log {
        let everything = HistoryPart::ALL
            .iter()
            .all(|part| parts.contains(part));
        // The part of each action started so far, which its
        // outcomes are in.
        let mut started: HashMap<Uuid, HistoryPart> =
            HashMap::new();
        let mut entries = Vec::new();
        for entry in &self.entries {
            let part = match entry {
                LogEntry::Outcome(outcome) => {
                    started.get(&outcome.action_id).copied()
                }
                entry => entry.part(),
            };
            if let Some(part) = part {
                started.extend(
                    entry
                        .started()
                        .into_iter()
                        .map(|id| (id, part)),
                );
            }
            if part.map_or(everything, |part| {
                parts.contains(&part)
            }) {
                entries.push(entry.clone());
            }
        }
        Log {
            entries,
        }
    }

    /// The log as a controller is shown it, where each of
    /// `segregated`, which it is not one of, keeps its
    /// actions from it but for its messages (see
    /// [`Decision::shared`]). Of a decision of theirs it is
    /// shown the messages alone, and nothing of one with
    /// none, such as one that ends. Nor is it shown the
    /// outcomes of the actions it is not shown. Everything
    /// else is as it is. Whether an entry is shown hangs on
    /// it and the entries before it alone, so that the log
    /// as shown only grows as the log does.
    pub(crate) fn without(
        &self,
        segregated: &HashSet<&str>,
    ) -> Log {
        let mut unshared = HashSet::new();
        let entries = self
            .entries
            .iter()
            .filter_map(|entry| {
                match entry {
                    LogEntry::Decision(decision)
                        if segregated.contains(
                            decision.controller.as_str(),
                        ) =>
                    {
                        unshared
                            .extend(decision.unshared());
                        decision
                            .shared()
                            .map(LogEntry::Decision)
                    }
                    LogEntry::Outcome(outcome)
                        if unshared.contains(
                            &outcome.action_id,
                        ) =>
                    {
                        None
                    }
                    entry => Some(entry.clone()),
                }
            })
            .collect();
        Log {
            entries,
        }
    }

    /// Appends `entry`.
    pub(crate) fn append(
        &mut self,
        entry: LogEntry,
    ) {
        self.entries.push(entry);
    }
}
