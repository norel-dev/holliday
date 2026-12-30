//! Command Tool
//!
//! Runs one binary, without a shell. The config says which,
//! with which arguments, and which flags a controller may
//! add to them.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    process::Stdio,
    time::Duration,
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::{
    io::AsyncReadExt,
    process::Command,
    time::{Instant, interval_at, timeout},
};

use super::process::{
    Excerpt,
    GroupChild,
    PROGRESS_BYTES,
    REPORT_EVERY,
};
use crate::core::tool::{Progress, Tool};

/// What stands for the value of a flag in its arguments.
const PLACEHOLDER: &str = "{}";
/// The most that is read of the output at a time.
const READ_BYTES: usize = 8_192;

#[derive(
    Serialize, Deserialize, JsonSchema, Clone, Debug,
)]
#[serde(deny_unknown_fields)]
pub struct CommandToolInput {
    #[schemars(
        description = "The flags to run the command with, each at most once: its `name` and, if it is to have one, its `value`. The tool's description lists them."
    )]
    #[serde(default)]
    pub flags: Vec<GivenFlag>,
    #[schemars(
        description = "More arguments for the command, passed after the flags just as they are given. Only for a tool \
                              whose description says it takes them."
    )]
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty"
    )]
    pub args:  Vec<String>,
}

/// A flag, as a controller gives it.
// Inline, as a controller, and `explain`, are shown the
// input's schema without anywhere to look a reference up.
#[derive(
    Serialize, Deserialize, JsonSchema, Clone, Debug,
)]
#[serde(deny_unknown_fields)]
#[schemars(inline)]
pub struct GivenFlag {
    #[schemars(description = "The name of the flag.")]
    pub name:  String,
    #[schemars(
        description = "The value of the flag. Left out if it takes none, or to use its default."
    )]
    #[serde(
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub value: Option<String>,
}

#[derive(
    Serialize,
    Deserialize,
    JsonSchema,
    Clone,
    Default,
    Debug,
)]
pub struct CommandToolOutput {
    #[schemars(
        description = "The exit code of the command. Absent if a signal stopped it."
    )]
    pub exit_code: Option<i32>,
    #[schemars(
        description = "What the command wrote to stdout."
    )]
    pub stdout:    String,
    #[schemars(
        description = "What the command wrote to stderr."
    )]
    pub stderr:    String,
    #[schemars(
        description = "Whether the middle of stdout or stderr was left out, as there was too much of it."
    )]
    pub truncated: bool,
}

/// What the command wrote since the last report, to stdout
/// and stderr alike, as it runs.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct CommandProgress {
    pub output: String,
}

/// What a config writes to set up a command.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CommandToolSettings {
    /// What the command does, which controllers decide
    /// from when to run it.
    description:          String,
    /// The binary to run: a name to look up on the `PATH`,
    /// or an absolute path.
    binary:               PathBuf,
    /// The arguments it is always given, before those of
    /// any flag. Other users of the machine can see them
    /// while it runs, so a secret is safer in an
    /// environment variable, if the binary can read it
    /// from one.
    #[serde(default)]
    args:                 Vec<String>,
    /// Whether a controller may add arguments of its own,
    /// as many as it wants, after those of the flags. They
    /// are not checked, so it can often undo what `args`
    /// sets, and with some binaries run other programs:
    /// trust such a tool as much as a `shell`.
    #[serde(default)]
    allow_extra_args:     bool,
    /// The flags a controller is told of. They are passed
    /// in the order they are written here.
    #[serde(default)]
    flags:                Vec<Flag>,
    /// The directory it runs in. Defaults to the one
    /// holliday is run in.
    #[serde(default = "default_dir")]
    dir:                  PathBuf,
    /// The longest it may run for. It is over once it
    /// exited and nothing it started holds its output
    /// open.
    #[serde(default = "default_timeout_secs")]
    timeout_secs:         u64,
    /// The most that is given of its stdout, and of its
    /// stderr.
    #[serde(default = "default_max_output_bytes")]
    max_output_bytes:     usize,
    /// Whether the action fails if the command does not
    /// exit with 0, rather than finishing with its exit
    /// code. A pre action that fails stops the task,
    /// unless it is optional.
    #[serde(default)]
    fail_on_nonzero_exit: bool,
}

/// A flag that is added to the arguments of a run.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Flag {
    /// The name a controller gives it by.
    name:        String,
    /// What it does, as told to controllers.
    description: String,
    /// The arguments it adds. Each `{}` in them is
    /// replaced with a value, which the controller must
    /// give unless there is a `default`. Without a `{}`
    /// the flag takes no value.
    ///
    /// The binary may read more into a value than its
    /// text: `curl --data {}` sends a file if given
    /// `@path`, where `curl --data-raw {}` does not. If
    /// the first argument starts with `{}`, a controller
    /// cannot give a value that starts with `-`, as it
    /// could pass for another option. The arguments after
    /// the first are not checked.
    args:        Vec<String>,
    /// Whether a controller may leave the flag out, which
    /// leaves its arguments out. A flag that is not
    /// optional is part of every run.
    #[serde(default)]
    optional:    bool,
    /// The value of the flag if the controller gives none.
    /// Controllers are told of it.
    default:     Option<String>,
}

fn default_dir() -> PathBuf { PathBuf::from(".") }

fn default_timeout_secs() -> u64 { 120 }

fn default_max_output_bytes() -> usize { 30_000 }

impl Flag {
    fn takes_value(&self) -> bool {
        self.args
            .iter()
            .any(|arg| arg.contains(PLACEHOLDER))
    }

    /// The arguments it adds, with the value a controller
    /// gave it, if it gave one.
    fn arguments(
        &self,
        given: Option<&str>,
    ) -> Result<Vec<String>, String> {
        let name = &self.name;
        if !self.takes_value() {
            return match given {
                Some(_) => {
                    Err(format!(
                        "The flag {name:?} takes no value."
                    ))
                }
                None => Ok(self.args.clone()),
            };
        }
        let leads = self.args.first().is_some_and(|arg| {
            arg.starts_with(PLACEHOLDER)
        });
        if leads
            && given
                .is_some_and(|value| value.starts_with('-'))
        {
            return Err(format!(
                "The value of the flag {name:?} cannot start with `-`, as it could pass for another option."
            ));
        }
        let value = given
            .or(self.default.as_deref())
            .ok_or_else(|| format!("The flag {name:?} must be given a value."))?;
        Ok(self
            .args
            .iter()
            .map(|arg| arg.replace(PLACEHOLDER, value))
            .collect())
    }

    /// What a controller has to know to give it.
    fn describe(&self) -> String {
        let presence = if self.optional {
            "optional"
        } else {
            "always passed"
        };
        let value =
            match (self.takes_value(), &self.default) {
                (false, _) => {
                    String::from("takes no value")
                }
                (true, None) => {
                    String::from("must be given a value")
                }
                (true, Some(default)) => {
                    format!(
                        "its value defaults to {default:?}"
                    )
                }
            };
        format!(
            "- `{}` ({presence}, {value}): {}",
            self.name, self.description
        )
    }
}

/// Runs one binary, without a shell: always with the same
/// arguments, and with those of its flags. A controller
/// chooses which of the optional flags to give, and their
/// values, and adds arguments of its own only if
/// `allow_extra_args` is set. It is told of the flags, but
/// not of `args`.
///
/// It runs as the user who runs holliday, with their
/// environment, and reads no input.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(try_from = "CommandToolSettings")]
pub struct CommandTool(CommandToolSettings);

impl TryFrom<CommandToolSettings> for CommandTool {
    type Error = String;

    fn try_from(
        settings: CommandToolSettings
    ) -> Result<CommandTool, String> {
        if settings.description.trim().is_empty() {
            return Err(String::from(
                "its `description` is empty, but controllers decide from it when to run the command",
            ));
        }
        if settings.binary.as_os_str().is_empty() {
            return Err(String::from(
                "its `binary` is empty",
            ));
        }
        let mut names = HashSet::new();
        for flag in &settings.flags {
            let name = &flag.name;
            if !names.insert(name) {
                return Err(format!(
                    "it has two flags named {name:?}"
                ));
            }
            if flag.args.is_empty() {
                return Err(format!(
                    "its flag {name:?} has no `args`, so it would do nothing"
                ));
            }
            if flag.takes_value() {
                continue;
            }
            if flag.default.is_some() {
                return Err(format!(
                    "its flag {name:?} has a `default`, but no `{PLACEHOLDER}` in its `args` to put it in"
                ));
            }
            if !flag.optional {
                return Err(format!(
                    "its flag {name:?} leaves a controller nothing to choose: make it `optional`, put a \
                     `{PLACEHOLDER}` in its `args`, or move them to the tool's own `args`"
                ));
            }
        }
        Ok(CommandTool(settings))
    }
}

impl CommandTool {
    /// The arguments of a run with `input`.
    fn arguments(
        &self,
        input: &CommandToolInput,
    ) -> Result<Vec<String>, String> {
        if !self.0.allow_extra_args
            && !input.args.is_empty()
        {
            return Err(format!(
                "This tool takes no `args`. {}",
                self.takes()
            ));
        }
        let flags = &self.0.flags;
        let mut given = HashMap::new();
        for GivenFlag {
            name,
            value,
        } in &input.flags
        {
            if !flags.iter().any(|flag| flag.name == *name)
            {
                return Err(format!(
                    "There is no flag {name:?}. {}",
                    self.takes()
                ));
            }
            if given
                .insert(name, value.as_deref())
                .is_some()
            {
                return Err(format!(
                    "The flag {name:?} is given more than once."
                ));
            }
        }
        let mut args = self.0.args.clone();
        for flag in flags {
            match given.get(&flag.name) {
                None if flag.optional => {}
                value => {
                    args.extend(flag.arguments(
                        value.copied().flatten(),
                    )?)
                }
            }
        }
        args.extend_from_slice(&input.args);
        Ok(args)
    }

    /// The names of the flags it takes, in a sentence.
    fn takes(&self) -> String {
        if self.0.flags.is_empty() {
            return String::from(
                "This tool takes no flags.",
            );
        }
        let names: Vec<String> = self
            .0
            .flags
            .iter()
            .map(|flag| format!("`{}`", flag.name))
            .collect();
        format!(
            "This tool takes the flags: {}.",
            names.join(", ")
        )
    }
}

impl Tool for CommandTool {
    type Input = CommandToolInput;
    type Output = CommandToolOutput;
    type Progress = CommandProgress;

    const KIND: &'static str = "command";

    fn description(&self) -> String {
        let mut description = format!(
            "{}\n\nThis runs a command that is set up already, and stops it if it runs for more than {} seconds.",
            self.0.description.trim(),
            self.0.timeout_secs
        );
        if self.0.flags.is_empty() {
            description.push_str(" It takes no `flags`.");
        } else {
            description.push_str(" Its `flags` are:");
        }
        for flag in &self.0.flags {
            description.push('\n');
            description.push_str(&flag.describe());
        }
        if self.0.allow_extra_args {
            description.push_str(
                "\n\nIt also takes `args`: any other arguments, in order. No shell reads them, so give each \
                 argument as an item of its own.",
            );
        }
        description
    }

    async fn execute(
        &self,
        input: &CommandToolInput,
        progress: &dyn Progress<CommandProgress>,
    ) -> Result<CommandToolOutput, String> {
        let CommandToolSettings {
            binary,
            dir,
            timeout_secs,
            max_output_bytes,
            ..
        } = &self.0;
        let child = GroupChild::spawn(
            Command::new(binary)
                .args(self.arguments(input)?)
                .current_dir(dir)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped()),
        )
        .map_err(|error| {
            format!(
                "{} could not be started in {}: {error}",
                binary.display(),
                dir.display()
            )
        })?;

        let mut stdout = Excerpt::new(*max_output_bytes);
        let mut stderr = Excerpt::new(*max_output_bytes);
        let ended = timeout(
            Duration::from_secs(*timeout_secs),
            run(child, &mut stdout, &mut stderr, progress),
        )
        .await;
        let written = || {
            format!(
                "Stdout: {}\nStderr: {}",
                stdout.text(),
                stderr.text()
            )
        };

        let exit_code = ended.map_err(|_| {
            format!(
                "The command did not finish within {timeout_secs} seconds, so it was stopped. Output so far:\n{}",
                written()
            )
        })??;
        if self.0.fail_on_nonzero_exit
            && exit_code != Some(0)
        {
            let ended = match exit_code {
                Some(exit_code) => {
                    format!(
                        "The command exited with {exit_code}, not 0."
                    )
                }
                None => {
                    String::from(
                        "A signal stopped the command.",
                    )
                }
            };
            return Err(format!(
                "{ended} Output:\n{}",
                written()
            ));
        }
        Ok(CommandToolOutput {
            exit_code,
            stdout: stdout.text(),
            stderr: stderr.text(),
            truncated: stdout.omitted > 0
                || stderr.omitted > 0,
        })
    }
}

/// Follows `child` until its output is closed and it
/// exited, and gives its exit code if it has one. What it
/// writes is gathered, and reported through `progress` from
/// time to time.
async fn run(
    mut child: GroupChild,
    stdout: &mut Excerpt,
    stderr: &mut Excerpt,
    progress: &dyn Progress<CommandProgress>,
) -> Result<Option<i32>, String> {
    let (Some(mut out), Some(mut err)) =
        (child.0.stdout.take(), child.0.stderr.take())
    else {
        return Err(String::from(
            "The command was started, but its output cannot be read.",
        ));
    };
    let unreadable = |error| {
        format!(
            "The output of the command could not be read: {error}"
        )
    };
    let (mut out_bytes, mut err_bytes) =
        (vec![0; READ_BYTES], vec![0; READ_BYTES]);
    let (mut out_open, mut err_open) = (true, true);

    let report_limit = stdout.limit.min(PROGRESS_BYTES);
    let mut unreported = Excerpt::new(report_limit);
    let mut reports = interval_at(
        Instant::now() + REPORT_EVERY,
        REPORT_EVERY,
    );
    // A command still going at the first report says so
    // even if it wrote nothing, so that it goes on in the
    // background.
    let mut reported = false;
    loop {
        tokio::select! {
            read = out.read(&mut out_bytes), if out_open => {
                let read = read.map_err(unreadable)?;
                out_open = read > 0;
                stdout.push(&out_bytes[..read]);
                unreported.push(&out_bytes[..read]);
            }
            read = err.read(&mut err_bytes), if err_open => {
                let read = read.map_err(unreadable)?;
                err_open = read > 0;
                stderr.push(&err_bytes[..read]);
                unreported.push(&err_bytes[..read]);
            }
            // Only once all it wrote is read. Until then it can
            // be stopped along with all it started.
            status = child.0.wait(), if !out_open && !err_open => {
                return status
                    .map(|status| status.code())
                    .map_err(|error| format!("The command ended oddly: {error}"));
            }
            _ = reports.tick() => {
                if !unreported.is_empty() {
                    progress.report(CommandProgress { output: unreported.text() });
                    unreported = Excerpt::new(report_limit);
                } else if !reported {
                    progress.running();
                }
                reported = true;
            }
        }
    }
}
