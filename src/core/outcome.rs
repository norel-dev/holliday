//! What became of an action.

use uuid::Uuid;

use crate::core::{log::LogEntry, tool::ToolValue};

/// The outcome of an action.
#[derive(Debug, Clone)]
pub struct Outcome {
    /// The id of the action this outcome belongs to: the
    /// `Reasoned::id` of one a controller decided on, or
    /// the `id` of a pre or post action.
    pub action_id: Uuid,
    pub status:    OutcomeStatus,
}

#[derive(Debug, Clone)]
pub enum OutcomeStatus {
    /// The action is still going, with what it has to show
    /// so far if anything: a tool's own progress.
    Progressing {
        progress: Option<ToolValue>,
    },
    /// The action is over and will record nothing further.
    Done(Conclusion),
}

/// How an action ended.
#[derive(Debug, Clone)]
pub enum Conclusion {
    Finished {
        result: ActionResult,
    },
    Failed {
        error: String,
        log:   Option<Vec<LogEntry>>,
    },
    Cancelled {
        by: Uuid,
    },
}

/// The results of an action
#[derive(Debug, Clone)]
pub enum ActionResult {
    Tool(ToolValue),
    Task {
        log: Vec<LogEntry>,
    },
    Invoked {
        decision: Uuid,
        actions:  Vec<Uuid>,
    },
    None,
}

impl From<Result<ActionResult, String>> for Conclusion {
    fn from(result: Result<ActionResult, String>) -> Self {
        match result {
            Ok(result) => {
                Conclusion::Finished {
                    result,
                }
            }
            Err(error) => {
                Conclusion::Failed {
                    error,
                    log: None,
                }
            }
        }
    }
}
