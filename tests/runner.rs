//! How the runner runs a task: who is asked to decide and
//! when, what becomes of the actions they decide on, and
//! what ends up in the log.

mod common;

use std::{
    collections::BTreeSet,
    sync::{Arc, atomic::Ordering},
};

use common::*;
use holliday::{
    core::{
        action::{
            ContinueActionType,
            EndActionType,
            Ending,
            PostAction,
            PreAction,
            WaitUntil,
        },
        controller::ControllerError,
        decision::{DecisionType, Identified},
        log::{HistoryPart, LogEntry},
        outcome::{Conclusion, Outcome, OutcomeStatus},
        task::{Participant, Task, TaskSettings},
        tool::ErasedTool,
    },
    runner::{RunError, Runner},
};
use serde_json::{Value, json};
use tokio::sync::Barrier;
use uuid::Uuid;

fn id() -> Uuid { Uuid::new_v4() }

fn down() -> ControllerError {
    ControllerError::Unavailable(String::from("down"))
}

// ---------------------------------------------------------------------------
// Tasks that cannot run (what makes a task invalid is in
// tests/validate.rs)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_run_fails_when_none_of_its_controllers_can_decide()
 {
    let (first, _) = scripted(|_, _, _| Err(down()));
    let (second, _) = scripted(|_, _, _| Err(down()));

    let error = run(
        runner([("first", first), ("second", second)], []),
        task(&["first", "second"], &[]),
    )
    .await
    .unwrap_err();

    let RunError::Unavailable {
        errors,
        ..
    } = error
    else {
        panic!(
            "the controllers should be unavailable: {error:?}"
        )
    };
    let mut names: Vec<&str> = errors
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    names.sort();
    assert_eq!(names, ["first", "second"]);
    assert!(
        errors
            .iter()
            .all(|(_, error)| matches!(error, ControllerError::Unavailable(why) if why == "down"))
    );
}

#[tokio::test]
async fn a_controller_that_panics_fails_like_one_that_cannot_decide()
 {
    let (panics, _) = scripted(|_, _, _| panic!("boom"));

    let error = run(
        runner([("main", panics)], []),
        task(&["main"], &[]),
    )
    .await
    .unwrap_err();

    let RunError::Unavailable {
        errors,
        ..
    } = &error
    else {
        panic!(
            "the controller should be unavailable: {error:?}"
        )
    };
    assert!(
        matches!(&errors[..], [(name, ControllerError::Unavailable(why))] if name == "main" && why.contains("stopped unexpectedly")),
        "{error}"
    );
}

// ---------------------------------------------------------------------------
// What a run logs
// ---------------------------------------------------------------------------

/// A controller has no say in ids, so two actions cannot
/// share one, and no action can take the id of a pre action
/// or of an action of an earlier run.
#[tokio::test]
async fn the_runner_gives_every_decision_and_action_an_id_of_its_own()
 {
    let (main, _) = scripted(|step, _, _| {
        Ok(match step {
            1 => {
                go(vec![
                    tool_action("echo", json!(1)),
                    tool_action("echo", json!(1)),
                ])
            }
            _ => end(),
        })
    });
    let runner = runner(
        [("main", main)],
        [("echo", erased(Echo::default()))],
    );
    let mut task = task(&["main"], &["echo"]);
    task.pre = vec![pre(tool("echo", json!("before")))];
    let earlier = id();
    task.log.entries.push(LogEntry::PreAction {
        id:       earlier,
        action:   tool("echo", json!(0)),
        optional: false,
    });
    task.log.entries.push(LogEntry::Outcome(Outcome {
        action_id: earlier,
        status:    OutcomeStatus::Done(finished_with(
            json!(0),
        )),
    }));

    let log = run(runner, task).await.unwrap();

    let decisions = decisions(&log);
    let DecisionType::End {
        action: ending,
    } = &decisions[1].decision_type.data
    else {
        panic!("the last decision should end the task")
    };
    // The two actions decided on, the pre action, the one
    // of the earlier run, the action that ends the task,
    // and the two decisions.
    let mut ids: Vec<Uuid> =
        log.iter().flat_map(LogEntry::started).collect();
    ids.extend([earlier, ending.id]);
    ids.extend(
        decisions
            .iter()
            .map(|decision| decision.decision_type.id),
    );
    assert_eq!(ids.len(), 7);
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 7, "no two should share an id");
    // Each action has one conclusion, which goes by the id
    // it was given.
    let [one, other] = actions(decisions[0]) else {
        panic!("the first decision should have two actions")
    };
    assert_eq!(concluded(&log, one.id), finished(json!(1)));
    assert_eq!(
        concluded(&log, other.id),
        finished(json!(1))
    );
    assert_one_conclusion_each(&log);
}

#[derive(Default, serde::Deserialize)]
struct Unwritable {
    #[serde(default)]
    told: bool,
}

impl serde::Serialize for Unwritable {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match self.told {
            true => {
                Err(serde::ser::Error::custom("unwritable"))
            }
            false => serializer.serialize_unit(),
        }
    }
}

// ---------------------------------------------------------------------------
// What becomes of actions
// ---------------------------------------------------------------------------

/// Runs a task on which one controller decides on the tool
/// action `tool`, and then ends the task. Returns the log
/// and the id of the action.
async fn run_one_tool_action<const T: usize>(
    tools: [(&str, Arc<dyn ErasedTool>); T],
    task: Task,
    tool: &'static str,
) -> (Vec<LogEntry>, Uuid) {
    let (main, _) = scripted(move |step, _, _| {
        Ok(match step {
            1 => {
                go(vec![tool_action(
                    tool,
                    json!({ "said": "hi" }),
                )])
            }
            _ => end(),
        })
    });
    let log = run(runner([("main", main)], tools), task)
        .await
        .unwrap();
    assert_one_conclusion_each(&log);
    let action = decided(&log)[0];
    (log, action)
}

#[tokio::test]
async fn a_tool_that_panics_fails_its_action_and_not_the_run()
 {
    let (log, action) = run_one_tool_action(
        [("panics", erased(Panics))],
        task(&["main"], &["panics"]),
        "panics",
    )
    .await;

    let error = failure(&log, action);
    assert!(
        error.contains("stopped unexpectedly"),
        "{error}"
    );
}

#[tokio::test]
async fn a_tool_the_task_does_not_allow_fails_without_running()
 {
    let echo = Echo::default();
    let runs = echo.runs.clone();
    // The runner has the tool, but the task allows only the
    // other.
    let task = task(&["main"], &["fails"]);

    let (log, action) = run_one_tool_action(
        [("echo", erased(echo)), ("fails", erased(Fails))],
        task,
        "echo",
    )
    .await;

    let error = failure(&log, action);
    assert!(
        error.contains("does not allow the tool"),
        "{error}"
    );
    assert_eq!(runs.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn sequential_actions_run_one_after_the_other() {
    let (main, _) = scripted(|step, _, _| {
        Ok(match step {
            // Side by side, the quick one would be done
            // first.
            1 => {
                in_order(vec![
                    tool_action("echo", json!("slow")),
                    tool_action("fails", json!(null)),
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

    let log =
        run(runner, task(&["main"], &["echo", "fails"]))
            .await
            .unwrap();

    let [slow, quick] = decided(&log)[..] else {
        panic!(
            "two actions should have been decided on: {log:?}"
        )
    };
    let concluded: Vec<Uuid> = log
        .iter()
        .filter_map(|entry| {
            match entry {
                LogEntry::Outcome(outcome) => {
                    Some(outcome.action_id)
                }
                _ => None,
            }
        })
        .collect();
    assert_eq!(concluded, [slow, quick]);
    assert_one_conclusion_each(&log);
}

#[tokio::test]
async fn parallel_actions_run_side_by_side() {
    let (main, _) = scripted(|step, _, _| {
        Ok(match step {
            1 => {
                go(vec![
                    tool_action("meets", json!(null)),
                    tool_action("meets", json!(null)),
                ])
            }
            _ => end(),
        })
    });
    // Neither run finishes until both are going.
    let runner = runner(
        [("main", main)],
        [(
            "meets",
            erased(Meets(Arc::new(Barrier::new(2)))),
        )],
    );

    let log = run(runner, task(&["main"], &["meets"]))
        .await
        .unwrap();

    let [one, other] = decided(&log)[..] else {
        panic!(
            "two actions should have been decided on: {log:?}"
        )
    };
    assert_eq!(
        concluded(&log, one),
        finished(json!("met"))
    );
    assert_eq!(
        concluded(&log, other),
        finished(json!("met"))
    );
    assert_one_conclusion_each(&log);
}

// ---------------------------------------------------------------------------
// When a controller is asked again
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_controller_that_waits_is_asked_again_once_the_wait_is_over()
 {
    let gated = Gated::new();
    let gate = gated.gate.clone();
    let (main, seen) = scripted(move |step, task, _| {
        Ok(match step {
            // Asked again once the action makes progress.
            1 => {
                go(vec![tool_action("gated", json!(null))])
            }
            2 => {
                gate.add_permits(1);
                go(vec![wait(
                    &decided(&task.log.entries),
                    WaitUntil::Done,
                )])
            }
            _ => end(),
        })
    });
    let runner = runner(
        [("main", main)],
        [("gated", erased(gated))],
    );

    let log = run(runner, task(&["main"], &["gated"]))
        .await
        .unwrap();

    // Asked again, the controller is shown how the action
    // and the wait ended.
    let [action, waiting] = decided(&log)[..] else {
        panic!(
            "an action and a wait should have been decided on: {log:?}"
        )
    };
    let third = shown(&seen, "test", 3).task.log.entries;
    assert_eq!(
        conclusion_of(&third, action),
        Some(finished(json!("finished")))
    );
    assert_eq!(
        conclusion_of(&third, waiting),
        Some(finished(Value::Null))
    );
    assert_one_conclusion_each(&log);
}

// ---------------------------------------------------------------------------
// Cancelling
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_cancel_stops_a_running_action() {
    // The gate is never opened: left alone, the action
    // would never end.
    let gated = Gated::new();
    let stopped = gated.stopped.clone();
    let (main, _) = scripted(|step, task, _| {
        Ok(match step {
            1 => {
                go(vec![tool_action("gated", json!(null))])
            }
            // Asked again on its progress, which says the
            // action is running.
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

    let log = run(runner, task(&["main"], &["gated"]))
        .await
        .unwrap();

    let [action, cancelling] = decided(&log)[..] else {
        panic!(
            "an action and a cancel should have been decided on: {log:?}"
        )
    };
    assert_eq!(
        statuses_of(&log, action),
        [
            progressed(Some(json!("started"))),
            ended(Conclusion::Cancelled {
                by: cancelling,
            }),
        ]
    );
    assert_eq!(
        concluded(&log, cancelling),
        finished(Value::Null)
    );
    assert!(
        stopped.load(Ordering::SeqCst),
        "the tool should have been stopped"
    );
    assert_one_conclusion_each(&log);
}

#[tokio::test]
async fn a_cancel_of_an_action_that_has_not_started_means_it_never_runs()
 {
    let gated = Gated::new();
    let gate = gated.gate.clone();
    let echo = Echo::default();
    let runs = echo.runs.clone();
    let (main, _) = scripted(move |step, task, _| {
        let ids = decided(&task.log.entries);
        Ok(match step {
            // `second` waits behind `first`, whose gate is
            // shut.
            1 => {
                in_order(vec![
                    tool_action("gated", json!(null)),
                    tool_action("echo", json!("hi")),
                ])
            }
            // Asked again once `first` makes progress:
            // `second` has not started.
            2 => go(vec![cancel(ids[1])]),
            // Asked again once `second` is cancelled.
            3 => {
                gate.add_permits(1);
                go(vec![wait(&ids[..1], WaitUntil::Done)])
            }
            _ => end(),
        })
    });
    let runner = runner(
        [("main", main)],
        [("gated", erased(gated)), ("echo", erased(echo))],
    );

    let log =
        run(runner, task(&["main"], &["gated", "echo"]))
            .await
            .unwrap();

    let [first, second, cancelling, _] = decided(&log)[..]
    else {
        panic!(
            "three actions and a wait should have been decided on: {log:?}"
        )
    };
    assert_eq!(
        statuses_of(&log, second),
        [ended(Conclusion::Cancelled {
            by: cancelling,
        })]
    );
    assert_eq!(
        concluded(&log, cancelling),
        finished(Value::Null)
    );
    // `first` ended as it would have, and `second` was not
    // started after it.
    assert_eq!(
        concluded(&log, first),
        finished(json!("finished"))
    );
    assert_eq!(runs.load(Ordering::SeqCst), 0);
    assert_one_conclusion_each(&log);
}

// ---------------------------------------------------------------------------
// Subtasks
// ---------------------------------------------------------------------------

/// Runs a task called `test` whose controller starts the
/// subtask `child` with `settings`, and whose controllers
/// end `child` at once. Returns the log, the id of the
/// action that started `child`, and what was seen.
async fn run_with_subtask(
    task: Task,
    settings: TaskSettings,
) -> (Vec<LogEntry>, Uuid, Seen) {
    let (main, seen) = scripted(move |step, task, _| {
        Ok(match (task.name.as_str(), step) {
            ("test", 1) => {
                go(vec![subtask("child", settings.clone())])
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
    let log = run(runner, task).await.unwrap();
    assert_one_conclusion_each(&log);
    let action = decided(&log)[0];
    (log, action, seen)
}

#[tokio::test]
async fn a_subtask_runs_under_its_parents_controllers_and_results_in_its_log()
 {
    let (log, action, seen) = run_with_subtask(
        task(&["main"], &["echo"]),
        settings(&["echo"]),
    )
    .await;

    let child = shown(&seen, "child", 1);
    assert_eq!(child.task.goal, "Do part of it");
    assert_eq!(names(&child.task), ["main"]);
    assert_eq!(child.tools, ["echo"]);
    assert!(child.task.log.entries.is_empty());

    let child_log = subtask_log(&log, action);
    assert_eq!(child_log.len(), 1);
    assert!(matches!(
        decisions(&child_log)[0].decision_type.data,
        DecisionType::End { .. }
    ));
    // The parent's log has its own two decisions and the
    // outcomes of the subtask, and nothing of the
    // subtask's. Its first outcome is that it is under way,
    // so that its parent is not held up until it ends.
    assert_eq!(
        statuses_of(&log, action)[0],
        progressed(None)
    );
    assert_eq!(log.len(), 4);
}

#[tokio::test]
async fn a_task_that_is_not_forkable_fails_to_start_a_subtask()
 {
    let mut task = task(&["main"], &[]);
    task.settings.is_forkable = false;

    let (log, action, seen) =
        run_with_subtask(task, settings(&[])).await;

    let error = failure(&log, action);
    assert!(error.contains("is not forkable"), "{error}");
    assert!(
        seen.lock()
            .unwrap()
            .iter()
            .all(|shown| shown.task.name == "test")
    );
}

#[tokio::test]
async fn a_subtask_that_inherits_history_starts_from_its_parents_log()
 {
    let mut inheriting = settings(&[]);
    inheriting.inherit_history =
        BTreeSet::from(HistoryPart::ALL);
    let (main, seen) = scripted(move |step, task, _| {
        Ok(match (task.name.as_str(), step) {
            ("test", 1) => {
                go(vec![tool_action("echo", json!("hi"))])
            }
            // Asked again once the action is done.
            ("test", 2) => {
                go(vec![subtask(
                    "child",
                    inheriting.clone(),
                )])
            }
            _ => end(),
        })
    });
    let runner = runner(
        [("main", main)],
        [("echo", erased(Echo::default()))],
    );

    let log = run(runner, task(&["main"], &["echo"]))
        .await
        .unwrap();

    let [action, child] = decided(&log)[..] else {
        panic!(
            "an action and a subtask should have been decided on: {log:?}"
        )
    };
    // The subtask's controller is shown what happened on
    // the parent before the subtask was decided on.
    let inherited =
        shown(&seen, "child", 1).task.log.entries;
    assert_eq!(
        conclusion_of(&inherited, action),
        Some(finished(json!("hi")))
    );
    // The subtask results in what happened on it alone.
    assert_eq!(subtask_log(&log, child).len(), 1);
    assert_one_conclusion_each(&log);
}

// ---------------------------------------------------------------------------
// Several controllers
// ---------------------------------------------------------------------------

#[tokio::test]
async fn controllers_of_one_task_decide_on_the_same_log_until_all_have_ended_it()
 {
    let gated = Gated::new();
    let gate = gated.gate.clone();
    let (first, first_seen) = scripted(|step, task, _| {
        Ok(match step {
            1 => {
                go(vec![tool_action("gated", json!(null))])
            }
            // Asked again once the action makes progress.
            2 => {
                let mine = actions(
                    decisions(&task.log.entries)
                        .into_iter()
                        .find(|decision| {
                            decision.controller == "first"
                        })
                        .unwrap(),
                )[0]
                .id;
                go(vec![wait(&[mine], WaitUntil::Done)])
            }
            _ => end(),
        })
    });
    let (second, _) = scripted(move |step, _, _| {
        Ok(match step {
            1 => go(vec![]),
            _ => {
                // Lets the first controller's action
                // finish, after a decision of its own is in
                // the log.
                gate.add_permits(1);
                end()
            }
        })
    });
    let runner = runner(
        [("first", first), ("second", second)],
        [("gated", erased(gated))],
    );

    let log =
        run(runner, task(&["first", "second"], &["gated"]))
            .await
            .unwrap();

    // The first controller is shown what the second
    // decided, next to what came of its own action.
    let action = actions(
        decisions(&log)
            .into_iter()
            .find(|decision| decision.controller == "first")
            .unwrap(),
    )[0]
    .id;
    let first_shown =
        shown(&first_seen, "test", 3).task.log.entries;
    assert!(decisions(&first_shown).iter().any(
        |decision| { decision.controller == "second" }
    ));
    assert_eq!(
        conclusion_of(&first_shown, action),
        Some(finished(json!("finished")))
    );

    // Both ended the task, and the run went on until the
    // last of them had.
    let ended: Vec<&str> = decisions(&log)
        .into_iter()
        .filter(|decision| {
            matches!(
                decision.decision_type.data,
                DecisionType::End { .. }
            )
        })
        .map(|decision| decision.controller.as_str())
        .collect();
    assert_eq!(ended.len(), 2);
    assert!(
        ended.contains(&"first")
            && ended.contains(&"second")
    );
    assert_one_conclusion_each(&log);
}

/// The first message `controller` left in `log`.
fn message_from<'a>(
    log: &'a [LogEntry],
    controller: &str,
) -> Option<&'a Identified<ContinueActionType>> {
    decisions(log)
        .into_iter()
        .filter(|decision| {
            decision.controller == controller
        })
        .flat_map(|decision| {
            match &decision.decision_type.data {
                DecisionType::Continue {
                    actions,
                    ..
                } => actions.as_slice(),
                DecisionType::End {
                    ..
                } => &[],
            }
        })
        .find(|action| {
            matches!(
                action.data,
                ContinueActionType::Message { .. }
            )
        })
}

#[tokio::test]
async fn a_message_finishes_at_once_and_the_other_controllers_are_asked_again_to_read_it()
 {
    let gated = Gated::new();
    let gate = gated.gate.clone();
    let (first, _) = scripted(|step, task, _| {
        let entries = &task.log.entries;
        Ok(match step {
            1 => {
                go(vec![message(
                    "I will take the tests.",
                    None,
                )])
            }
            _ if message_from(entries, "second")
                .is_some() =>
            {
                end()
            }
            _ => go(vec![]),
        })
    });
    let (second, second_seen) = scripted(
        move |step, task, _| {
            let entries = &task.log.entries;
            Ok(
                match (
                    step,
                    message_from(entries, "first"),
                    message_from(entries, "second"),
                ) {
                    // Busy with an action that makes no
                    // further outcome until it is let
                    // through, so that only an outcome of
                    // another controller's has it asked
                    // again.
                    (1, _, _) => {
                        go(vec![tool_action(
                            "gated",
                            json!(null),
                        )])
                    }
                    (_, Some(theirs), None) => {
                        let mine = decided(entries)
                            .into_iter()
                            .find(|id| {
                                conclusion_of(entries, *id)
                                    .is_none()
                            });
                        gate.add_permits(1);
                        go(vec![
                            message(
                                "Then I will take the docs.",
                                Some(theirs.id),
                            ),
                            wait(
                                &mine
                                    .into_iter()
                                    .collect::<Vec<_>>(),
                                WaitUntil::Done,
                            ),
                        ])
                    }
                    (_, _, Some(_)) => end(),
                    _ => go(vec![]),
                },
            )
        },
    );
    let runner = runner(
        [("first", first), ("second", second)],
        [("gated", erased(gated))],
    );

    let log =
        run(runner, task(&["first", "second"], &["gated"]))
            .await
            .unwrap();

    // Each message finished, with nothing to show for it
    // but that it was sent.
    let theirs = message_from(&log, "first")
        .expect("the first controller left a message")
        .clone();
    let reply = message_from(&log, "second")
        .expect("the second controller answered it")
        .clone();
    assert_eq!(
        concluded(&log, theirs.id),
        finished(Value::Null)
    );
    assert_eq!(
        concluded(&log, reply.id),
        finished(Value::Null)
    );
    assert!(
        matches!(&theirs.data, ContinueActionType::Message { message, reference: None } if message == "I will take the tests.")
    );
    // The answer refers to the message it answers.
    assert!(
        matches!(&reply.data, ContinueActionType::Message { reference: Some(about), .. } if *about == theirs.id)
    );
    // The second controller was shown the message, as part
    // of the first controller's decision.
    let shown_it =
        second_seen.lock().unwrap().iter().any(|shown| {
            message_from(&shown.task.log.entries, "first")
                .is_some()
        });
    assert!(shown_it);
    assert_one_conclusion_each(&log);
}

// ---------------------------------------------------------------------------
// Pre and post actions
// ---------------------------------------------------------------------------

/// A runner with one controller, which ends the task at
/// once, and the tools `echo` and `fails`.
fn ending_runner() -> (Arc<Runner>, Seen) {
    let (main, seen) = scripted(|_, _, _| Ok(end()));
    (
        runner(
            [("main", main)],
            [
                ("echo", erased(Echo::default())),
                ("fails", erased(Fails)),
            ],
        ),
        seen,
    )
}

/// The log of a child subtask, which is the result of the
/// action that started it.
fn log_of_subtask(
    log: &[LogEntry],
    action: Uuid,
) -> Vec<LogEntry> {
    subtask_log(log, action)
}

#[tokio::test]
async fn pre_actions_run_in_order_before_the_controllers_are_asked()
 {
    let (runner, seen) = ending_runner();
    let mut task = task(&["main"], &["echo"]);
    task.pre = vec![
        pre(tool("echo", json!("one"))),
        pre(tool("echo", json!("two"))),
    ];

    let log = run(runner, task).await.unwrap();

    let [first, second] = pre_actions(&log)[..] else {
        panic!(
            "two pre actions should have started: {log:?}"
        )
    };
    // Each is logged as started, then as done, before the
    // next: the last entry is the decision.
    assert!(
        matches!(&log[0], LogEntry::PreAction { id, .. } if *id == first)
    );
    assert!(
        matches!(&log[1], LogEntry::Outcome(outcome) if outcome.action_id == first)
    );
    assert!(
        matches!(&log[2], LogEntry::PreAction { id, .. } if *id == second)
    );
    assert!(
        matches!(&log[3], LogEntry::Outcome(outcome) if outcome.action_id == second)
    );
    assert!(matches!(log[4], LogEntry::Decision(_)));
    assert_eq!(log.len(), 5);
    // The controller's first decision is made knowing how
    // they ended.
    let shown = shown(&seen, "test", 1).task.log.entries;
    assert_eq!(
        conclusion_of(&shown, first),
        Some(finished(json!("one")))
    );
    assert_eq!(
        conclusion_of(&shown, second),
        Some(finished(json!("two")))
    );
    assert_one_conclusion_each(&log);
}

#[tokio::test]
async fn a_pre_action_that_fails_stops_the_task_before_its_controllers_are_asked()
 {
    let (runner, seen) = ending_runner();
    let mut task = task(&["main"], &["echo", "fails"]);
    task.pre = vec![
        pre(tool("fails", json!(null))),
        pre(tool("echo", json!("never"))),
    ];
    task.post = vec![post(tool("echo", json!("tidied")))];

    let error = run(runner, task).await.unwrap_err();

    let RunError::PreActionFailed {
        id,
        error,
        log,
    } = &error
    else {
        panic!("a pre action should have failed: {error:?}")
    };
    assert_eq!(error, "it broke");
    // The pre actions after it did not run, and no
    // controller was asked.
    assert_eq!(pre_actions(log), [*id]);
    assert!(decisions(log).is_empty());
    assert!(seen.lock().unwrap().is_empty());
    // The post actions ran all the same, and are in the log
    // the error carries.
    let [post] = post_actions(log)[..] else {
        panic!(
            "the post action should have started: {log:?}"
        )
    };
    assert_eq!(
        concluded(log, post),
        finished(json!("tidied"))
    );
    assert_one_conclusion_each(log);
}

#[tokio::test]
async fn an_optional_pre_action_that_fails_lets_the_task_go_on()
 {
    let (runner, seen) = ending_runner();
    let mut task = task(&["main"], &["echo", "fails"]);
    task.pre = vec![
        optional(tool("fails", json!(null))),
        pre(tool("echo", json!("after"))),
    ];

    let log = run(runner, task).await.unwrap();

    let [failed, after] = pre_actions(&log)[..] else {
        panic!(
            "two pre actions should have started: {log:?}"
        )
    };
    assert_eq!(failure(&log, failed), "it broke");
    assert_eq!(
        concluded(&log, after),
        finished(json!("after"))
    );
    // The controller is shown the failure.
    assert_eq!(
        failure(
            &shown(&seen, "test", 1).task.log.entries,
            failed
        ),
        "it broke"
    );
    assert_eq!(decisions(&log).len(), 1);
}

#[tokio::test]
async fn post_actions_run_in_order_once_the_controllers_are_done()
 {
    let (main, _) = scripted(|step, _, _| {
        Ok(match step {
            1 => {
                go(vec![tool_action("echo", json!("work"))])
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
    let mut task = task(&["main"], &["echo", "fails"]);
    // A post action that fails does not keep the next from
    // running.
    task.post = vec![
        post(tool("fails", json!(null))),
        post(tool("echo", json!("last"))),
    ];

    let log = run(runner, task).await.unwrap();

    let [failed, last] = post_actions(&log)[..] else {
        panic!(
            "two post actions should have started: {log:?}"
        )
    };
    assert_eq!(failure(&log, failed), "it broke");
    assert_eq!(
        concluded(&log, last),
        finished(json!("last"))
    );
    // Everything the controller did comes before the first
    // post action.
    let action = decided(&log)[0];
    let first_post = log
        .iter()
        .position(|entry| {
            matches!(entry, LogEntry::PostAction { .. })
        })
        .unwrap();
    assert!(log[first_post..].iter().all(|entry| {
        !matches!(entry, LogEntry::Decision(_))
    }));
    assert!(
        log[..first_post].iter().any(
            |entry| matches!(entry, LogEntry::Outcome(outcome) if outcome.action_id == action)
        )
    );
    // The last entry is the conclusion of the last post
    // action.
    assert!(
        matches!(log.last(), Some(LogEntry::Outcome(outcome)) if outcome.action_id == last)
    );
    assert_one_conclusion_each(&log);
}

/// One post action for each ending, each echoing the name
/// of the ending it runs at.
fn a_post_action_for_each_ending() -> Vec<PostAction> {
    [
        Ending::Completed,
        Ending::Rejected,
        Ending::PreActionFailed,
        Ending::Unavailable,
        Ending::Cancelled,
    ]
    .into_iter()
    .map(|ending| {
        post_when(
            &[ending],
            tool("echo", json!(format!("{ending:?}"))),
        )
    })
    .collect()
}

/// What the post actions that ran in `log` resulted in, in
/// order.
fn results_of_post_actions(
    log: &[LogEntry]
) -> Vec<Concluded> {
    post_actions(log)
        .into_iter()
        .map(|id| concluded(log, id))
        .collect()
}

#[tokio::test]
async fn a_post_action_that_says_when_it_runs_only_runs_at_those_endings()
 {
    let (completes, _) = scripted(|_, _, _| Ok(end()));
    let (rejects, _) = scripted(|_, _, _| Ok(reject()));
    let (is_down, _) = scripted(|_, _, _| Err(down()));
    let echo = || {
        [
            ("echo", erased(Echo::default())),
            ("fails", erased(Fails)),
        ]
    };
    let task = || {
        let mut task = task(&["main"], &["echo", "fails"]);
        task.post = a_post_action_for_each_ending();
        // One that does not say when runs at every ending.
        task.post.push(post(tool("echo", json!("always"))));
        task
    };
    let ran = |ending: &str| {
        vec![
            finished(json!(ending)),
            finished(json!("always")),
        ]
    };

    let log =
        run(runner([("main", completes)], echo()), task())
            .await
            .unwrap();
    assert_eq!(
        results_of_post_actions(&log),
        ran("Completed")
    );

    let error =
        run(runner([("main", rejects)], echo()), task())
            .await
            .unwrap_err();
    assert!(
        matches!(error, RunError::Rejected { .. }),
        "{error:?}"
    );
    assert_eq!(
        results_of_post_actions(error.log()),
        ran("Rejected")
    );

    let error =
        run(runner([("main", is_down)], echo()), task())
            .await
            .unwrap_err();
    assert_eq!(
        results_of_post_actions(error.log()),
        ran("Unavailable")
    );

    let (never_asked, _) = scripted(|_, _, _| Ok(end()));
    let mut stopped = task();
    stopped.pre = vec![pre(tool("fails", json!(null)))];
    let error = run(
        runner([("main", never_asked)], echo()),
        stopped,
    )
    .await
    .unwrap_err();
    assert_eq!(
        results_of_post_actions(error.log()),
        ran("PreActionFailed")
    );

    // `Cancelled` only happens to a subtask: see the tests
    // of cancelling one below.
}

#[tokio::test]
async fn a_task_one_controller_rejects_ends_rejected_whatever_the_others_decide()
 {
    let (completes, _) = scripted(|_, _, _| Ok(end()));
    let (rejects, _) = scripted(|_, _, _| Ok(reject()));
    let mut task = task(&["first", "second"], &["echo"]);
    task.post = a_post_action_for_each_ending();

    let runner = runner(
        [("first", completes), ("second", rejects)],
        [("echo", erased(Echo::default()))],
    );
    let error = run(runner, task).await.unwrap_err();

    assert!(
        matches!(error, RunError::Rejected { .. }),
        "{error:?}"
    );
    assert_eq!(
        results_of_post_actions(error.log()),
        [finished(json!("Rejected"))]
    );
}

// ---------------------------------------------------------------------------
// Cancelling a subtask that has post actions
// ---------------------------------------------------------------------------

/// Pre actions that hold a task: `meets` finishes once the
/// task that started it runs `meets` too, and `gated` never
/// finishes, its gate left shut.
fn held() -> Vec<PreAction> {
    vec![
        pre(tool("meets", json!(null))),
        pre(tool("gated", json!(null))),
    ]
}

/// The names of the tasks the controller was asked to
/// decide on, in order.
fn asked(seen: &Seen) -> Vec<String> {
    seen.lock()
        .unwrap()
        .iter()
        .map(|shown| shown.task.name.clone())
        .collect()
}

/// Where in `asked` the task `name` is first decided on.
fn first(
    asked: &[String],
    name: &str,
) -> usize {
    asked
        .iter()
        .position(|asked| asked == name)
        .unwrap_or_else(|| {
            panic!(
                "{name:?} should be decided on: {asked:?}"
            )
        })
}

/// The decisions on `test` of a controller that starts the
/// subtask `started` next to `meets`, which lets the
/// subtask's own `meets` through; then cancels the subtask,
/// and then waits on the cancel. As the cancel is
/// not done until the subtask has run its post actions, the
/// controller's last decision on `test` comes after those.
fn start_cancel_and_wait(
    step: u32,
    task: &Task,
    started: ContinueActionType,
) -> DecisionType {
    let ids = decided(&task.log.entries);
    match step {
        1 => {
            go(vec![
                reasoned(started),
                tool_action("meets", json!(null)),
            ])
        }
        // Asked again once `meets` is done, so the subtask
        // is running.
        2 => go(vec![cancel(ids[0])]),
        3 => go(vec![wait(&ids[2..3], WaitUntil::Done)]),
        _ => end(),
    }
}

#[tokio::test]
async fn a_subtask_that_is_cancelled_runs_its_post_actions_before_the_cancel_finishes()
 {
    let echo = Echo::default();
    let runs = echo.runs.clone();
    let (main, seen) = scripted(|step, task, _| {
        Ok(match task.name.as_str() {
            "test" => {
                let after = vec![
                    post_when(
                        &[Ending::Cancelled],
                        start("cleanup", settings(&[])),
                    ),
                    post_when(
                        &[
                            Ending::Completed,
                            Ending::PreActionFailed,
                        ],
                        start("not this", settings(&[])),
                    ),
                    post(tool("echo", json!("always"))),
                ];
                // `meets` finishes once the subtask is
                // running its pre actions.
                start_cancel_and_wait(
                    step,
                    task,
                    start_with(
                        "child",
                        settings(&[
                            "meets", "gated", "echo",
                        ]),
                        held(),
                        after,
                    ),
                )
            }
            _ => end(),
        })
    });
    let tools = [
        ("meets", erased(Meets(Arc::new(Barrier::new(2))))),
        ("gated", erased(Gated::new())),
        ("echo", erased(echo)),
    ];

    let log = run(
        runner([("main", main)], tools),
        task(&["main"], &["meets", "gated", "echo"]),
    )
    .await
    .unwrap();

    let [child, _, cancelling, _] = decided(&log)[..]
    else {
        panic!(
            "a subtask, a tool, a cancel and a wait should have been decided on: {log:?}"
        )
    };
    assert_eq!(
        concluded(&log, child),
        Concluded::of(Conclusion::Cancelled {
            by: cancelling,
        })
    );
    assert_eq!(
        concluded(&log, cancelling),
        finished(Value::Null)
    );
    // The post actions that run when it is cancelled ran,
    // and no others. Its controller was never asked.
    let asked = asked(&seen);
    assert!(
        !asked.iter().any(|name| {
            name == "not this" || name == "child"
        }),
        "{asked:?}"
    );
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    // The cancel was not done until they had: the decision
    // after the wait on it came after them.
    assert_eq!(
        asked.last().map(String::as_str),
        Some("test"),
        "{asked:?}"
    );
    assert!(
        first(&asked, "cleanup") < asked.len() - 1,
        "{asked:?}"
    );
    assert_one_conclusion_each(&log);
}

// ---------------------------------------------------------------------------
// Subtasks that fail
// ---------------------------------------------------------------------------

/// Settings that allow everything, with the tools named,
/// for a subtask that does not return its log.
fn without_log(tools: &[&str]) -> TaskSettings {
    TaskSettings {
        return_log: false,
        ..settings(tools)
    }
}

#[tokio::test]
async fn a_subtask_that_does_not_return_its_log_results_in_the_decisions_that_ended_it()
 {
    let (main, _) = scripted(|step, task, _| {
        Ok(match (task.name.as_str(), step) {
            ("test", 1) => {
                let before = vec![pre(tool(
                    "echo",
                    json!("prepared"),
                ))];
                let after = vec![post(tool(
                    "echo",
                    json!("tidied"),
                ))];
                go(vec![reasoned(start_with(
                    "child",
                    without_log(&["echo"]),
                    before,
                    after,
                ))])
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
    let (other, _) = scripted(|_, _, _| Ok(end()));
    let runner = runner(
        [("main", main), ("other", other)],
        [("echo", erased(Echo::default()))],
    );

    let log =
        run(runner, task(&["main", "other"], &["echo"]))
            .await
            .unwrap();

    let child = log_of_subtask(&log, decided(&log)[0]);
    // One decision from each controller, each ending the
    // subtask: no pre or post action, tool or outcome.
    assert_eq!(child.len(), 2, "{child:?}");
    let mut ended: Vec<&str> = decisions(&child)
        .iter()
        .map(|decision| {
            assert!(matches!(&decision.decision_type.data, DecisionType::End { action } if matches!(action.data, EndActionType::Complete)));
            assert_eq!(decision.decision_type.reasoning, "The test says so.");
            decision.controller.as_str()
        })
        .collect();
    ended.sort();
    assert_eq!(ended, ["main", "other"]);
    assert_one_conclusion_each(&log);
}

// ---------------------------------------------------------------------------
// Controllers on call
// ---------------------------------------------------------------------------

/// The invocations `controller` started in `log`, in order.
fn invocations_by(
    log: &[LogEntry],
    controller: &str,
) -> Vec<Uuid> {
    decisions(log)
        .into_iter()
        .filter(|decision| {
            decision.controller == controller
        })
        .flat_map(|decision| {
            match &decision.decision_type.data {
                DecisionType::Continue {
                    actions,
                    ..
                } => actions.as_slice(),
                DecisionType::End {
                    ..
                } => &[],
            }
        })
        .filter(|action| {
            matches!(
                action.data,
                ContinueActionType::Invoke { .. }
            )
        })
        .map(|action| action.id)
        .collect()
}

/// The decisions `controller` made in `log`.
fn decisions_of<'a>(
    log: &'a [LogEntry],
    controller: &str,
) -> Vec<&'a holliday::core::decision::Decision> {
    decisions(log)
        .into_iter()
        .filter(|decision| {
            decision.controller == controller
        })
        .collect()
}

/// A task decided on by `main`, with `on_call` on call,
/// that allows everything and the tools named.
fn with_on_call(
    on_call: &[&str],
    tools: &[&str],
) -> Task {
    let mut controllers =
        vec![Participant::standing("main")];
    controllers.extend(
        on_call
            .iter()
            .map(|name| Participant::on_call(name)),
    );
    with_controllers(controllers, tools)
}

#[tokio::test]
async fn a_controller_on_call_decides_only_when_invoked_and_once_for_each_invocation()
 {
    let (main, _) = scripted(|step, _, _| {
        Ok(match step {
            1 => go(vec![invoke("helper")]),
            _ => end(),
        })
    });
    let (helper, helper_seen) = scripted(|_, _, _| {
        Ok(go(vec![tool_action(
            "echo",
            json!("from the helper"),
        )]))
    });
    let runner = runner(
        [("main", main), ("helper", helper)],
        [("echo", erased(Echo::default()))],
    );

    let log =
        run(runner, with_on_call(&["helper"], &["echo"]))
            .await
            .unwrap();

    // Asked once, by the invocation, and shown the task
    // with it in the log.
    assert_eq!(helper_seen.lock().unwrap().len(), 1);
    let invocation = invocations_by(&log, "main")[0];
    assert!(
        decided(
            &shown(&helper_seen, "test", 1)
                .task
                .log
                .entries
        )
        .contains(&invocation)
    );
    // Its decision is logged as its own, as the answer to
    // the invocation.
    let [answer] = decisions_of(&log, "helper")[..] else {
        panic!(
            "the helper should have decided once: {log:?}"
        )
    };
    assert_eq!(answer.invocation, Some(invocation));
    // The invocation finished with the ids of the answer
    // and its action, which ran.
    let echo = actions(answer)[0].id;
    assert_eq!(
        concluded(&log, invocation),
        finished(
            json!({ "decision": answer.decision_type.id, "actions": [echo] })
        )
    );
    assert_eq!(
        concluded(&log, echo),
        finished(json!("from the helper"))
    );
    assert_one_conclusion_each(&log);
}

// ---------------------------------------------------------------------------
// Waiting on controllers
// ---------------------------------------------------------------------------

/// The wait actions `controller` decided on in `log`.
fn waits_by(
    log: &[LogEntry],
    controller: &str,
) -> Vec<Uuid> {
    decisions_of(log, controller)
        .into_iter()
        .flat_map(|decision| {
            match &decision.decision_type.data {
                DecisionType::Continue {
                    actions,
                    ..
                } => actions.as_slice(),
                DecisionType::End {
                    ..
                } => &[],
            }
        })
        .filter(|action| {
            matches!(
                action.data,
                ContinueActionType::Wait { .. }
            )
        })
        .map(|action| action.id)
        .collect()
}

/// Where in `log` the first entry that `matches` is.
fn position(
    log: &[LogEntry],
    matches: impl Fn(&LogEntry) -> bool,
) -> usize {
    log.iter()
        .position(matches)
        .expect("the log should have the entry")
}

/// Where in `log` the action `id` was concluded.
fn concluded_at(
    log: &[LogEntry],
    id: Uuid,
) -> usize {
    position(
        log,
        |entry| matches!(entry, LogEntry::Outcome(Outcome { action_id, status: OutcomeStatus::Done(_) }) if *action_id == id),
    )
}

#[tokio::test]
async fn a_wait_on_a_controller_is_over_once_it_decides() {
    let (main, main_seen) = scripted(|step, _, _| {
        Ok(match step {
            // The answer to the invocation is a decision
            // main had not seen.
            1 => {
                go(vec![
                    invoke("helper"),
                    wait_on_controllers(&["helper"], None),
                ])
            }
            _ => end(),
        })
    });
    let (helper, _) = scripted(|_, _, _| {
        Ok(go(vec![message("Looks good.", None)]))
    });
    let runner = runner(
        [("main", main), ("helper", helper)],
        [("echo", erased(Echo::default()))],
    );

    let log =
        run(runner, with_on_call(&["helper"], &["echo"]))
            .await
            .unwrap();

    let waiting = waits_by(&log, "main")[0];
    let answer =
        decisions_of(&log, "helper")[0].decision_type.id;
    let answered_at = position(
        &log,
        |entry| matches!(entry, LogEntry::Decision(decision) if decision.decision_type.id == answer),
    );
    assert!(answered_at < concluded_at(&log, waiting));
    assert_eq!(
        concluded(&log, waiting),
        finished(Value::Null)
    );
    // Asked again once the wait was over, main was shown
    // the answer.
    assert!(
        decisions_of(
            &shown(&main_seen, "test", 2).task.log.entries,
            "helper"
        )
        .len()
            == 1
    );
    assert_one_conclusion_each(&log);
}

// ---------------------------------------------------------------------------
// Segregated controllers (what each is shown of a log is in
// tests/task.rs)
// ---------------------------------------------------------------------------

/// A task on which `controllers` stand, those in
/// `segregated` segregated.
fn segregating(
    controllers: &[&str],
    segregated: &[&str],
    tools: &[&str],
) -> Task {
    let participants = controllers
        .iter()
        .map(|name| {
            Participant {
                segregated: segregated.contains(name),
                ..Participant::standing(name)
            }
        })
        .collect();
    with_controllers(participants, tools)
}

/// The id of the first action `controller` decided on in
/// `log`.
fn first_action_of(
    log: &[LogEntry],
    controller: &str,
) -> Uuid {
    actions(decisions_of(log, controller)[0])[0].id
}

/// Whether `entries` hold no action of `controller`'s but
/// its messages.
fn only_messages_of(
    entries: &[LogEntry],
    controller: &str,
) -> bool {
    decisions_of(entries, controller).iter().all(
        |decision| {
            actions(decision)
                .iter()
                .all(|action| action.data.is_shared())
        },
    )
}

#[tokio::test]
async fn the_other_controllers_decide_on_only_the_messages_of_a_segregated_controller()
 {
    let (tester, tester_seen) =
        scripted(|step, task, _| {
            let entries = &task.log.entries;
            Ok(match step {
                1 => {
                    go(vec![
                        tool_action(
                            "echo",
                            json!("secret"),
                        ),
                        message("The tests pass.", None),
                    ])
                }
                _ => {
                    match first_action_of(entries, "tester")
                    {
                        echo if conclusion_of(
                            entries, echo,
                        )
                        .is_none() =>
                        {
                            go(vec![wait(
                                &[echo],
                                WaitUntil::Done,
                            )])
                        }
                        _ => end(),
                    }
                }
            })
        });
    let (main, main_seen) = scripted(|step, _, _| {
        Ok(match step {
            // Over once the tester decides on something
            // main is shown.
            1 => {
                go(vec![wait_on_controllers(
                    &["tester"],
                    None,
                )])
            }
            _ => end(),
        })
    });
    let runner = runner(
        [("main", main), ("tester", tester)],
        [("echo", erased(Echo::default()))],
    );

    let log = run(
        runner,
        segregating(
            &["main", "tester"],
            &["tester"],
            &["echo"],
        ),
    )
    .await
    .unwrap();

    let echo = first_action_of(&log, "tester");
    // Main is shown the message, but never the tool, what
    // it gave, or the tester's report.
    for shown in main_seen.lock().unwrap().iter() {
        let entries = &shown.task.log.entries;
        assert!(
            only_messages_of(entries, "tester"),
            "{entries:?}"
        );
        assert!(outcomes_of(entries, echo).is_empty());
        assert!(!log_text(entries).contains("secret"));
    }
    let said = message_from(&log, "tester").unwrap().id;
    assert_eq!(
        message_from(
            &shown(&main_seen, "test", 2).task.log.entries,
            "tester"
        )
        .map(|message| message.id),
        Some(said)
    );
    // The tester is shown all of its own, and the run's log
    // has all of it.
    let tester_last = tester_seen
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .task
        .log
        .entries
        .clone();
    assert_eq!(
        conclusion_of(&tester_last, echo),
        Some(finished(json!("secret")))
    );
    assert_eq!(
        concluded(&log, echo),
        finished(json!("secret"))
    );
    assert!(matches!(
        decisions_of(&log, "tester")
            .last()
            .unwrap()
            .decision_type
            .data,
        DecisionType::End { .. }
    ));
    assert_one_conclusion_each(&log);
}
