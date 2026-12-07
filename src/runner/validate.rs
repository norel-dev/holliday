//! Whether a task can run on a runner. Every rule a task is
//! held to before anything runs lives here. `Runner::run`
//! checks it on every task it runs, subtasks included;
//! callers may also check it earlier, before running
//! anything (as `config::parse` does).

use std::{collections::HashSet, fmt};

use uuid::Uuid;

use crate::{
    core::{
        action::{
            ContinueActionType,
            ContinueActionTypeKind,
            PostAction,
            PreAction,
        },
        log::LogEntry,
        task::{Participant, Task, TaskSettings},
    },
    runner::Runner,
};

/// Checks that `task` can run on `runner`:
///
/// - it has a standing controller, names no controller
///   twice, and every controller it names is set up, as are
///   those of the subtasks its pre and post actions start,
///   however deep;
/// - every tool it names is set up: those it allows, those
///   its pre and post actions run, and those of the
///   subtasks they start, however deep;
/// - its pre and post actions are held to what the task
///   allows its controllers, and can only run a tool, start
///   a subtask or leave a message: not cancel, wait or
///   invoke. A message can only refer to an action in the
///   task's log as it starts, as the task's own actions
///   have no ids until they run. The pre and post actions
///   of those subtasks are held to what the subtasks allow.
/// - every controller that takes part in it can use every
///   tool it allows, and so every tool its subtasks allow.
///   (Whether a pre or post action's input is one its tool
///   takes is settled when the action is built, by whoever
///   knows the tool's types.)
///
/// Names are checked first, all the way down, so that a
/// misspelt name is reported as such rather than as a rule
/// it happens to break.
pub fn validate(
    runner: &Runner,
    task: &Task,
) -> Result<(), Invalid> {
    known_names(
        runner,
        &task.name,
        Some(&task.controllers),
        &task.settings,
        &task.pre,
        &task.post,
    )?;
    allowed_fixed_actions(task)?;
    usable_tools(
        runner,
        &task.name,
        &task.controllers,
        &task.settings,
    )
}

/// Checks that the controllers of the task `name` are set
/// up, none twice and one of them standing.
fn known_controllers(
    runner: &Runner,
    name: &str,
    controllers: &[Participant],
) -> Result<(), Invalid> {
    let mut named = HashSet::new();
    for Participant {
        name: controller,
        ..
    } in controllers
    {
        if !runner.controllers.contains_key(controller) {
            return Err(Invalid::UnknownController {
                task:       name.to_string(),
                controller: controller.clone(),
            });
        }
        if !named.insert(controller) {
            return Err(Invalid::DuplicateController {
                task:       name.to_string(),
                controller: controller.clone(),
            });
        }
    }
    if !controllers
        .iter()
        .any(|participant| participant.standing)
    {
        return Err(Invalid::NoStandingController {
            task: name.to_string(),
        });
    }
    Ok(())
}

/// Checks that every controller and tool the task `name`
/// names is set up, its subtasks' included. `controllers`
/// is `None` for a subtask that takes on those of the task
/// that starts it, which are checked with that task.
fn known_names(
    runner: &Runner,
    name: &str,
    controllers: Option<&[Participant]>,
    settings: &TaskSettings,
    pre: &[PreAction],
    post: &[PostAction],
) -> Result<(), Invalid> {
    if let Some(controllers) = controllers {
        known_controllers(runner, name, controllers)?;
    }
    let check = |tool: &String| {
        match runner.tools.contains_key(tool) {
            true => Ok(()),
            false => {
                Err(Invalid::UnknownTool {
                    task: name.to_string(),
                    tool: tool.clone(),
                })
            }
        }
    };
    // In order, so that the same task is always refused for
    // the same tool.
    let mut allowed: Vec<&String> =
        settings.tools_allowed.iter().collect();
    allowed.sort();
    allowed.into_iter().try_for_each(check)?;
    for action in fixed_actions(pre, post) {
        match action {
            ContinueActionType::Tool {
                tool,
                ..
            } => check(tool)?,
            ContinueActionType::Task {
                name,
                settings,
                pre,
                post,
                controllers,
                ..
            } => {
                known_names(
                    runner,
                    name,
                    controllers.as_deref(),
                    settings,
                    pre,
                    post,
                )?
            }
            ContinueActionType::Cancel {
                ..
            }
            | ContinueActionType::Wait {
                ..
            }
            | ContinueActionType::Message {
                ..
            }
            | ContinueActionType::Invoke {
                ..
            } => {}
        }
    }
    Ok(())
}

/// Checks that the task may run its pre and post actions,
/// and that each subtask they start may run its own.
fn allowed_fixed_actions(
    task: &Task
) -> Result<(), Invalid> {
    let logged: HashSet<Uuid> = task
        .log
        .entries
        .iter()
        .flat_map(LogEntry::started)
        .collect();
    for action in fixed_actions(&task.pre, &task.post) {
        let kind = ContinueActionTypeKind::from(action);
        if !task
            .settings
            .continue_actions_allowed
            .contains(&kind)
        {
            return Err(Invalid::ActionNotAllowed {
                task: task.name.clone(),
                kind,
            });
        }
        if !kind.can_be_fixed() {
            return Err(Invalid::NotAFixedAction {
                task: task.name.clone(),
                kind,
            });
        }
        match action {
            ContinueActionType::Tool {
                tool,
                ..
            } => {
                if !task
                    .settings
                    .tools_allowed
                    .contains(tool)
                {
                    return Err(Invalid::ToolNotAllowed {
                        task: task.name.clone(),
                        tool: tool.clone(),
                    });
                }
            }
            ContinueActionType::Task {
                name,
                goal,
                settings,
                pre,
                post,
                controllers,
            } => {
                let mut subtask = task
                    .new_task(
                        name,
                        goal,
                        settings,
                        controllers.as_deref(),
                    )
                    .map_err(|error| {
                        Invalid::SubtaskRefused {
                            task: task.name.clone(),
                            error,
                        }
                    })?;
                subtask.pre = pre.clone();
                subtask.post = post.clone();
                allowed_fixed_actions(&subtask)?;
            }
            ContinueActionType::Message {
                reference,
                ..
            } => {
                if let Some(action) =
                    reference.filter(|action| {
                        !logged.contains(action)
                    })
                {
                    return Err(
                        Invalid::UnknownReference {
                            task: task.name.clone(),
                            action,
                        },
                    );
                }
            }
            // Refused above, as none can be fixed.
            ContinueActionType::Cancel {
                ..
            }
            | ContinueActionType::Wait {
                ..
            }
            | ContinueActionType::Invoke {
                ..
            } => {}
        }
    }
    Ok(())
}

/// Checks that each of `controllers`, which take part in
/// the task `name`, can use every tool the task allows.
///
/// That holds of every subtask too, however it is started:
/// a subtask may only allow tools, and have controllers,
/// that the task that starts it has (see
/// [`Task::new_task`]), so the task is the one to check.
fn usable_tools(
    runner: &Runner,
    name: &str,
    controllers: &[Participant],
    settings: &TaskSettings,
) -> Result<(), Invalid> {
    // In order, so that the same task is always refused for
    // the same pair.
    let mut allowed: Vec<&String> =
        settings.tools_allowed.iter().collect();
    allowed.sort();
    for participant in controllers {
        let Some(configured) =
            runner.controllers.get(&participant.name)
        else {
            continue;
        };
        if let Some(tool) = allowed.iter().find(|tool| {
            !configured.controller.can_use(tool)
        }) {
            return Err(Invalid::CannotUseTool {
                task:       name.to_string(),
                controller: participant.name.clone(),
                tool:       (*tool).clone(),
            });
        }
    }
    Ok(())
}

/// The actions of the pre and post actions, in that order.
fn fixed_actions<'a>(
    pre: &'a [PreAction],
    post: &'a [PostAction],
) -> impl Iterator<Item = &'a ContinueActionType> {
    pre.iter()
        .map(|pre| &pre.action)
        .chain(post.iter().map(|post| &post.action))
}

/// Why a task cannot run. `task` is the task that breaks
/// the rule: the one being run, or a subtask one of its pre
/// or post actions starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Invalid {
    /// The task has no standing controller, so none would
    /// ever decide on it.
    NoStandingController {
        task: String,
    },
    /// The task names a controller that is not set up.
    UnknownController {
        task:       String,
        controller: String,
    },
    /// The task names the same controller twice.
    DuplicateController {
        task:       String,
        controller: String,
    },
    /// The task allows, or a pre or post action of it runs,
    /// a tool that is not set up.
    UnknownTool {
        task: String,
        tool: String,
    },
    /// A pre or post action is of a kind the task does not
    /// allow.
    ActionNotAllowed {
        task: String,
        kind: ContinueActionTypeKind,
    },
    /// A pre or post action runs a tool the task does not
    /// allow.
    ToolNotAllowed {
        task: String,
        tool: String,
    },
    /// A pre or post action is a cancel, a wait or an
    /// invoke: only tools, subtasks and messages can be
    /// one.
    NotAFixedAction {
        task: String,
        kind: ContinueActionTypeKind,
    },
    /// A pre or post message refers to an action that is
    /// not in the task's log as it starts.
    UnknownReference {
        task:   String,
        action: Uuid,
    },
    /// A pre or post action starts a subtask the task may
    /// not start.
    SubtaskRefused {
        task:  String,
        error: String,
    },
    /// A controller that takes part in the task cannot use
    /// a tool the task allows: it has no way to call it or
    /// to read what it returns.
    CannotUseTool {
        task:       String,
        controller: String,
        tool:       String,
    },
}

impl std::error::Error for Invalid {}

impl fmt::Display for Invalid {
    fn fmt(
        &self,
        f: &mut fmt::Formatter<'_>,
    ) -> fmt::Result {
        match self {
            Invalid::NoStandingController {
                task,
            } => {
                write!(
                    f,
                    "task {task:?} has no standing controller, so none would ever decide on it"
                )
            }
            Invalid::UnknownController {
                task,
                controller,
            } => {
                write!(
                    f,
                    "task {task:?} names the controller {controller:?}, which is not set up"
                )
            }
            Invalid::DuplicateController {
                task,
                controller,
            } => {
                write!(
                    f,
                    "task {task:?} names the controller {controller:?} more than once"
                )
            }
            Invalid::UnknownTool {
                task,
                tool,
            } => {
                write!(
                    f,
                    "task {task:?} names the tool {tool:?}, which is not set up"
                )
            }
            Invalid::ActionNotAllowed {
                task,
                kind,
            } => {
                write!(
                    f,
                    "task {task:?} does not allow {kind:?} actions, so none can be a pre or post action"
                )
            }
            Invalid::ToolNotAllowed {
                task,
                tool,
            } => {
                write!(
                    f,
                    "task {task:?} does not allow the tool {tool:?}, so no pre or post action can run it"
                )
            }
            Invalid::NotAFixedAction {
                task,
                kind,
            } => {
                write!(
                    f,
                    "a pre or post action of task {task:?} is a {kind:?}: only tools, subtasks and messages can be one"
                )
            }
            Invalid::UnknownReference {
                task,
                action,
            } => {
                write!(
                    f,
                    "a pre or post message of task {task:?} refers to the action {action}, which is not in the task's log as \
                 it starts: the task's own actions have no ids until they run"
                )
            }
            Invalid::SubtaskRefused {
                task,
                error,
            } => {
                write!(
                    f,
                    "a pre or post action of task {task:?} starts a subtask it may not start: {error}"
                )
            }
            Invalid::CannotUseTool {
                task,
                controller,
                tool,
            } => {
                write!(
                    f,
                    "controller {controller:?} cannot use the tool {tool:?}, which task {task:?} allows"
                )
            }
        }
    }
}
