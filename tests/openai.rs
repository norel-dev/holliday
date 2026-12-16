//! The OpenAI controller, against a stand-in for its API:
//! what it sends, and what it does with the replies.

mod common;

use std::{collections::HashSet, sync::Arc};

use common::{
    api::{Answer, ok, serve, serve_heads},
    decided,
    erased,
    shell,
    task,
    views,
};
use holliday::{
    controllers::{
        json::UsesJsonTools,
        openai::{Conversation, OpenAiController},
    },
    core::{
        action::ContinueActionTypeKind,
        controller::{
            Controller,
            ControllerError,
            DecideAgain,
        },
        decision::DecisionType,
        log::LogEntry,
        task::Task,
    },
    runner::{ConfiguredController, Runner},
    tools::shell::ShellTool,
};
use serde_json::{Value, json};

/// A call with `arguments` as the model wrote them.
fn tool_call(
    id: &str,
    name: &str,
    arguments: &str,
) -> Value {
    json!({ "id": id, "type": "function", "function": { "name": name, "arguments": arguments } })
}

fn response(
    message: Value,
    finish_reason: &str,
) -> Value {
    json!({
        "model": "some-model-2026",
        "choices": [{ "index": 0, "message": message, "finish_reason": finish_reason }],
        "usage": {
            "prompt_tokens": 100,
            "completion_tokens": 5,
            "total_tokens": 105,
            "prompt_tokens_details": { "cached_tokens": 60, "cache_write_tokens": 30 },
        },
    })
}

/// A reply that makes `calls`, with a field only some
/// servers have.
fn calling(calls: Value) -> Answer {
    ok(response(
        json!({ "role": "assistant", "content": null, "reasoning_content": "kept", "tool_calls": calls }),
        "tool_calls",
    ))
}

fn completing() -> Answer {
    calling(json!([tool_call(
        "call_end",
        "complete",
        r#"{"report": "done"}"#
    )]))
}

fn settings(
    base_url: &str,
    more: &str,
) -> Result<OpenAiController, toml::de::Error> {
    toml::from_str(&format!(
        "model = \"some-model\"\nbase_url = \"{base_url}\"\n{more}"
    ))
}

/// A controller that asks the stand-in at `base_url`.
fn controller(
    base_url: &str,
    more: &str,
) -> OpenAiController {
    settings(base_url, more).unwrap().with_tools(views())
}

/// A task that can run the tool `shell` and wait, and
/// nothing else.
fn greet() -> Task {
    let mut task = task(&["main"], &["shell"]);
    task.settings.is_forkable = false;
    task.settings.continue_actions_allowed =
        HashSet::from([
            ContinueActionTypeKind::Tool,
            ContinueActionTypeKind::Wait,
        ]);
    task
}

/// Asks the controller for one decision on `greet`, as a
/// controller new to the task, and gives what it cost.
async fn decide(
    controller: &OpenAiController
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

#[tokio::test]
async fn a_model_runs_a_task_to_its_end() {
    let (base_url, requests) = serve(vec![
        // No decision: the model is asked again.
        ok(response(
            json!({ "role": "assistant", "content": "On it." }),
            "stop",
        )),
        calling(json!([
            tool_call("call_1", "shell", r#"{"purpose": "greet", "input": {"command": "echo hi"}}"#),
            tool_call("call_2", "shell", r#"{"purpose": "greet again", "input": {"command": "echo ho"}}"#),
        ])),
        calling(json!([tool_call("call_3", "wait", r#"{"purpose": "see both"}"#)])),
        completing(),
    ])
    .await;
    let runner = Runner::new(
        [(
            String::from("main"),
            ConfiguredController::new(Box::new(
                controller(&base_url, ""),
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

    assert!(
        matches!(log.last(), Some(LogEntry::Decision(last)) if matches!(last.decision_type.data, DecisionType::End { .. }))
    );
    assert_eq!(decided(&log).len(), 3);

    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    let first = &requests[0];
    assert_eq!(first["model"], "some-model");
    assert_eq!(first["messages"][0]["role"], "system");
    assert_eq!(first["messages"][1]["role"], "user");
    let tool = &first["tools"][0];
    assert_eq!(tool["type"], "function");
    assert_eq!(tool["function"]["name"], "shell");
    assert_eq!(
        tool["function"]["parameters"]["type"],
        "object"
    );

    // The conversation only grew, and the reply is sent
    // back as it was received.
    let before =
        requests[1]["messages"].as_array().unwrap();
    let messages =
        requests[2]["messages"].as_array().unwrap();
    assert_eq!(messages[..before.len()], before[..]);
    let reply = &messages[before.len()];
    assert_eq!(reply["reasoning_content"], "kept");
    assert_eq!(reply["tool_calls"][0]["id"], "call_1");
    // Each call is answered right after it, in a message of
    // its own.
    for (message, call) in messages[before.len() + 1..]
        .iter()
        .zip(["call_1", "call_2"])
    {
        assert_eq!(message["role"], "tool");
        assert_eq!(message["tool_call_id"], call);
    }
    assert!(messages.len() >= before.len() + 3);
}

#[tokio::test]
async fn no_token_is_counted_twice() {
    let (base_url, _) = serve(vec![completing()]).await;

    let cost =
        decide(&controller(&base_url, "")).await.unwrap();

    assert_eq!(
        cost,
        json!({
            "model": "some-model-2026",
            "usage": {
                "input_tokens": 10,
                "output_tokens": 5,
                "cache_creation_input_tokens": 30,
                "cache_read_input_tokens": 60,
            },
        })
    );
}

/// Servers differ in what they count, and some count
/// nothing.
#[tokio::test]
async fn a_server_need_not_count_tokens() {
    let mut body = completing().body;
    body.as_object_mut().unwrap().remove("usage");
    let (base_url, _) = serve(vec![ok(body)]).await;

    let cost =
        decide(&controller(&base_url, "")).await.unwrap();

    assert_eq!(cost["usage"]["input_tokens"], 0);
}

/// A server may read the arguments of the calls it is sent
/// back, and refuse the whole conversation over them.
#[tokio::test]
async fn arguments_that_are_no_object_are_sent_back_as_one()
{
    for arguments in ["{\"report\": \"do", "\"done\"", ""] {
        let (base_url, requests) = serve(vec![
            calling(json!([tool_call(
                "call_1", "complete", arguments
            )])),
            completing(),
        ])
        .await;

        decide(&controller(&base_url, "")).await.unwrap();

        let requests = requests.lock().unwrap();
        let messages =
            requests[1]["messages"].as_array().unwrap();
        let [.., reply, answer] = &messages[..] else {
            panic!("too few messages: {messages:?}")
        };
        let sent: Value = serde_json::from_str(
            reply["tool_calls"][0]["function"]["arguments"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            sent,
            json!({ "invalid_arguments": arguments })
        );
        assert_eq!(answer["tool_call_id"], "call_1");
        assert!(
            answer["content"]
                .as_str()
                .unwrap()
                .contains("Invalid input"),
            "{answer}"
        );
    }
}

#[tokio::test]
async fn a_reply_that_cannot_be_decided_by_is_an_error() {
    let call = json!([tool_call(
        "call_1",
        "complete",
        r#"{"report": "done"}"#
    )]);
    let message =
        json!({ "role": "assistant", "tool_calls": call });
    let mut none = response(Value::Null, "stop");
    none["choices"] = json!([]);
    for (body, why) in [
        (response(message.clone(), "length"), "cut off"),
        (
            response(message, "content_filter"),
            "content filter",
        ),
        (
            response(
                json!({ "role": "assistant", "refusal": "I won't." }),
                "stop",
            ),
            "I won't.",
        ),
        (none, "no reply"),
    ] {
        let (base_url, requests) =
            serve(vec![ok(body)]).await;

        let error = decide(&controller(&base_url, ""))
            .await
            .unwrap_err();

        assert!(
            matches!(&error, ControllerError::Unavailable(error) if error.contains(why)),
            "{why}: {error}"
        );
        assert_eq!(requests.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn a_key_is_sent_only_if_the_config_names_one() {
    let (base_url, heads) =
        serve_heads(vec![completing(), completing()]).await;

    decide(&controller(&base_url, "")).await.unwrap();
    // `PATH` stands in for the key: it is always set.
    decide(&controller(
        &base_url,
        "api_key_env = \"PATH\"",
    ))
    .await
    .unwrap();

    let heads = heads.lock().unwrap().clone();
    assert!(
        heads[0].starts_with("post /chat/completions ")
    );
    assert!(!heads[0].contains("authorization:"));
    assert!(heads[1].contains("authorization: bearer "));

    let error = decide(&controller(
        &base_url,
        "api_key_env = \"HOLLIDAY_UNSET_KEY\"",
    ))
    .await
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("HOLLIDAY_UNSET_KEY is not set")
    );
}

#[tokio::test]
async fn further_fields_are_sent_as_the_config_gives_them()
{
    let (base_url, requests) =
        serve(vec![completing()]).await;

    decide(&controller(
        &base_url,
        "[request]\nreasoning_effort = \"low\"\nmax_completion_tokens = 4000\nnested = { on = true }",
    ))
    .await
    .unwrap();

    let request = &requests.lock().unwrap()[0];
    assert_eq!(request["reasoning_effort"], "low");
    assert_eq!(request["max_completion_tokens"], 4000);
    assert_eq!(request["nested"], json!({ "on": true }));
}

#[test]
fn fields_the_controller_depends_on_cannot_be_set() {
    for field in ["model", "messages", "tools", "stream"] {
        let error = settings(
            "http://localhost",
            &format!("[request]\n{field} = true"),
        )
        .unwrap_err();

        assert!(
            error.to_string().contains(field),
            "{error}"
        );
    }
}
