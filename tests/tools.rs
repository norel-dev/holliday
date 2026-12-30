//! What a tool is to the runner (`ErasedTool`) and to a
//! controller that speaks JSON (`JsonTool`), and the tools
//! themselves.

use std::sync::{
    Arc,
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
    image::MAX_BYTES,
    tools::{
        command::CommandTool,
        edit::EditTool,
        fetch::FetchTool,
        http::HttpTool,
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

#[tokio::test]
async fn read_gives_the_path_of_an_image() {
    let dir = Dir::new();
    let tool = ReadTool {
        dir: dir.root(),
    };
    let images: [(&str, &[u8]); 5] = [
        ("a.png", b"\x89PNG\r\n\x1a\n...."),
        ("b.jpg", b"\xff\xd8\xff\xe0"),
        ("c.gif", b"GIF89a"),
        ("d.webp", b"RIFF\x04\0\0\0WEBP"),
        // What it is named does not matter.
        ("e.txt", b"GIF87a"),
    ];
    for (name, bytes) in images {
        std::fs::write(dir.0.join(name), bytes).unwrap();

        let output = run(&tool, json!({ "path": name }))
            .await
            .unwrap();

        assert_eq!(
            output,
            json!({ "content": "", "total_lines": 0, "next_offset": null, "image": dir.0.join(name) })
        );
    }

    dir.write("not.png", "just text\n");
    let output = run(&tool, json!({ "path": "not.png" }))
        .await
        .unwrap();
    assert_eq!(
        output,
        json!({ "content": "1\tjust text\n", "total_lines": 1, "next_offset": null })
    );
}

#[tokio::test]
async fn read_refuses_an_image_that_is_too_large() {
    let dir = Dir::new();
    let path = dir.0.join("large.png");
    std::fs::write(&path, b"\x89PNG\r\n\x1a\n").unwrap();
    let file = std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap();
    let tool = ReadTool {
        dir: dir.root(),
    };

    file.set_len(MAX_BYTES).unwrap();
    run(&tool, json!({ "path": "large.png" }))
        .await
        .unwrap();
    file.set_len(MAX_BYTES + 1).unwrap();
    let error = run(&tool, json!({ "path": "large.png" }))
        .await
        .unwrap_err();

    assert!(error.contains("too large"), "{error}");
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
// HTTP
// ---------------------------------------------------------------------------

/// As [`serve`], but keeps each request as it came, and
/// gives the URL it is reached at.
async fn serve_recording(
    response: String
) -> (String, Arc<Mutex<Vec<String>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener =
        tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap();
    let base = format!(
        "http://{}",
        listener.local_addr().unwrap()
    );
    let requests = Arc::new(Mutex::new(Vec::new()));
    let received = requests.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) =
            listener.accept().await
        {
            let mut request = String::new();
            loop {
                let mut chunk = [0; 4096];
                let read =
                    stream.read(&mut chunk).await.unwrap();
                request.push_str(
                    std::str::from_utf8(&chunk[..read])
                        .unwrap(),
                );
                let Some((head, body)) =
                    request.split_once("\r\n\r\n")
                else {
                    assert!(read > 0, "half a request");
                    continue;
                };
                let length = head
                    .lines()
                    .find_map(|line| {
                        line.strip_prefix(
                            "content-length: ",
                        )
                    })
                    .map_or(0, |length| {
                        length.parse().unwrap()
                    });
                if body.len() >= length {
                    break;
                }
                assert!(read > 0, "half a request");
            }
            received.lock().unwrap().push(request);
            let _ =
                stream.write_all(response.as_bytes()).await;
        }
    });
    (base, requests)
}

/// The settings of a tool that takes params and a body.
/// `BASE` is where the API is.
const TICKET: &str = r#"
    description = "Changes a ticket."
    method = "PATCH"
    url = "BASE/tickets?version=2"
    body = "The fields to change, such as `title`."
    headers = { X-Client = "holliday" }

    [params]
    id = "The number of the ticket."
    notify = "Who to tell of it."
"#;

/// The tool a config with `settings` sets up.
fn http(
    base: &str,
    settings: &str,
) -> Result<HttpTool, String> {
    toml::from_str(&settings.replace("BASE", base))
        .map_err(|error| error.to_string())
}

#[tokio::test]
async fn http_puts_params_and_body_where_the_config_says() {
    let (base, requests) = serve_recording(response(
        "200 OK",
        "content-type: application/json\r\n",
        "{\"ok\":true}",
    ))
    .await;

    let reports = Reports::default();
    let output = run_reporting(
        &http(&base, TICKET).unwrap(),
        json!({
            "params": { "id": "7", "notify": "x&y=z#/../" },
            "body": { "title": "New" },
        }),
        &reports,
    )
    .await
    .unwrap();

    assert_eq!(
        output,
        json!({ "status": 200, "content_type": "application/json", "text": "{\"ok\":true}", "truncated": false })
    );
    // Quick, it does not say that it is running, which
    // could have its controller asked to decide again.
    assert!(reports.0.lock().unwrap().is_empty());
    let requests = requests.lock().unwrap();
    let request = &requests[0];
    assert!(
        request.starts_with("PATCH /tickets?version=2&id=7&notify=x%26y%3Dz%23%2F..%2F HTTP/1.1\r\n"),
        "{request}"
    );
    assert!(
        request.contains("x-client: holliday\r\n"),
        "{request}"
    );
    assert!(
        request
            .contains("content-type: application/json\r\n"),
        "{request}"
    );
    assert!(
        request.ends_with("\r\n\r\n{\"title\":\"New\"}"),
        "{request}"
    );
}

#[tokio::test]
async fn http_sends_the_api_key_and_does_not_tell_of_it() {
    // A variable that is always set stands in for a key.
    let key = std::env::var("PATH").unwrap();
    let (base, requests) =
        serve_recording(response("200 OK", "", "")).await;

    for (settings, sent) in [
        (
            // The key is sent in place of a header of its
            // name.
            "api_key_env = \"PATH\"\nheaders = { Authorization = \"fixed\" }",
            format!("authorization: Bearer {key}\r\n"),
        ),
        (
            "api_key_env = \"PATH\"\napi_key_header = \"X-Api-Key\"",
            format!("x-api-key: {key}\r\n"),
        ),
    ] {
        let tool = http(
            &base,
            &format!(
                "description = \"Lists.\"\nurl = \"BASE/list\"\n{settings}"
            ),
        )
        .unwrap();
        run(&tool, json!({})).await.unwrap();

        let request =
            requests.lock().unwrap().pop().unwrap();
        assert!(
            request.starts_with("GET /list HTTP/1.1\r\n"),
            "{request}"
        );
        assert!(request.contains(&sent), "{request}");
        assert!(
            !request.contains("authorization: fixed"),
            "{request}"
        );
        let description = Tool::description(&tool);
        assert!(
            !description.contains(&key)
                && !description.contains("PATH"),
            "{description}"
        );
    }

    let error = run(
        &http(
            &base,
            "description = \"Lists.\"\nurl = \"BASE/list\"\napi_key_env = \"HOLLIDAY_UNSET_KEY\"",
        )
        .unwrap(),
        json!({}),
    )
    .await
    .unwrap_err();
    assert_eq!(error, "HOLLIDAY_UNSET_KEY is not set.");
    assert!(requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn http_refuses_input_that_its_endpoint_does_not_take()
 {
    let (base, requests) =
        serve_recording(response("200 OK", "", "")).await;
    let ticket = http(&base, TICKET).unwrap();
    let list = http(
        &base,
        "description = \"Lists.\"\nurl = \"BASE/list\"",
    )
    .unwrap();

    for (tool, input, why) in [
        (
            &ticket,
            json!({ "params": { "id": "1", "admin": "1" }, "body": {} }),
            "no param \"admin\"",
        ),
        (
            &ticket,
            json!({ "params": { "id": "1" }, "body": "{}" }),
            "Invalid input",
        ),
        (
            &ticket,
            json!({ "params": { "id": "1" } }),
            "must be given a `body`",
        ),
        (&list, json!({ "body": {} }), "takes no `body`"),
    ] {
        let error = run(tool, input).await.unwrap_err();
        assert!(error.contains(why), "{error}");
    }
    assert!(requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn http_fails_on_a_status_that_is_not_success() {
    const LIST: &str =
        "description = \"Lists.\"\nurl = \"BASE/list\"";
    let (base, _) = serve_recording(response(
        "422 Unprocessable Entity",
        "",
        "no title",
    ))
    .await;
    let error = run(&http(&base, LIST).unwrap(), json!({}))
        .await
        .unwrap_err();
    assert_eq!(
        error,
        "The endpoint answered 422 Unprocessable Entity: no title"
    );

    // Followed, a redirect would take the API key along.
    let (base, requests) = serve_recording(response(
        "302 Found",
        "location: /elsewhere\r\n",
        "",
    ))
    .await;
    let error = run(&http(&base, LIST).unwrap(), json!({}))
        .await
        .unwrap_err();
    assert!(
        error.contains("a redirect to /elsewhere"),
        "{error}"
    );
    assert_eq!(requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn http_says_a_missing_body_is_empty_and_who_calls() {
    let (base, requests) =
        serve_recording(response("200 OK", "", "")).await;
    for method in ["POST", "PUT", "PATCH"] {
        let settings = format!(
            "description = \"Calls.\"\nurl = \"BASE/close\"\nmethod = \"{method}\""
        );
        run(&http(&base, &settings).unwrap(), json!({}))
            .await
            .unwrap();
        let request =
            requests.lock().unwrap().pop().unwrap();
        assert_eq!(
            request
                .matches("content-length: 0\r\n")
                .count(),
            1,
            "{request}"
        );
        assert!(
            request.contains("user-agent: holliday/"),
            "{request}"
        );
    }
}

#[tokio::test]
async fn http_says_it_is_running_if_slow_and_gives_up_after_its_timeout()
 {
    // It takes connections, and never answers one.
    let listener =
        tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap();
    let base = format!(
        "http://{}",
        listener.local_addr().unwrap()
    );
    let tool = http(
        &base,
        "description = \"Calls.\"\nurl = \"BASE\"\ntimeout_secs = 2",
    )
    .unwrap();

    let reports = Reports::default();
    let error = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        run_reporting(&tool, json!({}), &reports),
    )
    .await
    .expect("the tool should give up by itself")
    .unwrap_err();
    assert!(error.contains("timed out"), "{error}");
    let reports = reports.0.lock().unwrap();
    assert!(
        matches!(reports.as_slice(), [None]),
        "{reports:?}"
    );
}

#[tokio::test]
async fn http_cuts_a_long_response_off() {
    let (base, _) =
        serve_recording(response("200 OK", "", "abcdef"))
            .await;

    let output = run(
        &http(&base, "description = \"Lists.\"\nurl = \"BASE/list\"\nmax_bytes = 4").unwrap(),
        json!({}),
    )
    .await
    .unwrap();

    assert_eq!(output["text"], "abcd");
    assert_eq!(output["truncated"], true);
}

#[test]
fn http_refuses_settings_that_make_no_endpoint() {
    for (settings, why) in [
        (
            "description = \" \"\nurl = \"BASE\"",
            "`description` is empty",
        ),
        (
            "description = \"Calls.\"\nurl = \"nowhere\"",
            "invalid `url`",
        ),
        (
            "description = \"Calls.\"\nurl = \"file:///etc/passwd\"",
            "http or https",
        ),
        (
            "description = \"Calls.\"\nurl = \"BASE/a?q=1\"\nparams = { q = \"\" }",
            "already sets",
        ),
        (
            "description = \"Calls.\"\nurl = \"BASE\"\nheaders = { \"a b\" = \"\" }",
            "invalid header",
        ),
        (
            "description = \"Calls.\"\nurl = \"BASE\"\napi_key_header = \"X-Api-Key\"",
            "`api_key_env`",
        ),
        (
            "description = \"Calls.\"\nurl = \"BASE\"\nmethod = \"POST\"\nbody = \"It.\"\ndir = \".\"",
            "`body_format = \"multipart\"`",
        ),
        (
            "description = \"Calls.\"\nurl = \"BASE\"\nmethod = \"POST\"\nbody_format = \"form\"",
            "set `body`",
        ),
        (
            "description = \"Calls.\"\nurl = \"BASE\"\nbody = \"It.\"\nbody_format = \"form\"",
            "method GET",
        ),
        (
            "description = \"Calls.\"\nurl = \"BASE\"\nmethod = \"POST\"\nbody_format = \"multipart\"\ndir = \".\"\nheaders = { content-type = \"multipart/form-data\" }",
            "Content-Type",
        ),
    ] {
        let error = http("https://example.com", settings)
            .unwrap_err();
        assert!(error.contains(why), "{settings}: {error}");
    }
}

#[test]
fn http_tells_controllers_what_to_give_it() {
    assert_eq!(
        Tool::description(
            &http("https://example.com", TICKET).unwrap()
        ),
        "Changes a ticket.\n\nIts `params`, each optional:\n- `id`: The number of the ticket.\n- `notify`: Who to tell of it.\n\nIts JSON `body` (required): The fields to change, such as `title`.\n\nIt takes no `files`."
    );

    let description = Tool::description(
        &http("https://example.com", &upload("shots"))
            .unwrap(),
    );
    assert!(
        description.contains(
            "an object whose fields are sent as those of a form: The `ticket`."
        ) && description.contains("files in the directory shots"),
        "{description}"
    );
}

/// The settings of a tool that uploads files from `dir`.
fn upload(dir: &str) -> String {
    format!(
        "description = \"Attaches.\"\nmethod = \"POST\"\nurl = \"BASE/files\"\nbody = \"The `ticket`.\"\nbody_format = \"multipart\"\ndir = {dir:?}"
    )
}

#[tokio::test]
async fn http_uploads_files_in_a_multipart_form() {
    let dir = Dir::new();
    dir.write("shots/a.gif", "GIF89a and the rest");
    dir.write("notes.txt", "some notes");
    let (base, requests) =
        serve_recording(response("200 OK", "", "")).await;
    let tool =
        http(&base, &upload(dir.0.to_str().unwrap()))
            .unwrap();

    run(
        &tool,
        json!({
            "body": { "ticket": "42", "public": true, "tags": ["x"] },
            "files": { "image": "shots/a.gif", "notes": "notes.txt" },
        }),
    )
    .await
    .unwrap();

    let request = requests.lock().unwrap().pop().unwrap();
    assert_eq!(
        request
            .matches("content-type: multipart/form-data; boundary=")
            .count(),
        1,
        "{request}"
    );
    let request = request.to_lowercase();
    for part in [
        "name=\"ticket\"\r\n\r\n42\r\n",
        "name=\"public\"\r\n\r\ntrue\r\n",
        "name=\"tags\"\r\n\r\n[\"x\"]\r\n",
        "name=\"image\"; filename=\"a.gif\"\r\ncontent-type: image/gif\r\n\r\ngif89a and the rest\r\n",
        "name=\"notes\"; filename=\"notes.txt\"\r\ncontent-type: application/octet-stream\r\n\r\nsome notes\r\n",
    ] {
        assert!(
            request.contains(part),
            "{part} is not in {request}"
        );
    }

    // The format is the same without a file.
    run(&tool, json!({ "body": { "ticket": "42" } }))
        .await
        .unwrap();
    let request = requests.lock().unwrap().pop().unwrap();
    assert!(
        request.contains("multipart/form-data; boundary="),
        "{request}"
    );
}

#[tokio::test]
async fn http_refuses_files_it_may_not_or_cannot_upload() {
    let dir = Dir::new();
    dir.write("secret.txt", "secret");
    dir.write("shots/a.gif", "GIF89a");
    std::os::unix::fs::symlink(
        dir.0.join("secret.txt"),
        dir.0.join("shots/link.gif"),
    )
    .unwrap();
    // Too large, but without taking up the space.
    std::fs::File::create(dir.0.join("shots/large.gif"))
        .unwrap()
        .set_len(25_000_000)
        .unwrap();
    let (base, requests) =
        serve_recording(response("200 OK", "", "")).await;
    let uploads = http(
        &base,
        &upload(dir.0.join("shots").to_str().unwrap()),
    )
    .unwrap();
    let ticket = http(&base, TICKET).unwrap();

    for (tool, input, why) in [
        (
            &uploads,
            json!({ "body": {}, "files": { "f": "../secret.txt" } }),
            "outside the directory",
        ),
        (
            &uploads,
            json!({ "body": {}, "files": { "f": "link.gif" } }),
            "outside the directory",
        ),
        (
            &uploads,
            json!({ "body": {}, "files": { "f": "none.gif" } }),
            "could not be read",
        ),
        (
            &uploads,
            json!({ "body": {}, "files": { "f": "." } }),
            "is not a file",
        ),
        (
            &uploads,
            json!({ "body": {}, "files": { "f": "a.gif", "g": "large.gif" } }),
            "too large",
        ),
        (&uploads, json!({ "body": {} }), "would be empty"),
        (
            &uploads,
            json!({ "body": [1], "files": { "f": "a.gif" } }),
            "must be an object",
        ),
        (
            &ticket,
            json!({ "body": {}, "files": { "f": "a.gif" } }),
            "takes no `files`",
        ),
    ] {
        let error = run(tool, input).await.unwrap_err();
        assert!(error.contains(why), "{why}: {error}");
    }
    assert!(requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn http_sends_a_url_encoded_form() {
    let (base, requests) =
        serve_recording(response("200 OK", "", "")).await;
    let tool = http(
        &base,
        "description = \"Pays.\"\nmethod = \"POST\"\nurl = \"BASE/pay\"\nbody = \"The `amount`.\"\nbody_format = \"form\"",
    )
    .unwrap();

    run(
        &tool,
        json!({ "body": { "amount": 5, "note": "a&b c" } }),
    )
    .await
    .unwrap();

    let request = requests.lock().unwrap().pop().unwrap();
    assert!(
        request.contains(
            "content-type: application/x-www-form-urlencoded\r\n"
        ),
        "{request}"
    );
    assert!(
        request.ends_with("\r\n\r\namount=5&note=a%26b+c"),
        "{request}"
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
    let tools: [(&str, Box<dyn Runs>); 8] = [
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
        (
            "http",
            Box::new(
                http("http://127.0.0.1", TICKET).unwrap(),
            ),
        ),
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
