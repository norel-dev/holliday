//! How actions and what became of them are put in a few
//! lines, as a tool call and its result are: `shell(cargo
//! test)`, then the end of its output.
//!
//! A tool's input and result are shown through the
//! [`ToolDisplay`](super::display::ToolDisplay) of the tool
//! the action runs, by the name it is set up under.

use uuid::Uuid;

use super::model::{
    ActionState,
    ActionStatus,
    DecisionBody,
    ItemKind,
    Run,
    TaskEnd,
};
use crate::core::{
    action::{ContinueActionType, WaitUntil},
    outcome::ActionResult,
};

/// The most characters of an argument shown on the line of
/// its call.
const ARGUMENT_WIDTH: usize = 120;

/// The most characters of an argument shown where another
/// action names it.
const REFERENCE_WIDTH: usize = 24;

/// An action as a call: its kind, then what it is about,
/// which for a tool is `name(argument)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub kind:     Kind,
    /// The name of the tool, for a tool; empty for any
    /// other kind.
    pub name:     String,
    pub argument: String,
}

/// What kind of action a call is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Tool,
    Task,
    Invoke,
    Wait,
    Cancel,
    Message,
}

impl Kind {
    /// The kind in a word, as a heading starts: `Tool`,
    /// `Task`.
    pub fn word(self) -> &'static str {
        match self {
            Kind::Tool => "Tool",
            Kind::Task => "Task",
            Kind::Invoke => "Invoke",
            Kind::Wait => "Wait",
            Kind::Cancel => "Cancel",
            Kind::Message => "Message",
        }
    }
}

impl Call {
    /// What the call is about: `shell(cargo test)` for a
    /// tool, or else its argument.
    pub fn text(&self) -> String {
        match self.kind {
            Kind::Tool => {
                format!("{}({})", self.name, self.argument)
            }
            _ => self.argument.clone(),
        }
    }

    /// The call as a heading reads: `Tool: shell(cargo
    /// test)`, `Task: review`.
    pub fn heading(&self) -> String {
        format!("{}: {}", self.kind.word(), self.text())
    }
}

/// What became of an action, in a few lines.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Body {
    /// A word or two on how it ended, such as `exit 0` or
    /// `3 matches`.
    pub status: Option<String>,
    pub lines:  Vec<Line>,
    /// How many lines were left out, as there were more
    /// than are shown.
    pub hidden: usize,
}

/// A line of a body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub text:  String,
    pub style: LineStyle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineStyle {
    Plain,
    /// A line an edit added.
    Added,
    /// A line an edit removed.
    Removed,
    /// What went wrong.
    Error,
    /// Something said about the action, rather than
    /// something it gave.
    Note,
}

/// How many lines of a body are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fold {
    /// A few, for a glance.
    Folded,
    /// All of them, up to a limit that keeps the screen
    /// usable.
    Unfolded,
}

impl Fold {
    pub(super) fn keep(
        self,
        folded: usize,
    ) -> usize {
        match self {
            Fold::Folded => folded,
            Fold::Unfolded => 400,
        }
    }
}

/// The action as a call.
pub fn call(
    action: &ContinueActionType,
    run: &Run,
) -> Call {
    let about = |kind, argument: String| {
        Call {
            kind,
            name: String::new(),
            argument,
        }
    };
    match action {
        ContinueActionType::Tool {
            tool,
            input,
        } => {
            Call {
                kind:     Kind::Tool,
                name:     tool.clone(),
                argument: run.display(tool).argument(input),
            }
        }
        ContinueActionType::Task {
            name,
            ..
        } => about(Kind::Task, name.clone()),
        ContinueActionType::Cancel {
            action_id,
        } => {
            about(Kind::Cancel, reference(*action_id, run))
        }
        ContinueActionType::Wait {
            action_ids,
            until,
            controllers,
            timeout_secs,
        } => {
            let on: Vec<String> = action_ids
                .iter()
                .map(|id| reference(*id, run))
                .chain(controllers.iter().cloned())
                .collect();
            let mut argument = if on.is_empty() {
                String::from("nothing")
            } else {
                on.join(", ")
            };
            if !action_ids.is_empty()
                && *until == WaitUntil::Progress
            {
                argument.push_str(" until it progresses");
            }
            if let Some(secs) = timeout_secs {
                argument.push_str(&format!(
                    ", for {secs}s at most"
                ));
            }
            about(Kind::Wait, argument)
        }
        ContinueActionType::Message {
            message,
            ..
        } => about(Kind::Message, one_line(message)),
        ContinueActionType::Invoke {
            controller,
        } => about(Kind::Invoke, controller.clone()),
    }
}

/// What became of the action so far.
pub fn body(
    action: &ActionState,
    run: &Run,
    fold: Fold,
) -> Body {
    match &action.status {
        ActionStatus::Running => running(action, run, fold),
        ActionStatus::Failed(error) => {
            let mut body = lines(
                error,
                LineStyle::Error,
                fold.keep(3),
                false,
            );
            body.status = Some(String::from("failed"));
            body
        }
        ActionStatus::Cancelled => {
            Body {
                status: Some(String::from("cancelled")),
                ..Body::default()
            }
        }
        ActionStatus::Finished(result) => {
            finished(action, result, run, fold)
        }
    }
}

fn running(
    action: &ActionState,
    run: &Run,
    fold: Fold,
) -> Body {
    match &action.action {
        ContinueActionType::Task {
            ..
        } => {
            match run.subtask(action.id) {
                Some(subtask) => {
                    let decided = run
                        .items()
                        .iter()
                        .filter(|item| {
                            item.task == subtask
                                && matches!(
                                    item.kind,
                                    ItemKind::Decision(_)
                                )
                        })
                        .count();
                    let running = run
                        .running()
                        .filter(|(task, _)| {
                            run.is_within(*task, subtask)
                        })
                        .count();
                    let mut facts = Vec::new();
                    if decided > 0 {
                        facts.push(plural(
                            decided, "decision",
                        ));
                    }
                    if running > 0 {
                        facts.push(format!(
                            "{running} running"
                        ));
                    }
                    let status = if facts.is_empty() {
                        String::from("working")
                    } else {
                        facts.join(" · ")
                    };
                    Body {
                        status: Some(status),
                        ..Body::default()
                    }
                }
                None => {
                    Body {
                        status: Some(String::from(
                            "starting",
                        )),
                        ..Body::default()
                    }
                }
            }
        }
        ContinueActionType::Invoke {
            controller,
        } => {
            Body {
                status: Some(format!(
                    "{controller} is thinking"
                )),
                ..Body::default()
            }
        }
        ContinueActionType::Wait {
            ..
        } => {
            Body {
                status: Some(String::from("waiting")),
                ..Body::default()
            }
        }
        _ if action.progress.is_empty() => Body::default(),
        // The end of the output is the latest, which is
        // what is going on now.
        _ => {
            lines(
                &action.progress,
                LineStyle::Plain,
                fold.keep(5),
                true,
            )
        }
    }
}

fn finished(
    action: &ActionState,
    result: &ActionResult,
    run: &Run,
    fold: Fold,
) -> Body {
    match &action.action {
        ContinueActionType::Tool {
            tool,
            input,
        } => {
            match result {
                ActionResult::Tool(output) => {
                    run.display(tool)
                        .result(input, output, fold)
                }
                _ => Body::default(),
            }
        }
        ContinueActionType::Task {
            ..
        } => {
            let subtask = run.subtask(action.id);
            let end = subtask.and_then(|subtask| {
                run.tasks()[subtask].end.clone()
            });
            let status = match end {
                Some(TaskEnd::Completed) | None => {
                    String::from("completed")
                }
                Some(TaskEnd::Rejected) => {
                    String::from("rejected")
                }
                Some(TaskEnd::Cancelled) => {
                    String::from("cancelled")
                }
                Some(TaskEnd::Failed(_)) => {
                    String::from("failed")
                }
            };
            // Its report: the reasoning of the decisions
            // that ended it.
            let report: Vec<&str> = run
                .items()
                .iter()
                .filter(|item| Some(item.task) == subtask)
                .filter_map(|item| {
                    match &item.kind {
                    ItemKind::Decision(decision)
                        if decision
                            .invocation
                            .is_none() =>
                    {
                        match &decision.body {
                            DecisionBody::End {
                                ..
                            } => Some(
                                decision.reasoning.as_str(),
                            ),
                            DecisionBody::Continue {
                                ..
                            } => None,
                        }
                    }
                    _ => None,
                }
                })
                .collect();
            let mut body = lines(
                &report.join("\n"),
                LineStyle::Note,
                fold.keep(2),
                false,
            );
            body.status = Some(status);
            body
        }
        // Its answer is in its thread.
        ContinueActionType::Invoke {
            controller,
        } => {
            Body {
                status: Some(format!(
                    "{controller} answered"
                )),
                ..Body::default()
            }
        }
        ContinueActionType::Message {
            message,
            ..
        } if message.contains('\n') => {
            lines(
                message,
                LineStyle::Plain,
                fold.keep(0),
                false,
            )
        }
        ContinueActionType::Wait {
            ..
        } => {
            Body {
                status: Some(String::from("over")),
                ..Body::default()
            }
        }
        _ => Body::default(),
    }
}

/// What a reply in the thread of the action `target` says
/// of it, after the name of whoever replied: `waits on
/// this`, `cancelled this`. A message says what it says.
pub fn reply(
    action: &ActionState,
    target: Uuid,
    run: &Run,
) -> String {
    let running = action.status.is_running();
    match &action.action {
        ContinueActionType::Wait {
            action_ids,
            until,
            controllers,
            timeout_secs,
        } => {
            let mut words = String::from(if running {
                "waits on this"
            } else {
                "waited on this"
            });
            let others: Vec<String> = action_ids
                .iter()
                .filter(|id| **id != target)
                .map(|id| reference(*id, run))
                .chain(controllers.iter().cloned())
                .collect();
            if !others.is_empty() {
                words.push_str(&format!(
                    " and on {}",
                    others.join(", ")
                ));
            }
            if *until == WaitUntil::Progress {
                words.push_str(" until it progresses");
            }
            if let Some(secs) = timeout_secs {
                words.push_str(&format!(
                    ", for {secs}s at most"
                ));
            }
            words
        }
        ContinueActionType::Cancel {
            ..
        } => {
            String::from(match action.status {
                ActionStatus::Running => {
                    "is cancelling this"
                }
                ActionStatus::Finished(_) => {
                    "cancelled this"
                }
                ActionStatus::Failed(_) => {
                    "could not cancel this"
                }
                ActionStatus::Cancelled => {
                    "was stopped from cancelling this"
                }
            })
        }
        ContinueActionType::Message {
            message,
            ..
        } => message.clone(),
        action => call(action, run).heading(),
    }
}

/// What a reply is, where it was decided, in a line that
/// points to the threads it is in: `Wait: #a3f2 shell(cargo
/// test)`.
pub fn stub(
    action: &ActionState,
    run: &Run,
) -> String {
    match &action.action {
        ContinueActionType::Message {
            message,
            ..
        } => {
            let about: Vec<String> = action
                .replying_to
                .iter()
                .map(|id| reference(*id, run))
                .collect();
            format!(
                "Message about {}: {}",
                about.join(", "),
                one_line(message)
            )
        }
        action => call(action, run).heading(),
    }
}

/// The action `id` as another names it: its short id, then
/// what it is: `#a3f2 shell(cargo test)`, `#b71c task
/// review`.
pub fn reference(
    id: Uuid,
    run: &Run,
) -> String {
    let Some(action) = run.action(id) else {
        return short_id(id);
    };
    let call = call(&action.action, run);
    let mut argument: String = call
        .argument
        .chars()
        .take(REFERENCE_WIDTH)
        .collect();
    if call.argument.chars().count() > REFERENCE_WIDTH {
        argument.push('…');
    }
    match call.kind {
        Kind::Tool => {
            format!(
                "{} {}({argument})",
                short_id(id),
                call.name
            )
        }
        kind => {
            format!(
                "{} {} {argument}",
                short_id(id),
                kind.word().to_lowercase()
            )
        }
    }
}

/// An id, short enough to be read at a glance, as `#a3f2`.
/// Short ids can be the same for two actions, but rarely
/// are on one task.
pub fn short_id(id: Uuid) -> String {
    format!("#{}", &id.simple().to_string()[..4])
}

/// `count` and `one`, the word for one of them, made plural
/// if it is not one: `1 line`, `3 lines`.
pub fn plural(
    count: usize,
    one: &str,
) -> String {
    match count {
        1 => format!("1 {one}"),
        _ if one.ends_with("ch") => {
            format!("{count} {one}es")
        }
        _ => format!("{count} {one}s"),
    }
}

/// The first line of `text`, cut to fit on a line, with `…`
/// where anything was left out.
pub fn one_line(text: &str) -> String {
    let mut lines = text.trim().lines();
    let first = lines.next().unwrap_or_default();
    let more = lines.next().is_some();
    let mut line: String =
        first.chars().take(ARGUMENT_WIDTH).collect();
    if more || first.chars().count() > ARGUMENT_WIDTH {
        line.push('…');
    }
    line
}

/// `text` as lines of one style, `keep` of them at most:
/// the last ones if `from_end`, or else the first.
pub(super) fn lines(
    text: &str,
    style: LineStyle,
    keep: usize,
    from_end: bool,
) -> Body {
    let lines = text
        .trim_end_matches('\n')
        .lines()
        .map(|text| {
            Line {
                text: text.to_string(),
                style,
            }
        })
        .collect();
    folded(lines, keep, from_end)
}

/// `lines`, `keep` of them at most: the last ones if
/// `from_end`, or else the first.
pub(super) fn folded(
    mut lines: Vec<Line>,
    keep: usize,
    from_end: bool,
) -> Body {
    if lines.iter().all(|line| line.text.trim().is_empty())
    {
        lines.clear();
    }
    let hidden = lines.len().saturating_sub(keep);
    if from_end {
        lines.drain(..hidden);
    } else {
        lines.truncate(keep);
    }
    Body {
        status: None,
        lines,
        hidden,
    }
}
