//! The JSON schema of a config (`config::schema`), which
//! editors check a config against, and complete and explain
//! it from, as it is written.

use std::path::PathBuf;

use holliday::config::{
    self,
    controller_kinds,
    tool_kinds,
};
use jsonschema::Validator;
use serde_json::Value;

/// The schema of a config with every real kind of tool and
/// controller.
fn schema() -> Value {
    config::schema(&tool_kinds(), &controller_kinds())
}

fn validator() -> Validator {
    jsonschema::validator_for(&schema())
        .expect("the schema should be a valid JSON schema")
}

/// The config, as the JSON a schema is checked against.
fn json(text: &str) -> Value {
    toml::from_str(text).expect("the config should be TOML")
}

/// Why the schema refuses the config, or nothing if it
/// accepts it.
fn errors(text: &str) -> Vec<String> {
    let config = json(text);
    validator()
        .iter_errors(&config)
        .map(|error| error.to_string())
        .collect()
}

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

const CONFIG: &str = r#"
    [tools.shell]
    type = "shell"
    dir = "."
    timeout_secs = 600

    [tools.notes]
    type = "read"
    dir = "notes"

    [controllers.main]
    type = "claude"
    effort = "low"
    system_prompt = "Be brief."
    decide_again = "once_settled"

    [controllers.reviewer]
    type = "claude"

    [task]
    name = "tidy"
    goal = "Clean up"
    controllers = ["main", { name = "reviewer", standing = false, segregated = true }]

    [task.settings]
    is_forkable = true
    inherit_history = []
    continue_actions_allowed = ["Tool", "Task", "Message"]
    tools_allowed = ["shell", "notes"]

    [[task.pre]]
    optional = true
    action = { Tool = { tool = "shell", input = { command = "git status" } } }

    [[task.pre]]
    action = { Message = { message = "The status is above." } }

    [[task.post]]
    when = ["Completed"]
    [task.post.action.Task]
    name = "review"
    goal = "Review it"
    controllers = ["main"]

    [task.post.action.Task.settings]
    is_forkable = false
    inherit_history = ["PreActions", "Reports"]
    continue_actions_allowed = ["Tool"]
    tools_allowed = ["notes"]
    return_log = false
"#;

#[test]
fn the_committed_schema_is_the_one_holliday_prints() {
    let path = root().join("holliday.schema.json");
    let committed: Value = serde_json::from_str(
        &std::fs::read_to_string(&path)
            .expect("holliday.schema.json should exist"),
    )
    .expect("holliday.schema.json should be JSON");
    assert!(
        committed == schema(),
        "{} is out of date: run `cargo run -- schema > holliday.schema.json`",
        path.display()
    );
}

#[test]
fn the_example_configs_keep_to_the_schema() {
    let validator = validator();
    let mut checked = 0;
    for entry in
        std::fs::read_dir(root().join("examples")).unwrap()
    {
        let path = entry.unwrap().path();
        if path
            .extension()
            .is_some_and(|extension| extension == "toml")
        {
            let config = json(
                &std::fs::read_to_string(&path).unwrap(),
            );
            let errors: Vec<String> = validator
                .iter_errors(&config)
                .map(|error| error.to_string())
                .collect();
            assert!(
                errors.is_empty(),
                "{}: {errors:#?}",
                path.display()
            );
            checked += 1;
        }
    }
    assert!(checked > 0, "there should be example configs");
}

/// Whether holliday reads the config, as `holliday check`
/// does.
fn holliday_reads(text: &str) -> bool {
    config::parse(text, &tool_kinds(), &controller_kinds())
        .is_ok()
}

#[test]
fn the_schema_refuses_what_holliday_refuses_as_it_reads_a_config()
 {
    for (wrong, right) in [
        // A misspelt setting of a tool.
        ("timeout_secs = 600", "timeout_sec = 600"),
        // A type that is not a kind of tool.
        ("type = \"read\"", "type = \"bash\""),
        // A setting that the kind does not take.
        (
            "dir = \"notes\"",
            "dir = \"notes\"\nallowed_hosts = [\"example.com\"]",
        ),
        // A setting of a kind of controller that is not
        // one.
        ("effort = \"low\"", "effort = \"huge\""),
        // A setting of every controller that is not one.
        (
            "decide_again = \"once_settled\"",
            "decide_again = \"once_setled\"",
        ),
        // A misspelt key of a participant.
        ("standing = false", "standnig = false"),
        // A kind of action that does not exist.
        (
            "[\"Tool\", \"Task\", \"Message\"]",
            "[\"Tool\", \"Task\", \"Mesage\"]",
        ),
        // A part of the log to inherit written as a
        // boolean.
        ("inherit_history = []", "inherit_history = false"),
        // An ending that does not exist.
        ("when = [\"Completed\"]", "when = [\"Complete\"]"),
        // A misspelt key of a pre action.
        ("optional = true", "optinal = true"),
        // A key of the task that it does not have.
        (
            "goal = \"Clean up\"",
            "goal = \"Clean up\"\ngoals = \"Clean up\"",
        ),
    ] {
        assert_eq!(
            CONFIG.matches(wrong).count(),
            1,
            "{wrong:?} should be in the config once"
        );
        let config = CONFIG.replacen(wrong, right, 1);
        assert!(
            !holliday_reads(&config),
            "holliday should refuse {right:?}"
        );
        assert!(
            !errors(&config).is_empty(),
            "the schema should refuse {right:?}"
        );
    }
}
