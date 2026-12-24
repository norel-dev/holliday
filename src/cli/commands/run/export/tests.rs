use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use holliday::{
    core::{
        action::{Ending, WaitUntil},
        log::LogEntry,
        task::{Participant, Task, TaskSettings},
    },
    runner::{RunError, Runner},
};
use indexmap::IndexMap;
use serde_json::{Value, json};

use self::common::{
    api::{Answer, ok, serve},
    *,
};
use super::{
    EventKind,
    ExportObserver,
    Exporter,
    RunEvent,
    Stage,
    Status,
    csv::CsvExporter,
    json::JsonExporter,
    webhook::WebhookExporter,
};

#[path = "../../../../../tests/common/mod.rs"]
mod common;

/// Keeps the events it is given.
#[derive(Clone, Default)]
struct Kept(Arc<Mutex<Vec<RunEvent>>>);

#[async_trait]
impl Exporter for Kept {
    fn name(&self) -> String { String::from("the test") }

    async fn export(
        &mut self,
        event: &RunEvent,
    ) -> Result<(), String> {
        self.0.lock().unwrap().push(event.clone());
        Ok(())
    }
}

struct Broken;

#[async_trait]
impl Exporter for Broken {
    fn name(&self) -> String { String::from("the test") }

    async fn export(
        &mut self,
        _event: &RunEvent,
    ) -> Result<(), String> {
        Err(String::from("the disk is full"))
    }
}

fn observer(
    exporters: Vec<Box<dyn Exporter>>
) -> Arc<ExportObserver<TestValues>> {
    Arc::new(ExportObserver::start(
        exporters,
        "test",
        json!({ "goal": "a, \"b\"" }),
        Some(json!({ "ticket": "ABC-12" })),
        TestValues,
    ))
}

const TIMEOUT: Duration = Duration::from_secs(30);

async fn export(
    runner: Arc<Runner>,
    task: Task,
    exporters: Vec<Box<dyn Exporter>>,
) -> Result<Vec<LogEntry>, RunError> {
    let observer = observer(exporters);
    let runner = Arc::into_inner(runner)
        .unwrap()
        .observed_by(observer.clone());
    let run = Arc::new(runner).run(task);
    let ended = tokio::time::timeout(
        TIMEOUT,
        observer.clone().follow(run),
    )
    .await
    .expect("the run should end");
    observer.finish().await.unwrap();
    ended
}

async fn events_of(
    runner: Arc<Runner>,
    task: Task,
) -> (Vec<RunEvent>, Result<Vec<LogEntry>, RunError>) {
    let kept = Kept::default();
    let ended =
        export(runner, task, vec![Box::new(kept.clone())])
            .await;
    let events = kept.0.lock().unwrap().clone();
    (events, ended)
}

fn pair(
    events: &[RunEvent],
    is: impl Fn(&RunEvent) -> bool,
) -> (&RunEvent, &RunEvent) {
    let found: Vec<&RunEvent> = events
        .iter()
        .filter(|event| {
            matches!(
                event.event,
                EventKind::ActionStarted
                    | EventKind::ActionEnded
            ) && is(event)
        })
        .collect();
    let [start, end] = found[..] else {
        panic!("expected two events: {found:#?}");
    };
    assert_eq!(start.action_id, end.action_id);
    assert_eq!(start.event, EventKind::ActionStarted);
    assert_eq!(end.event, EventKind::ActionEnded);
    assert_eq!(start.status, Some(Status::Running));
    assert_eq!(start.ended_at, None);
    assert_eq!(start.output, None);
    assert_eq!(start.error, None);
    assert_ne!(end.status, Some(Status::Running));
    assert!(end.ended_at >= end.started_at);
    // The end repeats all of the start.
    assert_eq!(end.started_at, start.started_at);
    assert_eq!(end.input, start.input);
    assert_eq!(end.reasoning, start.reasoning);
    assert_eq!(end.metadata, start.metadata);
    assert_eq!(end.decision_id, start.decision_id);
    assert_eq!(
        end.parent_action_id,
        start.parent_action_id
    );
    (start, end)
}

#[tokio::test]
async fn each_action_of_a_decision_has_an_event_as_it_starts_and_as_it_ends()
 {
    let (main, _) = scripted(|step, _, _| {
        Ok(match step {
            1 => {
                go(vec![
                    tool_action("echo", json!("a")),
                    tool_action("fails", json!("b")),
                ])
            }
            _ => end(),
        })
    });
    let runner = runner(
        [("main", main)],
        [
            ("echo", erased(Echo::default())),
            ("fails", erased(Fails)),
        ],
    );
    let (events, ended) = events_of(
        runner,
        task(&["main"], &["echo", "fails"]),
    )
    .await;
    ended.unwrap();

    let (_, echo) = pair(&events, |event| {
        event.tool.as_deref() == Some("echo")
    });
    assert_eq!(echo.status, Some(Status::Finished));
    assert_eq!(echo.action_type, Some("tool"));
    assert_eq!(echo.controller.as_deref(), Some("main"));
    assert_eq!(echo.input, Some(json!("a")));
    assert_eq!(echo.output, Some(json!("a")));
    assert_eq!(echo.metadata, Some(json!(1)));
    assert_eq!(echo.parent_action_id, Some(echo.run_id));
    assert_eq!(
        echo.reasoning.as_deref(),
        Some("The test says so.")
    );

    let (_, fails) = pair(&events, |event| {
        event.tool.as_deref() == Some("fails")
    });
    assert_eq!(fails.status, Some(Status::Failed));
    assert_eq!(fails.error.as_deref(), Some("it broke"));
    assert_eq!(fails.output, None);
    assert_eq!(fails.decision_id, echo.decision_id);

    // An end is over as it is decided.
    let ends: Vec<&RunEvent> = events
        .iter()
        .filter(|event| {
            event.action_type == Some("complete")
        })
        .collect();
    assert_eq!(ends.len(), 1);
    assert_eq!(ends[0].status, Some(Status::Finished));
    assert_eq!(ends[0].ended_at, ends[0].started_at);
}

#[tokio::test]
async fn the_actions_of_nested_subtasks_have_events_though_no_log_is_returned()
 {
    let quiet = || {
        TaskSettings {
            return_log: false,
            ..settings(&["echo"])
        }
    };
    let (main, _) = scripted(move |step, task, _| {
        Ok(match (task.name.as_str(), step) {
            ("test", 1) => {
                go(vec![subtask("child", quiet())])
            }
            ("child", 1) => {
                go(vec![subtask("grandchild", quiet())])
            }
            ("grandchild", 1) => {
                go(vec![tool_action("echo", json!("deep"))])
            }
            _ => end(),
        })
    });
    let runner = runner(
        [("main", main)],
        [("echo", erased(Echo::default()))],
    );
    let (events, ended) =
        events_of(runner, task(&["main"], &["echo"])).await;
    ended.unwrap();

    let (child, child_ended) = pair(&events, |event| {
        event.action_type == Some("task")
            && event.task_name == "test"
            && event.action_id != Some(event.run_id)
    });
    assert_eq!(
        child.input.as_ref().unwrap()["name"],
        "child"
    );
    assert_eq!(child.parent_action_id, Some(child.run_id));
    assert_eq!(child_ended.status, Some(Status::Finished));
    // Its log is not repeated in it.
    assert_eq!(child_ended.output, None);

    let (grandchild, _) = pair(&events, |event| {
        event.action_type == Some("task")
            && event.task_name == "child"
    });
    assert_eq!(
        grandchild.parent_action_id,
        child.action_id
    );
    let (echo, _) = pair(&events, |event| {
        event.tool.as_deref() == Some("echo")
    });
    assert_eq!(echo.task_name, "grandchild");
    assert_eq!(echo.run_name, "test");
    assert_eq!(echo.parent_action_id, grandchild.action_id);

    // Every event, however deep, carries the run's labels.
    assert!(!events.is_empty());
    for event in &events {
        assert_eq!(
            event.labels,
            Some(json!({ "ticket": "ABC-12" })),
            "{event:?}"
        );
    }
}

#[tokio::test]
async fn pre_and_post_actions_have_events_that_no_controller_decided_on()
 {
    let (main, _) = scripted(|_, _, _| Ok(end()));
    let runner = runner(
        [("main", main)],
        [("echo", erased(Echo::default()))],
    );
    let mut task = task(&["main"], &["echo"]);
    task.pre = vec![pre(tool("echo", json!("before")))];
    task.post = vec![post(tool("echo", json!("after")))];
    let (events, ended) = events_of(runner, task).await;
    ended.unwrap();

    for input in ["before", "after"] {
        let (_, event) = pair(&events, |event| {
            event.input == Some(json!(input))
        });
        assert_eq!(event.status, Some(Status::Finished));
        assert_eq!(event.output, Some(json!(input)));
        assert_eq!(event.controller, None);
        assert_eq!(event.decision_id, None);
        assert_eq!(event.reasoning, None);
        assert_eq!(event.metadata, None);
    }
}

#[tokio::test]
async fn a_subtask_that_is_rejected_is_told_from_one_that_fails()
 {
    let (main, _) = scripted(|step, task, _| {
        Ok(match (task.name.as_str(), step) {
            ("test", 1) => {
                go(vec![
                    subtask("rejected", settings(&[])),
                    reasoned(start_with(
                        "failed",
                        settings(&["fails"]),
                        vec![pre(tool("fails", json!(0)))],
                        Vec::new(),
                    )),
                ])
            }
            ("rejected", _) => reject(),
            // Until both subtasks are over.
            ("test", _)
                if decided(&task.log.entries)
                    .iter()
                    .any(|id| {
                        conclusion_of(
                            &task.log.entries,
                            *id,
                        )
                        .is_none()
                    }) =>
            {
                go(vec![wait(
                    &decided(&task.log.entries)[..2],
                    WaitUntil::Done,
                )])
            }
            _ => end(),
        })
    });
    let runner = runner(
        [("main", main)],
        [("fails", erased(Fails))],
    );
    let (events, ended) =
        events_of(runner, task(&["main"], &["fails"]))
            .await;
    ended.unwrap();

    for (name, status) in [
        ("rejected", Status::Rejected),
        ("failed", Status::Failed),
    ] {
        let (_, event) = pair(&events, |event| {
            event.action_type == Some("task")
                && event.input.as_ref().unwrap()["name"]
                    == name
        });
        assert_eq!(event.status, Some(status));
        assert!(event.error.is_some());
    }
}

#[tokio::test]
async fn an_action_that_is_cancelled_says_so() {
    let gated = Gated::new();
    let (main, _) = scripted(|step, task, _| {
        Ok(match step {
            1 => go(vec![tool_action("gated", json!("x"))]),
            2 => {
                go(vec![cancel(
                    decided(&task.log.entries)[0],
                )])
            }
            _ => end(),
        })
    });
    let runner = runner(
        [("main", main)],
        [("gated", erased(gated))],
    );
    let (events, ended) =
        events_of(runner, task(&["main"], &["gated"]))
            .await;
    ended.unwrap();

    let (_, gated) = pair(&events, |event| {
        event.tool.as_deref() == Some("gated")
    });
    assert_eq!(gated.status, Some(Status::Cancelled));
    let (cancel, _) = pair(&events, |event| {
        event.action_type == Some("cancel")
    });
    assert_eq!(
        cancel.input,
        Some(json!({ "action_id": gated.action_id }))
    );
    assert_eq!(gated.cancelled_by, cancel.action_id);
}

fn eventful() -> (Arc<Runner>, Task) {
    let (main, _) = scripted(|step, task, _| {
        Ok(match step {
            1 => {
                in_order(vec![tool_action(
                    "gated",
                    json!("1"),
                )])
            }
            2 => {
                go(vec![cancel(
                    decided(&task.log.entries)[0],
                )])
            }
            3 => go(vec![invoke("helper")]),
            _ => end(),
        })
    });
    let (helper, _) = scripted(|_, _, _| {
        Ok(go(vec![message("a \"quoted\"\nline", None)]))
    });
    let runner = runner(
        [("main", main), ("helper", helper)],
        [
            ("gated", erased(Gated::new())),
            ("echo", erased(Echo::default())),
            ("fails", erased(Fails)),
        ],
    );
    let mut task = with_controllers(
        vec![
            Participant::standing("main"),
            Participant::on_call("helper"),
        ],
        &["gated", "echo", "fails"],
    );
    task.pre = vec![
        pre(tool("echo", json!(1))),
        optional(tool("fails", json!(null))),
    ];
    task.post = vec![post_when(
        &[Ending::Completed, Ending::Rejected],
        tool("echo", json!("after")),
    )];
    (runner, task)
}

#[tokio::test]
async fn events_hold_all_that_the_log_of_the_run_does() {
    let (runner, task) = eventful();
    let (events, ended) = events_of(runner, task).await;
    let log = ended.unwrap();

    let told: Vec<_> = events
        .iter()
        .filter(|event| event.event == EventKind::Decision)
        .collect();
    let decided = decisions(&log);
    assert_eq!(told.len(), decided.len());
    for (event, decision) in told.iter().zip(&decided) {
        assert_eq!(
            event.decision_id,
            Some(decision.decision_type.id)
        );
        assert_eq!(
            event.reasoning.as_deref(),
            Some(decision.decision_type.reasoning.as_str())
        );
        assert_eq!(
            event.metadata,
            Some(decision.metadata.clone())
        );
        assert_eq!(
            event.invocation_id,
            decision.invocation
        );
        assert_eq!(event.action_id, None);
    }
    assert_eq!(told[0].sequential, Some(true));
    assert_eq!(told[1].sequential, Some(false));
    assert!(
        told.iter()
            .any(|event| event.invocation_id.is_some())
    );

    assert!(events.iter().any(|event| {
        event.event == EventKind::ActionProgress
            && event.tool.as_deref() == Some("gated")
            && event.progress == Some(json!("started"))
            && event.status == Some(Status::Running)
    }));
    let (_, fails) = pair(&events, |event| {
        event.tool.as_deref() == Some("fails")
    });
    assert_eq!(fails.stage, Some(Stage::Pre));
    assert_eq!(fails.optional, Some(true));
    let (_, after) = pair(&events, |event| {
        event.input == Some(json!("after"))
    });
    assert_eq!(after.stage, Some(Stage::Post));
    assert_eq!(
        after.endings,
        Some(vec![Ending::Completed, Ending::Rejected])
    );

    let run = events[0].run_id;
    assert_eq!(events[0].action_id, Some(run));
    let last = events.last().unwrap();
    assert_eq!(last.action_id, Some(run));
    assert_eq!(last.event, EventKind::ActionEnded);
}

#[tokio::test]
async fn csv_json_and_the_webhook_hold_the_same() {
    let dir = std::env::temp_dir()
        .join(format!("holliday-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let (csv, json) =
        (dir.join("run.csv"), dir.join("run.json"));
    let answers = (0..100).map(|_| ok(json!({}))).collect();
    let (url, requests) = serve(answers).await;
    let kept = Kept::default();

    let (runner, task) = eventful();
    export(
        runner,
        task,
        vec![
            Box::new(
                CsvExporter::create(csv.clone()).unwrap(),
            ),
            Box::new(
                JsonExporter::create(json.clone()).unwrap(),
            ),
            Box::new(
                WebhookExporter::new(url.parse().unwrap())
                    .unwrap(),
            ),
            Box::new(kept.clone()),
        ],
    )
    .await
    .unwrap();

    let kinds: HashSet<EventKind> = kept
        .0
        .lock()
        .unwrap()
        .iter()
        .map(|event| event.event)
        .collect();
    assert_eq!(kinds.len(), 4, "{kinds:?}");

    let lines: Vec<IndexMap<String, Value>> =
        std::fs::read_to_string(&json)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
    let mut reader =
        ::csv::Reader::from_path(&csv).unwrap();
    let columns = reader.headers().unwrap().clone();
    let rows: Vec<::csv::StringRecord> =
        reader.records().map(Result::unwrap).collect();
    assert_eq!(rows.len(), lines.len());
    assert_eq!(rows.len(), kept.0.lock().unwrap().len());
    for (row, line) in rows.iter().zip(&lines) {
        assert!(columns.iter().eq(line.keys()));
        for ((name, value), cell) in line.iter().zip(row) {
            let same = match value {
                Value::Null => cell.is_empty(),
                Value::String(text) if text == cell => {
                    // Text that could be taken for other
                    // JSON must keep its quotes.
                    !["input", "progress", "output"]
                        .contains(&name.as_str())
                }
                value => {
                    serde_json::from_str::<Value>(cell)
                        .is_ok_and(|cell| cell == *value)
                }
            };
            assert!(
                same,
                "{name}: {cell:?} is not {value}"
            );
        }
    }

    let lines: Vec<Value> = lines
        .into_iter()
        .map(|line| {
            Value::Object(line.into_iter().collect())
        })
        .collect();
    assert_eq!(*requests.lock().unwrap(), lines);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn a_webhook_that_refuses_events_does_not_fail_the_export()
 {
    let refused = || {
        Answer {
            status:  400,
            headers: "",
            body:    json!({}),
        }
    };
    let (url, requests) =
        serve(vec![refused(), refused()]).await;
    let observer = observer(vec![Box::new(
        WebhookExporter::new(url.parse().unwrap()).unwrap(),
    )]);
    observer.end(Status::Finished, None);
    assert_eq!(observer.finish().await, Ok(()));
    // The second is still sent though the first was not.
    assert_eq!(requests.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn an_exporter_that_fails_fails_the_export_but_not_the_others()
 {
    let kept = Kept::default();
    let observer = observer(vec![
        Box::new(Broken),
        Box::new(kept.clone()),
    ]);
    observer.end(Status::Finished, None);
    observer.end(Status::Failed, None);
    assert_eq!(
        observer.finish().await,
        Err(String::from("the disk is full"))
    );
    let events = kept.0.lock().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[1].status, Some(Status::Finished));
}
