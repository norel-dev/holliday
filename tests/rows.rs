//! The rows a run is recorded as: see `serial::rows`.

mod common;

use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
};

use chrono::Utc;
use common::*;
use holliday::{
    core::{
        action::WaitUntil,
        log::LogEntry,
        task::{Task, TaskSettings},
    },
    runner::{Observer, RunError, Runner},
    serial::rows::{Row, RowBuilder, Status},
};
use serde_json::json;
use uuid::Uuid;

/// Keeps the rows of the run it observes.
struct Kept(Mutex<(RowBuilder<TestValues>, Vec<Row>)>);

impl Observer for Kept {
    fn task_started(
        &self,
        task: Uuid,
        name: &str,
        action: Option<Uuid>,
    ) {
        let mut kept = self.0.lock().unwrap();
        kept.0.task_started(task, name, action);
    }

    fn logged(
        &self,
        task: Uuid,
        entry: &LogEntry,
    ) {
        let mut kept = self.0.lock().unwrap();
        let rows = kept.0.logged(Utc::now(), task, entry);
        kept.1.extend(rows);
    }
}

/// The rows of the actions of a run of `task`, and how it
/// ended.
async fn rows_of(
    runner: Arc<Runner>,
    task: Task,
) -> (Vec<Row>, Result<Vec<LogEntry>, RunError>) {
    let kept = Arc::new(Kept(Mutex::new((
        RowBuilder::new(
            &task.name,
            json!({}),
            TestValues,
            Utc::now(),
        ),
        Vec::new(),
    ))));
    let runner = Arc::into_inner(runner)
        .unwrap()
        .observed_by(kept.clone());
    let ended = run(Arc::new(runner), task).await;
    let rows = kept.0.lock().unwrap().1.clone();
    (rows, ended)
}

/// The row of the start and that of the end of the one
/// action of `rows` that `is` says it is.
fn pair(
    rows: &[Row],
    is: impl Fn(&Row) -> bool,
) -> (&Row, &Row) {
    let found: Vec<&Row> =
        rows.iter().filter(|row| is(row)).collect();
    let [start, end] = found[..] else {
        panic!("expected two rows: {found:#?}");
    };
    assert_eq!(start.action_id, end.action_id);
    assert_eq!(start.status, Status::Running);
    assert_eq!(start.ended_at, None);
    assert_eq!(start.output, None);
    assert_eq!(start.error, None);
    assert_ne!(end.status, Status::Running);
    assert!(end.ended_at.unwrap() >= end.started_at);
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
async fn each_action_of_a_decision_has_a_row_as_it_starts_and_as_it_ends()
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
    let (rows, ended) = rows_of(
        runner,
        task(&["main"], &["echo", "fails"]),
    )
    .await;
    ended.unwrap();

    let (_, echo) = pair(&rows, |row| {
        row.tool.as_deref() == Some("echo")
    });
    assert_eq!(echo.status, Status::Finished);
    assert_eq!(echo.action_type, "tool");
    assert_eq!(echo.controller.as_deref(), Some("main"));
    assert_eq!(echo.input, Some(json!("a")));
    assert_eq!(echo.output, Some(json!("a")));
    assert_eq!(echo.metadata, Some(json!(1)));
    assert_eq!(echo.parent_action_id, Some(echo.run_id));
    assert_eq!(
        echo.reasoning.as_deref(),
        Some("The test says so.")
    );

    let (_, fails) = pair(&rows, |row| {
        row.tool.as_deref() == Some("fails")
    });
    assert_eq!(fails.status, Status::Failed);
    assert_eq!(fails.error.as_deref(), Some("it broke"));
    assert_eq!(fails.output, None);
    assert_eq!(fails.decision_id, echo.decision_id);

    // An end is over as it is decided.
    let ends: Vec<&Row> = rows
        .iter()
        .filter(|row| row.action_type == "complete")
        .collect();
    assert_eq!(ends.len(), 1);
    assert_eq!(ends[0].status, Status::Finished);
    assert_eq!(ends[0].ended_at, Some(ends[0].started_at));

    // What the table is keyed by.
    let keys: HashSet<_> = rows
        .iter()
        .map(|row| {
            let status: &str = row.status.into();
            (row.run_id, row.action_id, status)
        })
        .collect();
    assert_eq!(keys.len(), rows.len());
}

#[tokio::test]
async fn the_actions_of_nested_subtasks_have_rows_though_no_log_is_returned()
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
    let (rows, ended) =
        rows_of(runner, task(&["main"], &["echo"])).await;
    ended.unwrap();

    let (child, child_ended) = pair(&rows, |row| {
        row.action_type == "task" && row.task_name == "test"
    });
    assert_eq!(
        child.input.as_ref().unwrap()["name"],
        "child"
    );
    assert_eq!(child.parent_action_id, Some(child.run_id));
    assert_eq!(child_ended.status, Status::Finished);
    // Its log is not repeated in it.
    assert_eq!(child_ended.output, None);

    let (grandchild, _) = pair(&rows, |row| {
        row.action_type == "task"
            && row.task_name == "child"
    });
    assert_eq!(
        grandchild.parent_action_id,
        Some(child.action_id)
    );
    let (echo, _) = pair(&rows, |row| {
        row.tool.as_deref() == Some("echo")
    });
    assert_eq!(echo.task_name, "grandchild");
    assert_eq!(echo.run_name, "test");
    assert_eq!(
        echo.parent_action_id,
        Some(grandchild.action_id)
    );
}

#[tokio::test]
async fn pre_and_post_actions_have_rows_that_no_controller_decided_on()
 {
    let (main, _) = scripted(|_, _, _| Ok(end()));
    let runner = runner(
        [("main", main)],
        [("echo", erased(Echo::default()))],
    );
    let mut task = task(&["main"], &["echo"]);
    task.pre = vec![pre(tool("echo", json!("before")))];
    task.post = vec![post(tool("echo", json!("after")))];
    let (rows, ended) = rows_of(runner, task).await;
    ended.unwrap();

    for input in ["before", "after"] {
        let (_, row) = pair(&rows, |row| {
            row.input == Some(json!(input))
        });
        assert_eq!(row.status, Status::Finished);
        assert_eq!(row.output, Some(json!(input)));
        assert_eq!(row.controller, None);
        assert_eq!(row.decision_id, None);
        assert_eq!(row.reasoning, None);
        assert_eq!(row.metadata, None);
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
    let (rows, ended) =
        rows_of(runner, task(&["main"], &["fails"])).await;
    ended.unwrap();

    for (name, status) in [
        ("rejected", Status::Rejected),
        ("failed", Status::Failed),
    ] {
        let (_, row) = pair(&rows, |row| {
            row.action_type == "task"
                && row.input.as_ref().unwrap()["name"]
                    == name
        });
        assert_eq!(row.status, status);
        assert!(row.error.is_some());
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
    let (rows, ended) =
        rows_of(runner, task(&["main"], &["gated"])).await;
    ended.unwrap();

    let (_, gated) = pair(&rows, |row| {
        row.tool.as_deref() == Some("gated")
    });
    assert_eq!(gated.status, Status::Cancelled);
    let (cancel, _) =
        pair(&rows, |row| row.action_type == "cancel");
    assert_eq!(
        cancel.input,
        Some(json!({ "action_id": gated.action_id }))
    );
}

#[test]
fn json_and_csv_hold_the_same_columns() {
    let rows = RowBuilder::new(
        "a, \"b\"",
        json!({ "goal": "c" }),
        TestValues,
        Utc::now(),
    );
    let row = rows.run_started();
    let json = serde_json::to_value(&row).unwrap();
    let keys: HashSet<&str> = json
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, HashSet::from(Row::COLUMNS));

    let id = row.run_id;
    let at = json["started_at"].as_str().unwrap();
    assert_eq!(
        at.len(),
        "2026-12-19 14:03:22.418093".len()
    );
    let mut writer = Row::csv_writer(Vec::new());
    writer.write_record(row.values()).unwrap();
    let written = writer.into_inner().unwrap();
    // A null is left empty.
    assert_eq!(
        String::from_utf8(written).unwrap(),
        format!(
            "{id},{id},,,\"a, \"\"b\"\"\",\"a, \"\"b\"\"\",,task,,,\
             \"{{\"\"goal\"\":\"\"c\"\"}}\",running,,,{at},,\r\n"
        )
    );
}
