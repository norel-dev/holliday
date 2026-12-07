use std::{
    collections::HashMap,
    fmt::{self, Write as _},
    sync::{
        Arc,
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

use tokio::sync::mpsc::{
    UnboundedReceiver,
    UnboundedSender,
    unbounded_channel,
};
use tracing::{
    Level,
    Subscriber,
    field::{Field, Visit},
    span::{Attributes, Id},
};
use tracing_subscriber::{
    Layer,
    filter::Targets,
    layer::Context,
    registry::LookupSpan,
};
use uuid::Uuid;

use super::event::{Event, EventKind, TaskId};
use crate::{
    core::log::{
        DECIDE_SPAN,
        LogEntry,
        TASK_SPAN,
        TRACE_TARGET,
    },
    runner::Observer,
};

/// A tracing layer that turns the spans the runner traces
/// into [`Event`]s, and sends them to whoever watches the
/// run. The entries logged on the run come from its
/// [`WatchLayer::observer`], which the runner tells of
/// them. Sending never waits, so a watcher that falls
/// behind does not hold the run up.
///
/// It needs to see what [`WatchLayer::filter`] lets
/// through.
pub struct WatchLayer {
    shared: Arc<Shared>,
}

/// What the layer and its observer share.
struct Shared {
    events:    UnboundedSender<Event>,
    next_task: AtomicU64,
    /// The task each running task's `key` is.
    keys:      Mutex<HashMap<Uuid, TaskId>>,
}

impl Shared {
    fn send(
        &self,
        kind: EventKind,
    ) {
        // Nobody watches any more: there is no one to tell.
        let _ = self.events.send(Event {
            at: Instant::now(),
            kind,
        });
    }
}

impl WatchLayer {
    /// The layer, and where its events arrive.
    pub fn new() -> (Self, UnboundedReceiver<Event>) {
        let (events, received) = unbounded_channel();
        (
            WatchLayer {
                shared: Arc::new(Shared {
                    events,
                    next_task: AtomicU64::new(0),
                    keys: Mutex::new(HashMap::new()),
                }),
            },
            received,
        )
    }

    /// The observer to give the runner, which sends what is
    /// logged on the run where the layer's events go: after
    /// the start of the task it is logged on, and before
    /// the end of the decision it is logged by, as it is
    /// told of it as it is logged.
    pub fn observer(&self) -> Arc<dyn Observer> {
        Arc::new(WatchObserver(self.shared.clone()))
    }

    /// What the layer needs to see: the spans the runner
    /// traces, and warnings from anywhere.
    pub fn filter() -> Targets {
        Targets::new()
            .with_target(TRACE_TARGET, Level::INFO)
            .with_default(Level::WARN)
    }

    fn send(
        &self,
        kind: EventKind,
    ) {
        self.shared.send(kind);
    }
}

/// Sends each entry logged on the run as an [`Event`].
struct WatchObserver(Arc<Shared>);

impl Observer for WatchObserver {
    fn logged(
        &self,
        task: Uuid,
        entry: &LogEntry,
    ) {
        let task =
            self.0.keys.lock().unwrap().get(&task).copied();
        // A task whose span the layer did not see is not
        // watched.
        if let Some(task) = task {
            self.0.send(EventKind::Logged {
                task,
                entry: Box::new(entry.clone()),
            });
        }
    }
}

/// What the layer keeps on the span of a task.
struct TaskSpan(TaskId);

/// What the layer keeps on the span of a controller
/// deciding.
struct DecideSpan {
    task:       TaskId,
    controller: String,
}

impl<S> Layer<S> for WatchLayer
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_new_span(
        &self,
        attributes: &Attributes<'_>,
        id: &Id,
        ctx: Context<'_, S>,
    ) {
        let metadata = attributes.metadata();
        if metadata.target() != TRACE_TARGET {
            return;
        }
        let Some(span) = ctx.span(id) else {
            return;
        };
        let mut fields = Fields::default();
        attributes.record(&mut fields);
        // The nearest task above this span: the task it is
        // in.
        let parent =
            span.scope().skip(1).find_map(|above| {
                above
                    .extensions()
                    .get::<TaskSpan>()
                    .map(|task| task.0)
            });
        match metadata.name() {
            TASK_SPAN => {
                let task = TaskId(
                    self.shared
                        .next_task
                        .fetch_add(1, Ordering::Relaxed),
                );
                if let Some(key) =
                    fields.take("key").and_then(|key| {
                        key.parse::<Uuid>().ok()
                    })
                {
                    self.shared
                        .keys
                        .lock()
                        .unwrap()
                        .insert(key, task);
                }
                span.extensions_mut()
                    .insert(TaskSpan(task));
                let action = fields
                    .take("action")
                    .and_then(|action| {
                        action.parse::<Uuid>().ok()
                    });
                let name =
                    fields.take("name").unwrap_or_default();
                self.send(EventKind::TaskStarted {
                    task,
                    name,
                    parent,
                    action,
                });
            }
            DECIDE_SPAN => {
                let Some(task) = parent else {
                    return;
                };
                let controller = fields
                    .take("controller")
                    .unwrap_or_default();
                span.extensions_mut().insert(DecideSpan {
                    task,
                    controller: controller.clone(),
                });
                self.send(EventKind::DecideStarted {
                    task,
                    controller,
                });
            }
            _ => {}
        }
    }

    fn on_close(
        &self,
        id: Id,
        ctx: Context<'_, S>,
    ) {
        let Some(span) = ctx.span(&id) else {
            return;
        };
        let extensions = span.extensions();
        if let Some(DecideSpan {
            task,
            controller,
        }) = extensions.get::<DecideSpan>()
        {
            self.send(EventKind::DecideEnded {
                task:       *task,
                controller: controller.clone(),
            });
        } else if let Some(TaskSpan(task)) =
            extensions.get::<TaskSpan>()
        {
            self.send(EventKind::TaskEnded {
                task: *task,
            });
        }
    }

    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        ctx: Context<'_, S>,
    ) {
        let metadata = event.metadata();
        let task =
            ctx.event_scope(event).and_then(|mut scope| {
                scope.find_map(|span| {
                    span.extensions()
                        .get::<TaskSpan>()
                        .map(|task| task.0)
                })
            });
        let mut fields = Fields::default();
        event.record(&mut fields);
        if *metadata.level() <= Level::WARN {
            self.send(EventKind::Warning {
                task,
                message: fields.message(),
            });
        }
    }
}

/// The fields of a span or event, as text, in the order
/// they were recorded.
#[derive(Default)]
struct Fields(Vec<(&'static str, String)>);

impl Fields {
    fn take(
        &mut self,
        name: &str,
    ) -> Option<String> {
        let at = self
            .0
            .iter()
            .position(|(field, _)| *field == name)?;
        Some(self.0.remove(at).1)
    }

    /// The `message`, followed by the other fields as
    /// `name=value`.
    fn message(mut self) -> String {
        let mut message =
            self.take("message").unwrap_or_default();
        for (name, value) in self.0 {
            let _ = write!(
                message,
                "{}{name}={value}",
                if message.is_empty() {
                    ""
                } else {
                    " "
                }
            );
        }
        message
    }
}

impl Visit for Fields {
    fn record_str(
        &mut self,
        field: &Field,
        value: &str,
    ) {
        self.0.push((field.name(), value.to_string()));
    }

    fn record_debug(
        &mut self,
        field: &Field,
        value: &dyn fmt::Debug,
    ) {
        // A field traced with `%` is a display value, whose
        // Debug is its Display.
        self.0.push((field.name(), format!("{value:?}")));
    }
}
