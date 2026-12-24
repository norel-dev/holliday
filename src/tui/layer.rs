use std::{
    fmt::{self, Write as _},
    sync::Arc,
};

use tokio::sync::mpsc::{
    UnboundedReceiver,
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

use super::{
    app,
    event::{Event, EventKind},
    tuiobserver::TuiObserver,
};
use crate::{
    core::log::{TASK_SPAN, TRACE_TARGET},
    runner::Observer,
};

/// It needs to see what [`TuiLayer::filter`] lets through.
pub struct TuiLayer(Arc<TuiObserver>);

impl TuiLayer {
    /// The layer, and where its events arrive.
    pub fn new() -> (Self, UnboundedReceiver<Event>) {
        let (events, received) = unbounded_channel();
        (
            TuiLayer(Arc::new(TuiObserver::new(events))),
            received,
        )
    }

    pub fn observer(&self) -> Arc<dyn Observer> {
        self.0.clone()
    }

    pub fn filter() -> Targets {
        Targets::new()
            .with_target(TRACE_TARGET, Level::INFO)
            .with_default(Level::WARN)
    }
}

struct TaskKey(Uuid);

impl<S> Layer<S> for TuiLayer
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
        if metadata.target() != TRACE_TARGET
            || metadata.name() != TASK_SPAN
        {
            return;
        }
        let Some(span) = ctx.span(id) else {
            return;
        };
        let mut fields = Fields::default();
        attributes.record(&mut fields);
        if let Some(key) = fields
            .take("key")
            .and_then(|key| key.parse::<Uuid>().ok())
        {
            span.extensions_mut().insert(TaskKey(key));
        }
    }

    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        ctx: Context<'_, S>,
    ) {
        if *event.metadata().level() > Level::WARN {
            return;
        }
        let task = ctx
            .event_scope(event)
            .and_then(|mut scope| {
                scope.find_map(|span| {
                    span.extensions()
                        .get::<TaskKey>()
                        .map(|key| key.0)
                })
            })
            .and_then(|key| self.0.task(key));
        let mut fields = Fields::default();
        event.record(&mut fields);
        let message = fields.message();
        self.0.send(EventKind::Warning {
            task,
            message: message.clone(),
        });
        app::write_warning(message);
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
