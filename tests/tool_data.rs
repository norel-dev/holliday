//! Tool data that is not JSON: a tool whose types serde
//! cannot read or write runs like any other, a controller
//! only reaches the tools it has a view of, and the log of
//! every built-in tool is written and read back as it was.

mod common;

use std::collections::HashMap;

use common::*;
use holliday::{
    config::{
        self,
        ConfigError,
        controller_kinds,
        opaque_tool,
        tool_kinds,
    },
    core::{
        log::LogEntry,
        outcome::{ActionResult, Conclusion},
        tool::{Progress, Tool, ToolValue},
    },
    runner::validate::Invalid,
    serial::log::{self, EntryForm},
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

/// A picture: bytes, which serde is not asked to write.
#[derive(Debug, PartialEq)]
struct Image {
    bytes: Vec<u8>,
}

/// What to take a picture of.
struct Shot {
    width: usize,
}

/// Takes pictures. Its input, output and progress are its
/// own types, none of them serde's.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Camera {}

/// How far along a picture is.
struct Exposed(usize);

impl Tool for Camera {
    type Input = Shot;
    type Output = Image;
    type Progress = Exposed;

    const KIND: &'static str = "camera";

    fn description(&self) -> String {
        String::from("Takes a picture.")
    }

    async fn execute(
        &self,
        input: &Shot,
        progress: &dyn Progress<Exposed>,
    ) -> Result<Image, String> {
        progress.report(Exposed(input.width / 2));
        Ok(Image {
            bytes: vec![0xff; input.width],
        })
    }
}

#[tokio::test]
async fn a_tool_whose_data_is_not_json_runs_through_the_runner()
 {
    // The controller makes the camera's input itself, of
    // its type: no JSON in between.
    let (main, _) = scripted(|step, _, _| {
        Ok(match step {
            1 => {
                go(vec![reasoned(
                    holliday::core::action::ContinueActionType::Tool {
                        tool:  String::from("camera"),
                        input: ToolValue::new(Shot {
                            width: 4,
                        }),
                    },
                )])
            }
            _ => end(),
        })
    });
    let runner = runner(
        [("main", main)],
        [("camera", erased(Camera {}))],
    );

    let log = run(runner, task(&["main"], &["camera"]))
        .await
        .unwrap();

    let shot = decided(&log)[0];
    let Conclusion::Finished {
        result: ActionResult::Tool(output),
    } = concluded(&log, shot).0
    else {
        panic!("the picture should have been taken")
    };
    assert_eq!(
        output.get::<Image>(),
        Some(&Image {
            bytes: vec![0xff; 4],
        })
    );
    // Its progress is logged as it reported it.
    let reported = outcomes_of(&log, shot)
        .into_iter()
        .find_map(|status| {
            match status {
                holliday::core::outcome::OutcomeStatus::Progressing {
                    progress: Some(progress),
                } => progress.get::<Exposed>().map(|exposed| exposed.0),
                _ => None,
            }
        });
    assert_eq!(reported, Some(2));
}

/// A config that sets the camera up, and has Claude decide
/// on a task that allows it.
const CLAUDE_WITH_A_CAMERA: &str = r#"
    [tools.camera]
    type = "camera"

    [controllers.main]
    type = "claude"

    [task]
    name = "snap"
    goal = "Take a picture"
    controllers = ["main"]

    [task.settings]
    is_forkable = false
    inherit_history = []
    continue_actions_allowed = ["Tool"]
    tools_allowed = ["camera"]
"#;

#[test]
fn a_config_that_gives_claude_a_tool_it_cannot_use_is_refused_as_it_is_verified()
 {
    let mut tools = tool_kinds();
    tools.extend([opaque_tool::<Camera>()]);

    // `holliday verify` reads the config as this does.
    let error = config::parse(
        CLAUDE_WITH_A_CAMERA,
        &tools,
        &controller_kinds(),
    )
    .err()
    .expect("Claude cannot use the camera");

    let ConfigError::InvalidTask(invalid) = &error else {
        panic!("the task should be refused: {error}");
    };
    assert_eq!(
        *invalid,
        Invalid::CannotUseTool {
            task:       String::from("snap"),
            controller: String::from("main"),
            tool:       String::from("camera"),
        }
    );
    assert!(
        error.to_string().contains("cannot use"),
        "{error}"
    );
}

#[test]
fn a_config_cannot_give_a_tool_whose_input_is_not_serdes_an_input()
 {
    let mut tools = tool_kinds();
    tools.extend([opaque_tool::<Camera>()]);
    let config = format!(
        "{CLAUDE_WITH_A_CAMERA}\n[[task.pre]]\naction = {{ Tool = {{ tool = \"camera\", input = {{ width = 4 }} }} }}\n"
    );

    let error =
        config::parse(&config, &tools, &controller_kinds())
            .err()
            .expect(
                "the camera takes no input from a config",
            );

    let ConfigError::UnreadableTask(why) = &error else {
        panic!(
            "the input should be what is refused: {error}"
        );
    };
    assert!(
        why.contains("cannot be given an input"),
        "{why}"
    );
}

/// Every built-in tool, set up as a config sets it up.
fn built_in_tools(skill: &std::path::Path) -> String {
    format!(
        r#"
        [tools.read]
        type = "read"
        dir = "/tmp"

        [tools.edit]
        type = "edit"
        dir = "/tmp"

        [tools.search]
        type = "search"
        dir = "/tmp"

        [tools.shell]
        type = "shell"
        dir = "/tmp"

        [tools.command]
        type = "command"
        description = "Runs."
        binary = "true"

        [tools.fetch]
        type = "fetch"
        allowed_hosts = ["docs.rs"]

        [tools.http]
        type = "http"
        description = "Changes a ticket."
        method = "PATCH"
        url = "https://example.com/tickets"
        params = {{ id = "The ticket." }}
        body = "The fields to change."

        [tools.skill]
        type = "skill"
        skill_path = {skill:?}

        [controllers.main]
        type = "claude"
        "#
    )
}

/// A log in which each built-in tool runs, as it is
/// exported: its input, its progress if it reports any,
/// and its output.
fn log_of_every_tool() -> Value {
    let calls = [
        (
            "read",
            json!({ "path": "notes.txt", "offset": 2, "limit": 2 }),
            json!({ "content": "2\ttwo\n", "total_lines": 4, "next_offset": 3 }),
        ),
        (
            "read",
            json!({ "path": "shot.png", "offset": null, "limit": null }),
            json!({ "content": "", "total_lines": 0, "next_offset": null, "image": "/tmp/shot.png" }),
        ),
        (
            "edit",
            json!({ "path": "a.rs", "old": "a", "new": "b", "replace_all": true }),
            json!({ "created": false, "replacements": 2 }),
        ),
        (
            "search",
            json!({ "pattern": "fn main", "glob": "*.rs", "max_results": 10 }),
            json!({ "matches": [{ "path": "src/main.rs", "line": 3, "text": "fn main() {" }], "truncated": false }),
        ),
        (
            "shell",
            json!({ "command": "echo hi", "timeout_secs": 5, "fail_on_nonzero_exit": true }),
            json!({ "exit_code": 0, "output": "hi\n", "truncated": false, "session_ended": false }),
        ),
        (
            "command",
            json!({ "flags": [{ "name": "size", "value": "10" }, { "name": "loud" }], "args": ["-x"] }),
            json!({ "exit_code": 0, "stdout": "hi\n", "stderr": "", "truncated": false }),
        ),
        (
            "fetch",
            json!({ "url": "https://docs.rs" }),
            json!({ "status": 200, "content_type": "text/html", "text": "Docs", "truncated": false }),
        ),
        (
            "http",
            json!({ "params": { "id": "7" }, "body": { "title": "New", "labels": ["a"] }, "files": { "image": "a.png" } }),
            json!({ "status": 200, "content_type": "application/json", "text": "{}", "truncated": false }),
        ),
        (
            "skill",
            json!({}),
            json!({ "instructions": "Use migrations." }),
        ),
    ];
    let ids: Vec<Uuid> =
        calls.iter().map(|_| Uuid::new_v4()).collect();
    let actions: Vec<Value> = calls
        .iter()
        .zip(&ids)
        .map(|((tool, input, _), id)| {
            json!({ "id": id, "data": { "Tool": { "tool": tool, "input": input } }, "reasoning": "" })
        })
        .collect();
    let mut entries = vec![json!({ "Decision": {
        "controller": "main",
        "decision_type": {
            "id": Uuid::new_v4(),
            "data": { "Continue": { "sequential": false, "actions": actions } },
            "reasoning": "Use them all.",
        },
        "metadata": null,
    } })];
    let shell = ids[4];
    entries.push(json!({ "Outcome": {
        "action_id": shell,
        "status": { "Progressing": { "progress": { "output": "hi" } } },
    } }));
    for ((_, _, output), id) in calls.iter().zip(&ids) {
        entries.push(json!({ "Outcome": {
            "action_id": id,
            "status": { "Done": { "Finished": { "result": output } } },
        } }));
    }
    Value::Array(entries)
}

#[test]
fn the_log_of_every_built_in_tool_is_read_back_as_it_was_written()
 {
    let dir = std::env::temp_dir()
        .join(format!("holliday-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let skill = dir.join("SKILL.md");
    std::fs::write(
        &skill,
        "---\nname: db\ndescription: How the schema works.\n---\nUse migrations.\n",
    )
    .unwrap();
    let written = log_of_every_tool();

    // Imported by a config, as the log an earlier run
    // printed ...
    let config = format!(
        "{}\n[task]\nname = \"again\"\ngoal = \"Go on\"\ncontrollers = [\"main\"]\nlog = {}\n\n[task.settings]\nis_forkable = false\ninherit_history = []\ncontinue_actions_allowed = [\"Tool\"]\ntools_allowed = [\"read\", \"edit\", \"search\", \"shell\", \"command\", \"fetch\", \"http\", \"skill\"]\n",
        built_in_tools(&skill),
        toml_of(&written),
    );
    let loaded = config::parse(
        &config,
        &tool_kinds(),
        &controller_kinds(),
    );
    std::fs::remove_dir_all(&dir).unwrap();
    let loaded = loaded.unwrap();

    // ... each tool's data is its own type ...
    let read: Vec<LogEntry> =
        loaded.task.log.entries.clone();
    assert_eq!(read.len(), 11);
    let LogEntry::Outcome(outcome) = &read[1] else {
        panic!("the shell's progress should be second")
    };
    let holliday::core::outcome::OutcomeStatus::Progressing {
        progress: Some(progress),
    } = &outcome.status
    else {
        panic!("the shell should have reported progress")
    };
    assert_eq!(
        progress
            .get::<holliday::tools::shell::ShellProgress>()
            .map(|progress| progress.output.as_str()),
        Some("hi")
    );

    // ... and exported again, it is as it was written.
    let exported = loaded.tools.export_log(&read).unwrap();
    assert_eq!(
        serde_json::to_value(&exported).unwrap(),
        written
    );

    // The same holds read straight from JSON.
    let forms: Vec<EntryForm> =
        serde_json::from_value(written.clone()).unwrap();
    let decoded =
        log::decode(forms, &loaded.tools.log_codecs())
            .unwrap();
    let again = loaded.tools.export_log(&decoded).unwrap();
    assert_eq!(
        serde_json::to_value(&again).unwrap(),
        written
    );
}

/// `value` written as a TOML value, inline. JSON's null,
/// which TOML has not, is left out of a table.
fn toml_of(value: &Value) -> String {
    match value {
        Value::Null => String::from("\"\""),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => {
            toml::Value::String(text.clone()).to_string()
        }
        Value::Array(items) => {
            format!(
                "[{}]",
                items
                    .iter()
                    .map(toml_of)
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
        Value::Object(fields) => {
            format!(
                "{{ {} }}",
                fields
                    .iter()
                    .filter(|(_, value)| !value.is_null())
                    .map(|(key, value)| {
                        format!(
                            "{key:?} = {}",
                            toml_of(value)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
    }
}

#[test]
fn the_log_of_a_tool_without_a_log_view_says_it_had_data() {
    let mut tools = tool_kinds();
    tools.extend([opaque_tool::<Camera>()]);
    let config = CLAUDE_WITH_A_CAMERA
        .replace("type = \"claude\"", "type = \"ends\"")
        .replace(
            "tools_allowed = [\"camera\"]",
            "tools_allowed = []",
        );
    let loaded = config::parse(
        &config,
        &tools,
        &HashMap::from([config::controller::<Ends>()]),
    )
    .unwrap();
    let shot = Uuid::new_v4();
    let entries = [LogEntry::PreAction {
        id:       shot,
        action:   holliday::core::action::ContinueActionType::Tool {
            tool:  String::from("camera"),
            input: ToolValue::new(Shot {
                width: 1,
            }),
        },
        optional: false,
    }];

    let exported =
        loaded.tools.export_log(&entries).unwrap();

    assert_eq!(
        serde_json::to_value(&exported).unwrap()[0]["PreAction"]
            ["action"]["Tool"]["input"],
        json!("<tool value>")
    );
}

/// Ends the task at once.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Ends {}

impl holliday::core::controller::Controller for Ends {
    type Memory = ();
    type Metadata = ();

    const KIND: &'static str = "ends";

    async fn decide(
        &self,
        _task: &holliday::core::task::Task,
        _tools: &[holliday::core::tool::ToolDefinition],
        _system_prompt: Option<&str>,
        _decide_again: holliday::core::controller::DecideAgain,
        _memory: &mut (),
    ) -> Result<
        (
            holliday::core::decision::Reasoned<
                holliday::core::decision::DecisionType,
            >,
            (),
        ),
        holliday::core::controller::ControllerError,
    > {
        Ok((reasoned(end()), ()))
    }

    fn can_use(
        &self,
        _tool: &str,
    ) -> bool {
        false
    }
}
