use std::sync::Arc;

use uuid::Uuid;

use crate::core::log::LogEntry;

pub trait Observer: Send + Sync {
    /// `by` is `None` for the task that was run.
    fn task_started(
        &self,
        _task: Uuid,
        _name: &str,
        _by: Option<StartedBy>,
    ) {
    }

    /// Also called if the task was dropped before its end.
    fn task_ended(
        &self,
        _task: Uuid,
    ) {
    }

    fn decision_started(
        &self,
        _task: Uuid,
        _controller: &str,
    ) {
    }

    /// The controller's decision, if it made one, was
    /// logged before this.
    fn decision_ended(
        &self,
        _task: Uuid,
        _controller: &str,
    ) {
    }

    fn logged(
        &self,
        task: Uuid,
        entry: &LogEntry,
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StartedBy {
    pub task:   Uuid,
    pub action: Uuid,
}

/// Several observers as one: each is told of everything, in
/// order.
pub struct Observers(pub Vec<Arc<dyn Observer>>);

impl Observer for Observers {
    fn task_started(
        &self,
        task: Uuid,
        name: &str,
        by: Option<StartedBy>,
    ) {
        for observer in &self.0 {
            observer.task_started(task, name, by);
        }
    }

    fn task_ended(
        &self,
        task: Uuid,
    ) {
        for observer in &self.0 {
            observer.task_ended(task);
        }
    }

    fn decision_started(
        &self,
        task: Uuid,
        controller: &str,
    ) {
        for observer in &self.0 {
            observer.decision_started(task, controller);
        }
    }

    fn decision_ended(
        &self,
        task: Uuid,
        controller: &str,
    ) {
        for observer in &self.0 {
            observer.decision_ended(task, controller);
        }
    }

    fn logged(
        &self,
        task: Uuid,
        entry: &LogEntry,
    ) {
        for observer in &self.0 {
            observer.logged(task, entry);
        }
    }
}

/// Tells the observer that something is over, even if the
/// future that holds it is dropped before it completes.
pub(super) struct TellOnDrop(
    pub(super) Option<Box<dyn FnOnce() + Send>>,
);

impl Drop for TellOnDrop {
    fn drop(&mut self) {
        if let Some(tell) = self.0.take() {
            tell();
        }
    }
}
