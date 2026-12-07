use std::{
    path::{Path, PathBuf},
    process::Command,
};

const CONFIG: &str = r#"[task]
name = "cli"
controllers = ["main"]
goal = "Nothing."

[task.settings]
is_forkable = false
inherit_history = []
continue_actions_allowed = ["Message"]
tools_allowed = []

[[task.pre]]
action = { Message = { message = "hello" } }

[controllers.main]
type = "claude"
model = "claude-sonnet-4-5"
api_key_env = "HOLLIDAY_TESTS_KEY_THAT_IS_NOT_SET"
"#;

fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir()
        .join(format!("holliday-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn config(dir: &Path) -> PathBuf {
    let path = dir.join("task.toml");
    std::fs::write(&path, CONFIG).unwrap();
    path
}

fn holliday() -> Command {
    let mut command =
        Command::new(env!("CARGO_BIN_EXE_holliday"));
    command
        .env_remove("HOLLIDAY_TESTS_KEY_THAT_IS_NOT_SET");
    command
}

#[test]
fn a_run_that_fails_writes_its_log_to_the_file() {
    let dir = temp_dir();
    let log_file = dir.join("run.json");
    let config = config(&dir);
    let output = holliday()
        .arg("run")
        .arg("--log-file")
        .arg(&log_file)
        .arg(&config)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(!output.stdout.is_empty());
    assert_eq!(
        std::fs::read(&log_file).unwrap(),
        output.stdout
    );
    let log: serde_json::Value =
        serde_json::from_slice(&output.stdout).unwrap();
    assert!(log[0].get("PreAction").is_some());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_wrong_command_line_is_refused() {
    for args in [
        &[][..],
        &["task.toml"],
        &["-v"],
        &["run"],
        &["run", "-x", "task.toml"],
        &["run", "one.toml", "two.toml"],
        &["run", "--watch", "-v", "task.toml"],
        &["schema", "task.toml"],
    ] {
        let output =
            holliday().args(args).output().unwrap();
        assert!(
            !output.status.success(),
            "{args:?} should be refused"
        );
        assert!(
            output.stdout.is_empty(),
            "{args:?} should print nothing to stdout"
        );
    }
}
