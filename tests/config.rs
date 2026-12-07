//! Config files: what they set up, and what they are told
//! when they are wrong.

use std::{collections::HashMap, sync::Arc};

use holliday::{
    config::{self, ConfigError, controller, tool_kinds},
    core::{
        action::{ContinueActionType, EndActionType},
        controller::{
            Controller,
            ControllerError,
            DecideAgain,
        },
        decision::{DecisionType, Reasoned},
        log::LogEntry,
        outcome::{
            ActionResult,
            Conclusion,
            OutcomeStatus,
        },
        task::{Participant, Task},
        tool::{ToolDefinition, ToolValue},
    },
    runner::Runner,
    tools::shell::{ShellToolInput, ShellToolOutput},
};
use schemars::JsonSchema;
use serde::Deserialize;

const TASK: &str = r#"
    [task]
    name = "tidy"
    goal = "Clean up"
    controllers = ["main"]

    [task.settings]
    is_forkable = true
    inherit_history = []
    continue_actions_allowed = ["Tool", "Task", "Wait"]
    tools_allowed = ["home_shell", "tmp_shell"]
"#;

const TWO_SHELLS: &str = r#"
    [tools.home_shell]
    type = "shell"
    dir = "/"

    [tools.tmp_shell]
    type = "shell"
    dir = "/tmp"
"#;

const SCRIPTED: &str = r#"
    [controllers.main]
    type = "scripted"
    command = "echo hi && pwd -P"
"#;

/// The real kinds of tool, and a kind of controller for the
/// tests.
fn parse(
    text: &str
) -> Result<(Runner, Task), ConfigError> {
    config::parse(
        text,
        &tool_kinds(),
        &HashMap::from([
            controller::<Scripted>(),
            controller::<Parrot>(),
        ]),
    )
    .map(|loaded| (loaded.runner, loaded.task))
}

fn error(text: &str) -> ConfigError {
    parse(text)
        .err()
        .expect("the config should be rejected")
}

#[test]
fn misspelt_setting_names_the_entry() {
    let error = error(&format!(
        "[tools.odd]\ntype = \"shell\"\ndri = \"/tmp\"\n{TASK}"
    ));
    assert!(
        matches!(&error, ConfigError::Invalid { section: "tools", name, .. } if name == "odd"),
        "{error}"
    );
}

#[test]
fn a_controller_of_a_task_is_its_name_alone_or_a_table_that_says_whether_it_stands()
 {
    let parrots = "[controllers.main]\ntype = \"parrot\"\n[controllers.quiet]\ntype = \"parrot\"\n[controllers.loud]\ntype = \"parrot\"\n";
    let task = TASK.replace(
        r#"controllers = ["main"]"#,
        r#"controllers = ["main", { name = "quiet", standing = false }, { name = "loud" }]"#,
    );

    let (_, task) =
        parse(&format!("{TWO_SHELLS}{parrots}{task}"))
            .unwrap();

    assert_eq!(
        task.controllers,
        [
            Participant::standing("main"),
            Participant::on_call("quiet"),
            Participant::standing("loud")
        ]
    );
}

/// Ends the task at once, saying what system prompt it was
/// handed.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Parrot {}

impl Controller for Parrot {
    type Memory = ();
    /// The system prompt it was handed.
    type Metadata = Option<String>;

    const KIND: &'static str = "parrot";

    async fn decide(
        &self,
        _task: &Task,
        _tools: &[ToolDefinition],
        system_prompt: Option<&str>,
        _decide_again: DecideAgain,
        _memory: &mut (),
    ) -> Result<
        (Reasoned<DecisionType>, Option<String>),
        ControllerError,
    > {
        let end = DecisionType::End {
            action: reasoned(EndActionType::Complete),
        };
        Ok((reasoned(end), system_prompt.map(String::from)))
    }

    /// It calls no tool, so none is beyond it.
    fn can_use(
        &self,
        _tool: &str,
    ) -> bool {
        true
    }
}

/// Runs its command through `tmp_shell`, then ends the
/// task. The run does not end before the command does.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Scripted {
    command: String,
}

fn reasoned<A>(data: A) -> Reasoned<A> {
    Reasoned {
        data,
        reasoning: String::new(),
    }
}

impl Controller for Scripted {
    /// How many decisions it has made on the task.
    type Memory = u32;
    /// Which of its decisions on the task this one is.
    type Metadata = u32;

    const KIND: &'static str = "scripted";

    async fn decide(
        &self,
        _task: &Task,
        tools: &[ToolDefinition],
        _system_prompt: Option<&str>,
        _decide_again: DecideAgain,
        decisions: &mut u32,
    ) -> Result<
        (Reasoned<DecisionType>, u32),
        ControllerError,
    > {
        *decisions += 1;
        let decision_type = if *decisions == 1 {
            // The tools are shown under the names the
            // config gave them.
            let names: Vec<&str> = tools
                .iter()
                .map(|tool| tool.name.as_str())
                .collect();
            assert_eq!(names, ["home_shell", "tmp_shell"]);

            let run = reasoned(ContinueActionType::Tool {
                tool:  "tmp_shell".into(),
                input: ToolValue::new(ShellToolInput {
                    command:              self
                        .command
                        .clone(),
                    timeout_secs:         None,
                    fail_on_nonzero_exit: false,
                }),
            });
            DecisionType::Continue {
                sequential: false,
                actions:    vec![run],
            }
        } else {
            DecisionType::End {
                action: reasoned(EndActionType::Complete),
            }
        };
        Ok((reasoned(decision_type), *decisions))
    }

    /// It builds the input of a shell itself.
    fn can_use(
        &self,
        _tool: &str,
    ) -> bool {
        true
    }
}

/// What the finished tool runs in `log` wrote, in order.
fn stdouts(log: &[LogEntry]) -> Vec<String> {
    let mut stdouts: Vec<String> =
        log.iter()
            .filter_map(|entry| {
                match entry {
                    LogEntry::Outcome(outcome) => {
                        match &outcome.status {
                            OutcomeStatus::Done(
                                Conclusion::Finished {
                                    result:
                                        ActionResult::Tool(
                                            output,
                                        ),
                                },
                            ) => {
                                output
                                    .get::<ShellToolOutput>(
                                    )
                                    .map(|output| {
                                        output
                                            .output
                                            .clone()
                                    })
                            }
                            _ => None,
                        }
                    }
                    _ => None,
                }
            })
            .collect();
    stdouts.sort();
    stdouts
}

#[test]
fn every_kind_of_tool_can_be_set_up() {
    let tools = r#"
        [tools.reader]
        type = "read"
        dir = "/tmp"

        [tools.editor]
        type = "edit"
        dir = "/tmp"

        [tools.finder]
        type = "search"
        dir = "/tmp"

        [tools.session]
        type = "shell"
        dir = "/tmp"
        timeout_secs = 5

        [tools.web]
        type = "fetch"
        allowed_hosts = ["docs.rs"]

        [tools.home_shell]
        type = "shell"
        dir = "/"

        [tools.tmp_shell]
        type = "shell"
        dir = "/tmp"
    "#;

    let (runner, _) =
        parse(&format!("{tools}{SCRIPTED}{TASK}")).unwrap();

    assert_eq!(runner.tools.len(), 7);
    assert!(
        runner.tools["session"]
            .description()
            .contains("more than 5 seconds")
    );
    assert!(
        runner.tools["web"]
            .description()
            .contains("docs.rs")
    );
}

#[tokio::test]
async fn a_config_gives_its_task_pre_and_post_actions() {
    let actions = r#"
        [[task.pre]]
        action = { Tool = { tool = "tmp_shell", input = { command = "echo before" } } }

        [[task.pre]]
        optional = true
        [task.pre.action.Tool]
        tool = "tmp_shell"
        input = { command = "echo maybe" }

        [[task.post]]
        action = { Tool = { tool = "home_shell", input = { command = "echo zz after" } } }
    "#;
    let (runner, task) = parse(&format!(
        "{TWO_SHELLS}{SCRIPTED}{TASK}{actions}"
    ))
    .unwrap();
    assert_eq!(task.pre.len(), 2);
    assert!(!task.pre[0].optional && task.pre[1].optional);
    assert_eq!(task.post.len(), 1);

    let log = Arc::new(runner).run(task).await.unwrap();

    assert!(matches!(
        log.first(),
        Some(LogEntry::PreAction { .. })
    ));
    assert!(matches!(
        &log[log.len() - 2],
        LogEntry::PostAction { .. }
    ));
    let tmp = std::fs::canonicalize("/tmp").unwrap();
    assert_eq!(
        stdouts(&log),
        [
            "before\n".to_string(),
            format!("hi\n{}\n", tmp.display()),
            "maybe\n".into(),
            "zz after\n".into()
        ]
    );
}

#[test]
fn the_example_configs_are_valid() {
    let examples =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("examples");
    let mut loaded = 0;
    for entry in std::fs::read_dir(examples).unwrap() {
        let path = entry.unwrap().path();
        if path
            .extension()
            .is_some_and(|extension| extension == "toml")
        {
            if let Err(error) = config::load(&path) {
                panic!("{}: {error}", path.display());
            }
            loaded += 1;
        }
    }
    assert!(loaded > 0, "there should be example configs");
}

/// A config that sets up the skill `db-expert` from the
/// file at `path`, and whose task loads it in a pre action
/// that gives it `input`.
fn skill_config(
    path: &std::path::Path,
    input: &str,
) -> String {
    format!(
        r#"
        [tools.db-expert]
        type = "skill"
        skill_path = {path:?}

        [task]
        name = "migrate"
        goal = "Add a column"
        controllers = ["main"]

        [task.settings]
        is_forkable = false
        inherit_history = []
        continue_actions_allowed = ["Tool"]
        tools_allowed = ["db-expert"]

        [[task.pre]]
        action = {{ Tool = {{ tool = "db-expert", input = {input} }} }}
        {SCRIPTED}"#
    )
}

#[test]
fn a_skill_is_set_up_from_its_file_as_the_config_is_read() {
    let dir = std::env::temp_dir()
        .join(format!("holliday-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("SKILL.md");
    std::fs::write(
        &path,
        "---\nname: db\ndescription: How the schema works.\n---\nUse migrations.\n",
    )
    .unwrap();

    let read = parse(&skill_config(&path, "{}"));
    let with_input = parse(&skill_config(
        &path,
        r#"{ topic = "columns" }"#,
    ));
    std::fs::remove_dir_all(&dir).unwrap();

    let (runner, _) = read.unwrap();
    assert!(
        runner.tools["db-expert"]
            .description()
            .starts_with("How the schema works.\n\n")
    );
    // It takes no input, so a pre action that gives it one
    // cannot be read.
    let error = with_input
        .err()
        .expect("a pre action that gives a skill input should be refused");
    assert!(
        matches!(error, ConfigError::UnreadableTask(_)),
        "{error}"
    );
}
