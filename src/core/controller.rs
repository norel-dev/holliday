//! The controller traits: how a controller decides.

use std::fmt;

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

use crate::core::{
    decision::{
        DecisionType,
        Identified,
        Reasoned,
        RecordedDecisionType,
    },
    outcome::OutcomeStatus,
    task::Task,
    tool::ToolDefinition,
};

/// When a standing controller that did not end its part is
/// asked to decide on the task again, once the waits of its
/// last decision are over. Either way it is asked at once
/// if no action on the task is running, as no outcome is to
/// come, and it is shown every outcome when it is asked,
/// progress included.
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    Deserialize,
    Serialize,
    JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum DecideAgain {
    /// Once there is an outcome on the task it has not
    /// seen: an action made progress or is done.
    #[default]
    OnOutcome,
    /// Once an action on the task is done that it has not
    /// seen done. An action that only made progress does
    /// not have it asked again; a wait until progress on
    /// that action does, as the wait is then done.
    OnceSettled,
}

impl DecideAgain {
    /// Whether an outcome of `status`, which the controller
    /// has not seen, has it asked to decide again.
    pub fn is_asked_by(
        self,
        status: &OutcomeStatus,
    ) -> bool {
        match self {
            DecideAgain::OnOutcome => true,
            DecideAgain::OnceSettled => {
                matches!(status, OutcomeStatus::Done(_))
            }
        }
    }
}

#[derive(Debug)]
pub enum ControllerError {
    Unavailable(String),
    InvalidTask(String),
    /// The controller's memory or metadata could not be
    /// turned into or out of JSON.
    Json(String),
    /// The controller decided on something the runner
    /// cannot carry out, such as a cancel of an action that
    /// is not on the task. It was not logged.
    InvalidDecision(String),
}

impl fmt::Display for ControllerError {
    fn fmt(
        &self,
        f: &mut fmt::Formatter<'_>,
    ) -> fmt::Result {
        match self {
            ControllerError::Unavailable(why) => {
                write!(
                    f,
                    "the controller is unavailable: {why}"
                )
            }
            ControllerError::InvalidTask(why) => {
                write!(
                    f,
                    "the controller cannot decide on the task: {why}"
                )
            }
            ControllerError::Json(why) => {
                write!(
                    f,
                    "the controller's memory or metadata is not valid JSON: {why}"
                )
            }
            ControllerError::InvalidDecision(why) => {
                write!(
                    f,
                    "the controller's decision cannot be carried out: {why}"
                )
            }
        }
    }
}

impl std::error::Error for ControllerError {}

/// The controller trait defines how a controller decides.
///
/// A controller does not know its own name: it is
/// registered under one, and the same kind of controller
/// registered twice under different names is two
/// controllers.
pub trait Controller: Send + Sync {
    /// What this kind of controller is called in a config's
    /// `type`.
    const KIND: &'static str;

    /// What the controller remembers about a task between
    /// its decisions, apart from the task's log. `()` for a
    /// controller that remembers nothing.
    type Memory: DeserializeOwned
        + Serialize
        + Default
        + Send;

    /// What the controller has to say about a decision
    /// besides the decision itself, such as what it cost.
    /// `()` for a controller with nothing to say.
    type Metadata: Serialize;

    /// Decides what happens next on `task`. `tools` are the
    /// tools the task allows, which are the only ones a
    /// decision can run. `system_prompt` is what the config
    /// says to tell the controller, on top of whatever it
    /// tells itself, such as the system prompt of a model.
    /// `decide_again` is when the runner asks it again,
    /// should it be standing and not end its part, so that
    /// it knows when to wait. `memory` starts out as the
    /// default and is handed back on every later decision
    /// the controller makes on the same task; changes made
    /// by a decision that fails are not kept.
    fn decide(
        &self,
        task: &Task,
        tools: &[ToolDefinition],
        system_prompt: Option<&str>,
        decide_again: DecideAgain,
        memory: &mut Self::Memory,
    ) -> impl Future<
        Output = Result<
            (Reasoned<DecisionType>, Self::Metadata),
            ControllerError,
        >,
    > + Send;

    /// Whether the controller can use the tool registered
    /// as `tool`: whether it has a way to call it and read
    /// what it returns. A task only allows a controller
    /// tools it can use, which is checked before it runs.
    fn can_use(
        &self,
        tool: &str,
    ) -> bool;

    /// Tells the controller how the runner recorded the
    /// decision it just made on the task: with the ids it
    /// gave the decision and its actions, which later
    /// decisions refer to them by. Called before the
    /// controller is next asked to decide on the task,
    /// unless the task was cancelled meanwhile and the
    /// decision not recorded. A controller that does not
    /// keep track of ids leaves it as it is.
    fn recorded(
        &self,
        _decision: &Identified<RecordedDecisionType>,
        _memory: &mut Self::Memory,
    ) {
    }
}

/// Blanket trait for controllers whose memory and
/// metadata are compatible with JSON
#[async_trait]
pub trait JsonController: Send + Sync {
    /// As `Controller::decide`, returning the decision and
    /// its metadata. `memory` is null for a controller that
    /// has not decided on the task yet.
    async fn decide(
        &self,
        task: &Task,
        tools: &[ToolDefinition],
        system_prompt: Option<&str>,
        decide_again: DecideAgain,
        memory: &mut Value,
    ) -> Result<
        (Reasoned<DecisionType>, Value),
        ControllerError,
    >;

    /// As `Controller::recorded`.
    fn recorded(
        &self,
        decision: &Identified<RecordedDecisionType>,
        memory: &mut Value,
    ) -> Result<(), ControllerError>;

    /// As `Controller::can_use`.
    fn can_use(
        &self,
        tool: &str,
    ) -> bool;
}

/// The controller's memory, read out of JSON: the default
/// for a controller that has not decided on the task yet.
fn remembered<C: Controller>(
    memory: &Value
) -> Result<C::Memory, ControllerError> {
    match memory {
        Value::Null => Ok(C::Memory::default()),
        memory => {
            C::Memory::deserialize(memory).map_err(json)
        }
    }
}

fn json(error: serde_json::Error) -> ControllerError {
    ControllerError::Json(error.to_string())
}

#[async_trait]
impl<C: Controller> JsonController for C {
    async fn decide(
        &self,
        task: &Task,
        tools: &[ToolDefinition],
        system_prompt: Option<&str>,
        decide_again: DecideAgain,
        memory: &mut Value,
    ) -> Result<
        (Reasoned<DecisionType>, Value),
        ControllerError,
    > {
        // `memory` is only written once the decision is
        // made, so that a decision that fails leaves it as
        // it was.
        let mut remembered = remembered::<C>(memory)?;
        let (decision, metadata) = Controller::decide(
            self,
            task,
            tools,
            system_prompt,
            decide_again,
            &mut remembered,
        )
        .await?;
        let metadata =
            serde_json::to_value(metadata).map_err(json)?;
        *memory = serde_json::to_value(remembered)
            .map_err(json)?;
        Ok((decision, metadata))
    }

    fn recorded(
        &self,
        decision: &Identified<RecordedDecisionType>,
        memory: &mut Value,
    ) -> Result<(), ControllerError> {
        let mut remembered = remembered::<C>(memory)?;
        Controller::recorded(
            self,
            decision,
            &mut remembered,
        );
        *memory = serde_json::to_value(remembered)
            .map_err(json)?;
        Ok(())
    }

    fn can_use(
        &self,
        tool: &str,
    ) -> bool {
        Controller::can_use(self, tool)
    }
}
