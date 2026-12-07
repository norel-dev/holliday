//! A controller as the runner holds it: with what the
//! config says of it.

use serde_json::Value;

use crate::core::{
    controller::{
        ControllerError,
        DecideAgain,
        JsonController,
    },
    decision::{
        DecisionType,
        Identified,
        Reasoned,
        RecordedDecisionType,
    },
    task::Task,
    tool::ToolDefinition,
};

/// A controller as it is set up to decide: the controller
/// itself, and what the config says of it whatever its
/// kind. That holds on every task it takes part in,
/// subtasks included.
pub struct ConfiguredController {
    pub controller:    Box<dyn JsonController>,
    /// Handed to the controller on every decision.
    pub system_prompt: Option<String>,
    /// When the runner asks it again on a task it stands
    /// on.
    pub decide_again:  DecideAgain,
}

impl ConfiguredController {
    /// A controller set up without a system prompt, asked
    /// again on every outcome.
    pub fn new(
        controller: Box<dyn JsonController>
    ) -> Self {
        ConfiguredController {
            controller,
            system_prompt: None,
            decide_again: DecideAgain::default(),
        }
    }

    /// As `JsonController::decide`, with what it was set up
    /// with.
    pub async fn decide(
        &self,
        task: &Task,
        tools: &[ToolDefinition],
        memory: &mut Value,
    ) -> Result<
        (Reasoned<DecisionType>, Value),
        ControllerError,
    > {
        self.controller
            .decide(
                task,
                tools,
                self.system_prompt.as_deref(),
                self.decide_again,
                memory,
            )
            .await
    }

    /// As `JsonController::recorded`.
    pub fn recorded(
        &self,
        decision: &Identified<RecordedDecisionType>,
        memory: &mut Value,
    ) -> Result<(), ControllerError> {
        self.controller.recorded(decision, memory)
    }
}
