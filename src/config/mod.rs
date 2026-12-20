//! Config files: reading one into a runner and the task to
//! run on it, the kinds of tool and controller it can
//! define, its JSON schema, and that schema written out for
//! a person to read.

mod kinds;
mod schema;
mod views;

pub mod explain;

use std::{collections::HashMap, fmt, io, path::Path};

use schemars::JsonSchema;
use serde::Deserialize;

use self::kinds::REMOVED_TOOL_KINDS;
pub use self::{
    kinds::{
        ControllerKind,
        Kinds,
        ToolKind,
        controller,
        controller_kinds,
        displayed_tool,
        opaque_tool,
        tool,
        tool_kinds,
    },
    schema::schema,
    views::{
        BuiltTool,
        BuiltTools,
        ConfigInput,
        ConfigInputs,
        LogCodec,
        LogCodecs,
    },
};
use crate::{
    core::{
        controller::DecideAgain,
        log::Log,
        task::{Participant, Task, TaskSettings},
    },
    runner::{
        ConfiguredController,
        Runner,
        validate::{Invalid, validate},
    },
    serial::{
        action::{
            PostActionForm,
            PreActionForm,
            decode_post,
            decode_pre,
        },
        log::{self, EntryForm},
    },
};

/// A config file: the tools and controllers to set up, and
/// the task to run with them.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default)]
    tools:       HashMap<String, Entry>,
    #[serde(default)]
    controllers: HashMap<String, ControllerEntry>,
    task:        TaskSpec,
}

/// A task as a config writes it: a [`Task`] whose tool
/// inputs and log are not read yet, as only the tools set
/// up can read them.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(
    rename = "Task",
    description = "A task: what it is for, the controllers that decide on it, what they may do, and the \
                          actions it runs before and after they do."
)]
struct TaskSpec {
    /// The name of the task, which its controllers are
    /// told.
    name:        String,
    /// What the task is for, which its controllers are
    /// told.
    goal:        String,
    /// What is already on the task's log as it starts,
    /// such as the log an earlier run printed. Left out,
    /// it starts with an empty log.
    #[serde(default)]
    #[schemars(with = "Vec<serde_json::Value>")]
    log:         Vec<EntryForm>,
    /// What the task may do.
    settings:    TaskSettings,
    /// The controllers that take part in the task. The
    /// standing ones decide on it from the start until
    /// each has ended it; the others decide only
    /// when invoked, once per invocation.
    controllers: Vec<Participant>,
    /// Actions run before the controllers are first asked
    /// to decide, in order and one at a time. They are the
    /// same on every run of the task.
    #[serde(default)]
    pre:         Vec<PreActionForm<toml::Value>>,
    /// Actions run once the controllers are done with the
    /// task, in order and one at a time. Each runs however
    /// the task ended, unless it says which endings it
    /// runs at.
    #[serde(default)]
    post:        Vec<PostActionForm<toml::Value>>,
}

impl TaskSpec {
    /// The task, its tools' inputs read through their
    /// config views and its log through their log views.
    fn build(
        self,
        tools: &BuiltTools,
    ) -> Result<Task, String> {
        let inputs = tools.config_inputs();
        Ok(Task {
            name:        self.name,
            goal:        self.goal,
            log:         Log {
                entries: log::decode(
                    self.log,
                    &tools.log_codecs(),
                )
                .map_err(|error| {
                    format!(
                        "Its log cannot be read: {error}"
                    )
                })?,
            },
            settings:    self.settings,
            controllers: self.controllers,
            pre:         decode_pre(self.pre, &inputs)?,
            post:        decode_post(self.post, &inputs)?,
        })
    }
}

/// One `[controllers.x]` table: an entry like any other,
/// and what every controller can be given whatever its
/// kind.
#[derive(Deserialize, JsonSchema)]
struct ControllerEntry {
    /// Handed to the controller on every decision it
    /// makes, whatever its type.
    #[serde(default)]
    system_prompt: Option<String>,
    /// When the controller is asked to decide again on a
    /// task it stands on, once the waits of its last
    /// decision are over: `on_outcome` (the default), once
    /// an action made progress or is done, or
    /// `once_settled`, only once an action is done. It
    /// holds on every task the controller takes part in,
    /// subtasks included.
    #[serde(default)]
    decide_again:  DecideAgain,
    #[serde(flatten)]
    #[schemars(skip)]
    entry:         Entry,
}

/// One `[tools.x]` / `[controllers.x]` table: its type, and
/// the rest of its keys.
#[derive(Deserialize)]
struct Entry {
    #[serde(rename = "type")]
    kind:     String,
    #[serde(flatten)]
    settings: toml::Table,
}

/// Constructs every entry of a section, by looking its kind
/// up in `kinds` and making it with `make`. Each is kept
/// under the name the config gave it. A kind in `removed`
/// is refused with the kind to use instead.
fn construct<K, T>(
    section: &'static str,
    kinds: &Kinds<K>,
    removed: &[(&str, &'static str)],
    entries: HashMap<String, Entry>,
    make: impl Fn(&K, toml::Table) -> Result<T, toml::de::Error>,
) -> Result<HashMap<String, T>, ConfigError> {
    let mut constructed = HashMap::new();
    for (name, entry) in entries {
        let Some(kind) = kinds.get(entry.kind.as_str())
        else {
            if let Some(&(_, instead)) = removed
                .iter()
                .find(|(kind, _)| *kind == entry.kind)
            {
                return Err(ConfigError::RemovedType {
                    section,
                    name,
                    kind: entry.kind,
                    instead,
                });
            }
            return Err(ConfigError::UnknownType {
                section,
                name,
                kind: entry.kind,
            });
        };
        match make(kind, entry.settings) {
            Ok(object) => constructed.insert(name, object),
            Err(error) => {
                return Err(ConfigError::Invalid {
                    section,
                    name,
                    error: Box::new(error),
                });
            }
        };
    }
    Ok(constructed)
}

/// What a config sets up: the runner, the task to run on
/// it, and the tools it set up with all their views, for
/// whoever else takes part in the run (to write its log, or
/// to watch it).
pub struct Loaded {
    pub runner: Runner,
    pub task:   Task,
    pub tools:  BuiltTools,
    /// The config as it was written.
    pub text:   String,
}

/// Reads the config file at `path` into a runner and the
/// task to run on it.
pub fn load(path: &Path) -> Result<Loaded, ConfigError> {
    let text = std::fs::read_to_string(path)
        .map_err(ConfigError::Read)?;
    parse(&text, &tool_kinds(), &controller_kinds())
}

/// Reads the text of a config file, whose entries are of
/// the kinds given. The tools are made first, then the
/// controllers with the views of them they use, then the
/// runner with the view of them it uses.
pub fn parse(
    text: &str,
    tools: &Kinds<ToolKind>,
    controllers: &Kinds<ControllerKind>,
) -> Result<Loaded, ConfigError> {
    let config: Config =
        toml::from_str(text).map_err(ConfigError::Parse)?;
    let built = BuiltTools(construct(
        "tools",
        tools,
        REMOVED_TOOL_KINDS,
        config.tools,
        |kind, settings| (kind.construct)(settings),
    )?);
    // What every controller can be given, kept by name
    // until it is constructed.
    let mut common = HashMap::new();
    let entries = config
        .controllers
        .into_iter()
        .map(
            |(
                name,
                ControllerEntry {
                    system_prompt,
                    decide_again,
                    entry,
                },
            )| {
                common.insert(
                    name.clone(),
                    (system_prompt, decide_again),
                );
                (name, entry)
            },
        )
        .collect();
    let controllers = construct(
        "controllers",
        controllers,
        &[],
        entries,
        |kind, settings| (kind.construct)(settings, &built),
    )?
    .into_iter()
    .map(|(name, controller)| {
        let (system_prompt, decide_again) =
            common.remove(&name).unwrap_or_default();
        (
            name,
            ConfiguredController {
                controller,
                system_prompt,
                decide_again,
            },
        )
    })
    .collect();
    let runner = Runner::new(controllers, built.erased());
    let task = config
        .task
        .build(&built)
        .map_err(ConfigError::UnreadableTask)?;
    // A task that cannot run is found here, before anything
    // runs, rather than when the run gets to it.
    validate(&runner, &task)
        .map_err(ConfigError::InvalidTask)?;
    Ok(Loaded {
        runner,
        task,
        tools: built,
        text: text.to_string(),
    })
}

#[derive(Debug)]
pub enum ConfigError {
    /// The file could not be read.
    Read(io::Error),
    /// The file is not a valid config.
    Parse(toml::de::Error),
    /// `[section.name]` has a `type` that no kind goes by.
    UnknownType {
        section: &'static str,
        name:    String,
        kind:    String,
    },
    /// `[section.name]` has a `type` that was removed, and
    /// `instead` is the one to use.
    RemovedType {
        section: &'static str,
        name:    String,
        kind:    String,
        instead: &'static str,
    },
    /// `[section.name]` has settings its kind does not
    /// accept.
    Invalid {
        section: &'static str,
        name:    String,
        error:   Box<toml::de::Error>,
    },
    /// The task's log, or the input of a tool one of its
    /// pre or post actions runs, could not be read by the
    /// tools the config sets up.
    UnreadableTask(String),
    /// The task could not run on what the config sets up.
    InvalidTask(Invalid),
}

impl std::error::Error for ConfigError {
    fn source(
        &self
    ) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ConfigError::Read(error) => Some(error),
            ConfigError::Parse(error) => Some(error),
            ConfigError::Invalid {
                error,
                ..
            } => Some(error.as_ref()),
            ConfigError::InvalidTask(invalid) => {
                Some(invalid)
            }
            ConfigError::UnknownType {
                ..
            }
            | ConfigError::RemovedType {
                ..
            }
            | ConfigError::UnreadableTask(_) => None,
        }
    }
}

impl fmt::Display for ConfigError {
    fn fmt(
        &self,
        f: &mut fmt::Formatter<'_>,
    ) -> fmt::Result {
        match self {
            ConfigError::Read(error) => {
                write!(
                    f,
                    "could not read the config: {error}"
                )
            }
            ConfigError::Parse(error) => {
                write!(f, "invalid config: {error}")
            }
            ConfigError::UnknownType {
                section,
                name,
                kind,
            } => {
                write!(
                    f,
                    "[{section}.{name}] has unknown type {kind:?}"
                )
            }
            ConfigError::RemovedType {
                section,
                name,
                kind,
                instead,
            } => {
                write!(
                    f,
                    "[{section}.{name}] has type {kind:?}, which was removed: use type = {instead:?} instead"
                )
            }
            ConfigError::Invalid {
                section,
                name,
                error,
            } => {
                write!(
                    f,
                    "[{section}.{name}] is invalid: {error}"
                )
            }
            ConfigError::UnreadableTask(why) => {
                write!(f, "the task cannot be read: {why}")
            }
            ConfigError::InvalidTask(invalid) => {
                write!(f, "{invalid}")
            }
        }
    }
}
