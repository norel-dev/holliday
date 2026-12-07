//! The actions a controller can decide on, and those a
//! task runs before and after its controllers.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use strum::EnumDiscriminants;
use uuid::Uuid;

use crate::core::{
    task::{Participant, TaskSettings},
    tool::ToolValue,
};

/// An action a controller can decide on, or a task run
/// before or after its controllers.
///
/// It is only ever built by someone who knows the types of
/// the tool it runs, if any (a controller, through its own
/// view of the tool, or the config), so it cannot be
/// read from any one format.
#[derive(Debug, Clone, EnumDiscriminants)]
#[strum_discriminants(name(ContinueActionTypeKind))]
#[strum_discriminants(derive(
    Hash,
    Serialize,
    Deserialize,
    JsonSchema
))]
#[strum_discriminants(schemars(
    description = "A kind of action that a controller may take, or a pre or post action be."
))]
pub enum ContinueActionType {
    Tool {
        tool:  String,
        input: ToolValue,
    },
    Task {
        name:        String,
        goal:        String,
        settings:    TaskSettings,
        pre:         Vec<PreAction>,
        post:        Vec<PostAction>,
        controllers: Option<Vec<Participant>>,
    },
    Cancel {
        action_id: Uuid,
    },
    Wait {
        action_ids:   Vec<Uuid>,
        until:        WaitUntil,
        controllers:  Vec<String>,
        timeout_secs: Option<u64>,
    },
    Message {
        message:   String,
        reference: Option<Uuid>,
    },
    Invoke {
        controller: String,
    },
}

impl ContinueActionType {
    pub fn is_shared(&self) -> bool {
        matches!(self, ContinueActionType::Message { .. })
    }
}

impl ContinueActionTypeKind {
    pub fn can_be_fixed(self) -> bool {
        matches!(
            self,
            Self::Tool | Self::Task | Self::Message
        )
    }
}

#[derive(Debug, Clone)]
pub struct PreAction {
    pub action:   ContinueActionType,
    pub optional: bool,
}

#[derive(Debug, Clone)]
pub struct PostAction {
    pub action: ContinueActionType,
    pub when:   Option<Vec<Ending>>,
}

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Deserialize,
    Serialize,
    JsonSchema,
)]
pub enum Ending {
    Completed,
    Rejected,
    PreActionFailed,
    Unavailable,
    Cancelled,
}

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
pub enum WaitUntil {
    Progress,
    #[default]
    Done,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub enum EndActionType {
    Complete,
    Reject,
}
