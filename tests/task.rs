//! How a task makes its subtasks (`Task::new_task`).

mod common;

use common::*;
use holliday::core::{
    action::{ContinueActionType, EndActionType},
    decision::{Decision, DecisionType, Identified},
    log::{HistoryPart, LogEntry},
    outcome::{Outcome, OutcomeStatus},
    task::{Participant, Task},
};
use serde_json::json;
use uuid::Uuid;

/// A task that has one entry in its log.
fn parent(tools: &[&str]) -> Task {
    let mut task = task(&["first", "second"], tools);
    task.log.entries.push(LogEntry::Outcome(Outcome {
        action_id: Uuid::new_v4(),
        status:    OutcomeStatus::Progressing {
            progress: None,
        },
    }));
    task
}

// ---------------------------------------------------------------------------
// Inheriting parts of the log
// ---------------------------------------------------------------------------

/// Something a controller decided on, with a fresh id.
fn identified<A>(data: A) -> Identified<A> {
    Identified {
        id: Uuid::new_v4(),
        data,
        reasoning: String::from("The test says so."),
    }
}

/// A decision of `controller`, answering `invocation` if it
/// was invoked.
fn decision(
    controller: &str,
    data: DecisionType<
        Identified<ContinueActionType>,
        Identified<EndActionType>,
    >,
    invocation: Option<Uuid>,
) -> LogEntry {
    LogEntry::Decision(Decision {
        controller: controller.to_string(),
        decision_type: identified(data),
        invocation,
        metadata: json!(null),
    })
}

fn done(action_id: Uuid) -> LogEntry {
    LogEntry::Outcome(Outcome {
        action_id,
        status: OutcomeStatus::Done(finished_with(json!(
            "done"
        ))),
    })
}

/// A task whose log has entries of every part, each with
/// what it is: a pre action, a decision that runs a tool
/// and invokes a controller, that controller's answer, the
/// decision that ended the task, and a post action.
/// Each action has an outcome.
fn with_every_part() -> (Task, Vec<(&'static str, LogEntry)>)
{
    let pre = Uuid::new_v4();
    let post = Uuid::new_v4();
    let ran = identified(tool("shell", json!("ls")));
    let invoked = identified(ContinueActionType::Invoke {
        controller: String::from("second"),
    });
    let (ran_id, invoked_id) = (ran.id, invoked.id);
    let labelled = vec![
        (
            "pre",
            LogEntry::PreAction {
                id:       pre,
                action:   tool("shell", json!("ls")),
                optional: false,
            },
        ),
        ("pre done", done(pre)),
        (
            "decision",
            decision(
                "first",
                DecisionType::Continue {
                    sequential: false,
                    actions:    vec![ran, invoked],
                },
                None,
            ),
        ),
        ("tool done", done(ran_id)),
        (
            "answer",
            decision(
                "second",
                DecisionType::End {
                    action: identified(
                        EndActionType::Complete,
                    ),
                },
                Some(invoked_id),
            ),
        ),
        ("invoke done", done(invoked_id)),
        (
            "report",
            decision(
                "first",
                DecisionType::End {
                    action: identified(
                        EndActionType::Reject,
                    ),
                },
                None,
            ),
        ),
        (
            "post",
            LogEntry::PostAction {
                id:     post,
                action: tool("shell", json!("ls")),
                when:   None,
            },
        ),
        ("post done", done(post)),
    ];
    let mut task = task(&["first", "second"], &["shell"]);
    task.log.entries = labelled
        .iter()
        .map(|(_, entry)| entry.clone())
        .collect();
    (task, labelled)
}

/// What each entry is of the log a subtask of `parent`
/// starts out with when it inherits `parts`, in order.
fn inherited(
    parent: &Task,
    labelled: &[(&'static str, LogEntry)],
    parts: &[HistoryPart],
) -> Vec<&'static str> {
    let mut asked = settings(&[]);
    asked.inherit_history = parts.iter().copied().collect();
    let child = parent
        .new_task("child", "Do part of it", &asked, None)
        .unwrap();
    let json = |entry: &LogEntry| format!("{entry:?}");
    child
        .log
        .entries
        .iter()
        .map(|entry| {
            labelled
                .iter()
                .find(|(_, labelled)| {
                    json(labelled) == json(entry)
                })
                .expect("an entry of the parent's log")
                .0
        })
        .collect()
}

#[test]
fn a_subtask_inherits_each_part_of_its_parents_log_with_the_outcomes_of_its_actions()
 {
    let (parent, labelled) = with_every_part();

    assert_eq!(
        inherited(
            &parent,
            &labelled,
            &[HistoryPart::PreActions]
        ),
        ["pre", "pre done"]
    );
    // An invoked controller's answer is part of the work,
    // not a report.
    assert_eq!(
        inherited(
            &parent,
            &labelled,
            &[HistoryPart::Decisions]
        ),
        ["decision", "tool done", "answer", "invoke done"]
    );
    assert_eq!(
        inherited(
            &parent,
            &labelled,
            &[HistoryPart::Reports]
        ),
        ["report"]
    );
    assert_eq!(
        inherited(
            &parent,
            &labelled,
            &[HistoryPart::PostActions]
        ),
        ["post", "post done"]
    );
}

#[test]
fn a_subtask_cannot_hand_its_own_subtasks_more_than_its_parent_allows()
 {
    let parent = parent(&["shell", "search"]);
    let child = parent
        .new_task(
            "child",
            "Do part of it",
            &settings(&["shell"]),
            None,
        )
        .unwrap();

    // Allowed to the parent, but not to the child.
    let error = child
        .new_task(
            "grandchild",
            "Do part of that",
            &settings(&["search"]),
            None,
        )
        .err()
        .unwrap();
    assert!(
        error.contains("may only use tools")
            && error.contains("\"search\""),
        "{error}"
    );
}

#[test]
fn a_subtask_cannot_be_decided_on_by_a_controller_its_parent_does_not_have()
 {
    let parent = parent(&[]);

    let asked = [
        Participant::standing("first"),
        Participant::on_call("stranger"),
    ];
    let error = parent
        .new_task(
            "child",
            "Do part of it",
            &settings(&[]),
            Some(&asked),
        )
        .err()
        .unwrap();
    assert!(
        error.contains(
            "may only be decided on by controllers"
        ) && error.contains("\"stranger\""),
        "{error}"
    );
}

// ---------------------------------------------------------------------------
// Pre and post actions (what they are held to is in
// tests/validate.rs)
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// What a controller is shown (`Task::seen_by`)
// ---------------------------------------------------------------------------

fn message_action(text: &str) -> ContinueActionType {
    ContinueActionType::Message {
        message:   text.to_string(),
        reference: None,
    }
}

/// A task on which `tester` is segregated, whose log has,
/// labelled: a pre action, a decision of `tester`'s that
/// runs a tool and leaves a message, one of `tester`'s that
/// only runs a tool, a decision of `main`'s that runs
/// a tool, and `tester`'s report. Each action has an
/// outcome.
fn with_a_segregated_controller()
-> (Task, Vec<(&'static str, LogEntry)>) {
    let pre = Uuid::new_v4();
    let (ran, said, ran_alone, main_ran) = (
        identified(tool("shell", json!("cargo test"))),
        identified(message_action("The tests pass.")),
        identified(tool(
            "shell",
            json!("cargo test --release"),
        )),
        identified(tool("shell", json!("ls"))),
    );
    let (ran_id, said_id, alone_id, main_id) =
        (ran.id, said.id, ran_alone.id, main_ran.id);
    let labelled = vec![
        (
            "pre",
            LogEntry::PreAction {
                id:       pre,
                action:   tool("shell", json!("ls")),
                optional: false,
            },
        ),
        ("pre done", done(pre)),
        (
            "tester's",
            decision(
                "tester",
                DecisionType::Continue {
                    sequential: false,
                    actions:    vec![ran, said],
                },
                None,
            ),
        ),
        ("tester's tool done", done(ran_id)),
        ("message done", done(said_id)),
        (
            "tester's tool alone",
            decision(
                "tester",
                DecisionType::Continue {
                    sequential: false,
                    actions:    vec![ran_alone],
                },
                None,
            ),
        ),
        ("tool alone done", done(alone_id)),
        (
            "main's",
            decision(
                "main",
                DecisionType::Continue {
                    sequential: false,
                    actions:    vec![main_ran],
                },
                None,
            ),
        ),
        ("main's tool done", done(main_id)),
        (
            "tester's report",
            decision(
                "tester",
                DecisionType::End {
                    action: identified(
                        EndActionType::Complete,
                    ),
                },
                None,
            ),
        ),
    ];
    let mut task = with_controllers(
        vec![
            Participant::standing("main"),
            Participant {
                segregated: true,
                ..Participant::standing("tester")
            },
        ],
        &["shell"],
    );
    task.log.entries = labelled
        .iter()
        .map(|(_, entry)| entry.clone())
        .collect();
    (task, labelled)
}

/// What each entry is of the log `name` is shown of `task`,
/// in order. An entry that is shown changed is labelled
/// with what it was, and a star.
fn shown_to(
    task: &Task,
    labelled: &[(&'static str, LogEntry)],
    name: &str,
) -> Vec<String> {
    let json = |entry: &LogEntry| format!("{entry:?}");
    let id = |entry: &LogEntry| {
        match entry {
            LogEntry::Decision(decision) => {
                Some(decision.decision_type.id)
            }
            _ => None,
        }
    };
    task.seen_by(name)
        .log
        .entries
        .iter()
        .map(|entry| {
            match labelled.iter().find(|(_, labelled)| {
                json(labelled) == json(entry)
            }) {
                Some((label, _)) => label.to_string(),
                None => {
                    let (label, _) = labelled
                        .iter()
                        .find(|(_, labelled)| {
                            id(labelled).is_some()
                                && id(labelled) == id(entry)
                        })
                        .expect("an entry of the log");
                    format!("{label}*")
                }
            }
        })
        .collect()
}

#[test]
fn the_other_controllers_are_shown_only_the_messages_of_a_segregated_controller()
 {
    let (task, labelled) = with_a_segregated_controller();

    // Not its tools or their outcomes, a decision of its
    // without a message, or its report.
    assert_eq!(
        shown_to(&task, &labelled, "main"),
        [
            "pre",
            "pre done",
            "tester's*",
            "message done",
            "main's",
            "main's tool done"
        ]
    );

    let shown = task.seen_by("main").log.entries;
    let testers: Vec<_> = decisions(&shown)
        .into_iter()
        .filter(|decision| decision.controller == "tester")
        .collect();
    let [decision] = &testers[..] else {
        panic!(
            "main should be shown one decision of the tester's: {shown:?}"
        )
    };
    let [message] = actions(decision) else {
        panic!(
            "the decision should hold the message alone: {decision:?}"
        )
    };
    assert!(
        matches!(&message.data, ContinueActionType::Message { message, .. } if message == "The tests pass.")
    );
    assert_eq!(message.reasoning, "The test says so.");
    // The decision's reasoning and metadata may tell of the
    // rest of it.
    assert_eq!(decision.decision_type.reasoning, "");
    assert_eq!(decision.metadata, json!(null));
}
