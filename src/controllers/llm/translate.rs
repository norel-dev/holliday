//! What a model is offered and told about a task, and how
//! the calls it replies with are read as a decision.
//!
//! Makes no requests, keeps no state and knows no
//! provider's format: it changes when what the model is
//! told, or what it may decide, does.

use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::{Told, Tool, ToolCall};
use crate::core::{
    action::{
        ContinueActionType,
        ContinueActionTypeKind,
        EndActionType,
        WaitUntil,
    },
    controller::DecideAgain,
    decision::{
        DecisionType,
        Identified,
        Reasoned,
        RecordedDecisionType,
    },
    log::LogEntry,
    outcome::{
        ActionResult,
        Conclusion,
        Outcome,
        OutcomeStatus,
    },
    task::{Participant, Task, TaskSettings},
    tool::ToolDefinition,
};
use crate::{
    controllers::json::JsonTools,
    image,
    serial::{
        ToolData,
        ToolDecoder,
        action::{
            PostActionForm,
            PreActionForm,
            decode_post,
            decode_pre,
        },
        log::LogEncoder,
    },
    tools::read::ReadToolOutput,
};

const COMPLETE: &str = "complete";
const REJECT: &str = "reject";
const WAIT: &str = "wait";
const CANCEL: &str = "cancel";
const START_TASK: &str = "start_task";
const MESSAGE: &str = "message";
const INVOKE: &str = "invoke";

/// What each call says it is for: the reasoning of the
/// action it starts.
///
/// The model is not asked for its reasoning by that name,
/// nor why it makes a call: Claude's API declines a request
/// whose tools ask for either, as one that tries to draw
/// out the model's reasoning (`reasoning_extraction`).
const PURPOSE: &str = "purpose";
/// Whether the calls of a reply run one after another, in
/// the order they are written, rather than side by side.
/// Any call of the reply can set it.
const SEQUENTIAL: &str = "sequential";
/// What a call that ends the task reports: the reasoning of
/// the decision that ends it, and all the task that started
/// it may see.
const REPORT: &str = "report";

/// What every LLM controller is told first, before when
/// it is asked again ([`ON_OUTCOME`] or [`ONCE_SETTLED`])
/// and [`CLOSING`].
const OPENING: &str = "\
You are a controller: you decide what happens next on a task, and a harness carries your decisions out.

You decide only by calling tools. Each reply is one decision, and may call any number of tools; they \
start at once and run side by side, unless a call of the reply sets `sequential` to true: then they run \
one after another, in the order they are written, each starting once the one before it is done. Set it \
when the calls depend on one another, such as several edits to one file or a build before the tests, \
rather than spending a reply on each.

A call returns the id of the action it started. Actions are given their ids once the reply is carried \
out, so no call can name another call of the same reply. You are not asked to decide again until each action \
of your reply is done or has made progress, so the call of a quick action, such as reading or editing a \
file, returns how it ended too: what it produced, or why it failed. There is no need to wait on it. An \
action that takes a while, such as a long command or a subtask, goes on in the background once it makes \
progress, and its call returns only its id. What becomes of other actions, yours that were still running included, is told to you as log \
entries, one JSON object per line: an `Outcome` carries the `action_id` it belongs to and is either \
`Progressing` or `Done` (`Finished` with a result, `Failed` with an error, or `Cancelled`). A subtask that is rejected, or \
that otherwise does not end completed, is `Failed`, with the `log` of what happened on it next to the error. \
A subtask whose settings say not to return its log gives back only the decisions that ended it, as its \
result or as that `log`: what each of its controllers said as it ended it. A `Decision` entry is a decision \
another controller made on the same task; its actions and their outcomes are as real as yours. A \
`PreAction` or `PostAction` entry is an action the task itself says to run, before its controllers \
are first asked and after they are done: no controller decided on it, and its outcomes refer to its `id`. \
A `Message` action in another controller's decision is that controller speaking to you and the task's \
other controllers; its `reference`, if any, is the action it is about. Call `message`, where the task \
allows it, to say something to them in turn. A controller the briefing marks as segregated shows the \
others only its messages: they are not told of its other actions or their outcomes, of the reasoning of \
its decisions, or of its `complete` or `reject`, whether it ends its part or answers an invocation, and \
they cannot name the actions they are not told of. It is told of theirs as usual. If you are \
segregated, what the others are to know of your work goes in a `message`.

A task's controllers are standing or on call. The standing ones decide on it from the start until \
each has ended it. One on call decides only when a controller calls `invoke` on it, and then makes a \
single decision, logged with the `invocation` it answers; your instructions say which controller you \
are. When you are invoked, that one reply is all you get: call `complete`, with your answer as its \
report, or `reject` to refuse, or start actions, which run as anyone's do. Your `complete` or \
`reject` then only answers the invocation: it does not end the task. Invoke a controller to have it \
weigh in, review or do one step; to have it work on something until it is done, start a subtask on \
which it is standing.";

/// When a controller set to [`DecideAgain::OnOutcome`] is
/// asked again.
const ON_OUTCOME: &str = "\
You are asked to decide again once there is an outcome you have not been told of: an action on the \
task, yours or another controller's, made progress or is done. A decision that calls `wait` holds that \
off: then you are asked again only once the wait is over, and told what happened meanwhile. So when \
you need actions to be done before you decide again, and not just their next outcome, call `wait` on \
them in your next reply. To hear from other controllers of the task first, such as an answer to your \
message, call `wait` on those controllers: you are asked again once one of them decides. Give the wait \
a timeout if they may never decide, as when they wait on you in turn.";

/// When a controller set to [`DecideAgain::OnceSettled`] is
/// asked again.
const ONCE_SETTLED: &str = "\
You are asked to decide again once an action on the task, yours or another controller's, is done and \
you have not been told of it. An action that only made progress does not have you asked again: you are \
told of its progress with whatever comes next. A decision that calls `wait` holds that off: then you are \
asked again only once the wait is over, and told what happened meanwhile. So when you need several \
actions to be done before you decide again, and not just the first of them, call `wait` on them in your \
next reply. To see how an action is going before it is done, call `wait` on it until `progress`: the \
wait is over at its next outcome. To hear from other controllers of the task first, such as an answer \
to your message, call `wait` on those controllers: you are asked again once one of them decides. Give \
the wait a timeout if they may never decide, as when they wait on you in turn.";

/// What every LLM controller is told last.
const CLOSING: &str = "\
End the task by calling `complete` once its goal is achieved, or `reject` if it should not be pursued \
any further. Either must be the only call in its reply.

Every call takes a `purpose`: what the call is for, in a sentence. It goes at the top level of the \
call, next to a tool's `input` and never inside it. `complete` and `reject` take a `report` instead: your \
report on the task. The task that started yours may see nothing else of it, so put in it everything that \
task needs, such as what you found, what you did, or what stopped you.";

/// The instructions every LLM controller set to
/// `decide_again` is given. The same for every task, so
/// that it is cached across them.
pub fn instructions(decide_again: DecideAgain) -> String {
    let asked_again = match decide_again {
        DecideAgain::OnOutcome => ON_OUTCOME,
        DecideAgain::OnceSettled => ONCE_SETTLED,
    };
    format!("{OPENING}\n\n{asked_again}\n\n{CLOSING}")
}

/// The system prompt: the [`instructions`] for
/// `decide_again`, followed by the instructions the config
/// gave the controller, if it gave any.
pub fn system(
    prompt: Option<&str>,
    decide_again: DecideAgain,
) -> String {
    let instructions = instructions(decide_again);
    match prompt
        .map(str::trim)
        .filter(|prompt| !prompt.is_empty())
    {
        Some(prompt) => {
            format!("{instructions}\n\n{prompt}")
        }
        None => instructions,
    }
}

/// The tools the model can call to decide on `task`: one
/// for each tool the task allows, whose input schema is
/// that of its view in `views`, and one for each other
/// thing a decision can do.
pub fn tools(
    task: &Task,
    definitions: &[ToolDefinition],
    views: &JsonTools,
) -> Result<Vec<Tool>, String> {
    let allows = |kind| {
        task.settings
            .continue_actions_allowed
            .contains(&kind)
    };
    let mut tools = Vec::new();

    if allows(ContinueActionTypeKind::Tool) {
        for definition in definitions {
            if [
                COMPLETE, REJECT, WAIT, CANCEL, START_TASK,
                MESSAGE, INVOKE,
            ]
            .contains(&definition.name.as_str())
            {
                return Err(format!(
                    "The tool {:?} goes by a name the model decides by; register it under another.",
                    definition.name
                ));
            }
            let view =
                views.get(&definition.name).ok_or_else(|| {
                    format!(
                        "The tool {:?} cannot be used by the model: it has no JSON view.",
                        definition.name
                    )
                })?;
            tools.push(tool(
                &definition.name,
                &definition.description,
                tool_call_schema(view.input_schema()),
            ));
        }
    }
    if allows(ContinueActionTypeKind::Task)
        && task.settings.is_forkable
    {
        let mut schema = reasoned(json!({
            "name": { "type": "string" },
            "goal": { "type": "string", "description": "What the subtask is to achieve." },
            "settings": settings_schema(),
            "pre": {
                "type": "array",
                "items": fixed_action_schema(json!({ "optional": {
                    "type": "boolean",
                    "description": "Whether the subtask goes on if this action fails.",
                } })),
                "description": "Actions the subtask runs before its controllers are first asked, in order and \
                                one at a time. The subtask stops at one that fails, unless it is `optional`. \
                                They are held to the subtask's settings.",
            },
            "post": {
                "type": "array",
                "items": fixed_action_schema(json!({ "when": {
                    "type": "array",
                    "items": {
                        "type": "string",
                        "enum": ["Completed", "Rejected", "PreActionFailed", "Unavailable", "Cancelled"],
                    },
                    "description": "The endings of the subtask this action runs at: `Completed` (ended, and by \
                                    no controller rejected), `Rejected`, `PreActionFailed` (a pre action failed, \
                                    so no controller was asked), `Unavailable` (no controller could decide) or \
                                    `Cancelled` (you or another controller cancelled it before it ended). \
                                    Leave out to run it however the subtask ended.",
                } })),
                "description": "Actions the subtask runs once its controllers are done with it, in order and \
                                one at a time. They are held to the subtask's settings.",
            },
            "controllers": controllers_schema(),
        }));
        schema["required"] =
            json!(["name", "goal", "settings", PURPOSE]);
        tools.push(tool(
            START_TASK,
            "Start a subtask, which its own controllers decide on until they end it. The action \
             finishes when the subtask is completed, with the log of what happened on it as its result, \
             or, if its settings say not to return its log, only the decisions that ended it. It fails if \
             the subtask is rejected.",
            schema,
        ));
    }
    let on_call: Vec<&str> = task.on_call().collect();
    if allows(ContinueActionTypeKind::Invoke)
        && !on_call.is_empty()
    {
        tools.push(tool(
            INVOKE,
            "Ask a controller that is on call for one decision on this task. The action finishes once it \
             has decided, with the ids of its decision and of the actions it started, which you can wait \
             on; its decision is in the log, and its report is the answer. It fails if the controller \
             rejects, or is already answering another invocation.",
            reasoned(json!({ "controller": {
                "type": "string",
                "enum": on_call,
                "description": "The controller to invoke.",
            } })),
        ));
    }
    if allows(ContinueActionTypeKind::Cancel) {
        tools.push(tool(
            CANCEL,
            "Stop an action that is still running. A subtask that is stopped still runs its post \
             actions, those that run when it is cancelled: the cancel finishes once they have.",
            reasoned(json!({ "action_id": {
                "type": "string",
                "description": "The id of the action to stop: one an earlier reply started, or one in the log.",
            } })),
        ));
    }
    if allows(ContinueActionTypeKind::Wait) {
        let controllers: Vec<&str> = task
            .controllers
            .iter()
            .map(|participant| participant.name.as_str())
            .collect();
        let mut schema = reasoned(json!({
            "action_ids": {
                "type": "array",
                "items": { "type": "string" },
                "description": "The ids of the actions to wait on: ones earlier replies started, or ones \
                                in the log. Leave out to wait on every action you started in an earlier \
                                reply that is still running, or, if you name `controllers`, on them alone.",
            },
            "until": {
                "type": "string",
                "enum": ["done", "progress"],
                "description": "`done` (the default): until all of the actions are done. `progress`: \
                                until any of them has an outcome you have not been told of.",
            },
            "controllers": {
                "type": "array",
                "items": { "type": "string", "enum": controllers },
                "description": "Other controllers of this task to wait on: the wait is over once one of them \
                                makes a decision you have not been told of, such as one that answers your \
                                message, or once the actions it names are, whichever comes first. It is over \
                                too once each of them is standing and decides no more. One on call decides \
                                only when it is invoked.",
            },
            "timeout_secs": {
                "type": "integer",
                "minimum": 0,
                "description": "The seconds after which the wait is over, whatever became of what it waits \
                                on. Leave out to wait as long as that takes. Give one when it may never come, \
                                as when the controllers you wait on may be waiting on you.",
            },
        }));
        schema["required"] = json!([PURPOSE]);
        tools.push(tool(
            WAIT,
            "Do not decide again until actions have run, or other controllers have decided.",
            schema,
        ));
    }
    if allows(ContinueActionTypeKind::Message) {
        let mut schema = reasoned(json!({
            "message": { "type": "string", "description": "What to tell them." },
            "reference": {
                "type": "string",
                "description": "The id of the action the message is about, such as another controller's \
                                message you are answering: one an earlier reply started, or one in the log. \
                                Leave out if it is about none.",
            },
        }));
        schema["required"] = json!(["message", PURPOSE]);
        tools.push(tool(
            MESSAGE,
            "Leave a message for the task's other controllers, which they are shown with your decision. It \
             finishes at once.",
            schema,
        ));
    }
    tools.push(tool(
        COMPLETE,
        "End the task: its goal is achieved.",
        reported(),
    ));
    tools.push(tool(
        REJECT,
        "End the task: it should not be pursued any further.",
        reported(),
    ));
    Ok(tools)
}

fn tool(
    name: &str,
    description: &str,
    input_schema: Value,
) -> Tool {
    Tool {
        name: name.to_string(),
        description: description.to_string(),
        input_schema,
    }
}

/// The schema of an object with `properties`, all required,
/// a [`PURPOSE`], and an optional [`SEQUENTIAL`].
fn reasoned(properties: Value) -> Value {
    let mut properties = match properties {
        Value::Object(properties) => properties,
        _ => Map::new(),
    };
    properties.insert(
        PURPOSE.into(),
        json!({ "type": "string", "description": "What this call is for, in a sentence." }),
    );
    let required: Vec<String> =
        properties.keys().cloned().collect();
    properties.insert(
        SEQUENTIAL.into(),
        json!({
            "type": "boolean",
            "description": "True to run the calls of this reply one after another, in the order they are \
                            written, rather than side by side. It holds for the whole reply.",
        }),
    );
    json!({ "type": "object", "required": required, "properties": properties, "additionalProperties": false })
}

/// The schema of a call that ends the task: its [`REPORT`]
/// alone.
fn reported() -> Value {
    json!({
        "type": "object",
        "required": [REPORT],
        "properties": { REPORT: {
            "type": "string",
            "description": "Your report on the task, for the task that started it: what you found, what you \
                            did, or what stopped you.",
        } },
        "additionalProperties": false,
    })
}

/// The schema of a call to a tool whose input has the
/// schema `input`: the input, next to the purpose, so that
/// no input can clash with it.
pub fn tool_call_schema(mut input: Value) -> Value {
    // Definitions are referred to from the root of a
    // schema, so they move to the new root.
    let mut moved = Map::new();
    if let Value::Object(input) = &mut input {
        input.remove("$schema");
        for definitions in ["$defs", "definitions"] {
            if let Some(value) = input.remove(definitions) {
                moved
                    .insert(definitions.to_string(), value);
            }
        }
    }
    let mut schema = reasoned(json!({ "input": input }));
    if let Value::Object(schema) = &mut schema {
        schema.extend(moved);
    }
    schema
}

fn controllers_schema() -> Value {
    json!({
        "type": "array",
        "items": {
            "type": "object",
            "additionalProperties": false,
            "required": ["name"],
            "properties": {
                "name": { "type": "string", "description": "A controller of this task." },
                "standing": {
                    "type": "boolean",
                    "description": "true (the default): it decides on the subtask from the start until it ends \
                                    it. false: only when invoked.",
                },
                "segregated": {
                    "type": "boolean",
                    "description": "true: the subtask's other controllers are shown only its messages, and \
                                    nothing else it does. false (the default): they are shown all it does.",
                },
            },
        },
        "description": "The controllers that take part in the subtask: only ones of this task, and at least \
                        one standing. Leave out for this task's, standing and segregated as they are here.",
    })
}

fn settings_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["is_forkable", "inherit_history", "continue_actions_allowed", "tools_allowed", "return_log"],
        "properties": {
            "is_forkable": { "type": "boolean", "description": "Whether the subtask can start subtasks of its own." },
            "inherit_history": {
                "type": "array",
                "items": { "type": "string", "enum": ["PreActions", "Decisions", "Reports", "PostActions"] },
                "description": "The parts of this task's log the subtask starts out with, each with the outcomes of \
                                its actions: its pre actions, the decisions of its controllers before they ended it, \
                                the decisions that ended it with what they report, and its post actions. Empty for \
                                a subtask that starts from nothing.",
            },
            "continue_actions_allowed": {
                "type": "array",
                "items": { "type": "string", "enum": ["Tool", "Task", "Cancel", "Wait", "Message", "Invoke"] },
                "description": "What decisions on the subtask may do, besides ending it: only what this task allows.",
            },
            "tools_allowed": {
                "type": "array",
                "items": { "type": "string" },
                "description": "The names of the tools the subtask may run: only ones this task allows.",
            },
            "return_log": {
                "type": "boolean",
                "description": "Whether the subtask's whole log comes back to this task. If not, only the \
                                decisions that ended it do, with what they report: much less to read, where all \
                                you need is what its controllers report.",
            },
        },
    })
}

/// The schema of a pre or post action of a subtask: its
/// `action`, a tool to run, a subtask to start or a message
/// to leave, next to `more`: the properties only one of the
/// two has.
fn fixed_action_schema(more: Value) -> Value {
    let action = json!({
        "Tool": {
            "type": "object",
            "additionalProperties": false,
            "required": ["tool", "input"],
            "properties": {
                "tool": { "type": "string", "description": "The name of the tool to run." },
                "input": { "description": "The input to run the tool with." },
            },
        },
        "Task": {
            "type": "object",
            "additionalProperties": false,
            "required": ["name", "goal", "settings"],
            "properties": {
                "name": { "type": "string" },
                "goal": { "type": "string" },
                "settings": settings_schema(),
                "controllers": controllers_schema(),
            },
        },
        "Message": {
            "type": "object",
            "additionalProperties": false,
            "required": ["message"],
            "properties": {
                "message": { "type": "string", "description": "What to tell the subtask's controllers." },
                "reference": {
                    "type": "string",
                    "description": "The id of an action in the subtask's log as it starts, which it has only if \
                                    it inherits the part of this task's log the action is in. Leave out if it is \
                                    about none.",
                },
            },
        },
    });
    let mut properties = json!({
        "action": {
            "type": "object",
            "additionalProperties": false,
            "minProperties": 1,
            "maxProperties": 1,
            "properties": action,
            "description": "What to run. Give exactly one of `Tool`, `Task` and `Message`.",
        },
    });
    if let (
        Value::Object(properties),
        Value::Object(more),
    ) = (&mut properties, more)
    {
        properties.extend(more);
    }
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["action"],
        "properties": properties,
    })
}

/// What the model is told when it is first asked to decide
/// on `task`, with tool data written through `log`: the
/// task's log, if anything is in it, and then the task
/// itself. In that order, so that tasks that inherit the
/// same log start with the same text, which is then cached
/// for all of them. For that to hold, nothing that tells
/// one task from another can go before the log or in the
/// text it is in.
pub fn briefing(
    task: &Task,
    log: &LogEncoder<&JsonTools>,
) -> Result<Vec<Told>, String> {
    let settings = serde_json::to_string(&task.settings)
        .map_err(|error| error.to_string())?;
    let controllers: Vec<String> = task
        .controllers
        .iter()
        .map(
            |Participant {
                 name,
                 standing,
                 segregated,
             }| {
                let stands = if *standing {
                    "standing"
                } else {
                    "on call"
                };
                if *segregated {
                    format!("{name} ({stands}, segregated)")
                } else {
                    format!("{name} ({stands})")
                }
            },
        )
        .collect();
    let history = news(
        &task.log.entries,
        &HashSet::new(),
        &HashSet::new(),
        log,
    )?;
    let mut briefing = Vec::new();
    if let Some(history) = history {
        briefing.push(Told::Prefix(format!(
            "The log so far of the task you decide on, which is described after it:\n{history}"
        )));
    }
    briefing.push(Told::Text(format!(
        "Task: {}\nGoal: {}\nSettings: {settings}\nControllers: {}",
        task.name,
        task.goal,
        controllers.join(", ")
    )));
    Ok(briefing)
}

/// The log entries the model has not been told of, one to a
/// line. Decisions in `own` are left out: the model made
/// them. So are the outcomes of the actions in `answered`:
/// the results of the model's calls told it how they ended
/// (see [`results`]). And so is the progress of an action
/// that is done among `entries`: how it ended supersedes
/// it, as a command's result holds all that its progress
/// showed. `None` if nothing is left. Each is written
/// through `log`. An entry that cannot be told is an error,
/// rather than left out without a word.
pub fn news(
    entries: &[LogEntry],
    own: &HashSet<Uuid>,
    answered: &HashSet<Uuid>,
    log: &LogEncoder<&JsonTools>,
) -> Result<Option<String>, String> {
    let done: HashSet<Uuid> = entries
        .iter()
        .filter_map(|entry| {
            match entry {
                LogEntry::Outcome(Outcome {
                    action_id,
                    status: OutcomeStatus::Done(_),
                }) => Some(*action_id),
                _ => None,
            }
        })
        .collect();
    let lines: Vec<String> = entries
        .iter()
        .filter(|entry| {
            match entry {
                LogEntry::Decision(decision) => {
                    !own.contains(
                        &decision.decision_type.id,
                    )
                }
                LogEntry::Outcome(Outcome {
                    action_id,
                    status,
                }) => {
                    let superseded = matches!(
                        status,
                        OutcomeStatus::Progressing { .. }
                    ) && done
                        .contains(action_id);
                    !answered.contains(action_id)
                        && !superseded
                }
                LogEntry::PreAction {
                    ..
                }
                | LogEntry::PostAction {
                    ..
                } => true,
            }
        })
        .map(|entry| {
            serde_json::to_string(&log.entry(entry)?)
                .map_err(|error| error.to_string())
        })
        .collect::<Result<_, String>>()?;
    Ok((!lines.is_empty()).then(|| lines.join("\n")))
}

fn tool_result(
    call: &str,
    content: String,
    is_error: bool,
) -> Told {
    Told::Result {
        call: call.to_string(),
        content,
        image: None,
        is_error,
    }
}

/// The path of the image that `result` is, if it is that of
/// reading one.
fn image_path(result: &ActionResult) -> Option<&Path> {
    let ActionResult::Tool(output) = result else {
        return None;
    };
    output
        .get::<ReadToolOutput>()?
        .image
        .as_deref()
        .map(Path::new)
}

/// A reply of the model's, read as a decision.
pub struct Decided {
    pub decision: Reasoned<DecisionType>,
    /// The ids of the model's calls, one for each action
    /// of the decision and in the same order: for a
    /// decision that ends, the one call that does. Each is
    /// owed a result, which can only be given once the
    /// runner has recorded the decision and given its
    /// actions ids (see [`owed`] and [`results`]).
    pub calls:    Vec<String>,
}

/// A call that starts an action: what it asks for, and its
/// [`PURPOSE`].
#[derive(Deserialize)]
struct Call<I> {
    purpose: String,
    #[serde(flatten)]
    input:   I,
}

/// A call that ends the task: its [`REPORT`].
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ending {
    report: String,
}

#[derive(Deserialize)]
struct ToolInput {
    input: Value,
}

#[derive(Deserialize)]
struct NewTask {
    name:        String,
    goal:        String,
    settings:    TaskSettings,
    #[serde(default)]
    pre:         Vec<PreActionForm<Value>>,
    #[serde(default)]
    post:        Vec<PostActionForm<Value>>,
    #[serde(default)]
    controllers: Option<Vec<Participant>>,
}

#[derive(Deserialize)]
struct Invoke {
    controller: String,
}

#[derive(Deserialize)]
struct Cancel {
    action_id: Uuid,
}

#[derive(Deserialize)]
struct Wait {
    action_ids:   Option<Vec<Uuid>>,
    #[serde(default)]
    until:        Until,
    #[serde(default)]
    controllers:  Vec<String>,
    timeout_secs: Option<u64>,
}

#[derive(Deserialize)]
struct Message {
    message:   String,
    reference: Option<Uuid>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "lowercase")]
enum Until {
    #[default]
    Done,
    Progress,
}

/// What one call of a reply asks for.
enum Asked {
    /// Boxed, as a subtask is much larger than anything
    /// else asked for.
    Continue(Box<ContinueActionType>),
    /// A wait that names no actions nor controllers, to be
    /// given the actions once the reply's are known.
    WaitOnRunning {
        until:        WaitUntil,
        timeout_secs: Option<u64>,
    },
    End(EndActionType),
}

/// What a call asks for, and its purpose, which is the
/// reasoning of the action it starts.
fn call<I: for<'de> Deserialize<'de>>(
    input: &Value
) -> Result<(I, String), String> {
    let call: Call<I> = serde_json::from_value(
        input.clone(),
    )
    .map_err(|error| format!("Invalid input: {error}"))?;
    Ok((call.input, call.purpose))
}

/// The report of a call that ends the task, which is the
/// reasoning of the decision.
fn report(input: &Value) -> Result<String, String> {
    let ending: Ending = serde_json::from_value(
        input.clone(),
    )
    .map_err(|error| format!("Invalid input: {error}"))?;
    Ok(ending.report)
}

/// Refuses a cancel, wait or message that names `id`,
/// unless it is an action in `known`.
fn known_action(
    id: &Uuid,
    known: &HashSet<Uuid>,
) -> Result<(), String> {
    match known.contains(id) {
        true => Ok(()),
        false => {
            Err(format!(
                "There is no action {id} on this task. Name an action an earlier reply started, or one in the log: \
             those of this reply have no ids yet."
            ))
        }
    }
}

/// What the call `name` asks for with `input`, the input of
/// a tool it runs read through `views`.
fn asked(
    name: &str,
    input: &Value,
    known: &HashSet<Uuid>,
    views: &JsonTools,
) -> Result<(Asked, String), String> {
    if input
        .get(SEQUENTIAL)
        .is_some_and(|sequential| !sequential.is_boolean())
    {
        return Err(format!(
            "Invalid input: `{SEQUENTIAL}` must be true or false."
        ));
    }
    Ok(match name {
        COMPLETE => {
            (
                Asked::End(EndActionType::Complete),
                report(input)?,
            )
        }
        REJECT => {
            (
                Asked::End(EndActionType::Reject),
                report(input)?,
            )
        }
        WAIT => {
            let (
                Wait {
                    action_ids,
                    until,
                    controllers,
                    timeout_secs,
                },
                reasoning,
            ) = call(input)?;
            let until = match until {
                Until::Done => WaitUntil::Done,
                Until::Progress => WaitUntil::Progress,
            };
            let asked = match (
                action_ids,
                controllers.is_empty(),
            ) {
                (None, true) => {
                    Asked::WaitOnRunning {
                        until,
                        timeout_secs,
                    }
                }
                (action_ids, _) => {
                    let action_ids =
                        action_ids.unwrap_or_default();
                    action_ids.iter().try_for_each(
                        |id| known_action(id, known),
                    )?;
                    Asked::Continue(Box::new(
                        ContinueActionType::Wait {
                            action_ids,
                            until,
                            controllers,
                            timeout_secs,
                        },
                    ))
                }
            };
            (asked, reasoning)
        }
        CANCEL => {
            let (cancel, reasoning): (Cancel, _) =
                call(input)?;
            known_action(&cancel.action_id, known)?;
            (
                Asked::Continue(Box::new(
                    ContinueActionType::Cancel {
                        action_id: cancel.action_id,
                    },
                )),
                reasoning,
            )
        }
        MESSAGE => {
            let (
                Message {
                    message,
                    reference,
                },
                reasoning,
            ) = call(input)?;
            reference.iter().try_for_each(|id| {
                known_action(id, known)
            })?;
            (
                Asked::Continue(Box::new(
                    ContinueActionType::Message {
                        message,
                        reference,
                    },
                )),
                reasoning,
            )
        }
        START_TASK => {
            let (task, reasoning): (NewTask, _) =
                call(input)?;
            let NewTask {
                name,
                goal,
                settings,
                pre,
                post,
                controllers,
            } = task;
            let invalid =
                |error| format!("Invalid input: {error}");
            (
                Asked::Continue(Box::new(
                    ContinueActionType::Task {
                        name,
                        goal,
                        settings,
                        pre: decode_pre(pre, views)
                            .map_err(invalid)?,
                        post: decode_post(post, views)
                            .map_err(invalid)?,
                        controllers,
                    },
                )),
                reasoning,
            )
        }
        INVOKE => {
            let (
                Invoke {
                    controller,
                },
                reasoning,
            ) = call(input)?;
            (
                Asked::Continue(Box::new(
                    ContinueActionType::Invoke {
                        controller,
                    },
                )),
                reasoning,
            )
        }
        tool => {
            let (
                ToolInput {
                    input,
                },
                reasoning,
            ) = call(input)?;
            let input = views
                .decode(tool, ToolData::Input, input)
                .map_err(|error| {
                    format!("Invalid input: {error}")
                })?;
            (
                Asked::Continue(Box::new(
                    ContinueActionType::Tool {
                        tool: tool.to_string(),
                        input,
                    },
                )),
                reasoning,
            )
        }
    })
}

/// Reads a reply as a decision: what the model `said` in
/// it, and the `calls` it made. `running` are the actions
/// the model started earlier that are not done, as far as
/// it has been told, and `known` every action in the log it
/// has been told of, which are the only ones a cancel, a
/// wait or a message can name.
///
/// A reply that is no decision gives what to tell
/// it for it to try again. The input of each tool it
/// calls is read through `views`.
pub fn decision(
    said: &[String],
    calls: &[ToolCall],
    running: &HashSet<Uuid>,
    known: &HashSet<Uuid>,
    views: &JsonTools,
) -> Result<Decided, Vec<Told>> {
    if calls.is_empty() {
        return Err(vec![Told::Text(String::from(
            "That reply made no decision, as it called no tool. Decide what happens next on the task by \
             calling tools, or end the task with `complete` or `reject`.",
        ))]);
    }

    let asked: Vec<Result<(Asked, String), String>> = calls
        .iter()
        .map(|call| {
            asked(&call.name, &call.input, known, views)
        })
        .collect();
    let ends_among_others = calls.len() > 1
        && asked.iter().any(|asked| {
            matches!(asked, Ok((Asked::End(_), _)))
        });
    if ends_among_others || asked.iter().any(Result::is_err)
    {
        // Nothing of the reply is carried out, so that
        // the model decides again knowing where things
        // stand.
        let results = calls.iter().zip(asked).map(|(call, asked)| {
            let error = match asked {
                Err(error) => error,
                Ok((Asked::End(_), _)) => String::from("Not carried out: a call that ends the task must be the only call in its reply."),
                Ok(_) => String::from("Not carried out, as another call in the same reply was not valid. Decide again."),
            };
            tool_result(&call.id, error, true)
        });
        return Err(results.collect());
    }
    let asked: Vec<(Asked, String)> =
        asked.into_iter().flatten().collect();
    let sequential = calls
        .iter()
        .any(|call| call.input[SEQUENTIAL] == true);

    let reasonings: Vec<&str> = asked
        .iter()
        .map(|(_, reasoning)| reasoning.as_str())
        .collect();
    let reasoning = if said.is_empty() {
        reasonings.join("\n")
    } else {
        said.join("\n")
    };
    let decided = |data| {
        Reasoned {
            data,
            reasoning,
        }
    };

    let calls =
        calls.iter().map(|call| call.id.clone()).collect();
    let mut actions = Vec::new();
    for (asked, reasoning) in asked {
        let data = match asked {
            Asked::End(end) => {
                let action = Reasoned {
                    data: end,
                    reasoning,
                };
                return Ok(Decided {
                    decision: decided(DecisionType::End {
                        action,
                    }),
                    calls,
                });
            }
            Asked::Continue(action) => *action,
            // The actions of this reply have no ids yet, so
            // it waits on those of earlier ones.
            Asked::WaitOnRunning {
                until,
                timeout_secs,
            } => {
                ContinueActionType::Wait {
                    action_ids: running
                        .iter()
                        .copied()
                        .collect(),
                    until,
                    controllers: Vec::new(),
                    timeout_secs,
                }
            }
        };
        actions.push(Reasoned {
            data,
            reasoning,
        });
    }
    Ok(Decided {
        decision: decided(DecisionType::Continue {
            sequential,
            actions,
        }),
        calls,
    })
}

/// A call of the model's that is owed a result: the id of
/// the call, and what the runner recorded it as.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Owed {
    call:     String,
    recorded: RecordedCall,
}

/// What the runner recorded a call of the model's as.
#[derive(Debug, Clone, Serialize, Deserialize)]
enum RecordedCall {
    /// An action it started.
    Action {
        id:   Uuid,
        kind: ContinueActionTypeKind,
    },
    /// The end of the controller's part, or, for one on
    /// call, only of its answer to an invocation.
    End(EndActionType),
}

/// What the model's `calls` are owed, once the runner has
/// recorded the decision they made as `decision`: each the
/// action it started, or the ending it decided on. An
/// ending is owed a result too, as a controller on call
/// that ended its answer may be invoked again, in the same
/// conversation.
pub fn owed(
    calls: &[String],
    decision: &Identified<RecordedDecisionType>,
) -> Vec<Owed> {
    let recorded: Vec<RecordedCall> = match &decision.data {
        DecisionType::Continue {
            actions,
            ..
        } => {
            actions
                .iter()
                .map(|action| {
                    RecordedCall::Action {
                        id:   action.id,
                        kind: ContinueActionTypeKind::from(
                            &action.data,
                        ),
                    }
                })
                .collect()
        }
        DecisionType::End {
            action,
        } => vec![RecordedCall::End(action.data.clone())],
    };
    calls
        .iter()
        .zip(recorded)
        .map(|(call, recorded)| {
            Owed {
                call: call.clone(),
                recorded,
            }
        })
        .collect()
}

/// The results of the `owed` calls, as the model is about
/// to be told of `entries`. A call whose action is done
/// among them is answered with how it ended; one whose
/// action is not is answered with the id of the action,
/// which the outcomes the model is told of later name. One
/// that ended the model's answer to an invocation is
/// answered with that it did, as the model is only told
/// anything after it when it is invoked again. Also gives
/// the actions that were answered with how they
/// ended: their outcomes are no news. Results are written
/// through `log`. An image that was read is loaded here,
/// from the path that its result holds.
pub fn results(
    owed: &[Owed],
    entries: &[LogEntry],
    log: &LogEncoder<&JsonTools>,
) -> (Vec<Told>, HashSet<Uuid>) {
    let ended: HashMap<Uuid, &Conclusion> = entries
        .iter()
        .filter_map(|entry| {
            match entry {
                LogEntry::Outcome(Outcome {
                    action_id,
                    status: OutcomeStatus::Done(conclusion),
                }) => Some((*action_id, conclusion)),
                _ => None,
            }
        })
        .collect();
    let mut answered = HashSet::new();
    let results = owed
        .iter()
        .map(|Owed { call, recorded }| {
            let (action, kind) = match recorded {
                RecordedCall::Action { id, kind } => (id, kind),
                RecordedCall::End(end) => {
                    let ended = match end {
                        EndActionType::Complete => "Your report was given as the answer to the invocation.",
                        EndActionType::Reject => "The invocation was refused, with your report as the reason.",
                    };
                    return tool_result(
                        call,
                        format!("{ended} The task went on, and you are now invoked again."),
                        false,
                    );
                }
            };
            let Some(conclusion) = ended.get(action) else {
                let started = match kind {
                    ContinueActionTypeKind::Message => "Sent",
                    ContinueActionTypeKind::Invoke => "Invoked",
                    _ => "Started",
                };
                return tool_result(call, format!("{started} as action {action}."), false);
            };
            answered.insert(*action);
            match (conclusion, kind) {
                (Conclusion::Finished { .. }, ContinueActionTypeKind::Wait) => tool_result(
                    call,
                    format!("The wait is over. It was action {action}."),
                    false,
                ),
                (Conclusion::Finished { .. }, ContinueActionTypeKind::Message) => {
                    tool_result(call, format!("Sent as action {action}."), false)
                }
                (Conclusion::Finished { result }, _) => match log.result(action, result) {
                    Ok(told) => match image_path(result).map(image::load).transpose() {
                        Ok(image) => Told::Result {
                            call: call.clone(),
                            content: finished(action, &told),
                            image,
                            is_error: false,
                        },
                        Err(error) => tool_result(
                            call,
                            format!("Action {action} finished, but its image cannot be shown: {error}."),
                            true,
                        ),
                    },
                    Err(error) => tool_result(
                        call,
                        format!("Action {action} finished, but its result cannot be told: {error}"),
                        true,
                    ),
                },
                (Conclusion::Failed { error, log: failed }, _) => {
                    let mut told = format!("Action {action} failed: {error}");
                    match failed.as_deref().map(|failed| log.log(failed)) {
                        Some(Ok(failed)) => told.push_str(&format!("\n<log>\n{failed}\n</log>")),
                        Some(Err(why)) => told.push_str(&format!("\nIts log cannot be told: {why}")),
                        None => {}
                    }
                    tool_result(call, told, true)
                }
                (Conclusion::Cancelled { by }, _) => tool_result(
                    call,
                    format!("Action {action} was cancelled by action {by}."),
                    true,
                ),
            }
        })
        .collect();
    (results, answered)
}

/// What a call is answered with once its action finished
/// with `result`. Text in it that runs over several lines,
/// such as a file that was read or what a command wrote, is
/// given as it is between tags named after its
/// field, rather than escaped in JSON with the rest of the
/// result.
fn finished(
    action: &Uuid,
    result: &Value,
) -> String {
    let mut parts =
        vec![format!("Action {action} finished.")];
    match result {
        Value::Null => {}
        Value::String(text) => parts.push(text.clone()),
        Value::Object(fields) => {
            let is_text = |value: &Value| {
                value
                    .as_str()
                    .is_some_and(|text| text.contains('\n'))
            };
            let rest: Map<String, Value> = fields
                .iter()
                .filter(|(_, value)| !is_text(value))
                .map(|(field, value)| {
                    (field.clone(), value.clone())
                })
                .collect();
            if !rest.is_empty() {
                parts.push(Value::Object(rest).to_string());
            }
            for (field, value) in fields
                .iter()
                .filter(|(_, value)| is_text(value))
            {
                let text =
                    value.as_str().unwrap_or_default();
                parts.push(format!(
                    "<{field}>\n{}\n</{field}>",
                    text.strip_suffix('\n').unwrap_or(text)
                ));
            }
        }
        result => parts.push(result.to_string()),
    }
    parts.join("\n")
}
