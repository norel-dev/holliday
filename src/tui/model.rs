use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use serde_json::Value;
use uuid::Uuid;

use super::{
    display::{Opaque, Reported, ToolDisplay},
    event::{Event, EventKind, TaskId},
};
use crate::core::{
    action::{ContinueActionType, EndActionType},
    decision::{Decision, DecisionType},
    log::LogEntry,
    outcome::{ActionResult, Conclusion, OutcomeStatus},
    task::Participant,
};

/// The most of an action's progress kept, in bytes: the end
/// of it.
const PROGRESS_KEPT: usize = 64 * 1024;

/// What is known of a run, from the events it traced: its
/// tasks, what each of their controllers is doing, and
/// everything that happened, in order.
///
/// It is only ever told what happened ([`Run::apply`],
/// [`Run::finish`]), and does nothing of its own, so the
/// same events always make the same `Run`.
pub struct Run {
    tasks:            Vec<TaskState>,
    by_id:            HashMap<TaskId, usize>,
    items:            Vec<Item>,
    /// Where each action is in `items`.
    actions:          HashMap<Uuid, ActionAt>,
    /// Where each decision is in `items`.
    decisions:        HashMap<Uuid, usize>,
    /// The subtask each action that started one started.
    subtasks:         HashMap<Uuid, usize>,
    /// What answers each action, in the order it was
    /// logged: its thread.
    replies:          HashMap<Uuid, Vec<Reply>>,
    /// The controllers of the task that was run, which
    /// nothing traced says.
    root_controllers: Vec<Participant>,
    /// How each tool is shown, by the name it is set up
    /// under.
    displays:         HashMap<String, Arc<dyn ToolDisplay>>,
    ended:            Option<(Instant, TaskEnd)>,
}

/// One task of the run.
#[derive(Debug, Clone)]
pub struct TaskState {
    pub name:        String,
    /// What the task is for, where the action that started
    /// it says.
    pub goal:        Option<String>,
    pub parent:      Option<usize>,
    pub children:    Vec<usize>,
    /// How many tasks it is under: 0 for the task that was
    /// run.
    pub depth:       usize,
    /// The action that started it, for a subtask.
    pub started_by:  Option<Uuid>,
    pub started_at:  Instant,
    pub ended_at:    Option<Instant>,
    pub phase:       Phase,
    /// How it ended, once that is known.
    pub end:         Option<TaskEnd>,
    pub controllers: Vec<ControllerState>,
}

/// Where a task is in its run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Started, but nothing has happened on it yet.
    Starting,
    /// Running its pre actions.
    Pre,
    /// Its controllers are at work on it.
    Working,
    /// Running its post actions.
    Post,
    /// Over.
    Over,
}

/// How a task ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskEnd {
    Completed,
    Rejected,
    Cancelled,
    /// It failed in some other way: a pre action failed, or
    /// none of its controllers could decide. Why, as the
    /// runner put it.
    Failed(String),
}

/// A controller of one task.
#[derive(Debug, Clone)]
pub struct ControllerState {
    pub name:      String,
    pub standing:  bool,
    pub activity:  Activity,
    /// How many decisions it logged on the task.
    pub decisions: u32,
    pub tokens:    Tokens,
    /// How long it took over the decisions it logged on
    /// the task, all told.
    pub thinking:  Duration,
}

/// What a controller is doing on a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    /// Not deciding: it has not been asked yet, or it is on
    /// call.
    Idle,
    /// Deciding, since then.
    Deciding {
        since: Instant,
    },
    /// It decided to go on, then, and is not asked again
    /// until its waits are over and something new has
    /// happened.
    Waiting {
        since: Instant,
    },
    /// It ended its part in the task by completing it.
    Completed,
    /// It ended its part in the task by rejecting it.
    Rejected,
    /// It stopped deciding without a decision: it failed,
    /// or the task was cancelled.
    Stopped,
}

/// The tokens a decision was billed for, where its
/// controller says (as a `claude` controller does, in the
/// `usage` of its metadata).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tokens {
    pub input:       u64,
    pub output:      u64,
    pub cache_read:  u64,
    pub cache_write: u64,
}

impl Tokens {
    /// The tokens in a decision's metadata, if it has any.
    pub fn of(metadata: &Value) -> Option<Tokens> {
        let usage = metadata.get("usage")?.as_object()?;
        let count = |name: &str| {
            usage
                .get(name)
                .and_then(Value::as_u64)
                .unwrap_or(0)
        };
        Some(Tokens {
            input:       count("input_tokens"),
            output:      count("output_tokens"),
            cache_read:  count("cache_read_input_tokens"),
            cache_write: count(
                "cache_creation_input_tokens",
            ),
        })
    }

    /// The tokens sent to the model, cached or not.
    pub fn sent(&self) -> u64 {
        self.input + self.cache_read + self.cache_write
    }

    pub fn is_empty(&self) -> bool {
        self.sent() == 0 && self.output == 0
    }
}

impl std::ops::AddAssign for Tokens {
    fn add_assign(
        &mut self,
        other: Tokens,
    ) {
        self.input += other.input;
        self.output += other.output;
        self.cache_read += other.cache_read;
        self.cache_write += other.cache_write;
    }
}

/// One thing that happened on the run.
#[derive(Debug, Clone)]
pub struct Item {
    /// The task it happened on.
    pub task: usize,
    pub at:   Instant,
    pub kind: ItemKind,
}

#[derive(Debug, Clone)]
pub enum ItemKind {
    /// A controller decided.
    Decision(DecisionItem),
    /// The task ran a pre action (`post` false) or a post
    /// action.
    Fixed {
        post:   bool,
        action: Box<ActionState>,
    },
    /// The task, a subtask, started.
    Started,
    /// The task, a subtask, ended.
    Ended,
    /// Something went wrong, as traced.
    Warning(String),
}

#[derive(Debug, Clone)]
pub struct DecisionItem {
    pub id:         Uuid,
    pub controller: String,
    pub reasoning:  String,
    /// The invoke action it answers, for a controller on
    /// call.
    pub invocation: Option<Uuid>,
    pub model:      Option<String>,
    pub tokens:     Option<Tokens>,
    /// How long the controller took to make it, where that
    /// was traced.
    pub took:       Option<Duration>,
    pub body:       DecisionBody,
}

#[derive(Debug, Clone)]
pub enum DecisionBody {
    Continue {
        sequential: bool,
        actions:    Vec<ActionState>,
    },
    End {
        action:    EndActionType,
        reasoning: String,
    },
}

/// An action, and what has become of it so far.
#[derive(Debug, Clone)]
pub struct ActionState {
    pub id:          Uuid,
    pub action:      ContinueActionType,
    pub reasoning:   String,
    pub status:      ActionStatus,
    /// When it was decided on, or run for a pre or post
    /// action.
    pub at:          Instant,
    pub ended_at:    Option<Instant>,
    /// The output it reported as it went, as text: the end
    /// of it, if there was a lot.
    pub progress:    String,
    /// The earlier actions it answers, in whose threads it
    /// is (see [`Reply`]).
    pub replying_to: Vec<Uuid>,
}

/// Something that answers an earlier action of its task,
/// and so is in that action's thread. Only actions known to
/// the run are answered: an action that names one that is
/// not is no reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    /// An action that names it: a cancel of it, a wait on
    /// it, or a message about it. A wait on several actions
    /// answers each of them.
    Action(Uuid),
    /// The decision of a controller on call, which answers
    /// the invoke action that asked for it.
    Answer(Uuid),
}

#[derive(Debug, Clone)]
pub enum ActionStatus {
    Running,
    Finished(ActionResult),
    Failed(String),
    Cancelled,
}

/// Where an action is in the items.
#[derive(Debug, Clone, Copy)]
struct ActionAt {
    item:  usize,
    /// Which of the decision's actions it is; `None` for a
    /// pre or post action.
    index: Option<usize>,
}

impl ActionStatus {
    pub fn is_running(&self) -> bool {
        matches!(self, ActionStatus::Running)
    }
}

impl Run {
    /// A run of a task whose controllers are `controllers`,
    /// its tools shown through `displays`. A tool that has
    /// none is shown as [`Opaque`].
    pub fn new(
        controllers: Vec<Participant>,
        displays: HashMap<String, Arc<dyn ToolDisplay>>,
    ) -> Self {
        Run {
            tasks: Vec::new(),
            by_id: HashMap::new(),
            items: Vec::new(),
            actions: HashMap::new(),
            decisions: HashMap::new(),
            subtasks: HashMap::new(),
            replies: HashMap::new(),
            root_controllers: controllers,
            displays,
            ended: None,
        }
    }

    /// How the tool set up as `tool` is shown.
    pub fn display(
        &self,
        tool: &str,
    ) -> &dyn ToolDisplay {
        match self.displays.get(tool) {
            Some(display) => display.as_ref(),
            None => &Opaque,
        }
    }

    pub fn tasks(&self) -> &[TaskState] { &self.tasks }

    pub fn items(&self) -> &[Item] { &self.items }

    /// When the run ended, and how, once [`Run::finish`]
    /// has said.
    pub fn ended(&self) -> Option<&(Instant, TaskEnd)> {
        self.ended.as_ref()
    }

    /// When the run started: when its first task did.
    pub fn started_at(&self) -> Option<Instant> {
        self.tasks.first().map(|task| task.started_at)
    }

    pub fn action(
        &self,
        id: Uuid,
    ) -> Option<&ActionState> {
        let at = self.actions.get(&id)?;
        match (&self.items[at.item].kind, at.index) {
            (
                ItemKind::Decision(DecisionItem {
                    body:
                        DecisionBody::Continue {
                            actions,
                            ..
                        },
                    ..
                }),
                Some(index),
            ) => actions.get(index),
            (
                ItemKind::Fixed {
                    action,
                    ..
                },
                None,
            ) => Some(&**action),
            _ => None,
        }
    }

    /// The controller whose decision the action is in:
    /// `None` for a pre or post action.
    pub fn decided_by(
        &self,
        id: Uuid,
    ) -> Option<&str> {
        let at = self.actions.get(&id)?;
        match &self.items[at.item].kind {
            ItemKind::Decision(decision) => {
                Some(&decision.controller)
            }
            _ => None,
        }
    }

    pub fn decision(
        &self,
        id: Uuid,
    ) -> Option<&DecisionItem> {
        match &self.decision_item(id)?.kind {
            ItemKind::Decision(decision) => Some(decision),
            _ => None,
        }
    }

    /// The item the decision `id` is.
    pub fn decision_item(
        &self,
        id: Uuid,
    ) -> Option<&Item> {
        self.items.get(*self.decisions.get(&id)?)
    }

    /// The task the action `id` is on.
    pub fn task_of(
        &self,
        id: Uuid,
    ) -> Option<usize> {
        self.actions
            .get(&id)
            .map(|at| self.items[at.item].task)
    }

    /// What answers the action `id`, in the order it was
    /// logged.
    pub fn replies(
        &self,
        id: Uuid,
    ) -> &[Reply] {
        self.replies.get(&id).map_or(&[], Vec::as_slice)
    }

    /// The invoke action the decision answers, if the run
    /// knows it.
    pub fn answers(
        &self,
        decision: &DecisionItem,
    ) -> Option<Uuid> {
        decision.invocation.filter(|invocation| {
            self.actions.contains_key(invocation)
        })
    }

    /// The subtask the action started, if it started one.
    pub fn subtask(
        &self,
        action: Uuid,
    ) -> Option<usize> {
        self.subtasks.get(&action).copied()
    }

    /// Whether `task` is `scope` or one of the tasks under
    /// it.
    pub fn is_within(
        &self,
        task: usize,
        scope: usize,
    ) -> bool {
        let mut at = Some(task);
        while let Some(task) = at {
            if task == scope {
                return true;
            }
            at = self.tasks[task].parent;
        }
        false
    }

    /// The tasks in the order of a tree: each followed by
    /// those under it.
    pub fn tree(&self) -> Vec<usize> {
        fn visit(
            run: &Run,
            task: usize,
            order: &mut Vec<usize>,
        ) {
            order.push(task);
            for &child in &run.tasks[task].children {
                visit(run, child, order);
            }
        }
        let mut order =
            Vec::with_capacity(self.tasks.len());
        for (task, state) in self.tasks.iter().enumerate() {
            if state.parent.is_none() {
                visit(self, task, &mut order);
            }
        }
        order
    }

    /// The tokens billed over the whole run.
    pub fn tokens(&self) -> Tokens {
        let mut total = Tokens::default();
        for controller in self
            .tasks
            .iter()
            .flat_map(|task| &task.controllers)
        {
            total += controller.tokens;
        }
        total
    }

    /// How many decisions were logged over the whole run.
    pub fn decision_count(&self) -> usize {
        self.decisions.len()
    }

    /// Every action of the run, in order, with the task
    /// each is on.
    pub fn actions(
        &self
    ) -> impl Iterator<Item = (usize, &ActionState)> {
        self.items.iter().flat_map(|item| {
            let actions: &[ActionState] = match &item.kind {
                ItemKind::Decision(DecisionItem {
                    body:
                        DecisionBody::Continue {
                            actions,
                            ..
                        },
                    ..
                }) => actions,
                ItemKind::Fixed {
                    action,
                    ..
                } => std::slice::from_ref(&**action),
                _ => &[],
            };
            actions
                .iter()
                .map(move |action| (item.task, action))
        })
    }

    /// The actions that are running, with the task each is
    /// on.
    pub fn running(
        &self
    ) -> impl Iterator<Item = (usize, &ActionState)> {
        self.actions().filter(|(_, action)| {
            action.status.is_running()
        })
    }

    /// The controllers deciding now, with the task each
    /// decides on.
    pub fn deciding(
        &self
    ) -> impl Iterator<Item = (usize, &ControllerState, Instant)>
    {
        self.tasks.iter().enumerate().flat_map(
            |(task, state)| {
                state.controllers.iter().filter_map(
                    move |controller| {
                        match controller.activity {
                            Activity::Deciding {
                                since,
                            } => {
                                Some((
                                    task, controller, since,
                                ))
                            }
                            _ => None,
                        }
                    },
                )
            },
        )
    }

    /// Says how the run ended, which nothing traced says of
    /// the task that was run.
    pub fn finish(
        &mut self,
        at: Instant,
        end: TaskEnd,
    ) {
        for task in self
            .tasks
            .iter_mut()
            .filter(|task| task.parent.is_none())
        {
            task.end.get_or_insert(end.clone());
        }
        self.ended = Some((at, end));
    }

    /// Takes in what happened.
    pub fn apply(
        &mut self,
        event: Event,
    ) {
        let at = event.at;
        match event.kind {
            EventKind::TaskStarted {
                task,
                name,
                parent,
                action,
            } => {
                self.started(at, task, name, parent, action)
            }
            EventKind::Logged {
                task,
                entry,
            } => {
                if let Some(&task) = self.by_id.get(&task) {
                    self.logged(at, task, *entry);
                }
            }
            EventKind::DecideStarted {
                task,
                controller,
            } => {
                if let Some(&task) = self.by_id.get(&task) {
                    let state = &mut self.tasks[task];
                    if matches!(
                        state.phase,
                        Phase::Starting | Phase::Pre
                    ) {
                        state.phase = Phase::Working;
                    }
                    controller_mut(state, &controller)
                        .activity = Activity::Deciding {
                        since: at,
                    };
                }
            }
            EventKind::DecideEnded {
                task,
                controller,
            } => {
                if let Some(&task) = self.by_id.get(&task) {
                    let controller = controller_mut(
                        &mut self.tasks[task],
                        &controller,
                    );
                    // Its decision, had it made one, would
                    // have been logged by now.
                    if let Activity::Deciding {
                        ..
                    } = controller.activity
                    {
                        controller.activity =
                            if controller.standing {
                                Activity::Stopped
                            } else {
                                Activity::Idle
                            };
                    }
                }
            }
            EventKind::TaskEnded {
                task,
            } => {
                if let Some(&task) = self.by_id.get(&task) {
                    let state = &mut self.tasks[task];
                    state.phase = Phase::Over;
                    state.ended_at = Some(at);
                    for controller in state
                        .controllers
                        .iter_mut()
                        .filter(|controller| {
                            controller.standing
                        })
                    {
                        if matches!(
                            controller.activity,
                            Activity::Idle
                                | Activity::Deciding { .. }
                                | Activity::Waiting { .. }
                        ) {
                            controller.activity =
                                Activity::Stopped;
                        }
                    }
                    if state.parent.is_some() {
                        self.items.push(Item {
                            task,
                            at,
                            kind: ItemKind::Ended,
                        });
                    }
                }
            }
            EventKind::Warning {
                task,
                message,
            } => {
                // A warning traced in no task is told with
                // the task that was run.
                let task = task
                    .and_then(|task| {
                        self.by_id.get(&task).copied()
                    })
                    .unwrap_or(0);
                if task < self.tasks.len() {
                    self.items.push(Item {
                        task,
                        at,
                        kind: ItemKind::Warning(message),
                    });
                }
            }
        }
    }

    fn started(
        &mut self,
        at: Instant,
        id: TaskId,
        name: String,
        parent: Option<TaskId>,
        action: Option<Uuid>,
    ) {
        let parent = parent.and_then(|parent| {
            self.by_id.get(&parent).copied()
        });
        let started_by =
            action.and_then(|action| self.action(action));
        let (goal, participants) = match (
            parent,
            started_by.map(|action| &action.action),
        ) {
            (
                Some(parent),
                Some(ContinueActionType::Task {
                    goal,
                    controllers,
                    ..
                }),
            ) => {
                (
                    Some(goal.clone()),
                    // Left out, they are those of the task
                    // that started it, standing as they
                    // stand there. Whether one is
                    // segregated is not shown, so it is
                    // not kept.
                    controllers.clone().unwrap_or_else(
                        || {
                            self.tasks[parent]
                                .controllers
                                .iter()
                                .map(|controller| {
                                    match controller
                            .standing
                        {
                            true => Participant::standing(
                                &controller.name,
                            ),
                            false => Participant::on_call(
                                &controller.name,
                            ),
                        }
                                })
                                .collect()
                        },
                    ),
                )
            }
            (None, _) => {
                (None, self.root_controllers.clone())
            }
            (Some(_), _) => (None, Vec::new()),
        };
        let task = self.tasks.len();
        self.tasks.push(TaskState {
            name,
            goal,
            parent,
            children: Vec::new(),
            depth: parent.map_or(0, |parent| {
                self.tasks[parent].depth + 1
            }),
            started_by: action,
            started_at: at,
            ended_at: None,
            phase: Phase::Starting,
            end: None,
            controllers: participants
                .into_iter()
                .map(|participant| {
                    ControllerState {
                        name:      participant.name,
                        standing:  participant.standing,
                        activity:  Activity::Idle,
                        decisions: 0,
                        tokens:    Tokens::default(),
                        thinking:  Duration::ZERO,
                    }
                })
                .collect(),
        });
        self.by_id.insert(id, task);
        if let Some(parent) = parent {
            self.tasks[parent].children.push(task);
            self.items.push(Item {
                task,
                at,
                kind: ItemKind::Started,
            });
        }
        if let Some(action) = action {
            self.subtasks.insert(action, task);
        }
    }

    fn logged(
        &mut self,
        at: Instant,
        task: usize,
        entry: LogEntry,
    ) {
        match entry {
            LogEntry::Decision(decision) => {
                self.decided(at, task, decision)
            }
            LogEntry::Outcome(outcome) => {
                self.outcome(
                    at,
                    outcome.action_id,
                    outcome.status,
                )
            }
            LogEntry::PreAction {
                id,
                action,
                ..
            } => self.fixed(at, task, false, id, action),
            LogEntry::PostAction {
                id,
                action,
                ..
            } => self.fixed(at, task, true, id, action),
        }
    }

    fn decided(
        &mut self,
        at: Instant,
        task: usize,
        decision: Decision,
    ) {
        let tokens = Tokens::of(&decision.metadata);
        let model = decision
            .metadata
            .get("model")
            .and_then(Value::as_str)
            .map(String::from);
        let state = &mut self.tasks[task];
        if matches!(
            state.phase,
            Phase::Starting | Phase::Pre
        ) {
            state.phase = Phase::Working;
        }
        let controller =
            controller_mut(state, &decision.controller);
        controller.decisions += 1;
        if let Some(tokens) = tokens {
            controller.tokens += tokens;
        }
        let took = match controller.activity {
            Activity::Deciding {
                since,
            } => Some(at.saturating_duration_since(since)),
            _ => None,
        };
        controller.thinking += took.unwrap_or_default();
        let answered = decision.invocation.is_some();
        let recorded = decision.decision_type;
        let body = match recorded.data {
            DecisionType::Continue {
                sequential,
                actions,
            } => {
                controller.activity = if answered {
                    Activity::Idle
                } else {
                    Activity::Waiting {
                        since: at,
                    }
                };
                let actions = actions
                    .into_iter()
                    .map(|action| {
                        ActionState {
                            id: action.id,
                            replying_to: known(
                                &self.actions,
                                &action.data,
                            ),
                            action: action.data,
                            reasoning: action.reasoning,
                            status: ActionStatus::Running,
                            at,
                            ended_at: None,
                            progress: String::new(),
                        }
                    })
                    .collect();
                DecisionBody::Continue {
                    sequential,
                    actions,
                }
            }
            DecisionType::End {
                action,
            } => {
                controller.activity =
                    match (answered, &action.data) {
                        (true, _) => Activity::Idle,
                        (
                            false,
                            EndActionType::Complete,
                        ) => Activity::Completed,
                        (false, EndActionType::Reject) => {
                            Activity::Rejected
                        }
                    };
                DecisionBody::End {
                    action:    action.data,
                    reasoning: action.reasoning,
                }
            }
        };
        let item = self.items.len();
        if let DecisionBody::Continue {
            actions,
            ..
        } = &body
        {
            for (index, action) in
                actions.iter().enumerate()
            {
                self.actions.insert(
                    action.id,
                    ActionAt {
                        item,
                        index: Some(index),
                    },
                );
                for target in &action.replying_to {
                    self.replies
                        .entry(*target)
                        .or_default()
                        .push(Reply::Action(action.id));
                }
            }
        }
        if let Some(invocation) =
            decision.invocation.filter(|invocation| {
                self.actions.contains_key(invocation)
            })
        {
            self.replies
                .entry(invocation)
                .or_default()
                .push(Reply::Answer(recorded.id));
        }
        self.decisions.insert(recorded.id, item);
        self.items.push(Item {
            task,
            at,
            kind: ItemKind::Decision(DecisionItem {
                id: recorded.id,
                controller: decision.controller,
                reasoning: recorded.reasoning,
                invocation: decision.invocation,
                model,
                tokens,
                took,
                body,
            }),
        });
    }

    fn fixed(
        &mut self,
        at: Instant,
        task: usize,
        post: bool,
        id: Uuid,
        action: ContinueActionType,
    ) {
        let state = &mut self.tasks[task];
        state.phase = if post {
            Phase::Post
        } else {
            Phase::Pre
        };
        let item = self.items.len();
        let replying_to = known(&self.actions, &action);
        for target in &replying_to {
            self.replies
                .entry(*target)
                .or_default()
                .push(Reply::Action(id));
        }
        self.actions.insert(
            id,
            ActionAt {
                item,
                index: None,
            },
        );
        let action = ActionState {
            id,
            action,
            reasoning: String::new(),
            status: ActionStatus::Running,
            at,
            ended_at: None,
            progress: String::new(),
            replying_to,
        };
        self.items.push(Item {
            task,
            at,
            kind: ItemKind::Fixed {
                post,
                action: Box::new(action),
            },
        });
    }

    fn outcome(
        &mut self,
        at: Instant,
        id: Uuid,
        status: OutcomeStatus,
    ) {
        let rejected = self
            .subtask(id)
            .is_some_and(|subtask| self.rejected(subtask));
        let reported = match (&status, self.action(id)) {
            (
                OutcomeStatus::Progressing {
                    progress: Some(progress),
                },
                Some(ActionState {
                    action:
                        ContinueActionType::Tool {
                            tool,
                            ..
                        },
                    ..
                }),
            ) => {
                Some(self.display(tool).progress(progress))
            }
            _ => None,
        };
        let Some(action) = self.action_mut(id) else {
            return;
        };
        let conclusion = match status {
            OutcomeStatus::Progressing {
                ..
            } => {
                if let Some(reported) = reported {
                    keep_progress(
                        &mut action.progress,
                        reported,
                    );
                }
                return;
            }
            OutcomeStatus::Done(conclusion) => conclusion,
        };
        action.ended_at = Some(at);
        let end = match conclusion {
            Conclusion::Finished {
                result,
            } => {
                action.status =
                    ActionStatus::Finished(result);
                TaskEnd::Completed
            }
            Conclusion::Failed {
                error,
                ..
            } => {
                action.status =
                    ActionStatus::Failed(error.clone());
                if rejected {
                    TaskEnd::Rejected
                } else {
                    TaskEnd::Failed(error)
                }
            }
            Conclusion::Cancelled {
                ..
            } => {
                action.status = ActionStatus::Cancelled;
                TaskEnd::Cancelled
            }
        };
        if let Some(subtask) = self.subtask(id) {
            self.tasks[subtask].end = Some(end);
        }
    }

    /// Whether a standing controller rejected the task.
    fn rejected(
        &self,
        task: usize,
    ) -> bool {
        self.tasks[task].controllers.iter().any(
            |controller| {
                controller.activity == Activity::Rejected
            },
        )
    }

    fn action_mut(
        &mut self,
        id: Uuid,
    ) -> Option<&mut ActionState> {
        let at = *self.actions.get(&id)?;
        match (&mut self.items[at.item].kind, at.index) {
            (
                ItemKind::Decision(DecisionItem {
                    body:
                        DecisionBody::Continue {
                            actions,
                            ..
                        },
                    ..
                }),
                Some(index),
            ) => actions.get_mut(index),
            (
                ItemKind::Fixed {
                    action,
                    ..
                },
                None,
            ) => Some(&mut **action),
            _ => None,
        }
    }
}

/// The controller of the task named `name`, which is taken
/// to be standing if the task was not known to have it.
fn controller_mut<'a>(
    task: &'a mut TaskState,
    name: &str,
) -> &'a mut ControllerState {
    let at = match task
        .controllers
        .iter()
        .position(|controller| controller.name == name)
    {
        Some(at) => at,
        None => {
            task.controllers.push(ControllerState {
                name:      name.to_string(),
                standing:  true,
                activity:  Activity::Idle,
                decisions: 0,
                tokens:    Tokens::default(),
                thinking:  Duration::ZERO,
            });
            task.controllers.len() - 1
        }
    };
    &mut task.controllers[at]
}

/// The actions known to the run that `action` names, each
/// once: those it cancels, waits on or is a message about.
fn known(
    actions: &HashMap<Uuid, ActionAt>,
    action: &ContinueActionType,
) -> Vec<Uuid> {
    let named = match action {
        ContinueActionType::Cancel {
            action_id,
        } => std::slice::from_ref(action_id),
        ContinueActionType::Wait {
            action_ids,
            ..
        } => action_ids.as_slice(),
        ContinueActionType::Message {
            reference: Some(reference),
            ..
        } => std::slice::from_ref(reference),
        _ => &[],
    };
    let mut known: Vec<Uuid> = Vec::new();
    for id in named {
        if actions.contains_key(id) && !known.contains(id) {
            known.push(*id);
        }
    }
    known
}

/// Adds what an action reported to what it reported before:
/// more of its output as it is, or a report on a line of
/// its own.
fn keep_progress(
    kept: &mut String,
    reported: Reported,
) {
    match reported {
        Reported::Output(output) => kept.push_str(&output),
        Reported::Line(line) if line.is_empty() => {}
        Reported::Line(line) => {
            if !kept.is_empty() {
                kept.push('\n');
            }
            kept.push_str(&line);
        }
    }
    if kept.len() > PROGRESS_KEPT {
        let mut cut = kept.len() - PROGRESS_KEPT;
        while !kept.is_char_boundary(cut) {
            cut += 1;
        }
        kept.drain(..cut);
    }
}
