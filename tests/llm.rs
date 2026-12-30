//! What the controllers that decide through a model share:
//! what the model is offered and told, how its replies are
//! read as decisions, and how it is asked for one.

mod common;

use std::collections::{HashSet, VecDeque};

use common::{
    PNG,
    PNG_BASE64,
    settings,
    shell,
    start,
    task,
    views,
    with_controllers,
};
use holliday::{
    controllers::llm::{
        self,
        Conversation,
        Llm,
        Reply,
        Told,
        Tool,
        ToolCall,
        Usage,
        translate::{
            briefing,
            decision,
            news,
            owed,
            results,
            tools,
        },
    },
    core::{
        action::{
            ContinueActionType,
            ContinueActionTypeKind,
            EndActionType,
            WaitUntil,
        },
        controller::{ControllerError, DecideAgain},
        decision::{
            Decision,
            DecisionType,
            Identified,
            Reasoned,
            RecordedDecisionType,
        },
        log::{HistoryPart, LogEntry},
        outcome::{
            ActionResult,
            Conclusion,
            Outcome,
            OutcomeStatus,
        },
        task::{Participant, Task},
        tool::{ToolDefinition, ToolValue},
    },
    image,
    serial::log::LogEncoder,
    tools::{
        read::ReadToolOutput,
        shell::{ShellProgress, ShellToolOutput},
    },
};
use serde_json::{Value, json};
use uuid::Uuid;

fn call(
    id: &str,
    name: &str,
    input: Value,
) -> ToolCall {
    ToolCall {
        id: id.to_string(),
        name: name.to_string(),
        input,
    }
}

/// The call that `told` is the result of, what it says, and
/// whether it is an error.
fn result(told: &Told) -> (&str, &str, bool) {
    match told {
        Told::Result {
            call,
            content,
            is_error,
            ..
        } => (call, content, *is_error),
        Told::Text(text) | Told::Prefix(text) => {
            panic!("should be a result: {text}")
        }
    }
}

// ---------------------------------------------------------------------------
// What a model is offered
// ---------------------------------------------------------------------------

/// What the model is told `entries` through, which follow
/// the decision `recorded` on the task's log.
fn told_after(
    recorded: &Identified<RecordedDecisionType>,
    entries: &[LogEntry],
) -> Vec<LogEntry> {
    let mut log = vec![LogEntry::Decision(Decision {
        controller:    String::from("main"),
        decision_type: recorded.clone(),
        invocation:    None,
        metadata:      Value::Null,
    })];
    log.extend_from_slice(entries);
    log
}

fn names(
    task: &Task,
    definitions: &[ToolDefinition],
) -> Vec<String> {
    tools(task, definitions, &views())
        .unwrap()
        .into_iter()
        .map(|tool| tool.name)
        .collect()
}

#[test]
fn a_model_is_offered_what_the_task_allows() {
    let mut task = task(&["main"], &["shell"]);
    assert_eq!(
        names(&task, &[shell()]),
        [
            "shell",
            "start_task",
            "cancel",
            "wait",
            "message",
            "complete",
            "reject"
        ]
    );

    // A task that cannot be forked has no subtasks to
    // start.
    task.settings.is_forkable = false;
    assert_eq!(
        names(&task, &[shell()]),
        [
            "shell", "cancel", "wait", "message",
            "complete", "reject"
        ]
    );

    // The task can always be ended.
    task.settings.continue_actions_allowed =
        HashSet::from([ContinueActionTypeKind::Wait]);
    assert_eq!(
        names(&task, &[shell()]),
        ["wait", "complete", "reject"]
    );
}

#[test]
fn a_model_can_invoke_the_controllers_of_the_task_on_call_where_the_task_allows_it()
 {
    let mut task = with_controllers(
        vec![
            Participant::standing("main"),
            Participant::on_call("reviewer"),
            Participant::on_call("auditor"),
        ],
        &[],
    );
    let offered = tools(&task, &[], &views()).unwrap();
    let invoke = offered
        .iter()
        .find(|tool| tool.name == "invoke")
        .expect("invoke should be offered");
    assert_eq!(
        invoke.input_schema["properties"]["controller"]["enum"],
        json!(["reviewer", "auditor"])
    );

    // Not where the task does not allow it.
    task.settings
        .continue_actions_allowed
        .remove(&ContinueActionTypeKind::Invoke);
    assert!(
        !names(&task, &[])
            .contains(&String::from("invoke"))
    );
    // Nor where no controller is on call (as in
    // `a_model_is_offered_what_the_task_allows`).
}

// ---------------------------------------------------------------------------
// How a model's replies are read
// ---------------------------------------------------------------------------

/// The decision as the runner records it: with an id for it
/// and each of its actions.
fn record(
    decision: Reasoned<DecisionType>
) -> Identified<RecordedDecisionType> {
    fn identify<A>(reasoned: Reasoned<A>) -> Identified<A> {
        Identified {
            id:        Uuid::new_v4(),
            data:      reasoned.data,
            reasoning: reasoned.reasoning,
        }
    }
    let data = match decision.data {
        DecisionType::Continue {
            sequential,
            actions,
        } => {
            DecisionType::Continue {
                sequential,
                actions: actions
                    .into_iter()
                    .map(identify)
                    .collect(),
            }
        }
        DecisionType::End {
            action,
        } => {
            DecisionType::End {
                action: identify(action),
            }
        }
    };
    identify(Reasoned {
        data,
        reasoning: decision.reasoning,
    })
}

#[test]
fn a_wait_that_names_nothing_waits_on_all_that_earlier_replies_started_and_is_running()
 {
    let earlier = Uuid::new_v4();
    let calls = [
        call(
            "a",
            "shell",
            json!({ "purpose": "look", "input": { "command": "ls" } }),
        ),
        call(
            "b",
            "wait",
            json!({ "purpose": "need the listing" }),
        ),
    ];

    let decided = decision(
        &[],
        &calls,
        &HashSet::from([earlier]),
        &HashSet::from([earlier]),
        &views(),
    )
    .ok()
    .unwrap();

    let DecisionType::Continue {
        actions,
        ..
    } = &decided.decision.data
    else {
        panic!("should continue")
    };
    let ContinueActionType::Wait {
        action_ids,
        until,
        ..
    } = &actions[1].data
    else {
        panic!("should wait")
    };
    assert_eq!(*until, WaitUntil::Done);
    // Not on the command of the same reply, which has no id
    // yet.
    assert_eq!(*action_ids, [earlier]);
    assert_eq!(
        decided.decision.reasoning,
        "look\nneed the listing"
    );
    // Each call is answered once the runner has recorded
    // the decision, with the id it gave the call's action:
    // here the command is still running, and the wait is
    // over.
    let recorded = record(decided.decision);
    let DecisionType::Continue {
        actions,
        ..
    } = &recorded.data
    else {
        panic!("should continue")
    };
    let entries = [done(
        actions[1].id,
        Conclusion::Finished {
            result: ActionResult::None,
        },
    )];
    let views = views();
    let log = told_after(&recorded, &entries);
    let (results, answered) = results(
        &owed(&decided.calls, &recorded),
        &entries,
        &LogEncoder::new(&views, &log),
    );
    assert_eq!(results.len(), 2);
    assert_eq!(result(&results[0]).0, "a");
    assert_eq!(
        result(&results[0]).1,
        format!("Started as action {}.", actions[0].id)
    );
    assert_eq!(
        result(&results[1]).1,
        format!(
            "The wait is over. It was action {}.",
            actions[1].id
        )
    );
    assert_eq!(answered, HashSet::from([actions[1].id]));
}

#[test]
fn a_reply_runs_in_order_when_any_of_its_calls_asks_for_it_and_side_by_side_otherwise()
 {
    let edit = |id: &str, sequential: Option<bool>| {
        let mut input = json!({ "purpose": "edit", "input": { "path": "a.rs", "old": "a", "new": "b" } });
        if let Some(sequential) = sequential {
            input["sequential"] = json!(sequential);
        }
        call(id, "edit", input)
    };
    let sequential = |calls: &[ToolCall]| {
        let decided = decision(
            &[],
            calls,
            &HashSet::new(),
            &HashSet::new(),
            &views(),
        )
        .ok()
        .unwrap();
        let DecisionType::Continue {
            sequential,
            actions,
        } = decided.decision.data
        else {
            panic!("should continue")
        };
        assert_eq!(actions.len(), calls.len());
        sequential
    };

    assert!(!sequential(&[
        edit("a", None),
        edit("b", None)
    ]));
    assert!(!sequential(&[
        edit("a", Some(false)),
        edit("b", None)
    ]));
    assert!(sequential(&[
        edit("a", None),
        edit("b", Some(true))
    ]));
    assert!(sequential(&[
        edit("a", Some(true)),
        edit("b", Some(false))
    ]));
}

fn done(
    action_id: Uuid,
    conclusion: Conclusion,
) -> LogEntry {
    LogEntry::Outcome(Outcome {
        action_id,
        status: OutcomeStatus::Done(conclusion),
    })
}

fn progress(
    action_id: Uuid,
    output: &str,
) -> LogEntry {
    LogEntry::Outcome(Outcome {
        action_id,
        status: OutcomeStatus::Progressing {
            progress: Some(ToolValue::new(ShellProgress {
                output: output.to_string(),
            })),
        },
    })
}

#[test]
fn a_call_whose_action_is_done_by_the_time_the_model_is_asked_again_is_answered_with_how_it_ended()
 {
    let shell = |id: &str, command: &str| {
        call(
            id,
            "shell",
            json!({ "purpose": "run", "input": { "command": command } }),
        )
    };
    let calls = [
        shell("a", "cargo test"),
        shell("b", "false"),
        shell("c", "cargo build"),
        call(
            "d",
            "message",
            json!({ "purpose": "tell them", "message": "Testing." }),
        ),
    ];
    let decided = decision(
        &[],
        &calls,
        &HashSet::new(),
        &HashSet::new(),
        &views(),
    )
    .ok()
    .unwrap();
    let recorded = record(decided.decision);
    let DecisionType::Continue {
        actions,
        ..
    } = &recorded.data
    else {
        panic!("should continue")
    };
    let [tested, failed, building, told] =
        [0, 1, 2, 3].map(|index| actions[index].id);
    let output = ShellToolOutput {
        exit_code:     Some(0),
        output:        String::from("ok\n2 passed\n"),
        truncated:     false,
        session_ended: false,
    };
    let entries = [
        progress(tested, "ok\n"),
        progress(building, "Compiling holliday\n"),
        done(
            told,
            Conclusion::Finished {
                result: ActionResult::None,
            },
        ),
        progress(tested, "2 passed\n"),
        done(
            tested,
            Conclusion::Finished {
                result: ActionResult::Tool(ToolValue::new(
                    output,
                )),
            },
        ),
        done(
            failed,
            Conclusion::Failed {
                error: String::from("It exited with 1."),
                log:   None,
            },
        ),
    ];

    let views = views();
    let log = told_after(&recorded, &entries);
    let log = LogEncoder::new(&views, &log);
    let (results, answered) = results(
        &owed(&decided.calls, &recorded),
        &entries,
        &log,
    );

    // What the command wrote is given as it is, not escaped
    // in JSON with the rest of its result.
    assert_eq!(result(&results[0]).0, "a");
    assert_eq!(
        result(&results[0]).1,
        format!(
            "Action {tested} finished.\n{{\"exit_code\":0,\"session_ended\":false,\"truncated\":false}}\n<output>\nok\n2 passed\n</output>"
        )
    );
    assert!(!result(&results[0]).2);
    assert_eq!(
        result(&results[1]).1,
        format!(
            "Action {failed} failed: It exited with 1."
        )
    );
    assert!(result(&results[1]).2);
    // One that is still running is answered with its id,
    // which the outcomes the model is told of name.
    assert_eq!(
        result(&results[2]).1,
        format!("Started as action {building}.")
    );
    assert_eq!(
        result(&results[3]).1,
        format!("Sent as action {told}.")
    );
    assert_eq!(
        answered,
        HashSet::from([tested, failed, told])
    );

    // The model is not told again what the results told it:
    // progress included.
    let news =
        news(&entries, &HashSet::new(), &answered, &log)
            .unwrap()
            .unwrap();
    assert_eq!(news.lines().count(), 1, "{news}");
    assert!(
        news.contains(&building.to_string())
            && news.contains("Compiling"),
        "{news}"
    );
}

/// What the model is told of reading the image at `path`,
/// which was one when it was read.
fn told_of_image(path: &std::path::Path) -> Told {
    let decided = decision(
        &[],
        &[call(
            "a",
            "read",
            json!({ "purpose": "look", "input": { "path": "shot.png" } }),
        )],
        &HashSet::new(),
        &HashSet::new(),
        &views(),
    )
    .ok()
    .unwrap();
    let recorded = record(decided.decision);
    let DecisionType::Continue {
        actions,
        ..
    } = &recorded.data
    else {
        panic!("should continue")
    };
    let entries = [done(
        actions[0].id,
        Conclusion::Finished {
            result: ActionResult::Tool(ToolValue::new(
                ReadToolOutput {
                    image: Some(path.display().to_string()),
                    ..ReadToolOutput::default()
                },
            )),
        },
    )];
    let views = views();
    let log = told_after(&recorded, &entries);
    let (mut results, _) = results(
        &owed(&decided.calls, &recorded),
        &entries,
        &LogEncoder::new(&views, &log),
    );
    results.remove(0)
}

#[test]
fn an_image_that_was_read_is_loaded_when_the_model_is_told_of_it()
 {
    let dir = std::fs::canonicalize(std::env::temp_dir())
        .unwrap()
        .join(format!("holliday-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("shot.png");

    std::fs::write(&path, PNG).unwrap();
    let shown = told_of_image(&path);
    std::fs::write(&path, "text by now").unwrap();
    let replaced = told_of_image(&path);
    std::fs::File::create(&path)
        .unwrap()
        .set_len(image::MAX_BYTES + 1)
        .unwrap();
    let grown = told_of_image(&path);
    std::fs::remove_file(&path).unwrap();
    let gone = told_of_image(&path);
    let elsewhere = dir.join("elsewhere.png");
    std::fs::write(&elsewhere, PNG).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &path).unwrap();
    let moved = told_of_image(&path);
    std::fs::remove_dir_all(&dir).unwrap();

    // Its data is in no log that is written of it.
    assert!(!format!("{shown:?}").contains(PNG_BASE64));
    let Told::Result {
        content,
        image: Some(image),
        is_error: false,
        ..
    } = shown
    else {
        panic!("the image should be shown: {shown:?}")
    };
    assert!(content.contains("shot.png"), "{content}");
    assert_eq!(image.media_type, "image/png");
    assert_eq!(image.data, PNG_BASE64);

    for (told, why) in [
        (replaced, "no longer an image"),
        (grown, "too large"),
        (gone, "could not be read"),
        (moved, "leads to another file"),
    ] {
        let (_, content, is_error) = result(&told);
        assert!(content.contains(why), "{content}");
        assert!(is_error);
        assert!(matches!(
            told,
            Told::Result {
                image: None,
                ..
            }
        ));
    }
}

#[test]
fn each_call_of_a_reply_is_an_action_of_the_decision() {
    let (running, watched) =
        (Uuid::new_v4(), Uuid::new_v4());
    let settings = serde_json::to_value(
        task(&["main"], &["shell"]).settings,
    )
    .unwrap();
    let calls = [
        call(
            "a",
            "cancel",
            json!({ "purpose": "too slow", "action_id": running }),
        ),
        call(
            "b",
            "start_task",
            json!({ "purpose": "split it", "name": "half", "goal": "Do half", "settings": settings }),
        ),
        call(
            "c",
            "wait",
            json!({ "purpose": "watch", "action_ids": [watched], "until": "progress" }),
        ),
    ];

    let decided = decision(
        &[String::from("Changing course.")],
        &calls,
        &HashSet::from([running]),
        &HashSet::from([running, watched]),
        &views(),
    )
    .ok()
    .unwrap();

    // What the model said is the reasoning of the decision;
    // each call keeps its own.
    assert_eq!(
        decided.decision.reasoning,
        "Changing course."
    );
    let DecisionType::Continue {
        sequential,
        actions,
    } = &decided.decision.data
    else {
        panic!("should continue")
    };
    assert!(!sequential);
    assert_eq!(actions.len(), 3);
    assert!(
        matches!(&actions[0].data, ContinueActionType::Cancel { action_id } if *action_id == running)
    );
    assert_eq!(actions[0].reasoning, "too slow");
    assert!(
        matches!(&actions[1].data, ContinueActionType::Task { name, goal, .. } if name == "half" && goal == "Do half")
    );
    // A wait that names its actions waits on those alone.
    assert!(matches!(
        &actions[2].data,
        ContinueActionType::Wait { action_ids, until: WaitUntil::Progress, .. } if *action_ids == [watched]
    ));
    // Every call is answered, in order.
    let recorded = record(decided.decision);
    let views = views();
    let log = told_after(&recorded, &[]);
    let (results, _) = results(
        &owed(&decided.calls, &recorded),
        &[],
        &LogEncoder::new(&views, &log),
    );
    let answered: Vec<&str> =
        results.iter().map(|told| result(told).0).collect();
    assert_eq!(answered, ["a", "b", "c"]);
}

#[test]
fn a_call_that_ends_the_task_is_the_whole_decision() {
    let calls = [call(
        "a",
        "reject",
        json!({ "report": "not worth it" }),
    )];

    let decided = decision(
        &[],
        &calls,
        &HashSet::new(),
        &HashSet::new(),
        &views(),
    )
    .ok()
    .unwrap();

    let DecisionType::End {
        action,
    } = &decided.decision.data
    else {
        panic!("should end the task")
    };
    assert!(matches!(action.data, EndActionType::Reject));
    assert_eq!(action.reasoning, "not worth it");
    // It is owed a result like any other call, for when the
    // controller is on call and invoked again.
    assert_eq!(decided.calls, ["a"]);
}

#[test]
fn a_reply_that_is_no_decision_is_answered_call_by_call() {
    let calls = [
        call(
            "a",
            "shell",
            json!({ "input": { "command": "ls" } }),
        ),
        call("b", "complete", json!({ "report": "done" })),
    ];

    let answer = decision(
        &[],
        &calls,
        &HashSet::new(),
        &HashSet::new(),
        &views(),
    )
    .err()
    .unwrap();

    assert_eq!(answer.len(), 2);
    let (id, why, is_error) = result(&answer[0]);
    assert_eq!((id, is_error), ("a", true));
    assert!(why.contains("purpose"), "{why}");
    let (id, why, is_error) = result(&answer[1]);
    assert_eq!((id, is_error), ("b", true));
    assert!(why.contains("only call"), "{why}");

    let answer = decision(
        &[String::from("All done!")],
        &[],
        &HashSet::new(),
        &HashSet::new(),
        &views(),
    )
    .err()
    .unwrap();
    assert!(matches!(answer[..], [Told::Text(_)]));
}

/// Arguments that are not valid JSON reach `decision` as
/// the string the model wrote.
#[test]
fn a_call_whose_arguments_could_not_be_read_is_answered_with_an_error()
 {
    for name in ["shell", "wait", "complete"] {
        let broken = call(
            "a",
            name,
            json!("{\"purpose\": \"look\", "),
        );

        let answer = decision(
            &[],
            &[broken],
            &HashSet::new(),
            &HashSet::new(),
            &views(),
        )
        .err()
        .unwrap();

        let (id, why, is_error) = result(&answer[0]);
        assert_eq!((id, is_error), ("a", true), "{name}");
        assert!(
            why.contains("Invalid input"),
            "{name}: {why}"
        );
    }
}

// ---------------------------------------------------------------------------
// What a model is told first
// ---------------------------------------------------------------------------

/// Tasks that inherit the same log share the cache of it
/// only if what they are told is the same to the letter up
/// to its end.
#[test]
fn tasks_that_inherit_the_same_log_are_told_it_first_and_alike()
 {
    let mut parent = task(&["main"], &["shell"]);
    // An action with settings, whose sets have no order of
    // their own.
    let inherited = Uuid::new_v4();
    parent.log.entries.push(LogEntry::PreAction {
        id:       inherited,
        action:   start("search", settings(&["shell"])),
        optional: false,
    });
    let mut inheriting = settings(&["shell"]);
    inheriting.inherit_history =
        [HistoryPart::PreActions].into();
    let told = |name: &str, goal: &str| {
        let task = parent
            .new_task(name, goal, &inheriting, None)
            .unwrap();
        let views = views();
        let log =
            LogEncoder::new(&views, &task.log.entries);
        briefing(&task, &log).unwrap()
    };

    let first = told("first", "Look for gaps");
    let second = told("second", "Look for bias");

    let [Told::Prefix(log), Told::Text(about)] = &first[..]
    else {
        panic!("the log should come first: {first:?}")
    };
    assert!(log.contains(&inherited.to_string()), "{log}");
    assert!(!log.contains("first"), "{log}");
    assert!(
        about.starts_with(
            "Task: first\nGoal: Look for gaps"
        ),
        "{about}"
    );
    assert_eq!(first[0], second[0]);
    assert_ne!(first[1], second[1]);
}

// ---------------------------------------------------------------------------
// Asking a model for a decision
// ---------------------------------------------------------------------------

/// A model whose provider takes each thing it is told in a
/// message of its own, and whose messages are plain text.
struct Fake {
    replies: VecDeque<Reply<String>>,
    /// The messages of each request it got.
    asked:   Vec<Vec<String>>,
}

impl Llm for Fake {
    type Message = String;

    async fn ask(
        &mut self,
        _system: &str,
        _tools: &[Tool],
        messages: &[String],
    ) -> Result<Reply<String>, ControllerError> {
        self.asked.push(messages.to_vec());
        self.replies.pop_front().ok_or_else(|| {
            ControllerError::Unavailable(String::from(
                "the fake has no reply left",
            ))
        })
    }

    fn tell(
        &self,
        told: Vec<Told>,
    ) -> Vec<String> {
        told.into_iter()
            .map(|told| {
                match told {
                    Told::Text(text)
                    | Told::Prefix(text) => text,
                    Told::Result {
                        call,
                        ..
                    } => format!("result of {call}"),
                }
            })
            .collect()
    }
}

#[tokio::test]
async fn a_provider_can_take_each_result_in_a_message_of_its_own()
 {
    let usage = Usage {
        input_tokens:                1,
        output_tokens:               2,
        cache_creation_input_tokens: 3,
        cache_read_input_tokens:     4,
    };
    let reply = |model: &str, message: &str, calls| {
        Reply {
            model: model.to_string(),
            usage,
            said: Vec::new(),
            calls,
            messages: vec![message.to_string()],
        }
    };
    let mut fake = Fake {
        replies: VecDeque::from([
            // Neither call says what it is for.
            reply(
                "first",
                "invalid",
                vec![
                    call("a", "wait", json!({})),
                    call("b", "wait", json!({})),
                ],
            ),
            reply(
                "second",
                "valid",
                vec![call(
                    "c",
                    "complete",
                    json!({ "report": "done" }),
                )],
            ),
        ]),
        asked:   Vec::new(),
    };

    let (decision, cost) = llm::decide(
        &mut fake,
        &task(&["main"], &["shell"]),
        &[shell()],
        &views(),
        None,
        DecideAgain::OnOutcome,
        &mut Conversation::default(),
    )
    .await
    .unwrap();

    assert!(matches!(
        decision.data,
        DecisionType::End { .. }
    ));
    let [first, second] = &fake.asked[..] else {
        panic!("should be asked twice: {:?}", fake.asked)
    };
    assert_eq!(first.len(), 1);
    assert_eq!(second[..1], first[..]);
    assert_eq!(
        second[1..],
        ["invalid", "result of a", "result of b"]
    );
    // Both replies are billed to the decision, which the
    // last one made.
    assert_eq!(cost.model, "second");
    assert_eq!(
        cost.usage,
        Usage {
            input_tokens:                2,
            output_tokens:               4,
            cache_creation_input_tokens: 6,
            cache_read_input_tokens:     8,
        }
    );
}
