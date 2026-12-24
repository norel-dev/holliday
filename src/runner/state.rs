//! What a running task is doing, and every change it may go
//! through.
//!
//! The task is in one [`Phase`], and each action started on
//! this run is in one [`Action`] state. Every change to
//! them is a method on [`State`] that matches on where they
//! are, and does nothing (or refuses) from anywhere it
//! is not listed below. [`RunningTask`] holds the state
//! behind a lock, wakes whoever waits on a change, and
//! stops what a cancel says to stop once the lock is let
//! go.
//!
//! The task:
//!
//! | From              | Event       | To                    |
//! |-------------------|-------------|-----------------------|
//! | Working           | `stop(by)`  | Cancelled { by }      |
//! | Working           | `finish()`  | Finishing { None }    |
//! | Cancelled { by }  | `finish()`  | Finishing { Some(by) }|
//!
//! A `stop` anywhere but Working changes nothing: a task is
//! cancelled once, and never once it got to its post
//! actions.
//!
//! An action (absent = not started on this run):
//!
//! | From             | Event              | To          | Logged                     |
//! |------------------|--------------------|-------------|----------------------------|
//! | absent           | `record` (Working) | Queued      | the decision               |
//! | absent           | `record_fixed`     | Queued      | its `PreAction`/`PostAction` |
//! | Queued           | `begin`            | Executing   |                            |
//! | Queued/Executing | `progress`         | (same)      | its progress               |
//! | Queued/Executing | `conclude`         | Concluded   | its conclusion             |
//! | Queued           | `cancel`           | Concluded   | cancelled                  |
//! | Executing (tool) | `cancel`           | Concluded   | cancelled; it is aborted   |
//! | Executing (task) | `cancel`           | WindingDown | cancelled; it is asked to stop |
//! | WindingDown      | `wound_down`       | Concluded   |                            |
//!
//! Only the four ways out of Queued or Executing log a
//! conclusion, and no way leads back into them, so each
//! action is concluded exactly once. For that to hold, no
//! two actions may share an id: every id is a fresh one the
//! runner gave, never one a controller chose.
//!
//! `record` also refuses a decision with a cancel, a wait
//! or a message that names an action not on the task, so
//! that each names an action logged before it. A decision's
//! own actions are not on the task until it is recorded, so
//! a wait cannot wait on an action of its own decision, nor
//! on itself, and a message cannot refer to one. Nor can it
//! name an action its controller is not shown: one that a
//! controller segregated on the task keeps from the others,
//! which is all of its actions but its messages.
//! What a controller is shown is the same here as in
//! [`Task::seen_by`]: it is not asked again at an outcome
//! it is not shown, and a wait of its on controllers is not
//! over at a decision it is not shown.
//!
//! A controller of the task that is not standing is on
//! call:
//!
//! | From               | Event             | To                  |
//! |--------------------|-------------------|---------------------|
//! | Idle(memory)       | `answer(action)`  | Answering(action)   |
//! | Answering(action)  | `answered(memory)`| Idle(memory)        |
//!
//! An `answer` anywhere but Idle is refused, so that a
//! controller answers one invocation at a time, and its
//! memory is never in two places. Each `answer` hands out
//! an [`Answering`], whose drop is the `answered`, so
//! that an invocation that is cancelled while its
//! controller decides hands the controller back too.
//!
//! A standing controller is retired once it decides on the
//! task no more: it ended its part, or could not decide.
//! Nothing brings it back, so a wait on standing
//! controllers that are all retired is over: no decision of
//! theirs is to come. An on-call controller is never
//! retired, as it can be invoked for as long as the task is
//! decided on.

use std::{
    collections::{HashMap, HashSet},
    future::Future,
    sync::{Arc, Mutex, MutexGuard},
};

use serde_json::Value;
use tokio::{
    sync::{Notify, watch},
    task::{AbortHandle, JoinSet},
};
use tracing::Span;
use uuid::Uuid;

use crate::core::{
    action::{ContinueActionType, WaitUntil},
    decision::{Decision, DecisionType},
    log::LogEntry,
    outcome::{Conclusion, Outcome, OutcomeStatus},
    task::Task,
    tool::{ToolDefinition, ToolValue},
};
use crate::runner::Observer;

/// Tells a subtask to stop: `None` until it is cancelled,
/// then the id of the cancel action that did so.
pub(super) type Stop = watch::Sender<Option<Uuid>>;
/// The subtask's end of a `Stop`.
pub(super) type StopAsked = watch::Receiver<Option<Uuid>>;

/// Where the task is in its run.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Phase {
    /// Running its pre actions, then its controllers.
    Working,
    /// Cancelled by the cancel action `by`. What it was
    /// doing is winding down.
    Cancelled {
        by: Uuid,
    },
    /// Running its post actions, which no cancel stops.
    /// `cancelled_by` is the cancel action that cancelled
    /// it before it got here, if one did.
    Finishing {
        cancelled_by: Option<Uuid>,
    },
}

/// Where one action started on this run is.
enum Action {
    /// Logged, and not started yet.
    Queued,
    Executing(Execution),
    /// A subtask that was cancelled, and is running its
    /// post actions before it stops. Its conclusion is
    /// already logged.
    WindingDown,
    /// Its conclusion is logged, and nothing more will be.
    Concluded,
}

impl Action {
    /// Whether the action has yet to be concluded.
    fn is_pending(&self) -> bool {
        matches!(
            self,
            Action::Queued | Action::Executing(_)
        )
    }
}

/// An action that is executing, and how it is stopped.
pub(super) struct Execution {
    abort: AbortHandle,
    /// How the action is asked to stop, if it is a
    /// subtask.
    stop:  Option<Stop>,
}

/// What is left to do, once the lock is let go, to stop an
/// action that was logged as cancelled.
enum Halt {
    Nothing,
    Abort(AbortHandle),
    Ask(Stop, Uuid),
}

impl Halt {
    fn carry_out(self) {
        match self {
            Halt::Nothing => {}
            Halt::Abort(abort) => abort.abort(),
            // The subtask is gone if it ended in the
            // meantime, which is as well.
            Halt::Ask(stop, by) => {
                let _ = stop.send(Some(by));
            }
        }
    }
}

/// What became of a decision handed to `record`.
pub(super) enum Recorded {
    Logged,
    /// The task is no longer deciding: it was cancelled.
    /// Nothing was logged.
    Stopped,
    /// The decision has a cancel, a wait or a message that
    /// names this id, which is no action on the task.
    /// Nothing was logged.
    UnknownTarget(Uuid),
}

/// Where a controller that is not standing on the task is.
enum OnCall {
    /// Free to be invoked, with what it remembers of the
    /// task: null if it has not decided on it yet.
    Idle(Value),
    /// Deciding on the invoke action it holds.
    Answering(Uuid),
}

struct State {
    task:       Task,
    /// The span the task runs under, which the spans of
    /// the subtasks it starts are children of.
    span:       Span,
    /// Who is told of each entry as it is logged, and the
    /// key it is told this task by.
    observer:   Option<(Uuid, Arc<dyn Observer>)>,
    /// The controllers of the task that are not standing,
    /// by name.
    on_call:    HashMap<String, OnCall>,
    /// The standing controllers that decide on the task no
    /// more.
    retired:    HashSet<String>,
    phase:      Phase,
    /// Every action started on this run, by id.
    actions:    HashMap<Uuid, Action>,
    /// The actions the task's log had before this run, as
    /// of an earlier run or of the task a subtask
    /// inherited its history from.
    earlier:    HashSet<Uuid>,
    /// The controllers of the task whose actions its other
    /// controllers are shown only the messages of.
    segregated: HashSet<String>,
    /// The controller that decided on each action a
    /// controller decided on, on this run or before.
    deciders:   HashMap<Uuid, String>,
    /// The actions only the controller that decided on
    /// them is shown: those of a segregated controller's,
    /// but for its messages.
    unshared:   HashSet<Uuid>,
    /// The actions started on this run that have logged an
    /// outcome: made progress or are done.
    heard_from: HashSet<Uuid>,
}

impl State {
    fn new(
        task: Task,
        span: Span,
        observer: Option<(Uuid, Arc<dyn Observer>)>,
    ) -> Self {
        let earlier = task
            .log
            .entries
            .iter()
            .flat_map(LogEntry::started)
            .collect();
        let on_call = task
            .on_call()
            .map(|name| {
                (
                    name.to_string(),
                    OnCall::Idle(Value::Null),
                )
            })
            .collect();
        let segregated =
            task.segregated().map(String::from).collect();
        let mut state = State {
            task,
            span,
            observer,
            on_call,
            retired: HashSet::new(),
            phase: Phase::Working,
            actions: HashMap::new(),
            earlier,
            segregated,
            deciders: HashMap::new(),
            unshared: HashSet::new(),
            heard_from: HashSet::new(),
        };
        // Taken out while it is read, as noting what it
        // holds changes the state it is in.
        let entries =
            std::mem::take(&mut state.task.log.entries);
        for entry in &entries {
            if let LogEntry::Decision(decision) = entry {
                state.note(decision);
            }
        }
        state.task.log.entries = entries;
        state
    }

    /// Notes who decided on the actions of `decision`, and
    /// which of them only that controller is shown.
    fn note(
        &mut self,
        decision: &Decision,
    ) {
        if let DecisionType::Continue {
            actions,
            ..
        } = &decision.decision_type.data
        {
            self.deciders.extend(actions.iter().map(
                |action| {
                    (action.id, decision.controller.clone())
                },
            ));
        }
        if self.segregated.contains(&decision.controller) {
            self.unshared.extend(decision.unshared());
        }
    }

    /// Whether the controller `name` is shown the action
    /// `id` and its outcomes: unless a segregated
    /// controller other than `name` decided on it, and it
    /// is not a message.
    fn sees(
        &self,
        name: &str,
        id: &Uuid,
    ) -> bool {
        !self.unshared.contains(id)
            || self
                .deciders
                .get(id)
                .is_some_and(|decider| decider == name)
    }

    /// Whether the controller `name` is shown anything of
    /// `decision`: unless a segregated controller other
    /// than `name` made it, and it has no message.
    fn shows(
        &self,
        name: &str,
        decision: &Decision,
    ) -> bool {
        decision.controller == name
            || !self
                .segregated
                .contains(&decision.controller)
            || decision.is_shared()
    }

    /// Every entry of this run is logged through here, and
    /// told to the observer as it is.
    fn append(
        &mut self,
        entry: LogEntry,
    ) {
        if let Some((key, observer)) = &self.observer {
            // In the task's span, so that what the observer
            // traces is traced under it, wherever the entry
            // was logged from.
            let _in_task = self.span.enter();
            observer.logged(*key, &entry);
        }
        self.task.log.append(entry);
    }

    /// Whether `id` is an action on the task, started on
    /// this run or before.
    fn is_known(
        &self,
        id: &Uuid,
    ) -> bool {
        self.actions.contains_key(id)
            || self.earlier.contains(id)
    }

    fn append_outcome(
        &mut self,
        action_id: Uuid,
        status: OutcomeStatus,
    ) {
        self.heard_from.insert(action_id);
        self.append(LogEntry::Outcome(Outcome {
            action_id,
            status,
        }));
    }

    fn is_pending(
        &self,
        id: &Uuid,
    ) -> bool {
        self.actions.get(id).is_some_and(Action::is_pending)
    }

    fn record(
        &mut self,
        decision: Decision,
    ) -> Recorded {
        if self.phase != Phase::Working {
            return Recorded::Stopped;
        }
        if let DecisionType::Continue {
            actions,
            ..
        } = &decision.decision_type.data
        {
            let targets =
                actions.iter().flat_map(|action| {
                    match &action.data {
                        ContinueActionType::Cancel {
                            action_id,
                        } => {
                            std::slice::from_ref(action_id)
                        }
                        ContinueActionType::Wait {
                            action_ids,
                            ..
                        } => action_ids.as_slice(),
                        ContinueActionType::Message {
                            reference,
                            ..
                        } => reference.as_slice(),
                        ContinueActionType::Tool {
                            ..
                        }
                        | ContinueActionType::Task {
                            ..
                        }
                        | ContinueActionType::Invoke {
                            ..
                        } => &[],
                    }
                });
            let named = |target: &Uuid| {
                self.is_known(target)
                    && self
                        .sees(&decision.controller, target)
            };
            if let Some(unknown) = targets
                .copied()
                .find(|target| !named(target))
            {
                return Recorded::UnknownTarget(unknown);
            }
            for action in actions {
                debug_assert!(
                    !self.is_known(&action.id),
                    "the runner gives each action a fresh id"
                );
                self.actions
                    .insert(action.id, Action::Queued);
            }
        }
        self.note(&decision);
        self.append(LogEntry::Decision(decision));
        Recorded::Logged
    }

    fn record_fixed(
        &mut self,
        id: Uuid,
        entry: LogEntry,
    ) {
        debug_assert!(
            !self.is_known(&id),
            "the task's own actions get fresh ids"
        );
        self.actions.insert(id, Action::Queued);
        self.append(entry);
    }

    /// Starts the queued action `id` with what `spawn`
    /// returns. Returns false, without calling `spawn`, if
    /// the action is not queued: it was cancelled before it
    /// started.
    fn begin(
        &mut self,
        id: Uuid,
        spawn: impl FnOnce() -> Execution,
    ) -> bool {
        let Some(action) = self.actions.get_mut(&id) else {
            return false;
        };
        if !matches!(action, Action::Queued) {
            return false;
        }
        *action = Action::Executing(spawn());
        true
    }

    /// Logs progress of a pending action. Returns false,
    /// logging nothing, if the action is not pending, so
    /// that its conclusion stays its last outcome.
    fn progress(
        &mut self,
        id: Uuid,
        progress: Option<ToolValue>,
    ) -> bool {
        if !self.is_pending(&id) {
            return false;
        }
        self.append_outcome(
            id,
            OutcomeStatus::Progressing {
                progress,
            },
        );
        true
    }

    /// Logs how a pending action ended. Returns false,
    /// logging nothing, if the action is not pending: it
    /// was cancelled, which concluded it.
    fn conclude(
        &mut self,
        id: Uuid,
        conclusion: Conclusion,
    ) -> bool {
        match self.actions.get_mut(&id) {
            Some(action) if action.is_pending() => {
                *action = Action::Concluded
            }
            _ => return false,
        }
        self.append_outcome(
            id,
            OutcomeStatus::Done(conclusion),
        );
        true
    }

    /// Logs that the pending action `target` was cancelled
    /// by `by`, and returns what is left to do to stop it.
    /// `None`, logging nothing, if the action is not
    /// pending.
    fn cancel(
        &mut self,
        target: Uuid,
        by: Uuid,
    ) -> Option<Halt> {
        let action = self
            .actions
            .get_mut(&target)
            .filter(|action| action.is_pending())?;
        let (next, halt) = match std::mem::replace(
            action,
            Action::Concluded,
        ) {
            Action::Executing(Execution {
                stop: Some(stop),
                ..
            }) => {
                (Action::WindingDown, Halt::Ask(stop, by))
            }
            Action::Executing(Execution {
                abort,
                stop: None,
            }) => (Action::Concluded, Halt::Abort(abort)),
            // Not started yet, and now it never will be.
            _ => (Action::Concluded, Halt::Nothing),
        };
        *action = next;
        self.append_outcome(
            target,
            OutcomeStatus::Done(Conclusion::Cancelled {
                by,
            }),
        );
        Some(halt)
    }

    /// Says that the action `id` stopped executing. Returns
    /// whether it was a cancelled subtask, which has now
    /// wound down.
    fn wound_down(
        &mut self,
        id: Uuid,
    ) -> bool {
        match self.actions.get_mut(&id) {
            Some(action @ Action::WindingDown) => {
                *action = Action::Concluded;
                true
            }
            _ => false,
        }
    }

    /// Cancels the task on behalf of the cancel action
    /// `by`, cancelling every pending action. Returns what
    /// is left to do to stop them, or `None`,
    /// changing nothing, if the task is not working: it was
    /// already cancelled, or got to its post actions.
    fn stop(
        &mut self,
        by: Uuid,
    ) -> Option<Vec<Halt>> {
        if self.phase != Phase::Working {
            return None;
        }
        self.phase = Phase::Cancelled {
            by,
        };
        let pending: Vec<Uuid> = self
            .actions
            .iter()
            .filter(|(_, action)| action.is_pending())
            .map(|(id, _)| *id)
            .collect();
        Some(
            pending
                .into_iter()
                .filter_map(|id| self.cancel(id, by))
                .collect(),
        )
    }

    /// Says that the task got to its post actions, and
    /// returns the cancel action that cancelled it before
    /// it did, if one did.
    fn finish(&mut self) -> Option<Uuid> {
        let cancelled_by = match self.phase {
            Phase::Working => None,
            Phase::Cancelled {
                by,
            } => Some(by),
            Phase::Finishing {
                cancelled_by,
            } => {
                debug_assert!(
                    false,
                    "a task gets to its post actions once"
                );
                cancelled_by
            }
        };
        self.phase = Phase::Finishing {
            cancelled_by,
        };
        cancelled_by
    }

    /// The cancel action that cancelled the task, if one
    /// did.
    fn stopped(&self) -> Option<Uuid> {
        match self.phase {
            Phase::Working => None,
            Phase::Cancelled {
                by,
            } => Some(by),
            Phase::Finishing {
                cancelled_by,
            } => cancelled_by,
        }
    }

    /// Has the on-call controller `name` answer the invoke
    /// action `action`, and hands out what it remembers of
    /// the task. Refused, changing nothing, if it is not on
    /// call or is answering another invocation.
    fn answer(
        &mut self,
        name: &str,
        action: Uuid,
    ) -> Result<Value, String> {
        let Some(on_call) = self.on_call.get_mut(name)
        else {
            return Err(
                match self.task.participant(name) {
                    Some(_) => {
                        format!(
                            "Controller {name:?} is standing on task {:?}: it decides on it already, and cannot be invoked.",
                            self.task.name
                        )
                    }
                    None => {
                        format!(
                            "Controller {name:?} does not take part in task {:?}.",
                            self.task.name
                        )
                    }
                },
            );
        };
        match std::mem::replace(
            on_call,
            OnCall::Answering(action),
        ) {
            OnCall::Idle(memory) => Ok(memory),
            OnCall::Answering(other) => {
                *on_call = OnCall::Answering(other);
                Err(format!(
                    "Controller {name:?} is answering the invocation {other} already."
                ))
            }
        }
    }

    /// Frees the on-call controller `name`, which remembers
    /// `memory` of the task.
    fn answered(
        &mut self,
        name: &str,
        memory: Value,
    ) {
        let on_call = self.on_call.get_mut(name);
        debug_assert!(
            matches!(on_call, Some(OnCall::Answering(_))),
            "only a controller that answers is freed"
        );
        if let Some(on_call) = on_call {
            *on_call = OnCall::Idle(memory);
        }
    }

    /// Says that the standing controller `name` decides on
    /// the task no more. Returns false if it was already
    /// retired, or is not standing.
    fn retire(
        &mut self,
        name: &str,
    ) -> bool {
        let standing =
            self.task.participant(name).is_some_and(
                |participant| participant.standing,
            );
        standing && self.retired.insert(name.to_string())
    }

    /// Whether the action `id` has an outcome, or was not
    /// started on this run, so that none is to be waited
    /// for.
    fn has_first_outcome(
        &self,
        id: &Uuid,
    ) -> bool {
        self.heard_from.contains(id)
            || !self.actions.contains_key(id)
    }

    /// Whether the log has an outcome past its first
    /// `since` entries that `matches`.
    fn has_outcome_since(
        &self,
        since: usize,
        matches: impl Fn(&Outcome) -> bool,
    ) -> bool {
        self.task
            .log
            .entries
            .iter()
            .skip(since)
            .any(|entry| matches!(entry, LogEntry::Outcome(outcome) if matches(outcome)))
    }

    /// Whether one of `controllers` logged a decision past
    /// the first `since` entries of the log, other than the
    /// one the action `besides` is in, that the controller
    /// that decided on `besides` is shown.
    fn has_decision_since(
        &self,
        since: usize,
        controllers: &[String],
        besides: Uuid,
    ) -> bool {
        let holds = |decision: &Decision| {
            match &decision.decision_type.data {
                DecisionType::Continue {
                    actions,
                    ..
                } => {
                    actions
                        .iter()
                        .any(|action| action.id == besides)
                }
                DecisionType::End {
                    ..
                } => false,
            }
        };
        let shown = |decision: &Decision| {
            self.deciders.get(&besides).is_none_or(
                |waiter| self.shows(waiter, decision),
            )
        };
        self.task.log.entries.iter().skip(since).any(|entry| {
            matches!(entry, LogEntry::Decision(decision)
                if controllers.contains(&decision.controller) && !holds(decision) && shown(decision))
        })
    }

    /// Whether every one of `controllers` is retired, so
    /// that none of them is to decide again. Never so of a
    /// controller on call.
    fn all_retired(
        &self,
        controllers: &[String],
    ) -> bool {
        controllers
            .iter()
            .all(|name| self.retired.contains(name))
    }
}

pub(super) struct RunningTask {
    /// The tools the task allows, as its controllers are
    /// shown them.
    pub(super) tools: Vec<ToolDefinition>,
    /// What the observer knows the task by.
    key:              Uuid,
    state:            Mutex<State>,
    /// An outcome or a decision was logged, or a standing
    /// controller was retired: what a wait may be over at.
    changed:          Notify,
    /// The task was cancelled, or a subtask it cancelled
    /// has wound down.
    stopping:         Notify,
}

impl RunningTask {
    pub(super) fn new(
        task: Task,
        tools: Vec<ToolDefinition>,
        span: Span,
        key: Uuid,
        observer: Option<Arc<dyn Observer>>,
    ) -> Self {
        RunningTask {
            tools,
            key,
            state: Mutex::new(State::new(
                task,
                span,
                observer.map(|observer| (key, observer)),
            )),
            changed: Notify::new(),
            stopping: Notify::new(),
        }
    }

    /// The span the task runs under, which the spans of the
    /// subtasks it starts are children of.
    pub(super) fn span(&self) -> Span {
        self.state().span.clone()
    }

    pub(super) fn key(&self) -> Uuid { self.key }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    pub(super) fn snapshot(&self) -> Task {
        self.state().task.clone()
    }

    /// The log past its first `start` entries.
    pub(super) fn log_since(
        &self,
        start: usize,
    ) -> Vec<LogEntry> {
        self.state().task.log.entries[start..].to_vec()
    }

    /// Logs a decision, unless the task was cancelled or
    /// the decision names an action that is not on the
    /// task: then it logs nothing, and says which.
    pub(super) fn record(
        &self,
        decision: Decision,
    ) -> Recorded {
        let recorded = self.state().record(decision);
        if matches!(recorded, Recorded::Logged) {
            self.changed.notify_waiters();
        }
        recorded
    }

    /// Logs that the task started `id`, an action of its
    /// own that no controller decided on.
    pub(super) fn record_fixed(
        &self,
        id: Uuid,
        entry: LogEntry,
    ) {
        self.state().record_fixed(id, entry);
    }

    /// Spawns `run` into `execution` as the action `id`, if
    /// it is queued. Returns false, spawning nothing, if it
    /// was cancelled before it started. It is spawned under
    /// the lock, so that a cancel always finds it.
    pub(super) fn begin<T: Send + 'static>(
        &self,
        id: Uuid,
        execution: &mut JoinSet<T>,
        run: impl Future<Output = T> + Send + 'static,
        stop: Option<Stop>,
    ) -> bool {
        self.state().begin(id, || {
            Execution {
                abort: execution.spawn(run),
                stop,
            }
        })
    }

    /// Logs progress of a pending action. Progress of an
    /// action that already has a conclusion is dropped, so
    /// that the conclusion stays its last outcome.
    pub(super) fn progress(
        &self,
        id: Uuid,
        progress: Option<ToolValue>,
    ) {
        if self.state().progress(id, progress) {
            self.changed.notify_waiters();
        }
    }

    /// Logs how a pending action ended. Does nothing if it
    /// already has a conclusion: the cancel got there
    /// first.
    pub(super) fn conclude(
        &self,
        id: Uuid,
        conclusion: Conclusion,
    ) {
        if self.state().conclude(id, conclusion) {
            self.changed.notify_waiters();
        }
    }

    /// Stops the pending action `target` on behalf of the
    /// cancel action `by`. A tool is stopped where it
    /// stands. A subtask is cancelled: it stops once it has
    /// run its post actions, which `winding_down` waits
    /// for. Returns whether it is such a subtask, which has
    /// yet to stop.
    pub(super) fn cancel(
        &self,
        target: Uuid,
        by: Uuid,
    ) -> Result<bool, String> {
        let halt = self.state().cancel(target, by);
        let Some(halt) = halt else {
            return Err(format!(
                "Action {target} is not running on this task."
            ));
        };
        self.changed.notify_waiters();
        let winds_down = matches!(halt, Halt::Ask(..));
        halt.carry_out();
        Ok(winds_down)
    }

    /// Cancels the task on behalf of the cancel action
    /// `by`: every pending action is cancelled, and its
    /// controllers are not asked again. Does nothing if the
    /// task was already cancelled or got to its post
    /// actions.
    pub(super) fn stop(
        &self,
        by: Uuid,
    ) {
        let halts = self.state().stop(by);
        let Some(halts) = halts else {
            return;
        };
        self.changed.notify_waiters();
        self.stopping.notify_waiters();
        halts.into_iter().for_each(Halt::carry_out);
    }

    /// Says that the task got to its post actions, and
    /// returns the cancel action that cancelled it before
    /// it did, if one did.
    pub(super) fn finish(&self) -> Option<Uuid> {
        self.state().finish()
    }

    /// The cancel action that cancelled the task, if one
    /// did.
    pub(super) fn stopped(&self) -> Option<Uuid> {
        self.state().stopped()
    }

    /// Says that the action `id` is no longer executing.
    pub(super) fn wound_down(
        &self,
        id: Uuid,
    ) {
        if self.state().wound_down(id) {
            self.stopping.notify_waiters();
        }
    }

    /// How the action `id` ended, if it has.
    pub(super) fn conclusion(
        &self,
        id: Uuid,
    ) -> Option<Conclusion> {
        self.state().task.log.entries.iter().rev().find_map(
            |entry| {
                match entry {
                    LogEntry::Outcome(Outcome {
                        action_id,
                        status:
                            OutcomeStatus::Done(conclusion),
                    }) if *action_id == id => {
                        Some(conclusion.clone())
                    }
                    _ => None,
                }
            },
        )
    }

    /// Has the on-call controller `name` answer the invoke
    /// action `action`. Refused if it is not on call, or is
    /// answering another invocation. It is free again once
    /// what this returns is dropped.
    pub(super) fn answer(
        self: &Arc<Self>,
        name: &str,
        action: Uuid,
    ) -> Result<Answering, String> {
        let memory = self.state().answer(name, action)?;
        Ok(Answering {
            running: self.clone(),
            controller: name.to_string(),
            memory,
        })
    }

    /// Says that the standing controller `name` decides on
    /// the task no more.
    pub(super) fn retire(
        &self,
        name: &str,
    ) {
        if self.state().retire(name) {
            self.changed.notify_waiters();
        }
    }

    /// Waits until the task is cancelled.
    pub(super) async fn stop_asked(&self) {
        self.until(&self.stopping, |state| {
            state.stopped().is_some()
        })
        .await;
    }

    /// Waits until the action `id` is not a cancelled
    /// subtask that has yet to stop.
    pub(super) async fn winding_down(
        &self,
        id: Uuid,
    ) {
        self.until(&self.stopping, |state| {
            !matches!(
                state.actions.get(&id),
                Some(Action::WindingDown)
            )
        })
        .await;
    }

    /// Waits until the log has an outcome past its first
    /// `since` entries that the controller `name` is shown
    /// and that `matches`, or no action is pending, so that
    /// none is to come. An action kept from `name` that
    /// is pending holds that off as any does, so that it is
    /// not asked again and again while there is nothing new
    /// it could be shown.
    pub(super) async fn outcome_since(
        &self,
        since: usize,
        name: &str,
        matches: impl Fn(&Outcome) -> bool,
    ) {
        self.until(&self.changed, |state| {
            state.has_outcome_since(since, |outcome| {
                state.sees(name, &outcome.action_id)
                    && matches(outcome)
            }) || !state
                .actions
                .values()
                .any(Action::is_pending)
        })
        .await;
    }

    /// Waits until each of `actions`, the actions of one
    /// decision, has its first outcome: it made progress or
    /// is done. If they run one after
    /// another (`sequential`), an action that waits behind
    /// one still going is not waited for, as it cannot
    /// start until that one is done. A cancel, the task's
    /// included, logs an outcome for each action it
    /// stops, so this is over once the task is cancelled.
    pub(super) async fn first_outcomes(
        &self,
        actions: &[Uuid],
        sequential: bool,
    ) {
        self.until(&self.changed, |state| {
            actions.iter().enumerate().all(|(index, id)| {
                state.has_first_outcome(id)
                    || (sequential
                        && actions[..index].iter().any(
                            |ahead| state.is_pending(ahead),
                        ))
            })
        })
        .await;
    }

    /// Waits on `actions`. `since` is the length of the log
    /// the waiting controller last saw; only outcomes
    /// logged after it count as progress.
    pub(super) async fn wait_for(
        &self,
        actions: &[Uuid],
        until: WaitUntil,
        since: usize,
    ) {
        self.until(&self.changed, |state| {
            let all_done = actions
                .iter()
                .all(|id| !state.is_pending(id));
            let progressed = until == WaitUntil::Progress
                && state.has_outcome_since(
                    since,
                    |outcome| {
                        actions.contains(&outcome.action_id)
                    },
                );
            all_done || progressed
        })
        .await;
    }

    /// Waits until one of `controllers` decides, for the
    /// wait action `wait`. `since` is the length of the log
    /// the waiting controller last saw; only decisions
    /// logged after it count, and not the one `wait` is in,
    /// nor one the waiting controller is not shown: one
    /// with no message of a segregated controller's. Over
    /// at once if every one of them is retired, so that
    /// none is to decide again.
    pub(super) async fn decision_from(
        &self,
        controllers: &[String],
        since: usize,
        wait: Uuid,
    ) {
        self.until(&self.changed, |state| {
            state.has_decision_since(
                since,
                controllers,
                wait,
            ) || state.all_retired(controllers)
        })
        .await;
    }

    /// Waits until `ready` holds of the state, checking it
    /// again each time `changed` is notified. The wait is
    /// registered under the lock, so a change made between
    /// the check and the wait is not missed.
    async fn until(
        &self,
        changed: &Notify,
        ready: impl Fn(&State) -> bool,
    ) {
        loop {
            let notified = {
                let state = self.state();
                if ready(&state) {
                    return;
                }
                changed.notified()
            };
            notified.await;
        }
    }
}

/// An on-call controller answering an invocation, and what
/// it remembers of the task. Dropping it frees the
/// controller with that memory, however the invocation
/// went: cancelled while it decided included.
pub(super) struct Answering {
    running:    Arc<RunningTask>,
    controller: String,
    memory:     Value,
}

impl Answering {
    /// What the controller remembers of the task. What the
    /// controller is left remembering is written here; a
    /// decision that fails leaves it be.
    pub(super) fn memory(&mut self) -> &mut Value {
        &mut self.memory
    }
}

impl Drop for Answering {
    fn drop(&mut self) {
        let memory = std::mem::take(&mut self.memory);
        self.running
            .state()
            .answered(&self.controller, memory);
    }
}
