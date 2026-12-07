//! What a run traced by `serial::log::Tracer` traces: every
//! entry logged on every task, under the span of the task
//! it was logged on, whether or not the log it is in is
//! returned.

mod common;

use std::{
    io::Write,
    sync::{Arc, Mutex},
};

use common::*;
use holliday::{
    core::{log::TRACE_TARGET, task::TaskSettings},
    serial::log::Tracer,
};
use serde_json::{Value, json};

/// Where the traces of a test are written.
#[derive(Clone, Default)]
struct Written(Arc<Mutex<Vec<u8>>>);

impl Write for Written {
    fn write(
        &mut self,
        bytes: &[u8],
    ) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
}

/// One traced log entry: the spans it was traced in, as the
/// CLI shows them, and the entry.
struct Traced {
    spans: String,
    entry: Value,
}

/// The log entries traced in `written`.
fn traced(written: &Written) -> Vec<Traced> {
    let text = String::from_utf8(
        written.0.lock().unwrap().clone(),
    )
    .unwrap();
    text.lines()
        .filter_map(|line| {
            let (before, entry) =
                line.split_once(" entry=")?;
            let (spans, _) = before
                .trim_start()
                .trim_start_matches("INFO ")
                .split_once(&format!(" {TRACE_TARGET}:"))?;
            Some(Traced {
                spans: spans
                    .trim()
                    .trim_end_matches(':')
                    .to_string(),
                entry: serde_json::from_str(entry).unwrap(),
            })
        })
        .collect()
}

#[tokio::test]
async fn the_log_of_a_subtask_that_does_not_return_it_is_still_traced()
 {
    let written = Written::default();
    let writer = written.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .without_time()
        .with_env_filter(TRACE_TARGET)
        .finish();
    let _traced =
        tracing::subscriber::set_default(subscriber);

    let (main, _) = scripted(|step, task, _| {
        Ok(match (task.name.as_str(), step) {
            ("test", 1) => {
                go(vec![subtask(
                    "child",
                    TaskSettings {
                        return_log: false,
                        ..settings(&["echo"])
                    },
                )])
            }
            ("child", 1) => {
                go(vec![tool_action(
                    "echo",
                    json!("worked"),
                )])
            }
            _ => end(),
        })
    });
    let runner = runner(
        [("main", main)],
        [("echo", erased(Echo::default()))],
    );
    let runner = Arc::new(
        Arc::into_inner(runner).unwrap().observed_by(
            Arc::new(Tracer::new(TestValues, &[])),
        ),
    );

    let log = run(runner, task(&["main"], &["echo"]))
        .await
        .unwrap();

    // The task that started the subtask got only the
    // decision that ended it ...
    assert_eq!(
        subtask_log(&log, decided(&log)[0]).len(),
        1
    );
    // ... but the run traced all of the subtask's log,
    // under its span.
    let traced = traced(&written);
    let in_child: Vec<&Value> = traced
        .iter()
        .filter(|traced| {
            traced.spans.starts_with("task{name=test key=")
                && traced
                    .spans
                    .contains("}:task{name=child action=")
        })
        .map(|traced| &traced.entry)
        .collect();
    let worked = in_child
        .iter()
        .any(|entry| entry["Outcome"]["status"]["Done"]["Finished"]["result"] == json!("worked"));
    assert!(
        worked,
        "the tool's result should be traced: {in_child:?}"
    );
    let decided_with_metadata =
        in_child.iter().any(|entry| {
            entry["Decision"]["controller"] == json!("main")
                && entry["Decision"]["metadata"] == json!(1)
        });
    assert!(
        decided_with_metadata,
        "the decisions should be traced with their metadata: {in_child:?}"
    );
    // And the task's own log under its own span, entry for
    // entry.
    let in_test = traced
        .iter()
        .filter(|traced| {
            traced.spans.starts_with("task{name=test key=")
                && !traced.spans.contains("}:")
        })
        .count();
    assert_eq!(in_test, log.len());
}
