use std::{
    collections::HashMap,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

use tokio::sync::mpsc::UnboundedSender;
use uuid::Uuid;

use super::event::{Event, EventKind, TaskId};
use crate::{
    core::log::LogEntry,
    runner::{Observer, StartedBy},
};

pub(super) struct TuiObserver {
    events:    UnboundedSender<Event>,
    next_task: AtomicU64,
    keys:      Mutex<HashMap<Uuid, TaskId>>,
}

impl TuiObserver {
    pub(super) fn new(
        events: UnboundedSender<Event>
    ) -> Self {
        TuiObserver {
            events,
            next_task: AtomicU64::new(0),
            keys: Mutex::new(HashMap::new()),
        }
    }

    pub(super) fn send(
        &self,
        kind: EventKind,
    ) {
        let _ = self.events.send(Event {
            at: Instant::now(),
            kind,
        });
    }

    pub(super) fn task(
        &self,
        key: Uuid,
    ) -> Option<TaskId> {
        self.keys.lock().unwrap().get(&key).copied()
    }
}

impl Observer for TuiObserver {
    fn task_started(
        &self,
        key: Uuid,
        name: &str,
        by: Option<StartedBy>,
    ) {
        let task = TaskId(
            self.next_task.fetch_add(1, Ordering::Relaxed),
        );
        self.keys.lock().unwrap().insert(key, task);
        self.send(EventKind::TaskStarted {
            task,
            name: name.to_string(),
            parent: by.and_then(|by| self.task(by.task)),
            action: by.map(|by| by.action),
        });
    }

    fn task_ended(
        &self,
        key: Uuid,
    ) {
        if let Some(task) = self.task(key) {
            self.send(EventKind::TaskEnded {
                task,
            });
        }
    }

    fn decision_started(
        &self,
        key: Uuid,
        controller: &str,
    ) {
        if let Some(task) = self.task(key) {
            self.send(EventKind::DecideStarted {
                task,
                controller: controller.to_string(),
            });
        }
    }

    fn decision_ended(
        &self,
        key: Uuid,
        controller: &str,
    ) {
        if let Some(task) = self.task(key) {
            self.send(EventKind::DecideEnded {
                task,
                controller: controller.to_string(),
            });
        }
    }

    fn logged(
        &self,
        key: Uuid,
        entry: &LogEntry,
    ) {
        if let Some(task) = self.task(key) {
            self.send(EventKind::Logged {
                task,
                entry: Box::new(entry.clone()),
            });
        }
    }
}
