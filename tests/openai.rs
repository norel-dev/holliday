//! The OpenAI controller, against a stand-in for its API:
//! what it sends, and what it does with the replies.

mod common;

use std::{collections::HashSet, sync::Arc};

use common::{
    PNG,
    PNG_BASE64,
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
    serial::log::LogEncoder,
    tools::{read::ReadTool, root::Root, shell::ShellTool},
};
use serde_json::{Value, json};

/// A call with `arguments` as the model wrote them.
fn tool_call(
    id: &str,
    name: &str,
    arguments: &str,
) -> Value {
    json!({ "type": "function_call", "id": format!("fc_{id}"), "call_id": id, "name": name, "arguments": arguments })
}

/// A message with one part.
fn message(part: Value) -> Value {
    json!({ "type": "message", "role": "assistant", "content": [part] })
}

fn response(output: Value) -> Value {
    json!({
        "model": "some-model-2026",
        "status": "completed",
        "incomplete_details": null,
        "error": null,
        "output": output,
        "usage": {
            "input_tokens": 100,
            "output_tokens": 5,
            "total_tokens": 105,
            "input_tokens_details": { "cached_tokens": 60, "cache_write_tokens": 30 },
        },
    })
}

/// A reply that reasons, then makes `calls`.
fn calling(calls: &[Value]) -> Answer {
    let mut output = vec![
        json!({ "type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "kept" }),
    ];
    output.extend_from_slice(calls);
    ok(response(Value::Array(output)))
}

fn completing() -> Answer {
    calling(&[tool_call(
        "call_end",
        "complete",
        r#"{"report": "done"}"#,
    )])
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
        ok(response(json!([message(
            json!({ "type": "output_text", "text": "On it." })
        )]))),
        calling(&[
            tool_call("call_1", "shell", r#"{"purpose": "greet", "input": {"command": "echo hi"}}"#),
            tool_call("call_2", "shell", r#"{"purpose": "greet again", "input": {"command": "echo ho"}}"#),
        ]),
        calling(&[tool_call("call_3", "wait", r#"{"purpose": "see both"}"#)]),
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
    assert_eq!(first["store"], false);
    assert!(
        first["instructions"]
            .as_str()
            .unwrap()
            .starts_with("You are a controller")
    );
    assert_eq!(first["input"][0]["role"], "user");
    let tool = &first["tools"][0];
    assert_eq!(tool["type"], "function");
    assert_eq!(tool["name"], "shell");
    assert_eq!(tool["parameters"]["type"], "object");
    // The schemas have optional fields.
    assert_eq!(tool["strict"], false);

    // The conversation only grew, and the reply is sent
    // back as it was received.
    let before = requests[1]["input"].as_array().unwrap();
    let input = requests[2]["input"].as_array().unwrap();
    assert_eq!(input[..before.len()], before[..]);
    let since = &input[before.len()..];
    assert_eq!(since[0]["encrypted_content"], "kept");
    assert_eq!(since[1]["call_id"], "call_1");
    assert_eq!(since[2]["call_id"], "call_2");
    // Each call is answered in an item of its own.
    for (item, call) in
        since[3..5].iter().zip(["call_1", "call_2"])
    {
        assert_eq!(item["type"], "function_call_output");
        assert_eq!(item["call_id"], call);
    }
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
            calling(&[tool_call(
                "call_1", "complete", arguments,
            )]),
            completing(),
        ])
        .await;

        decide(&controller(&base_url, "")).await.unwrap();

        let requests = requests.lock().unwrap();
        let input =
            requests[1]["input"].as_array().unwrap();
        let [.., call, answer] = &input[..] else {
            panic!("too few items: {input:?}")
        };
        let sent: Value = serde_json::from_str(
            call["arguments"].as_str().unwrap(),
        )
        .unwrap();
        assert_eq!(
            sent,
            json!({ "invalid_arguments": arguments })
        );
        assert_eq!(answer["call_id"], "call_1");
        assert!(
            answer["output"]
                .as_str()
                .unwrap()
                .contains("Invalid input"),
            "{answer}"
        );
    }
}

#[tokio::test]
async fn a_reply_that_cannot_be_decided_by_is_an_error() {
    // Even with a call in it: what was cut off may not be
    // all the model meant to decide.
    let ended =
        |status: &str, reason: Value, error: Value| {
            let mut body = completing().body;
            body["status"] = json!(status);
            body["incomplete_details"] = reason;
            body["error"] = error;
            body
        };
    for (body, why) in [
        (
            ended(
                "incomplete",
                json!({ "reason": "max_output_tokens" }),
                Value::Null,
            ),
            "cut off",
        ),
        (
            ended(
                "incomplete",
                json!({ "reason": "content_filter" }),
                Value::Null,
            ),
            "content filter",
        ),
        (
            ended(
                "failed",
                Value::Null,
                json!({ "message": "out of luck" }),
            ),
            "out of luck",
        ),
        (
            ended("queued", Value::Null, Value::Null),
            "queued",
        ),
        (
            response(json!([message(
                json!({ "type": "refusal", "refusal": "I won't." })
            )])),
            "I won't.",
        ),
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
    assert!(heads[0].starts_with("post /responses "));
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
        "[request]\nmax_output_tokens = 4000\nreasoning = { effort = \"low\" }",
    ))
    .await
    .unwrap();

    let request = &requests.lock().unwrap()[0];
    assert_eq!(request["max_output_tokens"], 4000);
    assert_eq!(
        request["reasoning"],
        json!({ "effort": "low" })
    );
}

#[test]
fn fields_the_controller_depends_on_cannot_be_set() {
    for field in [
        "model",
        "instructions",
        "input",
        "tools",
        "store",
        "stream",
    ] {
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
        calling(&[tool_call("call_1", "read", r#"{"purpose": "look", "input": {"path": "shot.png"}}"#)]),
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
    let result = requests[1]["input"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["type"] == "function_call_output")
        .unwrap();
    assert_eq!(result["output"][0]["type"], "input_text");
    assert_eq!(
        result["output"][1],
        json!({ "type": "input_image", "image_url": format!("data:image/png;base64,{PNG_BASE64}") })
    );

    let views = views();
    let encoder = LogEncoder::new(&views, &log);
    let logged =
        serde_json::to_string(&encoder.log(&log).unwrap())
            .unwrap();
    assert!(logged.contains("shot.png"));
    assert!(!logged.contains(PNG_BASE64));
}
