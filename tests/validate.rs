//! The rules a task is held to before anything runs
//! (`runner::validate::validate`), each checked both ways a
//! task gets to run: read from a config (`config::parse`),
//! and handed to a runner (`Runner::run`).

mod common;

use std::{collections::HashMap, sync::Arc};

use common::*;
use holliday::{
    config::{self, ConfigError, controller, tool_kinds},
    core::{
        action::ContinueActionTypeKind,
        controller::{
            Controller,
            ControllerError,
            DecideAgain,
        },
        decision::{DecisionType, Reasoned},
        task::{Participant, Task, TaskSettings},
        tool::ToolDefinition,
    },
    runner::{
        ConfiguredController,
        RunError,
        Runner,
        validate::Invalid,
    },
    serial::action::{
        ActionForm,
        PostActionForm,
        PreActionForm,
    },
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// What both ways set up: the controller `main`, and the
/// tools `home_shell` and `tmp_shell`.
const SET_UP: &str = r#"
    [controllers.main]
    type = "ends"

    [tools.home_shell]
    type = "shell"
    dir = "/"

    [tools.tmp_shell]
    type = "shell"
    dir = "/tmp"
"#;

/// Ends the task at once.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Ends {}

impl Controller for Ends {
    type Memory = u32;
    type Metadata = u32;

    const KIND: &'static str = "ends";

    async fn decide(
        &self,
        _task: &Task,
        _tools: &[ToolDefinition],
        _system_prompt: Option<&str>,
        _decide_again: DecideAgain,
        _memory: &mut u32,
    ) -> Result<
        (Reasoned<DecisionType>, u32),
        ControllerError,
    > {
        Ok((reasoned(end()), 0))
    }

    fn can_use(
        &self,
        _tool: &str,
    ) -> bool {
        true
    }
}

/// Ends the task at once, and can use no tool.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct UsesNothing {}

impl Controller for UsesNothing {
    type Memory = ();
    type Metadata = ();

    const KIND: &'static str = "uses_nothing";

    async fn decide(
        &self,
        _task: &Task,
        _tools: &[ToolDefinition],
        _system_prompt: Option<&str>,
        _decide_again: DecideAgain,
        _memory: &mut (),
    ) -> Result<(Reasoned<DecisionType>, ()), ControllerError>
    {
        Ok((reasoned(end()), ()))
    }

    fn can_use(
        &self,
        _tool: &str,
    ) -> bool {
        false
    }
}

/// The task written into a config, after what `SET_UP` sets
/// up. Its tools' inputs are the test tools' JSON, written
/// as it is.
fn config_of(task: &Task) -> String {
    #[derive(Serialize)]
    struct Written<'a> {
        task: WrittenTask<'a>,
    }
    #[derive(Serialize)]
    struct WrittenTask<'a> {
        name:        &'a str,
        goal:        &'a str,
        settings:    &'a TaskSettings,
        controllers: &'a [Participant],
        pre:         Vec<PreActionForm<serde_json::Value>>,
        post:        Vec<PostActionForm<serde_json::Value>>,
    }
    let form = |action| {
        ActionForm::encode(action, &TestValues)
            .expect("the test tools' inputs are JSON")
    };
    let written = toml::to_string(&Written {
        task: WrittenTask {
            name:        &task.name,
            goal:        &task.goal,
            settings:    &task.settings,
            controllers: &task.controllers,
            pre:         task
                .pre
                .iter()
                .map(|pre| {
                    PreActionForm {
                        action:   form(&pre.action),
                        optional: pre.optional,
                    }
                })
                .collect(),
            post:        task
                .post
                .iter()
                .map(|post| {
                    PostActionForm {
                        action: form(&post.action),
                        when:   post.when.clone(),
                    }
                })
                .collect(),
        },
    })
    .expect("the task should be writable as TOML");
    format!("{SET_UP}\n{written}")
}

/// What `config::parse` makes of the task.
fn parsed(task: &Task) -> Result<(), Invalid> {
    let text = config_of(task);
    match config::parse(
        &text,
        &tool_kinds(),
        &HashMap::from([controller::<Ends>()]),
    ) {
        Ok(config::Loaded {
            task: read,
            ..
        }) => {
            // The config is the task as written, pre and
            // post actions included.
            assert_eq!(
                (
                    read.name.as_str(),
                    read.pre.len(),
                    read.post.len()
                ),
                (
                    task.name.as_str(),
                    task.pre.len(),
                    task.post.len()
                )
            );
            Ok(())
        }
        Err(ConfigError::InvalidTask(invalid)) => {
            Err(invalid)
        }
        Err(other) => {
            panic!(
                "the config should only be refused for its task: {other}\n{text}"
            )
        }
    }
}

/// What a runner with the same names set up makes of the
/// task.
async fn ran(task: &Task) -> Result<(), Invalid> {
    let (main, seen) = scripted(|_, _, _| Ok(end()));
    let runner = runner(
        [("main", main)],
        [
            ("home_shell", erased(Echo::default())),
            ("tmp_shell", erased(Echo::default())),
        ],
    );
    match run(runner, task.clone()).await {
        Ok(_) => Ok(()),
        Err(RunError::Invalid(invalid)) => {
            // Nothing ran and nothing was logged.
            assert!(seen.lock().unwrap().is_empty());
            Err(invalid)
        }
        Err(other) => {
            panic!(
                "the run should only fail for its task: {other}"
            )
        }
    }
}

/// Checks that both ways refuse the task, for the same
/// reason, and returns it.
async fn refused(task: &Task) -> Invalid {
    let by_config = parsed(task)
        .expect_err("the config should be refused");
    let by_runner = ran(task)
        .await
        .expect_err("the run should be refused");
    assert_eq!(by_config, by_runner);
    by_config
}

/// A task called `test`, decided on by `main`, that allows
/// everything and the tool `home_shell`.
fn valid() -> Task { task(&["main"], &["home_shell"]) }

/// An input that `home_shell` and `tmp_shell` take, as they
/// are shells in a config.
fn a_command() -> serde_json::Value {
    json!({ "command": "true" })
}

#[tokio::test]
async fn a_task_that_keeps_to_every_rule_is_taken_both_ways()
 {
    let mut task = valid();
    task.pre = vec![pre(tool("home_shell", a_command()))];
    task.post = vec![post(start_with(
        "child",
        settings(&["home_shell"]),
        vec![optional(tool("home_shell", a_command()))],
        vec![],
    ))];

    assert_eq!(parsed(&task), Ok(()));
    assert_eq!(ran(&task).await, Ok(()));
}

// ---------------------------------------------------------------------------
// Names
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_task_without_a_standing_controller_is_refused() {
    let task = with_controllers(
        vec![Participant::on_call("main")],
        &["home_shell"],
    );

    assert_eq!(
        refused(&task).await,
        Invalid::NoStandingController {
            task: "test".into(),
        }
    );
}

#[tokio::test]
async fn a_tool_that_is_not_set_up_is_refused_wherever_the_task_names_it()
 {
    let unknown = |task: &str| {
        Invalid::UnknownTool {
            task: task.into(),
            tool: "absent".into(),
        }
    };

    // What the task allows.
    let allows = task(&["main"], &["home_shell", "absent"]);
    // What a pre action runs, and what a post action runs.
    let mut pre_runs = valid();
    pre_runs.pre =
        vec![optional(tool("absent", a_command()))];
    let mut post_runs = valid();
    post_runs.post =
        vec![post(tool("absent", a_command()))];
    // What a subtask allows, and what a pre action of that
    // subtask runs.
    let mut subtask_allows = valid();
    subtask_allows.post =
        vec![post(start("child", settings(&["absent"])))];
    let mut subtask_pre_runs = valid();
    subtask_pre_runs.pre = vec![pre(start_with(
        "child",
        settings(&["home_shell"]),
        vec![pre(tool("absent", a_command()))],
        vec![],
    ))];

    for (task, by) in [
        (allows, "test"),
        (pre_runs, "test"),
        (post_runs, "test"),
        (subtask_allows, "child"),
        (subtask_pre_runs, "child"),
    ] {
        assert_eq!(refused(&task).await, unknown(by));
    }
}

// ---------------------------------------------------------------------------
// Pre and post actions
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_pre_or_post_action_of_a_kind_the_task_does_not_allow_is_refused()
 {
    let mut task = valid();
    task.settings
        .continue_actions_allowed
        .remove(&ContinueActionTypeKind::Tool);
    task.post = vec![post(tool("home_shell", a_command()))];

    assert_eq!(
        refused(&task).await,
        Invalid::ActionNotAllowed {
            task: "test".into(),
            kind: ContinueActionTypeKind::Tool,
        }
    );
}

// ---------------------------------------------------------------------------
// Inputs
// ---------------------------------------------------------------------------

/// What `config::parse` makes of the task, refused for
/// what it is.
fn config_error(task: &Task) -> ConfigError {
    config::parse(
        &config_of(task),
        &tool_kinds(),
        &HashMap::from([controller::<Ends>()]),
    )
    .err()
    .expect("the config should be refused")
}

/// An input is read by the tool's own view of it when the
/// action is built: by the config, as it reads a pre or
/// post action. A runner is only ever handed inputs that
/// were read that way.
#[test]
fn a_config_that_gives_a_tool_an_input_it_does_not_take_is_refused_wherever_the_task_runs_it()
 {
    for (input, why) in [
        (json!({}), "missing field `command`"),
        (
            json!({ "comand": "true" }),
            "unknown field `comand`",
        ),
        (json!({ "command": 1 }), "invalid type"),
    ] {
        let mut pre_runs = valid();
        pre_runs.pre =
            vec![pre(tool("home_shell", input.clone()))];
        // An optional pre action is no less a mistake.
        let mut optional_runs = valid();
        optional_runs.pre = vec![optional(tool(
            "home_shell",
            input.clone(),
        ))];
        let mut post_runs = valid();
        post_runs.post =
            vec![post(tool("home_shell", input.clone()))];
        let mut subtask_runs = valid();
        subtask_runs.post = vec![post(start_with(
            "child",
            settings(&["home_shell"]),
            vec![pre(tool("home_shell", input.clone()))],
            vec![],
        ))];

        for task in [
            pre_runs,
            optional_runs,
            post_runs,
            subtask_runs,
        ] {
            let error = config_error(&task);
            let ConfigError::UnreadableTask(error) = &error
            else {
                panic!(
                    "the input should be what is refused: {error}"
                );
            };
            assert!(
                error.contains("\"home_shell\""),
                "{error} should name the tool"
            );
            assert!(
                error.contains(why),
                "{error} should say {why:?}"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Tools a controller can use
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_controller_that_cannot_use_a_tool_the_task_allows_is_refused_both_ways()
 {
    let task = valid();
    let by_config = match config::parse(
        &config_of(&task)
            .replace("\"ends\"", "\"uses_nothing\""),
        &tool_kinds(),
        &HashMap::from([controller::<UsesNothing>()]),
    ) {
        Err(ConfigError::InvalidTask(invalid)) => invalid,
        Err(other) => {
            panic!("refused for something else: {other}")
        }
        Ok(_) => panic!("the config should be refused"),
    };
    let runner = Runner::new(
        HashMap::from([(
            String::from("main"),
            ConfiguredController::new(Box::new(
                UsesNothing {},
            )),
        )]),
        HashMap::from([(
            String::from("home_shell"),
            erased(Echo::default()),
        )]),
    );
    let by_runner =
        match run(Arc::new(runner), task.clone()).await {
            Err(RunError::Invalid(invalid)) => invalid,
            other => {
                panic!(
                    "the run should be refused, not {:?}",
                    other.map(|_| ())
                )
            }
        };
    assert_eq!(by_config, by_runner);
    assert_eq!(
        by_config,
        Invalid::CannotUseTool {
            task:       "test".into(),
            controller: "main".into(),
            tool:       "home_shell".into(),
        }
    );
}
