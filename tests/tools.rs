//! What a tool is to the runner (`ErasedTool`) and to a
//! controller that speaks JSON (`JsonTool`), and the tools
//! themselves.

use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};

use holliday::{
    controllers::json::JsonTool,
    core::tool::{
        ErasedProgress,
        ErasedTool,
        Progress,
        Tool,
        ToolValue,
    },
    tools::{
        command::CommandTool,
        edit::EditTool,
        fetch::FetchTool,
        read::ReadTool,
        root::Root,
        search::SearchTool,
        shell::ShellTool,
        skill::SkillTool,
    },
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Keeps the progress it is told of: `None` for being
/// under way.
#[derive(Default)]
struct Reports(Mutex<Vec<Option<ToolValue>>>);

impl ErasedProgress for Reports {
    fn report(
        &self,
        progress: ToolValue,
    ) {
        self.0.lock().unwrap().push(Some(progress));
    }

    fn running(&self) { self.0.lock().unwrap().push(None); }
}

/// A tool as the runner runs it, called as a controller
/// that speaks JSON calls it.
trait Runs: ErasedTool + JsonTool {}

impl<T: ErasedTool + JsonTool> Runs for T {}

#[derive(Serialize, Deserialize, JsonSchema)]
struct Fraction {
    numerator:   i64,
    denominator: i64,
}

#[derive(Serialize, Deserialize)]
struct Quotient {
    quotient: i64,
}

/// A tool with an input and an output of its own.
#[derive(Default)]
struct Divides {
    runs: AtomicUsize,
}

impl Tool for Divides {
    type Input = Fraction;
    type Output = Quotient;
    type Progress = String;

    const KIND: &'static str = "divides";

    fn description(&self) -> String {
        String::from("Divides whole numbers.")
    }

    async fn execute(
        &self,
        input: &Fraction,
        progress: &dyn Progress<String>,
    ) -> Result<Quotient, String> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        progress.report(String::from("dividing"));
        if input.denominator == 0 {
            return Err(String::from(
                "Cannot divide by zero.",
            ));
        }
        Ok(Quotient {
            quotient: input.numerator / input.denominator,
        })
    }
}

// ---------------------------------------------------------------------------
// A directory of its own for a test
// ---------------------------------------------------------------------------

/// A new directory that is removed when the test is over.
struct Dir(std::path::PathBuf);

impl Dir {
    fn new() -> Dir {
        let path = std::env::temp_dir().join(format!(
            "holliday-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Dir(std::fs::canonicalize(path).unwrap())
    }

    fn root(&self) -> Root { Root(self.0.clone()) }

    /// Writes a file, making the directories it is in.
    fn write(
        &self,
        path: &str,
        text: &str,
    ) {
        let path = self.0.join(path);
        std::fs::create_dir_all(path.parent().unwrap())
            .unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn read(
        &self,
        path: &str,
    ) -> String {
        std::fs::read_to_string(self.0.join(path)).unwrap()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Runs `tool` on `input`, read as a controller that
/// speaks JSON reads it, and gives its output as JSON.
async fn run(
    tool: &dyn Runs,
    input: Value,
) -> Result<Value, String> {
    run_reporting(tool, input, &Reports::default()).await
}

async fn run_reporting(
    tool: &dyn Runs,
    input: Value,
    reports: &Reports,
) -> Result<Value, String> {
    let input =
        tool.decode_input(input).map_err(|error| {
            format!("Invalid input: {error}")
        })?;
    let output = tool.execute(&input, reports).await?;
    tool.encode_output(&output)
}

#[tokio::test]
async fn a_tool_refuses_a_value_made_for_another_kind_of_tool()
 {
    let divides = Divides::default();

    let error = ErasedTool::execute(
        &divides,
        &ToolValue::new(String::from("twelve")),
        &Reports::default(),
    )
    .await
    .unwrap_err();

    assert!(
        error.contains("another kind of tool"),
        "{error}"
    );
    assert_eq!(divides.runs.load(Ordering::SeqCst), 0);
}

// ---------------------------------------------------------------------------
// Root
// ---------------------------------------------------------------------------

#[test]
fn a_root_refuses_paths_that_leave_it() {
    let (dir, other) = (Dir::new(), Dir::new());
    other.write("secret", "");
    std::os::unix::fs::symlink(
        &other.0,
        dir.0.join("link"),
    )
    .unwrap();
    std::os::unix::fs::symlink(
        other.0.join("missing"),
        dir.0.join("dangling"),
    )
    .unwrap();

    for path in [
        "../outside",
        "/etc/passwd",
        "link/secret",
        "link/new",
        "dangling",
    ] {
        assert!(
            dir.root().resolve(path).is_err(),
            "{path} should be refused"
        );
    }
}

// ---------------------------------------------------------------------------
// Read
// ---------------------------------------------------------------------------

#[tokio::test]
async fn read_gives_a_part_of_a_file_and_where_to_read_on()
{
    let dir = Dir::new();
    dir.write("notes.txt", "one\ntwo\nthree\nfour\n");

    let output = run(
        &ReadTool { dir: dir.root() },
        json!({ "path": "notes.txt", "offset": 2, "limit": 2 }),
    )
    .await
    .unwrap();

    assert_eq!(
        output,
        json!({ "content": "2\ttwo\n3\tthree\n", "total_lines": 4, "next_offset": 4 })
    );
}

// ---------------------------------------------------------------------------
// Edit
// ---------------------------------------------------------------------------

#[tokio::test]
async fn edit_replaces_many_occurrences_only_when_told_to()
{
    let dir = Dir::new();
    dir.write("letters.txt", "a b a\n");
    let tool = EditTool {
        dir: dir.root(),
    };

    let error = run(
        &tool,
        json!({ "path": "letters.txt", "old": "a", "new": "c" }),
    )
    .await
    .unwrap_err();
    assert!(error.contains("occurs 2 times"), "{error}");
    assert_eq!(dir.read("letters.txt"), "a b a\n");

    let input = json!({ "path": "letters.txt", "old": "a", "new": "c", "replace_all": true });
    assert_eq!(
        run(&tool, input).await.unwrap(),
        json!({ "created": false, "replacements": 2 })
    );
    assert_eq!(dir.read("letters.txt"), "c b c\n");
}

#[tokio::test]
async fn edit_fails_rather_than_guess() {
    let dir = Dir::new();
    dir.write("greeting.txt", "hello world\n");
    let tool = EditTool {
        dir: dir.root(),
    };

    for (input, why) in [
        (
            json!({ "path": "greeting.txt", "old": "moon", "new": "sun" }),
            "does not occur",
        ),
        (
            json!({ "path": "greeting.txt", "old": "", "new": "sun" }),
            "already exists",
        ),
        (
            json!({ "path": "greeting.txt", "old": "hello", "new": "hello" }),
            "are the same",
        ),
        (
            json!({ "path": "missing.txt", "old": "moon", "new": "sun" }),
            "does not exist",
        ),
        (
            json!({ "path": "../escaped.txt", "old": "", "new": "sun" }),
            "outside the directory",
        ),
    ] {
        let error = run(&tool, input).await.unwrap_err();
        assert!(error.contains(why), "{error}");
    }
    assert_eq!(dir.read("greeting.txt"), "hello world\n");
}

// ---------------------------------------------------------------------------
// Search
// ---------------------------------------------------------------------------

fn searched() -> Dir {
    let dir = Dir::new();
    dir.write(
        "src/main.rs",
        "fn main() {\n    helper();\n}\n",
    );
    dir.write("src/lib.rs", "pub fn helper() {}\n");
    dir.write("README.md", "Call helper() from main.\n");
    dir.write(".git/config", "helper = none\n");
    dir
}

#[tokio::test]
async fn search_is_held_to_a_glob_and_a_number_of_results()
{
    let dir = searched();
    let tool = SearchTool {
        dir: dir.root(),
    };

    let output = run(
        &tool,
        json!({ "pattern": "helper", "glob": "*.md" }),
    )
    .await
    .unwrap();
    assert_eq!(
        output["matches"],
        json!([{ "path": "README.md", "line": 1, "text": "Call helper() from main." }])
    );

    let output = run(
        &tool,
        json!({ "pattern": "helper", "max_results": 1 }),
    )
    .await
    .unwrap();
    assert_eq!(
        output["matches"].as_array().unwrap().len(),
        1
    );
    assert_eq!(output["truncated"], true);
}

// ---------------------------------------------------------------------------
// Shell
// ---------------------------------------------------------------------------

#[tokio::test]
async fn shell_keeps_its_session_from_one_command_to_the_next()
 {
    let dir = Dir::new();
    dir.write("inner/file", "");
    let tool = ShellTool::new(&dir.0);

    let output = run(
        &tool,
        json!({ "command": "cd inner && export NAME=holliday" }),
    )
    .await
    .unwrap();
    assert_eq!(
        output,
        json!({ "exit_code": 0, "output": "", "truncated": false, "session_ended": false })
    );

    let output = run(
        &tool,
        json!({ "command": "pwd -P; echo $NAME" }),
    )
    .await
    .unwrap();
    assert_eq!(
        output["output"],
        format!("{}/inner\nholliday\n", dir.0.display())
    );
}

#[tokio::test]
async fn shell_starts_a_new_session_after_a_command_exits_it()
 {
    let dir = Dir::new();
    let tool = ShellTool::new(&dir.0);

    let output = run(
        &tool,
        json!({ "command": "NAME=gone; echo bye; exit 7" }),
    )
    .await
    .unwrap();
    assert_eq!(
        output,
        json!({ "exit_code": 7, "output": "bye\n", "truncated": false, "session_ended": true })
    );

    let output = run(
        &tool,
        json!({ "command": "echo \"[$NAME]\"" }),
    )
    .await
    .unwrap();
    assert_eq!(output["output"], "[]\n");
}

#[tokio::test]
async fn shell_stops_a_command_that_runs_for_too_long() {
    let dir = Dir::new();
    let tool = ShellTool::new(&dir.0);

    // A command may ask for less than the tool's limit, and
    // is held to it.
    let input = json!({ "command": "NAME=gone; echo started; sleep 30", "timeout_secs": 1 });
    let error = run(&tool, input).await.unwrap_err();
    assert!(
        error.contains("did not finish within 1 seconds"),
        "{error}"
    );
    assert!(error.contains("started"), "{error}");

    let output = run(
        &tool,
        json!({ "command": "echo \"[$NAME]\"" }),
    )
    .await
    .unwrap();
    assert_eq!(output["output"], "[]\n");
}

#[tokio::test]
async fn shell_reports_output_while_the_command_runs() {
    let dir = Dir::new();
    let tool = ShellTool::new(&dir.0);
    let reports = Reports::default();

    let input = json!({ "command": "echo early; sleep 1.5; echo late" });
    let output = run_reporting(&tool, input, &reports)
        .await
        .unwrap();

    assert_eq!(output["output"], "early\nlate\n");
    let reported: Vec<Value> = reports
        .0
        .lock()
        .unwrap()
        .iter()
        .map(|report| {
            tool.encode_progress(report.as_ref().unwrap())
                .unwrap()
        })
        .collect();
    assert_eq!(reported, [json!({ "output": "early" })]);
}

// ---------------------------------------------------------------------------
// Command
// ---------------------------------------------------------------------------

fn command(settings: Value) -> Result<CommandTool, String> {
    serde_json::from_value(settings)
        .map_err(|error| error.to_string())
}

/// A command that runs `script`, whose `$@` is what the
/// flags add.
fn sh(
    script: &str,
    flags: Value,
) -> CommandTool {
    command(json!({
        "description": "Runs a script.",
        "binary": "sh",
        "args": ["-c", script, "secret"],
        "flags": flags,
    }))
    .unwrap()
}

/// Prints each argument on a line of its own.
const PRINT: &str = "printf '[%s]\\n' \"$@\"";

#[tokio::test]
async fn command_passes_flags_in_the_order_of_the_config() {
    let tool = sh(
        PRINT,
        json!([
            { "name": "range", "description": "", "args": ["--range", "{}-{}"] },
            { "name": "loud", "description": "", "args": ["--loud"], "optional": true },
            { "name": "body", "description": "", "args": ["{}"], "optional": true },
        ]),
    );

    // A value is one argument, which no shell reads.
    let input = json!({ "flags": [
        { "name": "body", "value": "$(id) 'x'; ls" },
        { "name": "loud" },
        { "name": "range", "value": "-1" },
    ] });
    assert_eq!(
        run(&tool, input).await.unwrap(),
        json!({
            "exit_code": 0,
            "stdout": "[--range]\n[-1--1]\n[--loud]\n[$(id) 'x'; ls]\n",
            "stderr": "",
            "truncated": false,
        })
    );
    let input = json!({ "flags": [{ "name": "range", "value": "" }] });
    let output = run(&tool, input).await.unwrap();
    assert_eq!(output["stdout"], "[--range]\n[-]\n");
}

#[tokio::test]
async fn command_uses_the_default_of_a_flag_given_no_value()
{
    let tool = sh(
        PRINT,
        json!([
            { "name": "size", "description": "", "args": ["--size={}"], "default": "10" },
            { "name": "wait", "description": "", "args": ["--wait={}"], "default": "5", "optional": true },
        ]),
    );
    for (flags, printed) in [
        // Only an optional flag is left out with its
        // default.
        (json!([]), "[--size=10]\n"),
        (
            json!([{ "name": "size" }, { "name": "wait" }]),
            "[--size=10]\n[--wait=5]\n",
        ),
        (
            json!([{ "name": "size", "value": "1" }, { "name": "wait", "value": "2" }]),
            "[--size=1]\n[--wait=2]\n",
        ),
    ] {
        let output = run(&tool, json!({ "flags": flags }))
            .await
            .unwrap();
        assert_eq!(output["stdout"], printed);
    }
}

#[tokio::test]
async fn command_takes_extra_args_only_if_allowed() {
    let settings = |allowed: bool| {
        json!({
            "description": "Prints.",
            "binary": "sh",
            "args": ["-c", PRINT, "sh", "fixed"],
            "flags": [{ "name": "loud", "description": "", "args": ["--loud"], "optional": true }],
            "allow_extra_args": allowed,
        })
    };
    let input = json!({ "args": ["-n", "a b", "-n"], "flags": [{ "name": "loud" }] });

    let tool = command(settings(true)).unwrap();
    assert!(Tool::description(&tool).contains("`args`"));
    let output = run(&tool, input.clone()).await.unwrap();
    assert_eq!(
        output["stdout"],
        "[fixed]\n[--loud]\n[-n]\n[a b]\n[-n]\n"
    );

    let tool = command(settings(false)).unwrap();
    assert!(!Tool::description(&tool).contains("`args`"));
    let error = run(&tool, input).await.unwrap_err();
    assert!(error.contains("takes no `args`"), "{error}");
}

#[tokio::test]
async fn command_refuses_flags_it_does_not_take() {
    let tool = sh(
        PRINT,
        json!([
            { "name": "path", "description": "Where.", "args": ["{}"] },
            { "name": "size", "description": "How big.", "args": ["{}"], "default": "10" },
            { "name": "loud", "description": "Louder.", "args": ["--loud"], "optional": true },
        ]),
    );
    let path = json!({ "name": "path", "value": "a" });
    for (flags, why) in [
        (
            json!([path, { "name": "output" }]),
            "no flag \"output\"",
        ),
        (json!([path, path]), "more than once"),
        (json!([]), "\"path\" must be given a value"),
        (
            json!([{ "name": "path" }]),
            "\"path\" must be given a value",
        ),
        (
            json!([path, { "name": "loud", "value": "yes" }]),
            "takes no value",
        ),
        (
            json!([{ "name": "path", "value": "-o" }]),
            "cannot start with `-`",
        ),
    ] {
        let error = run(&tool, json!({ "flags": flags }))
            .await
            .unwrap_err();
        assert!(error.contains(why), "{error}");
        assert!(!error.contains("secret"), "{error}");
    }

    let description = Tool::description(&tool);
    for flag in [
        "- `path` (always passed, must be given a value): Where.",
        "- `size` (always passed, its value defaults to \"10\"): How big.",
        "- `loud` (optional, takes no value): Louder.",
    ] {
        assert!(
            description.contains(flag),
            "{description}"
        );
    }
    assert!(
        !description.contains("secret"),
        "{description}"
    );
}

#[test]
fn command_refuses_settings_that_make_no_sense() {
    let with = |flags: Value| json!({ "description": "Runs.", "binary": "true", "flags": flags });
    let flag = json!({ "name": "a", "description": "", "args": ["{}"] });
    for (settings, why) in [
        (
            json!({ "description": " ", "binary": "true" }),
            "`description` is empty",
        ),
        (
            json!({ "description": "Runs.", "binary": "" }),
            "`binary` is empty",
        ),
        (with(json!([flag, flag])), "two flags named"),
        (
            with(
                json!([{ "name": "a", "description": "", "args": [] }]),
            ),
            "has no `args`",
        ),
        (
            with(
                json!([{ "name": "a", "description": "", "args": ["-a"] }]),
            ),
            "nothing to choose",
        ),
        (
            with(
                json!([{ "name": "a", "description": "", "args": ["-a"], "optional": true, "default": "b" }]),
            ),
            "has a `default`",
        ),
    ] {
        let error = command(settings).unwrap_err();
        assert!(error.contains(why), "{error}");
    }
}

#[tokio::test]
async fn command_gives_its_exit_code_or_fails_by_it() {
    let output = run(
        &sh("echo out; echo err >&2; exit 3", json!([])),
        json!({}),
    )
    .await
    .unwrap();
    assert_eq!(
        output,
        json!({ "exit_code": 3, "stdout": "out\n", "stderr": "err\n", "truncated": false })
    );

    let tool = command(json!({
        "description": "Fails.",
        "binary": "sh",
        "args": ["-c", "echo err >&2; exit 3"],
        "fail_on_nonzero_exit": true,
    }))
    .unwrap();
    let error = run(&tool, json!({})).await.unwrap_err();
    assert!(error.contains("exited with 3"), "{error}");
    assert!(error.contains("err"), "{error}");

    let tool = command(json!({ "description": "Is not there.", "binary": "no-such-binary", "args": ["secret"] })).unwrap();
    let error = run(&tool, json!({})).await.unwrap_err();
    assert!(
        error.contains(
            "no-such-binary could not be started"
        ),
        "{error}"
    );
    assert!(!error.contains("secret"), "{error}");
}

#[tokio::test]
async fn command_that_takes_too_long_is_stopped_with_what_it_started()
 {
    let dir = Dir::new();
    let left = dir.0.join("left");
    let script = format!(
        "(sleep 2; touch '{}') & echo started; wait",
        left.display()
    );

    let tool = command(json!({
        "description": "Takes too long.",
        "binary": "sh",
        "args": ["-c", script],
        "timeout_secs": 1,
    }))
    .unwrap();
    let error = run(&tool, json!({})).await.unwrap_err();
    assert!(
        error.contains("did not finish within 1 seconds"),
        "{error}"
    );
    assert!(error.contains("started"), "{error}");

    tokio::time::sleep(std::time::Duration::from_millis(
        1500,
    ))
    .await;
    assert!(
        !left.exists(),
        "what it started should be stopped too"
    );
}

#[tokio::test]
async fn command_leaves_out_the_middle_of_long_output() {
    let tool = command(json!({
        "description": "Writes a lot.",
        "binary": "sh",
        "args": ["-c", "printf 0123456789; printf abcdefghij >&2"],
        "max_output_bytes": 4,
    }))
    .unwrap();
    let output = run(&tool, json!({})).await.unwrap();
    assert_eq!(output["truncated"], true);
    for (stream, start, end) in [
        ("stdout", "01\n", "\n89"),
        ("stderr", "ab\n", "\nij"),
    ] {
        let text = output[stream].as_str().unwrap();
        assert!(
            text.starts_with(start) && text.ends_with(end),
            "{text}"
        );
    }
}

#[tokio::test]
async fn command_that_is_quiet_says_it_is_running() {
    let reports = Reports::default();
    run_reporting(
        &sh("sleep 1.5", json!([])),
        json!({}),
        &reports,
    )
    .await
    .unwrap();
    let reports = reports.0.lock().unwrap();
    assert!(
        matches!(reports.as_slice(), [None]),
        "{reports:?}"
    );
}

#[tokio::test]
async fn command_reports_output_while_it_runs() {
    let tool = command(json!({
        "description": "Takes a while.",
        "binary": "sh",
        "args": ["-c", "echo early; sleep 1.5; echo late"],
    }))
    .unwrap();
    let reports = Reports::default();
    let output = run_reporting(&tool, json!({}), &reports)
        .await
        .unwrap();

    assert_eq!(output["stdout"], "early\nlate\n");
    let reported: Vec<Value> = reports
        .0
        .lock()
        .unwrap()
        .iter()
        .map(|report| {
            tool.encode_progress(report.as_ref().unwrap())
                .unwrap()
        })
        .collect();
    assert_eq!(reported, [json!({ "output": "early\n" })]);
}

// ---------------------------------------------------------------------------
// Fetch
// ---------------------------------------------------------------------------

/// Serves `response` to every request made to it, and gives
/// the port it listens on.
async fn serve(response: String) -> u16 {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener =
        tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) =
            listener.accept().await
        {
            let mut request = [0; 4096];
            let _ = stream.read(&mut request).await;
            let _ =
                stream.write_all(response.as_bytes()).await;
        }
    });
    port
}

fn response(
    status: &str,
    headers: &str,
    body: &str,
) -> String {
    format!(
        "HTTP/1.1 {status}\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn fetch(
    allowed_hosts: &[&str],
    max_bytes: usize,
) -> FetchTool {
    FetchTool {
        allowed_hosts: allowed_hosts
            .iter()
            .map(|host| host.to_string())
            .collect(),
        max_bytes,
    }
}

#[tokio::test]
async fn fetch_is_held_to_its_hosts() {
    let tool = fetch(&["example.com"], 1000);

    for (url, why) in [
        (
            "http://127.0.0.1:1/",
            "not one this tool may fetch from",
        ),
        (
            "http://notexample.com/",
            "not one this tool may fetch from",
        ),
        ("file:///etc/passwd", "Only http and https"),
        ("not a url", "Invalid `url`"),
    ] {
        let error = run(&tool, json!({ "url": url }))
            .await
            .unwrap_err();
        assert!(error.contains(why), "{error}");
    }
    assert!(
        Tool::description(&tool).contains("example.com")
    );
}

#[tokio::test]
async fn fetch_does_not_follow_a_redirect_to_another_host()
{
    let port = serve(response(
        "302 Found",
        "location: http://localhost:1/elsewhere\r\n",
        "",
    ))
    .await;

    let error = run(
        &fetch(&["127.0.0.1"], 1000),
        json!({ "url": format!("http://127.0.0.1:{port}/") }),
    )
    .await
    .unwrap_err();

    assert!(
        error.contains(
            "a host this tool may not fetch from"
        ),
        "{error}"
    );
}

// ---------------------------------------------------------------------------
// Skill
// ---------------------------------------------------------------------------

/// A skill as the Agent Skills format writes one, with keys
/// a skill tool leaves alone.
const SKILL: &str = "---
name: db-expert
description: How the Postgres schema works. Load it before changing anything under src/db.
license: MIT
metadata:
  version: \"1.0\"
---

Every change to the schema is a new migration.
Never edit one that was merged.
";

fn skill(
    dir: &Dir,
    path: &str,
    text: &str,
) -> Box<dyn Runs> {
    dir.write(path, text);
    Box::new(SkillTool::load(dir.0.join(path)).unwrap())
}

#[tokio::test]
async fn a_skill_says_what_it_is_for_and_gives_its_instructions()
 {
    let dir = Dir::new();
    let tool = skill(&dir, "db/SKILL.md", SKILL);

    let description = tool.description();
    assert!(
        description.starts_with("How the Postgres schema works. Load it before changing anything under src/db.\n\nThis is a skill"),
        "{description}"
    );
    let output =
        run(tool.as_ref(), json!({})).await.unwrap();
    assert_eq!(
        output,
        json!({ "instructions": "Every change to the schema is a new migration.\nNever edit one that was merged." })
    );
}

#[test]
fn every_tool_takes_an_object_a_controller_can_fill_in() {
    let dir = Dir::new();
    let tools: [(&str, Box<dyn Runs>); 7] = [
        ("command", Box::new(sh("true", json!([])))),
        (
            "read",
            Box::new(ReadTool {
                dir: dir.root(),
            }),
        ),
        (
            "edit",
            Box::new(EditTool {
                dir: dir.root(),
            }),
        ),
        (
            "search",
            Box::new(SearchTool {
                dir: dir.root(),
            }),
        ),
        ("shell", Box::new(ShellTool::new(&dir.0))),
        ("fetch", Box::new(fetch(&["example.com"], 1000))),
        ("skill", skill(&dir, "SKILL.md", SKILL)),
    ];

    for (kind, tool) in tools {
        let schema = tool.input_schema();
        assert_eq!(schema["type"], "object", "{kind}");
        assert_eq!(
            schema["additionalProperties"], false,
            "{kind}"
        );
        // Nothing is referred to that a controller would
        // have to look up elsewhere.
        assert!(
            schema.get("$defs").is_none(),
            "{kind}: {schema}"
        );
    }
}
