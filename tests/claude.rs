//! The Claude controller: what Claude is offered and told,
//! how its replies are read as decisions, and what the
//! controller does when there is none.

mod common;

use std::{
    collections::{HashSet, VecDeque},
    sync::{Arc, Mutex},
};

use common::{decided, erased, task, with_controllers};
use holliday::{
    controllers::{
        claude::{ClaudeController, Conversation},
        json::{JsonTool, JsonTools},
        llm::{
            Told,
            ToolCall,
            translate::{
                decision,
                news,
                owed,
                results,
                tools,
            },
        },
    },
    core::{
        action::{
            ContinueActionType,
            ContinueActionTypeKind,
            EndActionType,
            WaitUntil,
        },
        controller::{
            Controller,
            ControllerError,
            DecideAgain,
        },
        decision::Decision,
        decision::{
            DecisionType,
            Identified,
            Reasoned,
            RecordedDecisionType,
        },
        log::LogEntry,
        outcome::{
            ActionResult,
            Conclusion,
            Outcome,
            OutcomeStatus,
        },
        task::{Participant, Task},
        tool::{ToolDefinition, ToolValue},
    },
    runner::{ConfiguredController, Runner},
    serial::log::LogEncoder,
    tools::shell::ShellTool,
    tools::{
        edit::EditTool,
        root::Root,
        shell::{ShellProgress, ShellToolOutput},
    },
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use uuid::Uuid;

fn tool_use(
    id: &str,
    name: &str,
    input: Value,
) -> Value {
    json!({ "type": "tool_use", "id": id, "name": name, "input": input })
}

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
        } => (call, content, *is_error),
        Told::Text(text) => {
            panic!("should be a result: {text}")
        }
    }
}

// ---------------------------------------------------------------------------
// What Claude is offered
// ---------------------------------------------------------------------------

fn shell() -> ToolDefinition {
    ToolDefinition {
        name:        String::from("shell"),
        description: String::from("Runs a command."),
    }
}

/// The JSON views of the tools Claude can use in these
/// tests: a shell and an editor.
fn views() -> JsonTools {
    JsonTools::from([
        (
            String::from("shell"),
            Arc::new(ShellTool::new("/"))
                as Arc<dyn JsonTool>,
        ),
        (
            String::from("edit"),
            Arc::new(EditTool {
                dir: Root("/".into()),
            }) as Arc<dyn JsonTool>,
        ),
    ])
}

/// What Claude is told `entries` through, which follow the
/// decision `recorded` on the task's log.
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
fn claude_is_offered_what_the_task_allows() {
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
fn claude_can_invoke_the_controllers_of_the_task_on_call_where_the_task_allows_it()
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
    // `claude_is_offered_what_the_task_allows`).
}

// ---------------------------------------------------------------------------
// How Claude's replies are read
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
fn a_call_whose_action_is_done_by_the_time_claude_is_asked_again_is_answered_with_how_it_ended()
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
    // which the outcomes Claude is told of name.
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

    // Claude is not told again what the results told it:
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

    // What Claude said is the reasoning of the decision;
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
    assert!(decided.calls.is_empty());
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
// The controller, against a stand-in for the API
// ---------------------------------------------------------------------------

/// What the stand-in answers one request with.
struct Answer {
    status:  u16,
    /// Further header lines, each ended by `\r\n`.
    headers: &'static str,
    body:    Value,
}

fn ok(body: Value) -> Answer {
    Answer {
        status: 200,
        headers: "",
        body,
    }
}

/// Stands in for the API: answers each request with the
/// next of `answers`, and keeps the bodies of the requests
/// it got.
async fn serve(
    answers: Vec<Answer>
) -> (String, Arc<Mutex<Vec<Value>>>) {
    let listener =
        TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!(
        "http://{}",
        listener.local_addr().unwrap()
    );
    let requests = Arc::new(Mutex::new(Vec::new()));
    let received = requests.clone();
    let mut answers = VecDeque::from(answers);

    tokio::spawn(async move {
        while let Ok((mut stream, _)) =
            listener.accept().await
        {
            let mut request = Vec::new();
            let body = loop {
                let mut chunk = [0; 4096];
                let read =
                    stream.read(&mut chunk).await.unwrap();
                request.extend_from_slice(&chunk[..read]);
                let Some(end) =
                    request.windows(4).position(|window| {
                        window == b"\r\n\r\n"
                    })
                else {
                    continue;
                };
                let head = String::from_utf8_lossy(
                    &request[..end],
                )
                .to_lowercase();
                let length: usize = head
                    .lines()
                    .find_map(|line| {
                        line.strip_prefix("content-length:")
                    })
                    .map(|length| {
                        length.trim().parse().unwrap()
                    })
                    .unwrap_or(0);
                if request.len() >= end + 4 + length {
                    break serde_json::from_slice(
                        &request[end + 4..end + 4 + length],
                    )
                    .unwrap();
                }
            };
            received.lock().unwrap().push(body);

            let Answer {
                status,
                headers,
                body,
            } = answers.pop_front().unwrap_or_else(|| Answer {
                status: 500,
                headers: "",
                body: json!({ "error": "the stand-in has no answer left" }),
            });
            let body = body.to_string();
            let response = format!(
                "HTTP/1.1 {status} Status\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n{headers}\r\n{body}",
                body.len()
            );
            stream
                .write_all(response.as_bytes())
                .await
                .unwrap();
        }
    });
    (base_url, requests)
}

fn reply(content: Value) -> Value {
    json!({
        "model": "claude-opus-5-5",
        "content": content,
        "stop_reason": "tool_use",
        "usage": { "input_tokens": 10, "output_tokens": 5, "cache_read_input_tokens": null },
    })
}

/// A reply in which Claude says something and decides
/// nothing.
fn chatter() -> Value {
    json!({ "model": "claude-opus-5-5", "content": [{ "type": "text", "text": "On it." }], "stop_reason": "end_turn" })
}

/// A controller that asks the stand-in at `base_url`.
/// `PATH` stands in for the key: it is always set. The
/// warmers are off, so that a test only pings when it asks
/// to.
fn controller(base_url: &str) -> ClaudeController {
    toml::from_str::<ClaudeController>(&format!(
        "api_key_env = \"PATH\"\nbase_url = \"{base_url}\"\nfallbacks = false\nkeep_warm = false"
    ))
    .unwrap()
    .with_tools(views())
}

/// A task that can run the tool `shell` and wait, and
/// nothing else.
fn greet() -> Task {
    let mut task = task(&["main"], &["shell"]);
    task.name = String::from("greet");
    task.goal = String::from("Say hi");
    task.settings.is_forkable = false;
    task.settings.continue_actions_allowed =
        HashSet::from([
            ContinueActionTypeKind::Tool,
            ContinueActionTypeKind::Wait,
        ]);
    task
}

/// Asks the controller for one decision on `greet`, as a
/// controller new to the task.
async fn decide(
    controller: &ClaudeController
) -> Result<Value, ControllerError> {
    let (_, cost) = Controller::decide(
        controller,
        &greet(),
        &[shell()],
        None,
        DecideAgain::OnOutcome,
        &mut Conversation::default(),
    )
    .await?;
    Ok(serde_json::to_value(cost).unwrap())
}

fn unavailable(
    result: Result<Value, ControllerError>
) -> String {
    match result {
        Err(ControllerError::Unavailable(why)) => why,
        other => {
            panic!(
                "the controller should be unavailable: {other:?}"
            )
        }
    }
}

#[tokio::test]
async fn claude_runs_a_task_to_its_end() {
    let (base_url, requests) = serve(vec![
        // No decision: Claude is asked again.
        ok(chatter()),
        ok(reply(json!([
            { "type": "thinking", "thinking": "", "signature": "kept" },
            tool_use("toolu_1", "shell", json!({ "purpose": "greet", "input": { "command": "echo hi" } })),
        ]))),
        // A wait that names nothing waits on the command, if it is still running.
        ok(reply(json!([tool_use("toolu_2", "wait", json!({ "purpose": "see the greeting" }))]))),
        ok(reply(json!([tool_use("toolu_3", "complete", json!({ "report": "greeted" }))]))),
    ])
    .await;
    let runner = Runner::new(
        [(
            String::from("main"),
            ConfiguredController::new(Box::new(
                controller(&base_url),
            )),
        )]
        .into(),
        [(
            String::from("shell"),
            erased(ShellTool::new("/")),
        )]
        .into(),
    );

    let log = Arc::new(runner).run(greet()).await.unwrap();

    let LogEntry::Decision(first) = &log[0] else {
        panic!("the log should start with a decision")
    };
    assert_eq!(first.metadata["usage"]["input_tokens"], 10);
    assert!(
        matches!(log.last(), Some(LogEntry::Decision(last)) if matches!(last.decision_type.data, DecisionType::End { .. }))
    );
    let [command, waiting] = decided(&log)[..] else {
        panic!(
            "a command and a wait should have been decided on: {log:?}"
        )
    };

    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    let names: Vec<&str> = requests[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["shell", "wait", "complete", "reject"]
    );
    assert!(requests[0].get("fallbacks").is_none());
    assert!(
        requests[0]["messages"][0]["content"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("Task: greet\nGoal: Say hi")
    );

    // The conversation only grew: what was sent before is
    // sent again as it was.
    let messages =
        requests[2]["messages"].as_array().unwrap();
    assert_eq!(
        messages[..3],
        requests[1]["messages"].as_array().unwrap()[..]
    );
    assert_eq!(
        messages[3]["content"][0]["signature"],
        "kept"
    );
    // Claude's call is answered with the id the runner gave
    // its action and, as the command is done by now,
    // with what it wrote. That was all that happened, so
    // there is no news: Claude made the decision itself.
    let told = messages[4]["content"].as_array().unwrap();
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0]["tool_use_id"], "toolu_1");
    assert_eq!(
        told[0]["content"],
        format!(
            "Action {command} finished.\n{{\"exit_code\":0,\"session_ended\":false,\"truncated\":false}}\n<output>\nhi\n</output>"
        )
    );
    let told = requests[3]["messages"].as_array().unwrap()
        [6]["content"]
        .as_array()
        .unwrap();
    assert_eq!(told[0]["tool_use_id"], "toolu_2");
    assert_eq!(
        told[0]["content"],
        format!(
            "The wait is over. It was action {waiting}."
        )
    );
}

#[tokio::test]
async fn a_reply_that_was_cut_off_or_does_not_fit_is_no_decision()
 {
    for (stop_reason, why) in [
        ("max_tokens", "cut off at max_tokens"),
        ("model_context_window_exceeded", "context window"),
    ] {
        // Even with a call in it: what was cut off may not
        // be all Claude meant to decide.
        let mut cut_off = reply(json!([tool_use(
            "toolu_1",
            "complete",
            json!({ "report": "done" })
        )]));
        cut_off["stop_reason"] = json!(stop_reason);
        let (base_url, requests) =
            serve(vec![ok(cut_off)]).await;

        let error = unavailable(
            decide(&controller(&base_url)).await,
        );

        assert!(
            error.contains(why),
            "{stop_reason}: {error}"
        );
        // Asking again would not fare any better.
        assert_eq!(
            requests.lock().unwrap().len(),
            1,
            "{stop_reason}"
        );
    }
}

#[tokio::test]
async fn claude_gets_three_replies_to_make_a_decision() {
    let (base_url, requests) = serve(vec![
        ok(chatter()),
        ok(chatter()),
        ok(chatter()),
    ])
    .await;

    let why =
        unavailable(decide(&controller(&base_url)).await);

    assert!(
        why.contains("no decision in 3 replies"),
        "{why}"
    );
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    // Each time it is asked again, Claude is shown its
    // reply and told what was wrong with it.
    let roles: Vec<&str> = requests[2]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|message| message["role"].as_str().unwrap())
        .collect();
    assert_eq!(
        roles,
        ["user", "assistant", "user", "assistant", "user"]
    );
    assert!(
        requests[2]["messages"][2]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("made no decision")
    );
}

#[tokio::test]
async fn the_calls_of_an_invalid_reply_are_answered_in_one_message()
 {
    let (base_url, requests) = serve(vec![
        ok(reply(json!([
            tool_use(
                "toolu_1",
                "shell",
                json!({ "input": { "command": "ls" } })
            ),
            tool_use(
                "toolu_2",
                "wait",
                json!({ "purpose": "see it" })
            ),
        ]))),
        complete_call(),
    ])
    .await;

    decide(&controller(&base_url)).await.unwrap();

    let requests = requests.lock().unwrap();
    let messages =
        requests[1]["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[2]["role"], "user");
    let answers =
        messages[2]["content"].as_array().unwrap();
    assert_eq!(answers.len(), 2);
    for (answer, id) in
        answers.iter().zip(["toolu_1", "toolu_2"])
    {
        assert_eq!(answer["type"], "tool_result");
        assert_eq!(answer["tool_use_id"], id);
        assert_eq!(answer["is_error"], true);
    }
}

#[tokio::test]
async fn a_request_that_cannot_be_built_is_an_error() {
    let why =
        unavailable(decide(&controller("not a url")).await);

    assert!(why.contains("builder error"), "{why}");
}

#[tokio::test]
async fn a_request_that_was_rate_limited_is_sent_again() {
    let limited = Answer {
        status:  429,
        headers: "retry-after: 0\r\n",
        body:    json!({ "error": "slow down" }),
    };
    let complete = reply(json!([tool_use(
        "toolu_1",
        "complete",
        json!({ "report": "nothing to do" })
    )]));
    let (base_url, requests) =
        serve(vec![limited, ok(complete)]).await;

    let cost =
        decide(&controller(&base_url)).await.unwrap();

    assert_eq!(cost["model"], "claude-opus-5-5");
    assert_eq!(
        cost["usage"],
        json!({ "input_tokens": 10, "output_tokens": 5, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0 })
    );
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0], requests[1]);
}

// ---------------------------------------------------------------------------
// Pre and post actions
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Keeping the cache warm
// ---------------------------------------------------------------------------

fn ping_answer(cache_read_input_tokens: u64) -> Answer {
    ok(json!({
        "model": "claude-test",
        "content": [],
        "stop_reason": "max_tokens",
        "usage": { "cache_read_input_tokens": cache_read_input_tokens },
    }))
}

fn count_requests(requests: &Mutex<Vec<Value>>) -> usize {
    requests.lock().unwrap().len()
}

/// Waits until the stand-in has got `count` requests, or
/// fails.
async fn wait_for_requests(
    requests: &Mutex<Vec<Value>>,
    count: usize,
) {
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        async {
            while count_requests(requests) < count {
                tokio::time::sleep(
                    std::time::Duration::from_millis(10),
                )
                .await;
            }
        },
    )
    .await
    .expect("the requests did not arrive");
}

/// Lets requests already in flight finish, so the count can
/// be compared with a later one.
async fn settle() {
    tokio::time::sleep(std::time::Duration::from_millis(
        300,
    ))
    .await;
}

/// A controller that keeps its conversations warm every
/// second, and gives up after 30 s idle.
fn warming_controller(
    base_url: &str,
    keep_warm: bool,
) -> ClaudeController {
    toml::from_str::<ClaudeController>(&format!(
        "api_key_env = \"PATH\"\nbase_url = \"{base_url}\"\nfallbacks = false\nkeep_warm = {keep_warm}\nkeep_warm_margin_secs = 299\nkeep_warm_max_idle_secs = 30"
    ))
    .unwrap()
    .with_tools(views())
}

/// Asks the controller for one decision on `greet`, in
/// `conversation`.
async fn decide_on_greet(
    controller: &ClaudeController,
    conversation: &mut Conversation,
) -> Result<
    holliday::controllers::claude::Cost,
    ControllerError,
> {
    let (_, cost) = Controller::decide(
        controller,
        &greet(),
        &[shell()],
        None,
        DecideAgain::OnOutcome,
        conversation,
    )
    .await?;
    Ok(cost)
}

fn shell_call() -> Answer {
    let call = tool_use(
        "toolu_1",
        "shell",
        json!({ "purpose": "greet", "input": { "command": "echo hi" } }),
    );
    ok(reply(json!([call])))
}

fn complete_call() -> Answer {
    ok(reply(json!([tool_use(
        "toolu_2",
        "complete",
        json!({ "report": "greeted" })
    )])))
}

async fn wait_for(duration: std::time::Duration) {
    tokio::time::sleep(duration).await;
}

#[tokio::test]
async fn an_idle_conversation_has_its_cache_kept_warm_and_billed_to_its_next_decision()
 {
    let (base_url, requests) = serve(vec![
        shell_call(),
        ping_answer(100),
        complete_call(),
    ])
    .await;
    let controller = warming_controller(&base_url, true);
    let mut conversation = Conversation::default();

    decide_on_greet(&controller, &mut conversation)
        .await
        .unwrap();
    wait_for_requests(&requests, 2).await;
    settle().await;

    let sent = requests.lock().unwrap().clone();
    let mut expected_ping = sent[0].clone();
    expected_ping["max_tokens"] = json!(0);
    assert_eq!(sent[1], expected_ping);

    // A second ping would take the answer of the next
    // decision, so stop the warmer before it is due.
    controller
        .warmers
        .stop((greet().name.clone(), conversation.id));

    let cost =
        decide_on_greet(&controller, &mut conversation)
            .await
            .unwrap();
    assert!(
        cost.usage.cache_read_input_tokens >= 100,
        "{:?}",
        cost.usage
    );

    let after_decision = count_requests(&requests);
    wait_for(std::time::Duration::from_millis(1500)).await;
    assert_eq!(count_requests(&requests), after_decision);
}
