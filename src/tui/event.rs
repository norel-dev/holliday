use std::time::Instant;

use uuid::Uuid;

use crate::core::log::LogEntry;

/// A task of the run, as the watcher numbers them: in the
/// order they start, from 0 for the task that was run. No
/// two tasks of a run share one.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
pub struct TaskId(pub u64);

/// Something that happened on the run, and when the watcher
/// heard of it.
#[derive(Debug, Clone)]
pub struct Event {
    pub at:   Instant,
    pub kind: EventKind,
}

/// What happened. This is all a watcher is told of a run:
/// the spans the runner traces (see
/// [`crate::core::log::TRACE_TARGET`]) and the entries its
/// observer is told of (see [`crate::runner::Observer`]).
#[derive(Debug, Clone)]
pub enum EventKind {
    /// A task started: the task that was run, or a subtask
    /// that the action `action` of the task `parent`
    /// started.
    TaskStarted {
        task:   TaskId,
        name:   String,
        parent: Option<TaskId>,
        action: Option<Uuid>,
    },
    /// `entry` was logged on the task.
    Logged {
        task:  TaskId,
        entry: Box<LogEntry>,
    },
    /// The controller began to decide on the task.
    DecideStarted {
        task:       TaskId,
        controller: String,
    },
    /// The controller is done deciding on the task: its
    /// decision, if it made one, was logged before this.
    DecideEnded {
        task:       TaskId,
        controller: String,
    },
    /// The task is over, its post actions included.
    TaskEnded {
        task: TaskId,
    },
    /// Something was traced at warning or above, in the
    /// task `task` if it was traced in one.
    Warning {
        task:    Option<TaskId>,
        message: String,
    },
}
