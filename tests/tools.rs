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

#[tokio::test]
async fn a_tool_does_not_run_on_input_that_is_not_its_own()
{
    let divides = Divides::default();

    let error =
        run(&divides, json!({ "numerator": "twelve" }))
            .await
            .unwrap_err();

    assert!(error.starts_with("Invalid input"), "{error}");
    assert_eq!(divides.runs.load(Ordering::SeqCst), 0);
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

#[tokio::test]
async fn a_tool_reports_progress_of_its_own_type() {
    let divides = Divides::default();
    let reports = Reports::default();

    let output = run_reporting(
        &divides,
        json!({ "numerator": 12, "denominator": 4 }),
        &reports,
    )
    .await
    .unwrap();

    assert_eq!(output, json!({ "quotient": 3 }));
    let reports = reports.0.lock().unwrap();
    let reported: Vec<Option<&String>> = reports
        .iter()
        .map(|report| {
            report
                .as_ref()
                .and_then(|report| report.get::<String>())
        })
        .collect();
    assert_eq!(reported, [Some(&String::from("dividing"))]);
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
    let tools: [(&str, Box<dyn Runs>); 6] = [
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
