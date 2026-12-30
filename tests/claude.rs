//! The Claude controller, against a stand-in for its API:
//! what it sends, and what it does with the replies.

mod common;

use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
};

use common::{
    PNG,
    PNG_BASE64,
    api::{Answer, ok, serve},
    decided,
    end,
    erased,
    go,
    invoke,
    run,
    scripted,
    shell,
    task,
    views,
    with_controllers,
};
use holliday::{
    controllers::{
        claude::{ClaudeController, Conversation},
        json::UsesJsonTools,
    },
    core::{
        action::{
            ContinueActionType,
            ContinueActionTypeKind,
        },
        controller::{
            Controller,
            ControllerError,
            DecideAgain,
        },
        decision::DecisionType,
        log::LogEntry,
        task::{Participant, Task},
    },
    runner::{ConfiguredController, Runner},
    serial::log::LogEncoder,
    tools::{read::ReadTool, root::Root, shell::ShellTool},
};
use serde_json::{Value, json};
use uuid::Uuid;

fn tool_use(
    id: &str,
    name: &str,
    input: Value,
) -> Value {
    json!({ "type": "tool_use", "id": id, "name": name, "input": input })
}

// ---------------------------------------------------------------------------
// The controller, against a stand-in for the API
// ---------------------------------------------------------------------------

fn reply(content: Value) -> Value {
    json!({
        "model": "claude-opus-5-5",
        "content": content,
        "stop_reason": "tool_use",
        "usage": { "input_tokens": 10, "output_tokens": 5, "cache_creation_input_tokens": 3, "cache_read_input_tokens": null },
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

/// The log a task starts with is cached apart from the
/// task, so that others that inherit the same log read it
/// from there.
#[tokio::test]
async fn the_log_a_task_starts_with_has_a_cache_breakpoint_of_its_own()
 {
    let (base_url, requests) =
        serve(vec![ok(reply(json!([tool_use(
            "toolu_1",
            "complete",
            json!({ "report": "read it" })
        )])))])
        .await;
    let mut task = greet();
    task.log.entries.push(LogEntry::PreAction {
        id:       Uuid::new_v4(),
        action:   ContinueActionType::Message {
            message:   String::from("Be kind"),
            reference: None,
        },
        optional: false,
    });

    Controller::decide(
        &controller(&base_url),
        &task,
        &[shell()],
        None,
        DecideAgain::OnOutcome,
        &mut Conversation::default(),
    )
    .await
    .unwrap();

    let requests = requests.lock().unwrap();
    let told = requests[0]["messages"][0]["content"]
        .as_array()
        .unwrap();
    let [log, about] = &told[..] else {
        panic!(
            "the log and the task should be told apart: {told:?}"
        )
    };
    assert!(
        log["text"].as_str().unwrap().contains("Be kind")
    );
    assert_eq!(log["cache_control"]["type"], "ephemeral");
    assert!(
        about["text"]
            .as_str()
            .unwrap()
            .starts_with("Task: greet\nGoal: Say hi")
    );
    assert!(about.get("cache_control").is_none());
    // That of the whole request is still there.
    assert_eq!(
        requests[0]["cache_control"]["type"],
        "ephemeral"
    );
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
async fn a_controller_on_call_that_ended_its_answer_is_told_so_when_invoked_again()
 {
    for (ending, told) in [
        ("complete", "answer to the invocation"),
        ("reject", "invocation was refused"),
    ] {
        let ends = |id: &str| {
            ok(reply(json!([tool_use(
                id,
                ending,
                json!({ "report": "looked at it" })
            )])))
        };
        let (base_url, requests) =
            serve(vec![ends("toolu_1"), ends("toolu_2")])
                .await;
        let (main, _) = scripted(|step, _, _| {
            Ok(match step {
                1 | 2 => go(vec![invoke("reviewer")]),
                _ => end(),
            })
        });
        let runner = Runner::new(
            [
                (
                    String::from("main"),
                    ConfiguredController::new(Box::new(
                        main,
                    )),
                ),
                (
                    String::from("reviewer"),
                    ConfiguredController::new(Box::new(
                        controller(&base_url),
                    )),
                ),
            ]
            .into(),
            [].into(),
        );
        let task = with_controllers(
            vec![
                Participant::standing("main"),
                Participant::on_call("reviewer"),
            ],
            &[],
        );

        run(Arc::new(runner), task).await.unwrap();

        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 2, "{ending}");
        let messages =
            requests[1]["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 3, "{ending}");
        assert_eq!(
            messages[1]["content"][0]["id"], "toolu_1",
            "{ending}"
        );
        // The call is answered before anything else is
        // said, and once.
        let content =
            messages[2]["content"].as_array().unwrap();
        assert_eq!(content[0]["type"], "tool_result");
        assert_eq!(content[0]["tool_use_id"], "toolu_1");
        assert_ne!(content[0]["is_error"], true);
        let answer =
            content[0]["content"].as_str().unwrap();
        assert!(
            answer.contains(told),
            "{ending}: {answer}"
        );
        assert!(
            content[1..]
                .iter()
                .all(|block| block["type"] == "text"),
            "{ending}: {content:?}"
        );
    }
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
        json!({ "input_tokens": 10, "output_tokens": 5, "cache_creation_input_tokens": 3, "cache_read_input_tokens": 0 })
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

/// The image is sent to the model, while the log, as it is
/// exported, only has its path.
#[tokio::test]
async fn an_image_that_was_read_is_sent_to_the_model() {
    let dir = std::fs::canonicalize(std::env::temp_dir())
        .unwrap()
        .join(format!("holliday-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("shot.png"), PNG).unwrap();
    let (base_url, requests) = serve(vec![
        ok(reply(json!([tool_use("toolu_1", "read", json!({ "purpose": "look", "input": { "path": "shot.png" } }))]))),
        ok(reply(json!([tool_use("toolu_2", "complete", json!({ "report": "seen" }))]))),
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
            String::from("read"),
            erased(ReadTool {
                dir: Root(dir.clone()),
            }),
        )]
        .into(),
    );
    let mut task = greet();
    task.settings.tools_allowed =
        HashSet::from([String::from("read")]);

    let log = Arc::new(runner).run(task).await.unwrap();
    std::fs::remove_dir_all(&dir).unwrap();

    let requests = requests.lock().unwrap();
    let result = &requests[1]["messages"][2]["content"][0];
    assert_eq!(result["type"], "tool_result");
    assert_eq!(result["is_error"], false);
    assert_eq!(result["content"][0]["type"], "text");
    assert_eq!(
        result["content"][1],
        json!({ "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": PNG_BASE64 } })
    );

    let views = views();
    let encoder = LogEncoder::new(&views, &log);
    let logged =
        serde_json::to_string(&encoder.log(&log).unwrap())
            .unwrap();
    assert!(logged.contains("shot.png"));
    assert!(!logged.contains(PNG_BASE64));
}
