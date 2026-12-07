//! The serialized form of an action, and of a task's pre
//! and post actions.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{ToolData, ToolDecoder, ToolEncoder};
use crate::core::{
    action::{
        ContinueActionType,
        Ending,
        PostAction,
        PreAction,
        WaitUntil,
    },
    task::{Participant, TaskSettings},
};

/// An action, with the input of a tool it runs written as a
/// `V`. See [`ContinueActionType`].
#[derive(
    Debug, Clone, Deserialize, Serialize, JsonSchema,
)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "ContinueActionType", bound = "")]
#[serde(bound(
    serialize = "V: Serialize",
    deserialize = "V: Deserialize<'de>"
))]
pub enum ActionForm<V> {
    /// Run a tool, by the name it is registered under
    Tool {
        /// The name the tool is set up under, in
        /// `[tools]`.
        tool:  String,
        /// What the tool is given. What it takes depends
        /// on its `type`, as the description of each type
        /// says.
        #[schemars(with = "serde_json::Value")]
        input: V,
    },
    /// Run a new task
    Task {
        /// The name of the new task.
        name:        String,
        /// What the new task is for, which its controllers
        /// are told.
        goal:        String,
        /// What the new task may do: at most what the task
        /// that starts it may.
        settings:    TaskSettings,
        /// The pre actions of the new task.
        #[serde(default)]
        #[schemars(extend("default" = []))]
        pre:         Vec<PreActionForm<V>>,
        /// The post actions of the new task.
        #[serde(default)]
        #[schemars(extend("default" = []))]
        post:        Vec<PostActionForm<V>>,
        /// The controllers that take part in the new task,
        /// each one of this task's. Left out, they are
        /// this task's, standing and segregated as they
        /// are here.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none"
        )]
        controllers: Option<Vec<Participant>>,
    },
    /// Cancel a running action: a tool or a task. The
    /// action must already be on the task: one of an
    /// earlier decision, or a pre action.
    Cancel {
        action_id: Uuid,
    },
    /// Wait on actions, or on other controllers of the
    /// task, before being asked to take action again. It is
    /// over at whichever comes first: its actions are where
    /// `until` says, or one of its controllers decides.
    Wait {
        /// The actions to wait on. They must already be on
        /// the task, as for `Cancel`: a decision cannot
        /// name its own actions, which have no
        /// ids until it is recorded. A wait that names
        /// neither actions nor controllers is over at
        /// once.
        #[serde(default)]
        action_ids:   Vec<Uuid>,
        /// What the wait on `action_ids` is over at.
        #[serde(default)]
        until:        WaitUntil,
        /// Controllers of the task to wait on: the wait is
        /// over once one of them logs a decision that the
        /// controller that waits had not seen
        /// when it decided on the wait, other than the
        /// decision the wait is in. It is over too once
        /// each of them is standing and decides on
        /// the task no more. One on call decides only when
        /// it is invoked.
        #[serde(
            default,
            skip_serializing_if = "Vec::is_empty"
        )]
        controllers:  Vec<String>,
        /// The seconds after which the wait is over,
        /// whatever became of what it waits on. Left out,
        /// it waits as long as that takes, which
        /// is for ever if it waits on controllers that
        /// wait on it in turn.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none"
        )]
        timeout_secs: Option<u64>,
    },
    /// Leave a message for the task's other controllers,
    /// which they read in the log as part of the decision
    /// it is in. It finishes at once, and that outcome is
    /// what has them asked to decide again. `reference`
    /// names an action the message is about, which must
    /// already be on the task, as for `Cancel`: a message
    /// from another controller included, so that one can
    /// answer another.
    Message {
        /// What the message says.
        message:   String,
        /// The id of an action the message is about.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none"
        )]
        reference: Option<Uuid>,
    },
    /// Ask a controller of the task that is not standing
    /// for one decision on it, which is logged as its own,
    /// with this action as its invocation. The invocation
    /// is over once that decision is logged: it
    /// finishes with the ids of the decision and its
    /// actions, which run as those of any decision do. A
    /// decision that ends is the controller's answer, not
    /// the end of the task: a completion finishes the
    /// invocation, and a rejection fails it. A controller
    /// answers one invocation at a time.
    Invoke {
        /// The controller to invoke: one of the task's,
        /// that is not standing.
        controller: String,
    },
}

// The form of a [`PreAction`].
/// An action a task runs before its controllers are first
/// asked to decide.
///
/// A key it does not have is refused, so that a misspelt
/// `optional` is not left out without a word.
#[derive(
    Debug, Clone, Deserialize, Serialize, JsonSchema,
)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "PreAction", bound = "")]
#[serde(bound(
    serialize = "V: Serialize",
    deserialize = "V: Deserialize<'de>"
))]
pub struct PreActionForm<V> {
    /// What it runs: a tool, a subtask, or a message.
    #[schemars(with = "FixedAction")]
    pub action:   ActionForm<V>,
    /// Whether the task goes on if the action does not
    /// finish. The task stops at a pre action that fails,
    /// unless it is optional.
    #[serde(default)]
    pub optional: bool,
}

// The form of a [`PostAction`].
/// An action a task runs once its controllers are done with
/// it.
///
/// A key it does not have is refused, so that a misspelt
/// `when` is not left out without a word.
#[derive(
    Debug, Clone, Deserialize, Serialize, JsonSchema,
)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "PostAction", bound = "")]
#[serde(bound(
    serialize = "V: Serialize",
    deserialize = "V: Deserialize<'de>"
))]
pub struct PostActionForm<V> {
    /// What it runs: a tool, a subtask, or a message.
    #[schemars(with = "FixedAction")]
    pub action: ActionForm<V>,
    /// The endings of the task the action runs at. Left
    /// out, it runs however the task ended.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub when:   Option<Vec<Ending>>,
}

/// The schema of what a pre or post action runs: that of an
/// action, but only of the kinds that can be fixed.
struct FixedAction;

impl JsonSchema for FixedAction {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        std::borrow::Cow::Borrowed("FixedAction")
    }

    fn json_schema(
        generator: &mut schemars::SchemaGenerator
    ) -> schemars::Schema {
        use serde_json::Value;

        use crate::core::action::ContinueActionTypeKind;

        let mut schema =
            ActionForm::<Value>::json_schema(generator);
        // Each kind is one of its variants: an object whose
        // one required key is the kind.
        let can_be_fixed = |variant: &Value| {
            variant["required"]
                .as_array()
                .and_then(|keys| keys.first())
                .and_then(|kind| {
                    serde_json::from_value::<
                        ContinueActionTypeKind,
                    >(kind.clone())
                    .ok()
                })
                .is_some_and(
                    ContinueActionTypeKind::can_be_fixed,
                )
        };
        if let Some(Value::Array(variants)) =
            schema.get_mut("oneOf")
        {
            variants.retain(can_be_fixed);
        }
        schema.insert(
            "description".into(),
            "What it runs: a tool, a subtask, or a message. Never a cancel, a wait or an invoke."
                .into(),
        );
        schema
    }
}

impl<V> ActionForm<V> {
    /// The action this is, with its tool's input read
    /// through `tools`.
    pub fn decode(
        self,
        tools: &dyn ToolDecoder<V>,
    ) -> Result<ContinueActionType, String> {
        Ok(match self {
            ActionForm::Tool {
                tool,
                input,
            } => {
                let input = tools
                    .decode(&tool, ToolData::Input, input)
                    .map_err(|error| {
                        format!(
                            "The input of the tool {tool:?} is not one it takes: {error}"
                        )
                    })?;
                ContinueActionType::Tool {
                    tool,
                    input,
                }
            }
            ActionForm::Task {
                name,
                goal,
                settings,
                pre,
                post,
                controllers,
            } => {
                ContinueActionType::Task {
                    name,
                    goal,
                    settings,
                    pre: decode_pre(pre, tools)?,
                    post: decode_post(post, tools)?,
                    controllers,
                }
            }
            ActionForm::Cancel {
                action_id,
            } => {
                ContinueActionType::Cancel {
                    action_id,
                }
            }
            ActionForm::Wait {
                action_ids,
                until,
                controllers,
                timeout_secs,
            } => {
                ContinueActionType::Wait {
                    action_ids,
                    until,
                    controllers,
                    timeout_secs,
                }
            }
            ActionForm::Message {
                message,
                reference,
            } => {
                ContinueActionType::Message {
                    message,
                    reference,
                }
            }
            ActionForm::Invoke {
                controller,
            } => {
                ContinueActionType::Invoke {
                    controller,
                }
            }
        })
    }

    /// The form of `action`, with its tool's input written
    /// through `tools`.
    pub fn encode(
        action: &ContinueActionType,
        tools: &dyn ToolEncoder<V>,
    ) -> Result<Self, String> {
        Ok(match action {
            ContinueActionType::Tool {
                tool,
                input,
            } => {
                ActionForm::Tool {
                    tool:  tool.clone(),
                    input: tools.encode(
                        tool,
                        ToolData::Input,
                        input,
                    )?,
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
                ActionForm::Task {
                    name:        name.clone(),
                    goal:        goal.clone(),
                    settings:    settings.clone(),
                    pre:         pre
                        .iter()
                        .map(|pre| {
                            Ok(PreActionForm {
                                action:   Self::encode(
                                    &pre.action,
                                    tools,
                                )?,
                                optional: pre.optional,
                            })
                        })
                        .collect::<Result<_, String>>()?,
                    post:        post
                        .iter()
                        .map(|post| {
                            Ok(PostActionForm {
                                action: Self::encode(
                                    &post.action,
                                    tools,
                                )?,
                                when:   post.when.clone(),
                            })
                        })
                        .collect::<Result<_, String>>()?,
                    controllers: controllers.clone(),
                }
            }
            ContinueActionType::Cancel {
                action_id,
            } => {
                ActionForm::Cancel {
                    action_id: *action_id,
                }
            }
            ContinueActionType::Wait {
                action_ids,
                until,
                controllers,
                timeout_secs,
            } => {
                ActionForm::Wait {
                    action_ids:   action_ids.clone(),
                    until:        *until,
                    controllers:  controllers.clone(),
                    timeout_secs: *timeout_secs,
                }
            }
            ContinueActionType::Message {
                message,
                reference,
            } => {
                ActionForm::Message {
                    message:   message.clone(),
                    reference: *reference,
                }
            }
            ContinueActionType::Invoke {
                controller,
            } => {
                ActionForm::Invoke {
                    controller: controller.clone(),
                }
            }
        })
    }
}

/// The pre actions these forms are, with their tools'
/// inputs read through `tools`.
pub fn decode_pre<V>(
    pre: Vec<PreActionForm<V>>,
    tools: &dyn ToolDecoder<V>,
) -> Result<Vec<PreAction>, String> {
    pre.into_iter()
        .map(|pre| {
            Ok(PreAction {
                action:   pre.action.decode(tools)?,
                optional: pre.optional,
            })
        })
        .collect()
}

/// The post actions these forms are, with their tools'
/// inputs read through `tools`.
pub fn decode_post<V>(
    post: Vec<PostActionForm<V>>,
    tools: &dyn ToolDecoder<V>,
) -> Result<Vec<PostAction>, String> {
    post.into_iter()
        .map(|post| {
            Ok(PostAction {
                action: post.action.decode(tools)?,
                when:   post.when,
            })
        })
        .collect()
}
