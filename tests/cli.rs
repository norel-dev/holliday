use std::{
    io::{Read, Write},
    net::TcpListener,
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

/// A 400 is not retried, so the test does not wait.
fn refusing_webhook() -> String {
    let listener =
        TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "http://{}",
        listener.local_addr().unwrap()
    );
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = [0; 65536];
            let _ = stream.read(&mut request);
            let _ = stream.write_all(
                b"HTTP/1.1 400 Bad Request\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            );
        }
    });
    url
}

#[test]
fn a_run_that_is_not_exported_prints_nothing_to_stdout() {
    let dir = temp_dir();
    let output = holliday()
        .arg("run")
        .arg(config(&dir))
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("The task failed:"),
        "{stderr}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_run_is_exported_with_its_labels_though_it_fails() {
    let dir = temp_dir();
    let file = dir.join("run.json");
    let output = holliday()
        .arg("run")
        .arg("--export-path")
        .arg(&file)
        .arg("--export-format")
        .arg("json")
        .arg("--export-labels")
        .arg(r#"{"ticket": "ABC-12"}"#)
        .arg(config(&dir))
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());

    let events: Vec<serde_json::Value> =
        std::fs::read_to_string(&file)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
    // The run's start, the pre action's start and end, and
    // the run's end.
    assert_eq!(events.len(), 4, "{events:?}");
    for event in &events {
        assert_eq!(
            event["labels"],
            serde_json::json!({ "ticket": "ABC-12" })
        );
    }
    assert_eq!(events[3]["status"], "failed");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn an_export_path_and_format_need_each_other() {
    let dir = temp_dir();
    let config = config(&dir);
    for flag in
        [["--export-path", "a"], ["--export-format", "csv"]]
    {
        let output = holliday()
            .arg("run")
            .args(flag)
            .arg(&config)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_webhook_that_refuses_events_is_warned_of() {
    let dir = temp_dir();
    let output = holliday()
        .arg("run")
        .arg("--webhook")
        .arg(refusing_webhook())
        .arg(config(&dir))
        .output()
        .unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(
        stderr
            .matches("could not be sent to the webhook")
            .count(),
        4,
        "{stderr}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}
