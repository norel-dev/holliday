mod configured;
mod state;
pub mod validate;

use std::{
    collections::{HashMap, HashSet},
    fmt,
    future::Future,
    pin::Pin,
    sync::Arc,
    time::Duration,
};

pub use configured::ConfiguredController;
use serde_json::Value;
use state::{Recorded, RunningTask, StopAsked};
use tokio::{sync::watch, task::JoinSet};
use tracing::{Instrument, Span};
use uuid::Uuid;

use self::validate::{Invalid, validate};
use crate::core::{
    action::{
        ContinueActionType,
        ContinueActionTypeKind,
        EndActionType,
        Ending,
        PreAction,
    },
    controller::ControllerError,
    decision::{
        Decision,
        DecisionType,
        Identified,
        Reasoned,
        RecordedDecisionType,
    },
    log::{DECIDE_SPAN, LogEntry, TASK_SPAN, TRACE_TARGET},
    outcome::{ActionResult, Conclusion},
    task::Task,
    tool::{
        ErasedProgress,
        ErasedTool,
        ToolDefinition,
        ToolValue,
    },
};

pub struct Runner {
    pub controllers: HashMap<String, ConfiguredController>,
    pub tools:       HashMap<String, Arc<dyn ErasedTool>>,
    pub observer:    Option<Arc<dyn Observer>>,
}

/// Is told of every entry logged on a run, as it is logged:
/// how whoever watches a run, such as the TUI, follows it.
///
/// It is called while the task's state is locked, in the
/// order entries are logged, so it must be quick and must
/// not call back into the runner. One that has work to do
/// hands the entry on, as to a channel.
pub trait Observer: Send + Sync {
    /// The task `name` started, and its entries are logged
    /// under the key `task`. `action` is the action that
    /// started it, `None` for the task that was run. It is
    /// told before any entry of the task is logged.
    fn task_started(
        &self,
        _task: Uuid,
        _name: &str,
        _action: Option<Uuid>,
    ) {
    }

    /// `entry` was logged on the task `task`: the key the
    /// `task` span of that task has in its `key` field
    /// (see [`TASK_SPAN`]).
    fn logged(
        &self,
        task: Uuid,
        entry: &LogEntry,
    );
}

/// Several observers as one: each is told of everything, in
/// order.
pub struct Observers(pub Vec<Arc<dyn Observer>>);

impl Observer for Observers {
    fn task_started(
        &self,
        task: Uuid,
        name: &str,
        action: Option<Uuid>,
    ) {
        for observer in &self.0 {
            observer.task_started(task, name, action);
        }
    }

    fn logged(
        &self,
        task: Uuid,
        entry: &LogEntry,
    ) {
        for observer in &self.0 {
            observer.logged(task, entry);
        }
    }
}

pub type Run = Pin<
    Box<
        dyn Future<Output = Result<Vec<LogEntry>, RunError>>
            + Send,
    >,
>;

impl Runner {
    pub fn new(
        controllers: HashMap<String, ConfiguredController>,
        tools: HashMap<String, Arc<dyn ErasedTool>>,
    ) -> Self {
        Runner {
            controllers,
            tools,
            observer: None,
        }
    }

    pub fn observed_by(
        mut self,
        observer: Arc<dyn Observer>,
    ) -> Self {
        self.observer = Some(observer);
        self
    }

    /// Runs the task: its pre actions, then its controllers
    /// until they end it, then its post actions. Returns
    /// what was logged during the run. A task that does not
    /// end completed has failed: the error says how it
    /// ended, and carries what was logged.
    ///
    /// The run is traced under a `task` span, and so is
    /// each subtask, under the span of the task that
    /// started it: see
    /// [`crate::core::log::TRACE_TARGET`].
    pub fn run(
        self: Arc<Self>,
        task: Task,
    ) -> Run {
        let key = Uuid::new_v4();
        let span = tracing::info_span!(target: TRACE_TARGET, TASK_SPAN, name = %task.name, key = %key);
        self.tell_started(key, &task.name, None);
        self.run_until(task, None, span, key)
    }

    /// Tells the observer that a task started.
    fn tell_started(
        &self,
        key: Uuid,
        name: &str,
        action: Option<Uuid>,
    ) {
        if let Some(observer) = &self.observer {
            observer.task_started(key, name, action);
        }
    }

    /// Runs the task as `run` does, but for `stop`: once it
    /// carries the id of a cancel action, the task is
    /// cancelled. It is traced under `span`, whose `key`
    /// is `key`.
    fn run_until(
        self: Arc<Self>,
        task: Task,
        stop: Option<StopAsked>,
        span: Span,
        key: Uuid,
    ) -> Run {
        Box::pin(
            self.run_task(task, stop, span.clone(), key)
                .instrument(span),
        )
    }

    async fn run_task(
        self: Arc<Self>,
        task: Task,
        stop: Option<StopAsked>,
        span: Span,
        key: Uuid,
    ) -> Result<Vec<LogEntry>, RunError> {
        validate(&self, &task)
            .map_err(RunError::Invalid)?;

        let start = task.log.entries.len();
        let (pre, post) =
            (task.pre.clone(), task.post.clone());
        let tools =
            self.definitions(&task.settings.tools_allowed);
        let observer = self
            .observer
            .as_ref()
            .map(|observer| (key, observer.clone()));
        let running = Arc::new(RunningTask::new(
            task, tools, span, observer,
        ));

        let work = async {
            match self.prepare(&running, pre).await {
                Ok(()) => self.control_all(&running).await,
                Err(stopped) => Err(stopped),
            }
        };
        tokio::pin!(work);
        let ended = tokio::select! {
            ended = &mut work => ended,
            by = asked_to_stop(stop) => {
                // The work is not dropped, which would drop the subtasks it
                // started with it: it is seen to its end, which is soon, so
                // that those subtasks get to run their post actions too.
                running.stop(by);
                work.await
            }
        };
        // From here on a cancel changes nothing: the post
        // actions run to their end.
        let ended = match running.finish() {
            Some(by) => {
                Err(Stopped::Cancelled {
                    by,
                })
            }
            None => ended,
        };
        // Whatever became of the task, its post actions
        // run, but for those that say they do not run at
        // this ending.
        let ending = match &ended {
            Ok(())
                if running
                    .log_since(start)
                    .iter()
                    .any(LogEntry::rejects) =>
            {
                Ending::Rejected
            }
            Ok(()) => Ending::Completed,
            Err(Stopped::PreActionFailed {
                ..
            }) => Ending::PreActionFailed,
            Err(Stopped::Unavailable(_)) => {
                Ending::Unavailable
            }
            Err(Stopped::Cancelled {
                ..
            }) => Ending::Cancelled,
        };
        for action in post {
            if action
                .when
                .as_ref()
                .is_some_and(|when| !when.contains(&ending))
            {
                continue;
            }
            let id = Uuid::new_v4();
            let entry = LogEntry::PostAction {
                id,
                action: action.action.clone(),
                when: action.when,
            };
            self.carry_out_fixed(
                &running,
                id,
                entry,
                action.action,
            )
            .await;
        }

        let log = running.log_since(start);
        match ended {
            // A task a controller rejected has failed, for
            // all that it ended.
            Ok(()) if ending == Ending::Rejected => {
                Err(RunError::Rejected {
                    log,
                })
            }
            Ok(()) => Ok(log),
            Err(Stopped::PreActionFailed {
                id,
                error,
            }) => {
                Err(RunError::PreActionFailed {
                    id,
                    error,
                    log,
                })
            }
            Err(Stopped::Unavailable(errors)) => {
                Err(RunError::Unavailable {
                    errors,
                    log,
                })
            }
            Err(Stopped::Cancelled {
                by,
            }) => {
                Err(RunError::Cancelled {
                    by,
                    log,
                })
            }
        }
    }

    /// Runs the pre actions in order, stopping at one that
    /// does not finish unless it is optional, or once the
    /// task is cancelled.
    async fn prepare(
        self: &Arc<Self>,
        running: &Arc<RunningTask>,
        pre: Vec<PreAction>,
    ) -> Result<(), Stopped> {
        for action in pre {
            if let Some(by) = running.stopped() {
                return Err(Stopped::Cancelled {
                    by,
                });
            }
            let id = Uuid::new_v4();
            let entry = LogEntry::PreAction {
                id,
                action: action.action.clone(),
                optional: action.optional,
            };
            let error = match self
                .carry_out_fixed(
                    running,
                    id,
                    entry,
                    action.action,
                )
                .await
            {
                Some(Conclusion::Finished {
                    ..
                }) => continue,
                Some(Conclusion::Failed {
                    error,
                    ..
                }) => error,
                // A pre action is only cancelled with its
                // task.
                Some(Conclusion::Cancelled {
                    by,
                }) => {
                    return Err(Stopped::Cancelled {
                        by,
                    });
                }
                None => String::from("It never ended."),
            };
            if !action.optional {
                return Err(Stopped::PreActionFailed {
                    id,
                    error,
                });
            }
        }
        Ok(())
    }

    /// Runs an action the task itself says to run, logged
    /// as `entry`, and returns how it ended.
    async fn carry_out_fixed(
        self: &Arc<Self>,
        running: &Arc<RunningTask>,
        id: Uuid,
        entry: LogEntry,
        action: ContinueActionType,
    ) -> Option<Conclusion> {
        running.record_fixed(id, entry);
        // No controller decided on it, so it is carried out
        // on the whole task.
        let task = running.snapshot();
        let logged = task.log.entries.len();
        self.clone()
            .carry_out_one(
                running.clone(),
                Arc::new(task),
                logged,
                id,
                action,
            )
            .await;
        running.conclusion(id)
    }

    /// Lets the task's standing controllers decide until
    /// each has ended it or failed. The others decide only
    /// when invoked.
    async fn control_all(
        self: &Arc<Self>,
        running: &Arc<RunningTask>,
    ) -> Result<(), Stopped> {
        let controllers: Vec<String> = running
            .snapshot()
            .standing()
            .map(String::from)
            .collect();
        let asked = controllers.len();
        let mut loops = JoinSet::new();
        for id in controllers {
            loops.spawn(
                self.clone().control(running.clone(), id),
            );
        }
        let errors: Vec<_> = loops
            .join_all()
            .await
            .into_iter()
            .filter_map(Result::err)
            .collect();
        if errors.len() == asked {
            return Err(Stopped::Unavailable(errors));
        }
        Ok(())
    }

    /// The definitions of the tools in `allowed`, in order
    /// of name.
    fn definitions(
        &self,
        allowed: &HashSet<String>,
    ) -> Vec<ToolDefinition> {
        let mut names: Vec<&String> =
            allowed.iter().collect();
        names.sort();
        names
            .into_iter()
            .map(|name| {
                ToolDefinition {
                    name:        name.clone(),
                    description: self.tools[name]
                        .description(),
                }
            })
            .collect()
    }

    async fn control(
        self: Arc<Self>,
        running: Arc<RunningTask>,
        id: String,
    ) -> Result<(), (String, ControllerError)> {
        let mut decisions = JoinSet::new();
        let result = self
            .decide_until_end(&running, &id, &mut decisions)
            .await;
        // However its decisions came to an end, no more are
        // to come, so a wait on it is not kept waiting for
        // one.
        running.retire(&id);
        decisions.join_all().await;

        if let Err(error) = &result {
            tracing::warn!(
                "Controller {id:?} could not decide: {error}"
            );
        }
        result.map_err(|error| (id, error))
    }

    async fn decide_until_end(
        self: &Arc<Self>,
        running: &Arc<RunningTask>,
        id: &str,
        decisions: &mut JoinSet<()>,
    ) -> Result<(), ControllerError> {
        // What the controller remembers about this task,
        // kept from one decision to the next.
        let mut memory = Value::Null;
        let decide_again =
            self.controllers[id].decide_again;
        loop {
            let Some(Decided {
                decision,
                task,
                logged,
                told,
            }) = self
                .decide_once(running, id, None, &mut memory)
                .await?
            else {
                return Ok(()); // cancelled
            };
            match decision.data {
                DecisionType::End {
                    ..
                } => return told,
                DecisionType::Continue {
                    sequential,
                    actions,
                } => {
                    let started: Vec<Uuid> = actions
                        .iter()
                        .map(|action| action.id)
                        .collect();
                    decisions.spawn(
                        self.clone().carry_out(
                            running.clone(),
                            task,
                            logged,
                            sequential,
                            actions,
                        ),
                    );
                    // A controller that could not be told
                    // how its decision was recorded decides
                    // no further, but the decision is
                    // logged, so its actions run all the
                    // same.
                    told?;
                    // The controller is not asked again
                    // until each action of its decision has
                    // its first outcome: it is done, so
                    // that the controller is told how it
                    // ended with the decision, or
                    // it made progress, which shows that it
                    // takes a while and goes on in the
                    // background. A wait's first outcome is
                    // its end. Nor is it asked before there
                    // is an outcome it has not seen, and is
                    // shown, that its setting says to ask
                    // it on.
                    running
                        .first_outcomes(
                            &started, sequential,
                        )
                        .await;
                    running
                        .outcome_since(
                            logged,
                            id,
                            |outcome| {
                                decide_again.is_asked_by(
                                    &outcome.status,
                                )
                            },
                        )
                        .await;
                }
            }
        }
    }

    /// Asks the controller `id` for one decision on the
    /// task as it is shown it (see [`Task::seen_by`]), and
    /// logs it: as the answer to the invoke
    /// action `invocation`, if it is one. Does not run its
    /// actions. `memory` is what the controller remembers
    /// of the task; it is only written once the decision is
    /// made, so that a decision that fails, or is stopped
    /// while it is made, leaves it as it was. `None` if the
    /// task was cancelled before the decision was logged.
    async fn decide_once(
        self: &Arc<Self>,
        running: &Arc<RunningTask>,
        id: &str,
        invocation: Option<Uuid>,
        memory: &mut Value,
    ) -> Result<Option<Decided>, ControllerError> {
        // A task that is cancelled is not decided on any
        // further.
        if running.stopped().is_some() {
            return Ok(None);
        }
        let task = running.snapshot();
        let logged = task.log.entries.len();
        let task = Arc::new(task.seen_by(id));
        // Decided in a task of its own, so that a
        // controller that panics fails like one that
        // returns an error: the actions it already
        // started still run to their conclusions.
        let mut deciding = JoinSet::new();
        // Traced, so that whoever watches the run sees who
        // is deciding now. Held until this returns, so that
        // it closes after the decision is logged, or once
        // the controller failed or was stopped.
        let span = tracing::info_span!(target: TRACE_TARGET, parent: running.span(), DECIDE_SPAN, controller = %id);
        deciding.spawn({
            let (runner, running, task, id, mut memory) = (
                self.clone(),
                running.clone(),
                task.clone(),
                id.to_string(),
                memory.clone(),
            );
            async move {
                let decided = runner.controllers[&id]
                    .decide(
                        &task,
                        &running.tools,
                        &mut memory,
                    )
                    .await;
                (decided, memory)
            }
            .instrument(span.clone())
        });
        let joined = tokio::select! {
            joined = deciding.join_next() => joined,
            // Dropping `deciding` stops the controller in the middle of deciding.
            () = running.stop_asked() => return Ok(None),
        };
        let (decided, kept) = match joined {
            Some(Ok(decided)) => decided,
            Some(Err(error)) => {
                return Err(ControllerError::Unavailable(
                    format!(
                        "The controller stopped unexpectedly: {error}"
                    ),
                ));
            }
            None => {
                return Err(ControllerError::Unavailable(
                    String::from(
                        "The controller never ran.",
                    ),
                ));
            }
        };
        *memory = kept;
        let (decided, metadata) = decided?;
        let decision = Decision {
            controller: id.to_string(),
            decision_type: identify(decided),
            invocation,
            metadata,
        };
        // A decision that is logged is traced with the log;
        // one that is not is traced here.
        match running.record(decision.clone()) {
            Recorded::Logged => {}
            Recorded::Stopped => {
                // cancelled while the controller was
                // deciding
                tracing::debug!(
                    "Controller {id:?} decided after the task was cancelled: {:?}",
                    decision.decision_type.data
                );
                return Ok(None);
            }
            Recorded::UnknownTarget(target) => {
                return Err(
                    ControllerError::InvalidDecision(
                        format!(
                            "It named the action {target}, but there is no such action on this task that it is shown. A \
                     decision can only cancel, wait on or refer to actions logged before it, not to its own, nor to \
                     those a segregated controller keeps from it."
                        ),
                    ),
                );
            }
        }
        let told = self.controllers[id]
            .recorded(&decision.decision_type, memory);
        Ok(Some(Decided {
            decision: decision.decision_type,
            task,
            logged,
            told,
        }))
    }

    /// Carries out the actions of one decision. `task` is
    /// the task as the controller was shown it when it made
    /// the decision, and `logged` how many entries the
    /// task's whole log had then.
    async fn carry_out(
        self: Arc<Self>,
        running: Arc<RunningTask>,
        task: Arc<Task>,
        logged: usize,
        sequential: bool,
        actions: Vec<Identified<ContinueActionType>>,
    ) {
        if sequential {
            for action in actions {
                self.clone()
                    .carry_out_one(
                        running.clone(),
                        task.clone(),
                        logged,
                        action.id,
                        action.data,
                    )
                    .await;
            }
        } else {
            let mut parallel = JoinSet::new();
            for action in actions {
                parallel.spawn(self.clone().carry_out_one(
                    running.clone(),
                    task.clone(),
                    logged,
                    action.id,
                    action.data,
                ));
            }
            parallel.join_all().await;
        }
    }

    /// As `carry_out`, for the actions of an invoked
    /// controller's answer. Boxed, as an action of the
    /// answer may be an invocation in turn, whose answer is
    /// carried out here again.
    fn carry_out_answer(
        self: Arc<Self>,
        running: Arc<RunningTask>,
        task: Arc<Task>,
        logged: usize,
        sequential: bool,
        actions: Vec<Identified<ContinueActionType>>,
    ) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(self.carry_out(
            running, task, logged, sequential, actions,
        ))
    }

    /// Runs one action and records how it ended. Whatever
    /// happens to the action, the log ends up with exactly
    /// one conclusion for it. `task` and `logged` are as
    /// for `carry_out`.
    async fn carry_out_one(
        self: Arc<Self>,
        running: Arc<RunningTask>,
        task: Arc<Task>,
        logged: usize,
        id: Uuid,
        action: ContinueActionType,
    ) {
        let kind = ContinueActionTypeKind::from(&action);
        if !task
            .settings
            .continue_actions_allowed
            .contains(&kind)
        {
            let error = format!(
                "Task {:?} does not allow {kind:?} actions.",
                task.name
            );
            running.conclude(
                id,
                Conclusion::Failed {
                    error,
                    log: None,
                },
            );
            return;
        }

        let mut execution = JoinSet::new();
        let progress = Reporter {
            running:   running.clone(),
            action_id: id,
        };
        // A subtask is not stopped where it stands, as a
        // tool is: it is asked to stop, so that it runs its
        // post actions before it does.
        let (stop, stop_asked) = match &action {
            ContinueActionType::Task {
                ..
            } => {
                let (stop, asked) = watch::channel(None);
                (Some(stop), Some(asked))
            }
            _ => (None, None),
        };
        let run = self.execute(
            running.clone(),
            task,
            logged,
            id,
            action,
            progress,
            stop_asked,
        );
        if !running.begin(id, &mut execution, run, stop) {
            return; // cancelled before it started; the cancel recorded the conclusion
        }
        let result = match execution.join_next().await {
            Some(Ok(result)) => result,
            Some(Err(error)) => Err(format!(
                "The action stopped unexpectedly: {error}"
            )
            .into()),
            None => {
                Err(String::from("The action never ran.")
                    .into())
            }
        };
        let conclusion = match result {
            Ok(result) => {
                Conclusion::Finished {
                    result,
                }
            }
            Err(Failure {
                error,
                log,
            }) => {
                Conclusion::Failed {
                    error,
                    log,
                }
            }
        };
        // Does nothing if the action was cancelled: the
        // cancel got there first.
        running.conclude(id, conclusion);
        running.wound_down(id);
    }

    /// Runs an action to its end, returning its result or
    /// why it failed. `task` and `logged` are as for
    /// `carry_out`: a subtask starts out with no more of
    /// the task's log than the controller that started it
    /// was shown, so that it cannot hand on what a
    /// segregated controller kept from it.
    #[allow(clippy::too_many_arguments)]
    async fn execute(
        self: Arc<Self>,
        running: Arc<RunningTask>,
        task: Arc<Task>,
        logged: usize,
        id: Uuid,
        action: ContinueActionType,
        progress: Reporter,
        stop: Option<StopAsked>,
    ) -> Result<ActionResult, Failure> {
        match action {
            ContinueActionType::Tool {
                tool,
                input,
            } => {
                if !task
                    .settings
                    .tools_allowed
                    .contains(&tool)
                {
                    return Err(
                        format!("Task {:?} does not allow the tool {tool:?}.", task.name).into(),
                    );
                }
                let tool = self.tools[&tool].clone();
                Ok(ActionResult::Tool(
                    tool.execute(&input, &progress).await?,
                ))
            }
            ContinueActionType::Task {
                name,
                goal,
                settings,
                pre,
                post,
                controllers,
            } => {
                let mut subtask = task.new_task(
                    &name,
                    &goal,
                    &settings,
                    controllers.as_deref(),
                )?;
                subtask.pre = pre;
                subtask.post = post;
                // A subtask takes a while: its first
                // outcome is that it is under way, so that
                // the controller that started it is not
                // held up until it ends (see
                // `decide_until_end`).
                progress.running();
                // All of the subtask's log, or only the
                // decisions that ended it.
                let returned = |entries: &[LogEntry]| {
                    entries
                        .iter()
                        .filter(|entry| {
                            settings.return_log
                                || entry.ends()
                        })
                        .cloned()
                        .collect::<Vec<LogEntry>>()
                };
                let key = Uuid::new_v4();
                let span = tracing::info_span!(target: TRACE_TARGET, parent: running.span(), TASK_SPAN, name = %name, action = %id, key = %key);
                self.tell_started(key, &name, Some(id));
                match self
                    .run_until(subtask, stop, span, key)
                    .await
                {
                    Ok(entries) => {
                        Ok(ActionResult::Task {
                            log: returned(&entries),
                        })
                    }
                    // What happened on the subtask before
                    // it failed is told with the failure.
                    Err(failed) => {
                        let log = returned(failed.log());
                        Err(Failure {
                            error: format!(
                                "Subtask {name:?} failed: {failed}"
                            ),
                            log:   (!log.is_empty())
                                .then_some(log),
                        })
                    }
                }
            }
            ContinueActionType::Cancel {
                action_id,
            } => {
                // A subtask is not stopped until its post
                // actions have run, which may take a while:
                // the cancel is under way until then.
                if running.cancel(action_id, id)? {
                    progress.running();
                    running.winding_down(action_id).await;
                }
                Ok(ActionResult::None)
            }
            ContinueActionType::Wait {
                action_ids,
                until,
                controllers,
                timeout_secs,
            } => {
                if let Some(name) =
                    controllers.iter().find(|name| {
                        task.participant(name).is_none()
                    })
                {
                    return Err(format!(
                        "Controller {name:?} does not take part in task {:?}.",
                        task.name
                    )
                    .into());
                }
                // Outcomes and decisions logged after the
                // controller last looked are new to it.
                let since = logged;
                let on_actions = async {
                    // A wait on controllers alone is not
                    // over for naming no actions.
                    if action_ids.is_empty()
                        && !controllers.is_empty()
                    {
                        return std::future::pending()
                            .await;
                    }
                    running
                        .wait_for(&action_ids, until, since)
                        .await;
                };
                let on_controllers = async {
                    if controllers.is_empty() {
                        return std::future::pending()
                            .await;
                    }
                    running
                        .decision_from(
                            &controllers,
                            since,
                            id,
                        )
                        .await;
                };
                let over = async {
                    tokio::select! {
                        () = on_actions => {}
                        () = on_controllers => {}
                    }
                };
                match timeout_secs {
                    // Over at the timeout, whatever became
                    // of what it waits on.
                    Some(secs) => {
                        drop(
                            tokio::time::timeout(
                                Duration::from_secs(secs),
                                over,
                            )
                            .await,
                        )
                    }
                    None => over.await,
                }
                Ok(ActionResult::None)
            }
            // The message is in the log as part of the
            // decision; there is nothing more to do than to
            // finish, which tells the others.
            ContinueActionType::Message {
                ..
            } => Ok(ActionResult::None),
            ContinueActionType::Invoke {
                controller,
            } => {
                let mut answering =
                    running.answer(&controller, id)?;
                let decided = self
                    .decide_once(
                        &running,
                        &controller,
                        Some(id),
                        answering.memory(),
                    )
                    .await;
                let Decided {
                    decision,
                    task: decided_on,
                    logged: decided_at,
                    told,
                } = match decided {
                    Ok(Some(decided)) => decided,
                    Ok(None) => {
                        return Err(format!(
                            "Task {:?} was cancelled before {controller:?} answered.",
                            task.name
                        )
                        .into());
                    }
                    Err(error) => {
                        return Err(
                            format!("Controller {controller:?} could not answer: {error}").into(),
                        );
                    }
                };
                if let Err(error) = told {
                    tracing::warn!(
                        "Controller {controller:?} could not be told how its answer was recorded: {error}"
                    );
                }
                // Free to be invoked again while the
                // actions of its answer run.
                drop(answering);
                // The invocation is over once the answer is
                // logged. There is no await between the
                // two, so a cancel of the invocation either
                // stops the controller before it answered,
                // or comes after this and finds nothing to
                // stop. Each action of the answer is an
                // action on the task like any other, which
                // a cancel, or the task's, stops on its
                // own.
                let segregated = task
                    .participant(&controller)
                    .is_some_and(|participant| {
                        participant.segregated
                    });
                running.conclude(
                    id,
                    answer(
                        &controller,
                        &decision,
                        segregated,
                    ),
                );
                if let DecisionType::Continue {
                    sequential,
                    actions,
                } = decision.data
                {
                    // Run here, so that the task waits for
                    // them as it waits for this action.
                    self.carry_out_answer(
                        running.clone(),
                        decided_on,
                        decided_at,
                        sequential,
                        actions,
                    )
                    .await;
                }
                // Already concluded above: what is returned
                // here is not logged.
                Ok(ActionResult::None)
            }
        }
    }
}

/// Why an action failed, and the log of the subtask it was,
/// if it was one that got as far as logging anything.
struct Failure {
    error: String,
    log:   Option<Vec<LogEntry>>,
}

impl From<String> for Failure {
    fn from(error: String) -> Self {
        Failure {
            error,
            log: None,
        }
    }
}

/// A decision a controller made and the runner logged.
struct Decided {
    decision: Identified<RecordedDecisionType>,
    /// The task as the controller was shown it when it
    /// made the decision.
    task:     Arc<Task>,
    /// How many entries the task's whole log had then:
    /// those past it are new to the controller.
    logged:   usize,
    /// Whether the controller could be told how its
    /// decision was recorded.
    told:     Result<(), ControllerError>,
}

/// How an invocation that `controller` answered with
/// `decision` ended: with the ids of the decision and its
/// actions, or failed with the reasoning of a rejection.
/// The outcome is shown to the task's other controllers, so
/// of a `segregated` controller's answer it holds only what
/// they are shown of it: the ids of its messages, and not
/// the reasoning of a rejection.
fn answer(
    controller: &str,
    decision: &Identified<RecordedDecisionType>,
    segregated: bool,
) -> Conclusion {
    match &decision.data {
        DecisionType::Continue {
            actions,
            ..
        } => {
            let actions: Vec<Uuid> = actions
                .iter()
                .filter(|action| {
                    !segregated || action.data.is_shared()
                })
                .map(|action| action.id)
                .collect();
            Conclusion::Finished {
                result: ActionResult::Invoked {
                    decision: decision.id,
                    actions,
                },
            }
        }
        DecisionType::End {
            action:
                Identified {
                    data: EndActionType::Complete,
                    ..
                },
        } => {
            Conclusion::Finished {
                result: ActionResult::Invoked {
                    decision: decision.id,
                    actions:  Vec::new(),
                },
            }
        }
        DecisionType::End {
            action:
                Identified {
                    data: EndActionType::Reject,
                    ..
                },
        } if segregated => {
            Conclusion::Failed {
                error: format!(
                    "Controller {controller:?} rejected the invocation in decision {}.",
                    decision.id
                ),
                log:   None,
            }
        }
        DecisionType::End {
            action:
                Identified {
                    data: EndActionType::Reject,
                    reasoning,
                    ..
                },
        } => {
            Conclusion::Failed {
                error: format!(
                    "Controller {controller:?} rejected the invocation in decision {}: {reasoning}",
                    decision.id
                ),
                log:   None,
            }
        }
    }
}

/// Resolves to the cancel action that cancelled the task
/// once `stop` says so. Never resolves for a task that
/// cannot be cancelled, or was not before whoever could
/// have cancelled it went away.
async fn asked_to_stop(
    mut stop: Option<StopAsked>
) -> Uuid {
    let by = match &mut stop {
        Some(stop) => {
            stop.wait_for(Option::is_some)
                .await
                .ok()
                .and_then(|by| *by)
        }
        None => None,
    };
    match by {
        Some(by) => by,
        None => std::future::pending().await,
    }
}

/// Gives the decision and each of its actions a fresh id.
/// Every id on a task comes from the runner, so no two
/// actions share one.
fn identify(
    decision: Reasoned<DecisionType>
) -> Identified<RecordedDecisionType> {
    let data = match decision.data {
        DecisionType::Continue {
            sequential,
            actions,
        } => {
            DecisionType::Continue {
                sequential,
                actions: actions
                    .into_iter()
                    .map(Reasoned::identify)
                    .collect(),
            }
        }
        DecisionType::End {
            action,
        } => {
            DecisionType::End {
                action: action.identify(),
            }
        }
    };
    Reasoned {
        data,
        reasoning: decision.reasoning,
    }
    .identify()
}

/// Why a task stopped before its controllers ended it.
enum Stopped {
    PreActionFailed {
        id:    Uuid,
        error: String,
    },
    Unavailable(Vec<(String, ControllerError)>),
    Cancelled {
        by: Uuid,
    },
}

/// Lets one action report its progress into the log of the
/// task it runs on.
struct Reporter {
    running:   Arc<RunningTask>,
    action_id: Uuid,
}

impl ErasedProgress for Reporter {
    fn report(
        &self,
        progress: ToolValue,
    ) {
        self.running
            .progress(self.action_id, Some(progress));
    }

    fn running(&self) {
        self.running.progress(self.action_id, None);
    }
}

#[derive(Debug)]
pub enum RunError {
    /// The task could not run on this runner, so nothing
    /// ran.
    Invalid(Invalid),
    /// The pre action `id` did not finish, so the
    /// controllers were never asked. `log` is what was
    /// logged during the run, post actions included.
    PreActionFailed {
        id:    Uuid,
        error: String,
        log:   Vec<LogEntry>,
    },
    /// None of the controllers could decide. `log` is what
    /// was logged during the run.
    Unavailable {
        errors: Vec<(String, ControllerError)>,
        log:    Vec<LogEntry>,
    },
    /// A controller rejected the task. `log` is what was
    /// logged during the run, post actions included: the
    /// decision that rejected it says why.
    Rejected {
        log: Vec<LogEntry>,
    },
    /// The task was a subtask, and the cancel action `by`
    /// of the task that started it cancelled it. `log` is
    /// what was logged during the run, post actions
    /// included.
    Cancelled {
        by:  Uuid,
        log: Vec<LogEntry>,
    },
}

impl RunError {
    /// What was logged during the run, if it got as far as
    /// logging anything.
    pub fn log(&self) -> &[LogEntry] {
        match self {
            RunError::PreActionFailed {
                log,
                ..
            }
            | RunError::Unavailable {
                log,
                ..
            }
            | RunError::Rejected {
                log,
            }
            | RunError::Cancelled {
                log,
                ..
            } => log,
            _ => &[],
        }
    }
}

impl fmt::Display for RunError {
    fn fmt(
        &self,
        f: &mut fmt::Formatter<'_>,
    ) -> fmt::Result {
        match self {
            RunError::Invalid(invalid) => {
                write!(f, "{invalid}")
            }
            RunError::PreActionFailed {
                id,
                error,
                ..
            } => {
                write!(
                    f,
                    "the pre action {id} did not finish: {error}"
                )
            }
            RunError::Rejected {
                ..
            } => {
                write!(f, "a controller rejected the task")
            }
            RunError::Cancelled {
                by,
                ..
            } => {
                write!(
                    f,
                    "the task was cancelled by the action {by}"
                )
            }
            RunError::Unavailable {
                errors,
                ..
            } => {
                write!(
                    f,
                    "none of the task's controllers could decide"
                )?;
                for (name, error) in errors {
                    write!(f, "; {name:?}: {error}")?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for RunError {}
