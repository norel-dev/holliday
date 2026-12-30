//! What the tests share: a controller that follows a
//! script, tools that behave in known ways, and shorthands
//! for building tasks and reading logs.

#![allow(dead_code)]

pub mod api;

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    sync::{
        Arc,
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use holliday::{
    controllers::json::{JsonTool, JsonTools},
    core::{
        action::{
            ContinueActionType,
            ContinueActionTypeKind,
            EndActionType,
            Ending,
            PostAction,
            PreAction,
            WaitUntil,
        },
        controller::{
            Controller,
            ControllerError,
            DecideAgain,
        },
        decision::{
            Decision,
            DecisionType,
            Identified,
            Reasoned,
        },
        log::LogEntry,
        outcome::{
            ActionResult,
            Conclusion,
            OutcomeStatus,
        },
        task::{Participant, Task, TaskSettings},
        tool::{
            ErasedTool,
            Progress,
            Tool,
            ToolDefinition,
            ToolValue,
        },
    },
    runner::{ConfiguredController, RunError, Runner},
    tools::{
        edit::EditTool,
        read::ReadTool,
        root::Root,
        shell::ShellTool,
    },
};
use serde_json::{Value, json};
use tokio::sync::{Barrier, Semaphore};
use uuid::Uuid;

// ---------------------------------------------------------------------------
// A controller that follows a script
// ---------------------------------------------------------------------------

/// What a scripted controller was shown when it was asked
/// to decide.
#[derive(Clone)]
pub struct Shown {
    /// Which of the controller's decisions on the task
    /// this was, from 1.
    pub step:  u32,
    pub task:  Task,
    /// The names of the tools it was shown, in the order
    /// it was shown them.
    pub tools: Vec<String>,
}

/// Everything a scripted controller was shown, in the order
/// it was asked.
pub type Seen = Arc<Mutex<Vec<Shown>>>;

type Script = dyn Fn(
        u32,
        &Task,
        &[ToolDefinition],
    ) -> Result<DecisionType, ControllerError>
    + Send
    + Sync;

/// Decides what its script says. The script is given which
/// decision on the task this is (from 1), the task, and the
/// tools. Its actions have no ids: to name an action of an
/// earlier decision, it reads the id from the task's log
/// (see `decided`).
///
/// Scripts should not assert: a panic inside a subtask is
/// caught by the runner. Assert on what the controller was
/// shown (`Seen`) instead.
pub struct Scripted {
    script: Box<Script>,
    seen:   Seen,
}

pub fn scripted(
    script: impl Fn(
        u32,
        &Task,
        &[ToolDefinition],
    )
        -> Result<DecisionType, ControllerError>
    + Send
    + Sync
    + 'static
) -> (Scripted, Seen) {
    let seen = Seen::default();
    (
        Scripted {
            script: Box::new(script),
            seen:   seen.clone(),
        },
        seen,
    )
}

impl Controller for Scripted {
    /// How many decisions it has made on the task.
    type Memory = u32;
    /// Which of its decisions on the task this one is.
    type Metadata = u32;

    const KIND: &'static str = "scripted";

    async fn decide(
        &self,
        task: &Task,
        tools: &[ToolDefinition],
        _system_prompt: Option<&str>,
        _decide_again: DecideAgain,
        step: &mut u32,
    ) -> Result<
        (Reasoned<DecisionType>, u32),
        ControllerError,
    > {
        *step += 1;
        self.seen.lock().unwrap().push(Shown {
            step:  *step,
            task:  task.clone(),
            tools: tools
                .iter()
                .map(|tool| tool.name.clone())
                .collect(),
        });
        let decision = (self.script)(*step, task, tools)?;
        Ok((reasoned(decision), *step))
    }

    /// It builds the tools' inputs itself, of the types the
    /// test tools take, so it can use any of them.
    fn can_use(
        &self,
        _tool: &str,
    ) -> bool {
        true
    }
}

/// What the controller was shown at its `step`th decision
/// on the task `name`.
pub fn shown(
    seen: &Seen,
    name: &str,
    step: u32,
) -> Shown {
    seen.lock()
        .unwrap()
        .iter()
        .find(|shown| shown.task.name == name && shown.step == step)
        .cloned()
        .unwrap_or_else(|| {
            panic!("the controller should have made decision {step} on task {name:?}")
        })
}

// ---------------------------------------------------------------------------
// Tools
// ---------------------------------------------------------------------------

/// The tool as the runner holds it.
pub fn erased(
    tool: impl Tool + 'static
) -> Arc<dyn ErasedTool> {
    Arc::new(tool)
}

/// Returns its input, after giving everything else a chance
/// to run first.
#[derive(Default)]
pub struct Echo {
    /// How many times it ran.
    pub runs: Arc<AtomicUsize>,
}

impl Tool for Echo {
    type Input = Value;
    type Output = Value;
    type Progress = Value;

    const KIND: &'static str = "echo";

    fn description(&self) -> String {
        String::from("Returns its input.")
    }

    async fn execute(
        &self,
        input: &Value,
        _progress: &dyn Progress<Value>,
    ) -> Result<Value, String> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        Ok(input.clone())
    }
}

/// Fails at once.
pub struct Fails;

impl Tool for Fails {
    type Input = Value;
    type Output = Value;
    type Progress = Value;

    const KIND: &'static str = "fails";

    fn description(&self) -> String {
        String::from("Fails.")
    }

    async fn execute(
        &self,
        _input: &Value,
        _progress: &dyn Progress<Value>,
    ) -> Result<Value, String> {
        Err(String::from("it broke"))
    }
}

/// Panics at once.
pub struct Panics;

impl Tool for Panics {
    type Input = Value;
    type Output = Value;
    type Progress = Value;

    const KIND: &'static str = "panics";

    fn description(&self) -> String {
        String::from("Panics.")
    }

    async fn execute(
        &self,
        _input: &Value,
        _progress: &dyn Progress<Value>,
    ) -> Result<Value, String> {
        panic!("the tool panicked, as the test meant it to")
    }
}

/// Reports `"started"` as progress, then finishes with
/// `"finished"` once its gate lets it through: each permit
/// added to the gate lets one run finish.
pub struct Gated {
    pub gate:    Arc<Semaphore>,
    /// Whether a run was stopped before it finished.
    pub stopped: Arc<AtomicBool>,
}

impl Gated {
    pub fn new() -> Self {
        Gated {
            gate:    Arc::new(Semaphore::new(0)),
            stopped: Arc::default(),
        }
    }
}

/// Notes that a run was dropped, unless it finished first.
struct Running(Option<Arc<AtomicBool>>);

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(stopped) = &self.0 {
            stopped.store(true, Ordering::SeqCst);
        }
    }
}

impl Tool for Gated {
    type Input = Value;
    type Output = Value;
    type Progress = Value;

    const KIND: &'static str = "gated";

    fn description(&self) -> String {
        String::from("Finishes when let through.")
    }

    async fn execute(
        &self,
        _input: &Value,
        progress: &dyn Progress<Value>,
    ) -> Result<Value, String> {
        let mut running =
            Running(Some(self.stopped.clone()));
        progress.report(json!("started"));
        self.gate
            .acquire()
            .await
            .map_err(|error| error.to_string())?
            .forget();
        running.0 = None;
        Ok(json!("finished"))
    }
}

/// Finishes only once as many runs as the barrier takes are
/// going at the same time.
pub struct Meets(pub Arc<Barrier>);

impl Tool for Meets {
    type Input = Value;
    type Output = Value;
    type Progress = Value;

    const KIND: &'static str = "meets";

    fn description(&self) -> String {
        String::from(
            "Finishes together with its other runs.",
        )
    }

    async fn execute(
        &self,
        _input: &Value,
        _progress: &dyn Progress<Value>,
    ) -> Result<Value, String> {
        self.0.wait().await;
        Ok(json!("met"))
    }
}

// ---------------------------------------------------------------------------
// Built-in tools, as a model is offered them
// ---------------------------------------------------------------------------

/// The tool `shell` as a controller is shown it.
pub fn shell() -> ToolDefinition {
    ToolDefinition {
        name:        String::from("shell"),
        description: String::from("Runs a command."),
    }
}

/// The JSON views of the tools a model can use in the
/// tests: a shell and an editor.
pub fn views() -> JsonTools {
    JsonTools::from([
        (
            String::from("shell"),
            Arc::new(ShellTool::new("/"))
                as Arc<dyn JsonTool>,
        ),
        (
            String::from("edit"),
            Arc::new(EditTool {
                dir: Root("/".into()),
            }) as Arc<dyn JsonTool>,
        ),
        (
            String::from("read"),
            Arc::new(ReadTool {
                dir: Root("/".into()),
            }) as Arc<dyn JsonTool>,
        ),
    ])
}

/// The first bytes of a PNG, which is all that is looked
/// at, and those bytes in base64.
pub const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest";
pub const PNG_BASE64: &str = "iVBORw0KGgpyZXN0";

// ---------------------------------------------------------------------------
// Building tasks, runners and decisions
// ---------------------------------------------------------------------------

/// Settings that allow everything, with the tools named.
pub fn settings(tools: &[&str]) -> TaskSettings {
    TaskSettings {
        is_forkable:              true,
        inherit_history:          BTreeSet::new(),
        continue_actions_allowed: HashSet::from([
            ContinueActionTypeKind::Tool,
            ContinueActionTypeKind::Task,
            ContinueActionTypeKind::Cancel,
            ContinueActionTypeKind::Wait,
            ContinueActionTypeKind::Message,
            ContinueActionTypeKind::Invoke,
        ]),
        tools_allowed:            tools
            .iter()
            .map(|tool| tool.to_string())
            .collect(),
        return_log:               true,
    }
}

/// A task called `test` that allows everything, with the
/// controllers and tools named. Its controllers are
/// standing.
pub fn task(
    controllers: &[&str],
    tools: &[&str],
) -> Task {
    with_controllers(
        controllers
            .iter()
            .map(|name| Participant::standing(name))
            .collect(),
        tools,
    )
}

/// A task called `test` that allows everything, with the
/// controllers given and the tools named.
pub fn with_controllers(
    controllers: Vec<Participant>,
    tools: &[&str],
) -> Task {
    Task {
        name: String::from("test"),
        goal: String::from("Pass"),
        log: Default::default(),
        settings: settings(tools),
        controllers,
        pre: Vec::new(),
        post: Vec::new(),
    }
}

pub fn runner<const C: usize, const T: usize>(
    controllers: [(&str, Scripted); C],
    tools: [(&str, Arc<dyn ErasedTool>); T],
) -> Arc<Runner> {
    runner_asked_again(
        DecideAgain::default(),
        controllers,
        tools,
    )
}

/// As `runner`, with each controller asked to decide again
/// as `decide_again` says.
pub fn runner_asked_again<
    const C: usize,
    const T: usize,
>(
    decide_again: DecideAgain,
    controllers: [(&str, Scripted); C],
    tools: [(&str, Arc<dyn ErasedTool>); T],
) -> Arc<Runner> {
    Arc::new(Runner::new(
        controllers
            .into_iter()
            .map(|(name, controller)| {
                let mut configured =
                    ConfiguredController::new(Box::new(
                        controller,
                    ));
                configured.decide_again = decide_again;
                (name.to_string(), configured)
            })
            .collect(),
        tools
            .into_iter()
            .map(|(name, tool)| (name.to_string(), tool))
            .collect::<HashMap<_, _>>(),
    ))
}

/// Runs the task, failing rather than hanging if the run
/// does not end.
pub async fn run(
    runner: Arc<Runner>,
    task: Task,
) -> Result<Vec<LogEntry>, RunError> {
    tokio::time::timeout(
        Duration::from_secs(10),
        runner.run(task),
    )
    .await
    .expect("the run should end")
}

pub fn reasoned<A>(data: A) -> Reasoned<A> {
    Reasoned {
        data,
        reasoning: String::from("The test says so."),
    }
}

pub fn tool_action(
    tool: &str,
    input: Value,
) -> Reasoned<ContinueActionType> {
    let input = ToolValue::new(input);
    reasoned(ContinueActionType::Tool {
        tool: tool.to_string(),
        input,
    })
}

pub fn subtask(
    name: &str,
    settings: TaskSettings,
) -> Reasoned<ContinueActionType> {
    reasoned(start(name, settings))
}

/// The action that starts a subtask with no pre or post
/// actions.
pub fn start(
    name: &str,
    settings: TaskSettings,
) -> ContinueActionType {
    start_with(name, settings, Vec::new(), Vec::new())
}

/// The action that starts a subtask with the pre and post
/// actions given.
pub fn start_with(
    name: &str,
    settings: TaskSettings,
    pre: Vec<PreAction>,
    post: Vec<PostAction>,
) -> ContinueActionType {
    ContinueActionType::Task {
        name: name.to_string(),
        goal: String::from("Do part of it"),
        settings,
        pre,
        post,
        controllers: None,
    }
}

/// The action that starts a subtask with the controllers
/// given.
pub fn start_under(
    name: &str,
    settings: TaskSettings,
    controllers: Vec<Participant>,
) -> ContinueActionType {
    ContinueActionType::Task {
        name: name.to_string(),
        goal: String::from("Do part of it"),
        settings,
        pre: Vec::new(),
        post: Vec::new(),
        controllers: Some(controllers),
    }
}

/// An invocation of the controller `name`.
pub fn invoke(name: &str) -> Reasoned<ContinueActionType> {
    reasoned(ContinueActionType::Invoke {
        controller: name.to_string(),
    })
}

/// The names of the controllers of `task`, in order.
pub fn names(task: &Task) -> Vec<&str> {
    task.controllers
        .iter()
        .map(|participant| participant.name.as_str())
        .collect()
}

/// The action that runs a tool.
pub fn tool(
    tool: &str,
    input: Value,
) -> ContinueActionType {
    let input = ToolValue::new(input);
    ContinueActionType::Tool {
        tool: tool.to_string(),
        input,
    }
}

/// A pre action the task stops at if it fails.
pub fn pre(action: ContinueActionType) -> PreAction {
    PreAction {
        action,
        optional: false,
    }
}

/// A pre action the task goes on from if it fails.
pub fn optional(action: ContinueActionType) -> PreAction {
    PreAction {
        action,
        optional: true,
    }
}

/// A post action that runs however the task ended.
pub fn post(action: ContinueActionType) -> PostAction {
    PostAction {
        action,
        when: None,
    }
}

/// A post action that runs only when the task ended in one
/// of `endings`.
pub fn post_when(
    endings: &[Ending],
    action: ContinueActionType,
) -> PostAction {
    PostAction {
        action,
        when: Some(endings.to_vec()),
    }
}

pub fn cancel(
    target: Uuid
) -> Reasoned<ContinueActionType> {
    reasoned(ContinueActionType::Cancel {
        action_id: target,
    })
}

pub fn wait(
    on: &[Uuid],
    until: WaitUntil,
) -> Reasoned<ContinueActionType> {
    reasoned(ContinueActionType::Wait {
        action_ids: on.to_vec(),
        until,
        controllers: Vec::new(),
        timeout_secs: None,
    })
}

/// A wait on the decisions of `controllers` alone, over
/// after `timeout_secs` if it is given.
pub fn wait_on_controllers(
    controllers: &[&str],
    timeout_secs: Option<u64>,
) -> Reasoned<ContinueActionType> {
    reasoned(ContinueActionType::Wait {
        action_ids: Vec::new(),
        until: WaitUntil::Done,
        controllers: controllers
            .iter()
            .map(|name| name.to_string())
            .collect(),
        timeout_secs,
    })
}

/// A message for the other controllers, about the action
/// `reference` if one is given.
pub fn message(
    text: &str,
    reference: Option<Uuid>,
) -> Reasoned<ContinueActionType> {
    reasoned(ContinueActionType::Message {
        message: text.to_string(),
        reference,
    })
}

/// A decision to run `actions` side by side.
pub fn go(
    actions: Vec<Reasoned<ContinueActionType>>
) -> DecisionType {
    DecisionType::Continue {
        sequential: false,
        actions,
    }
}

/// A decision to run `actions` one after the other.
pub fn in_order(
    actions: Vec<Reasoned<ContinueActionType>>
) -> DecisionType {
    DecisionType::Continue {
        sequential: true,
        actions,
    }
}

/// A decision to end the task.
pub fn end() -> DecisionType {
    DecisionType::End {
        action: reasoned(EndActionType::Complete),
    }
}

/// A decision to end the task by rejecting it.
pub fn reject() -> DecisionType {
    DecisionType::End {
        action: reasoned(EndActionType::Reject),
    }
}

// ---------------------------------------------------------------------------
// Reading logs
// ---------------------------------------------------------------------------

/// The decisions in `log`, in order.
pub fn decisions(log: &[LogEntry]) -> Vec<&Decision> {
    log.iter()
        .filter_map(|entry| {
            match entry {
                LogEntry::Decision(decision) => {
                    Some(decision)
                }
                _ => None,
            }
        })
        .collect()
}

/// The actions of a decision that does not end the task.
pub fn actions(
    decision: &Decision
) -> &[Identified<ContinueActionType>] {
    match &decision.decision_type.data {
        DecisionType::Continue {
            actions,
            ..
        } => actions,
        DecisionType::End {
            ..
        } => panic!("the decision should not end the task"),
    }
}

/// The ids the runner gave the actions decided on in `log`,
/// in the order they were decided on. A script reads the
/// ids of earlier actions from the log of the task it is
/// shown, as a controller does.
pub fn decided(log: &[LogEntry]) -> Vec<Uuid> {
    log.iter()
        .filter(|entry| {
            matches!(entry, LogEntry::Decision(_))
        })
        .flat_map(LogEntry::started)
        .collect()
}

/// The outcomes of the action `id` in `log`, in order.
pub fn outcomes_of(
    log: &[LogEntry],
    id: Uuid,
) -> Vec<OutcomeStatus> {
    log.iter()
        .filter_map(|entry| {
            match entry {
                LogEntry::Outcome(outcome)
                    if outcome.action_id == id =>
                {
                    Some(outcome.status.clone())
                }
                _ => None,
            }
        })
        .collect()
}

/// A conclusion as the tests compare it: by what it says,
/// with a test tool's data as the JSON it is. The core
/// types are not compared, as tool data is opaque to them.
#[derive(Clone)]
pub struct Concluded(pub Conclusion, Value);

impl Concluded {
    pub fn of(conclusion: Conclusion) -> Self {
        let compared = compared(&conclusion);
        Concluded(conclusion, compared)
    }
}

impl PartialEq for Concluded {
    fn eq(
        &self,
        other: &Self,
    ) -> bool {
        self.1 == other.1
    }
}

impl std::fmt::Debug for Concluded {
    fn fmt(
        &self,
        f: &mut std::fmt::Formatter<'_>,
    ) -> std::fmt::Result {
        write!(f, "{}", self.1)
    }
}

/// What a test compares of a conclusion.
fn compared(conclusion: &Conclusion) -> Value {
    match conclusion {
        Conclusion::Finished {
            result,
        } => json!({ "Finished": result_json(result) }),
        Conclusion::Failed {
            error,
            log,
        } => {
            json!({ "Failed": {
                "error": error,
                "log": log.as_ref().map(Vec::len),
            } })
        }
        Conclusion::Cancelled {
            by,
        } => json!({ "Cancelled": by }),
    }
}

/// A result as a test compares it: a test tool's output as
/// it is, a subtask's log by its length.
pub fn result_json(result: &ActionResult) -> Value {
    match result {
        ActionResult::Tool(output) => test_value(output),
        ActionResult::Task {
            log,
        } => json!({ "subtask_log": log.len() }),
        ActionResult::Invoked {
            decision,
            actions,
        } => {
            json!({ "decision": decision, "actions": actions })
        }
        ActionResult::None => Value::Null,
    }
}

/// Writes the data of the test tools, which is JSON, as it
/// is: what a config or log of a test task holds.
pub struct TestValues;

impl holliday::serial::ToolEncoder<Value> for TestValues {
    fn encode(
        &self,
        _tool: &str,
        _data: holliday::serial::ToolData,
        value: &ToolValue,
    ) -> Result<Value, String> {
        value.get::<Value>().cloned().ok_or_else(|| {
            String::from("not a test tool's value")
        })
    }
}

/// A test tool's input, output or progress, which is JSON.
pub fn test_value(value: &ToolValue) -> Value {
    value.get::<Value>().cloned().unwrap_or_else(|| {
        json!("<not a test tool's value>")
    })
}

/// The log of the subtask the action `id` started, which
/// finished with it.
pub fn subtask_log(
    log: &[LogEntry],
    id: Uuid,
) -> Vec<LogEntry> {
    match concluded(log, id).0 {
        Conclusion::Finished {
            result:
                ActionResult::Task {
                    log,
                },
        } => log,
        other => {
            panic!(
                "action {id} should be a subtask that finished, not {other:?}"
            )
        }
    }
}

/// An outcome's status as the tests compare it, as
/// [`Concluded`] compares a conclusion.
#[derive(Clone)]
pub struct Status(pub OutcomeStatus, Value);

impl Status {
    pub fn of(status: OutcomeStatus) -> Self {
        let compared = match &status {
            OutcomeStatus::Progressing {
                progress,
            } => {
                json!({ "Progressing": progress.as_ref().map(test_value) })
            }
            OutcomeStatus::Done(conclusion) => {
                json!({ "Done": compared(conclusion) })
            }
        };
        Status(status, compared)
    }
}

impl PartialEq for Status {
    fn eq(
        &self,
        other: &Self,
    ) -> bool {
        self.1 == other.1
    }
}

impl std::fmt::Debug for Status {
    fn fmt(
        &self,
        f: &mut std::fmt::Formatter<'_>,
    ) -> std::fmt::Result {
        write!(f, "{}", self.1)
    }
}

/// The outcomes of the action `id` in `log`, in order, as
/// the tests compare them.
pub fn statuses_of(
    log: &[LogEntry],
    id: Uuid,
) -> Vec<Status> {
    outcomes_of(log, id)
        .into_iter()
        .map(Status::of)
        .collect()
}

/// Progress that showed `progress`, a test tool's, or
/// nothing.
pub fn progressed(progress: Option<Value>) -> Status {
    Status::of(OutcomeStatus::Progressing {
        progress: progress.map(ToolValue::new),
    })
}

/// The end of an action, as `conclusion` says.
pub fn ended(conclusion: Conclusion) -> Status {
    Status::of(OutcomeStatus::Done(conclusion))
}

/// `entries` as the log writes them, the test tools' data
/// as it is: to look for what they hold.
pub fn log_text(entries: &[LogEntry]) -> String {
    let log = holliday::serial::log::LogEncoder::new(
        TestValues, entries,
    );
    log.entries(entries)
        .map(|entries| {
            serde_json::to_string(&entries).unwrap()
        })
        .unwrap_or_else(|error| error)
}

/// Whether `status` is progress with nothing to show: the
/// first outcome of an action that takes a while.
pub fn is_under_way(status: &OutcomeStatus) -> bool {
    matches!(
        status,
        OutcomeStatus::Progressing {
            progress: None,
        }
    )
}

/// How the action `id` ended, if `log` says it did.
pub fn conclusion_of(
    log: &[LogEntry],
    id: Uuid,
) -> Option<Concluded> {
    outcomes_of(log, id).into_iter().find_map(|status| {
        match status {
            OutcomeStatus::Done(conclusion) => {
                Some(Concluded::of(conclusion))
            }
            OutcomeStatus::Progressing {
                ..
            } => None,
        }
    })
}

/// How the action `id` ended.
pub fn concluded(
    log: &[LogEntry],
    id: Uuid,
) -> Concluded {
    conclusion_of(log, id).unwrap_or_else(|| {
        panic!("action {id} should have a conclusion")
    })
}

/// The error of the action `id`, which should have failed.
pub fn failure(
    log: &[LogEntry],
    id: Uuid,
) -> String {
    match concluded(log, id).0 {
        Conclusion::Failed {
            error,
            ..
        } => error,
        other => {
            panic!(
                "action {id} should have failed, not {other:?}"
            )
        }
    }
}

/// A conclusion that finished with `result`: a test tool's
/// output, or nothing for null.
pub fn finished(result: Value) -> Concluded {
    Concluded::of(finished_with(result))
}

/// As `finished`, as the log holds it.
pub fn finished_with(result: Value) -> Conclusion {
    Conclusion::Finished {
        result: match result {
            Value::Null => ActionResult::None,
            result => {
                ActionResult::Tool(ToolValue::new(result))
            }
        },
    }
}

/// The ids of the pre actions started in `log`, in order.
pub fn pre_actions(log: &[LogEntry]) -> Vec<Uuid> {
    log.iter()
        .filter_map(|entry| {
            match entry {
                LogEntry::PreAction {
                    id,
                    ..
                } => Some(*id),
                _ => None,
            }
        })
        .collect()
}

/// The ids of the post actions started in `log`, in order.
pub fn post_actions(log: &[LogEntry]) -> Vec<Uuid> {
    log.iter()
        .filter_map(|entry| {
            match entry {
                LogEntry::PostAction {
                    id,
                    ..
                } => Some(*id),
                _ => None,
            }
        })
        .collect()
}

/// Checks what the log promises of every action started in
/// it, decided on or the task's own: exactly one
/// conclusion, which is its last outcome.
pub fn assert_one_conclusion_each(log: &[LogEntry]) {
    for id in log.iter().flat_map(LogEntry::started) {
        let outcomes = outcomes_of(log, id);
        let conclusions = outcomes
            .iter()
            .filter(|status| {
                matches!(status, OutcomeStatus::Done(_))
            })
            .count();
        assert_eq!(
            conclusions, 1,
            "action {id} should have one conclusion: {outcomes:?}"
        );
        assert!(
            matches!(
                outcomes.last(),
                Some(OutcomeStatus::Done(_))
            ),
            "the conclusion of action {id} should be its last outcome: {outcomes:?}"
        );
    }
}
