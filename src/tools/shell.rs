//! Shell Tool

use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::Mutex,
    time::{Instant, interval_at, timeout},
};
use uuid::Uuid;

use crate::core::tool::{Progress, Tool};

/// How often the output of a command that is still running
/// is reported.
const REPORT_EVERY: Duration = Duration::from_secs(1);
/// The most output one report of a command that is still
/// running gives, or the tool's `max_output_bytes` if that
/// is less. A report shows what the command is doing: all
/// it wrote is in its result once it is over.
pub const PROGRESS_BYTES: usize = 2_000;

#[derive(
    Serialize, Deserialize, JsonSchema, Clone, Debug,
)]
#[serde(deny_unknown_fields)]
pub struct ShellToolInput {
    #[schemars(
        description = "The command to run in the session."
    )]
    pub command:              String,
    #[schemars(
        description = "How many seconds the command may run for. Defaults to the tool's own limit, \
                              and cannot go above it."
    )]
    pub timeout_secs:         Option<u64>,
    #[schemars(
        description = "Whether the action fails if the command does not exit with 0, rather than \
                              finishing with its exit code. A pre action that fails stops the task, unless \
                              it is optional."
    )]
    #[serde(default)]
    pub fail_on_nonzero_exit: bool,
}

#[derive(
    Serialize,
    Deserialize,
    JsonSchema,
    Clone,
    Default,
    Debug,
)]
pub struct ShellToolOutput {
    #[schemars(
        description = "The exit code of the command. Absent if a signal stopped the session."
    )]
    pub exit_code:     Option<i32>,
    #[schemars(
        description = "What the command wrote to stdout and stderr, in the order it wrote it."
    )]
    pub output:        String,
    #[schemars(
        description = "Whether the middle of the output was left out, as there was too much of it."
    )]
    pub truncated:     bool,
    #[schemars(
        description = "Whether the command ended the session, so that the next one starts a new session."
    )]
    pub session_ended: bool,
}

/// What a command wrote since the last report, as it runs.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ShellProgress {
    pub output: String,
}

/// One bash session that commands run in one after the
/// other, so that what a command leaves behind (its
/// directory, its variables) is there for the next.
///
/// It runs as the user who runs holliday, with everything
/// that user can reach: `dir` is only where a session
/// starts, not a limit.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShellTool {
    /// The directory a session starts in.
    pub dir:              PathBuf,
    /// The longest a command may run for. A command can
    /// ask for less, not more.
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs:     u64,
    /// The most output of one command that is given.
    #[serde(default = "default_max_output_bytes")]
    pub max_output_bytes: usize,
    /// The session, once a command has started one. Held
    /// for as long as a command runs, so that commands run
    /// one at a time.
    #[serde(skip)]
    session:              Mutex<Option<Session>>,
}

fn default_timeout_secs() -> u64 { 120 }

fn default_max_output_bytes() -> usize { 30_000 }

impl ShellTool {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        ShellTool {
            dir:              dir.into(),
            timeout_secs:     default_timeout_secs(),
            max_output_bytes: default_max_output_bytes(),
            session:          Mutex::default(),
        }
    }
}

impl Tool for ShellTool {
    type Input = ShellToolInput;
    type Output = ShellToolOutput;
    type Progress = ShellProgress;

    const KIND: &'static str = "shell";

    fn description(&self) -> String {
        format!(
            "Runs a command in a bash session that starts in the directory {} and is kept from one command \
             to the next, along with its working directory and variables. Commands run one at a time and \
             read no input. A command that runs for more than {} seconds is stopped, and the session with \
             it. A command can give a shorter `timeout_secs` of its own, but not a longer one.",
            self.dir.display(),
            self.timeout_secs
        )
    }

    async fn execute(
        &self,
        input: &ShellToolInput,
        progress: &dyn Progress<ShellProgress>,
    ) -> Result<ShellToolOutput, String> {
        let mut kept = self.session.lock().await;
        // Taken out while the command runs: if this is
        // cancelled or fails halfway, the session is
        // dropped, and so stopped, rather than kept
        // in a state the next command cannot make sense of.
        let mut session = match kept.take() {
            Some(session) => session,
            None => Session::start(&self.dir)?,
        };

        // The configured limit is a maximum: a controller
        // may ask for less time, never more.
        let limit = input
            .timeout_secs
            .map_or(self.timeout_secs, |asked| {
                asked.min(self.timeout_secs)
            });
        let mut output =
            Excerpt::new(self.max_output_bytes);
        let ended = timeout(
            Duration::from_secs(limit),
            session.run(
                &input.command,
                &mut output,
                progress,
            ),
        )
        .await;

        let (exit_code, session_ended) = match ended {
            Ok(Ok(Ended::Command(exit_code))) => {
                *kept = Some(session);
                (Some(exit_code), false)
            }
            Ok(Ok(Ended::Session(exit_code))) => {
                (exit_code, true)
            }
            Ok(Err(error)) => return Err(error),
            Err(_) => {
                return Err(format!(
                    "The command did not finish within {limit} seconds, so it was stopped and its session ended. \
                     The next command starts a new session in {}. Output so far: {}",
                    self.dir.display(),
                    output.text()
                ));
            }
        };
        if input.fail_on_nonzero_exit
            && exit_code != Some(0)
        {
            // The session, if it goes on, is kept as it is,
            // so that what the command left behind is there
            // for the next one, as it would be
            // had it finished.
            let ended = match exit_code {
                Some(exit_code) => {
                    format!(
                        "The command exited with {exit_code}, not 0"
                    )
                }
                None => {
                    String::from(
                        "A signal stopped the session before the command exited",
                    )
                }
            };
            let session = if session_ended {
                format!(
                    " It ended its session: the next command starts a new session in {}.",
                    self.dir.display()
                )
            } else {
                String::new()
            };
            return Err(format!(
                "{ended}, so it failed, as `fail_on_nonzero_exit` asks.{session} Output: {}",
                output.text()
            ));
        }
        Ok(ShellToolOutput {
            exit_code,
            output: output.text(),
            truncated: output.omitted > 0,
            session_ended,
        })
    }
}

/// What a command ended with.
enum Ended {
    /// The command, with its exit code; the session goes
    /// on.
    Command(i32),
    /// The session itself (the command exited it), with its
    /// exit code if it has one.
    Session(Option<i32>),
}

/// A running bash that reads commands from its stdin.
#[derive(Debug)]
struct Session {
    bash:   Child,
    stdin:  ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Session {
    fn start(dir: &Path) -> Result<Session, String> {
        let mut bash = Command::new("bash")
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            // A group of its own, so that what it started can be stopped along with it.
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| {
                format!(
                    "A session could not be started in {}: {error}",
                    dir.display()
                )
            })?;
        match (bash.stdin.take(), bash.stdout.take()) {
            (Some(stdin), Some(stdout)) => {
                Ok(Session {
                    bash,
                    stdin,
                    stdout: BufReader::new(stdout),
                })
            }
            _ => {
                Err(String::from(
                    "A session was started, but cannot be written to or read from.",
                ))
            }
        }
    }

    /// Runs the command, gathering what it writes into
    /// `output` and reporting it through `progress` from
    /// time to time.
    async fn run(
        &mut self,
        command: &str,
        output: &mut Excerpt,
        progress: &dyn Progress<ShellProgress>,
    ) -> Result<Ended, String> {
        // The line bash writes once the command is over: a
        // mark no command knows, and the exit code.
        let mark = Uuid::new_v4().to_string();
        // Evaluated from a string, so that a command that
        // is not valid bash fails on its own rather than
        // breaking what the session reads next.
        let script = format!(
            "eval '{}' </dev/null 2>&1; printf '\\n{mark} %d\\n' $?\n",
            command.replace('\'', r"'\''")
        );
        self.stdin
            .write_all(script.as_bytes())
            .await
            .map_err(|error| format!("The command could not be given to the session: {error}"))?;

        let report_limit = output.limit.min(PROGRESS_BYTES);
        let mut unreported = Excerpt::new(report_limit);
        let mut reports = interval_at(
            Instant::now() + REPORT_EVERY,
            REPORT_EVERY,
        );
        // A command still going at the first report says so
        // even if it wrote nothing, so that it goes on in
        // the background.
        let mut reported = false;
        let mut line = Vec::new();
        // The newline before the mark is not the command's:
        // the newline that ends a line counts as output
        // only once something follows it.
        let mut newline_held = false;
        loop {
            tokio::select! {
                read = self.stdout.read_until(b'\n', &mut line) => {
                    let read = read.map_err(|error| format!("The output of the command could not be read: {error}"))?;
                    if read == 0 {
                        // Nothing follows, so a newline that was held is the command's own.
                        if newline_held {
                            output.push(b"\n");
                        }
                        let status = self.bash.wait().await.map_err(|error| format!("The session ended oddly: {error}"))?;
                        return Ok(Ended::Session(status.code()));
                    }
                    let text = line.strip_suffix(b"\n").unwrap_or(&line);
                    if let Some(exit_code) = text.strip_prefix(mark.as_bytes()) {
                        let exit_code = String::from_utf8_lossy(exit_code).trim().parse().unwrap_or(-1);
                        return Ok(Ended::Command(exit_code));
                    }
                    for gathered in [&mut *output, &mut unreported] {
                        if newline_held {
                            gathered.push(b"\n");
                        }
                        gathered.push(text);
                    }
                    newline_held = line.ends_with(b"\n");
                    line.clear();
                }
                _ = reports.tick() => {
                    if !unreported.is_empty() {
                        progress.report(ShellProgress { output: unreported.text() });
                        unreported = Excerpt::new(report_limit);
                    } else if !reported {
                        progress.running();
                    }
                    reported = true;
                }
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Not yet waited for, so the id is still this
        // bash's and its group's.
        if let Some(group) = self
            .bash
            .id()
            .and_then(|id| i32::try_from(id).ok())
        {
            // SAFETY: only sends a signal; a group that is
            // already gone is an error that is ignored.
            unsafe {
                libc::killpg(group, libc::SIGKILL);
            }
        }
    }
}

/// The start and the end of some output, with at most
/// `limit` bytes kept.
#[derive(Debug)]
struct Excerpt {
    limit:   usize,
    head:    Vec<u8>,
    tail:    VecDeque<u8>,
    /// How many bytes between the head and the tail were
    /// not kept.
    omitted: usize,
}

impl Excerpt {
    fn new(limit: usize) -> Excerpt {
        Excerpt {
            limit,
            head: Vec::new(),
            tail: VecDeque::new(),
            omitted: 0,
        }
    }

    fn is_empty(&self) -> bool { self.head.is_empty() }

    fn push(
        &mut self,
        bytes: &[u8],
    ) {
        let room = (self.limit / 2)
            .saturating_sub(self.head.len());
        let (head, tail) =
            bytes.split_at(room.min(bytes.len()));
        self.head.extend_from_slice(head);
        self.tail.extend(tail);

        let over = self
            .tail
            .len()
            .saturating_sub(self.limit - self.limit / 2);
        self.tail.drain(..over);
        self.omitted += over;
    }

    fn text(&self) -> String {
        let tail: Vec<u8> =
            self.tail.iter().copied().collect();
        if self.omitted == 0 {
            // Joined as bytes first, as a character may lie
            // across the two.
            return String::from_utf8_lossy(
                &[self.head.as_slice(), &tail].concat(),
            )
            .into_owned();
        }
        let (head, tail) = (
            String::from_utf8_lossy(&self.head),
            String::from_utf8_lossy(&tail),
        );
        format!(
            "{head}\n[... {} bytes of output left out ...]\n{tail}",
            self.omitted
        )
    }
}
