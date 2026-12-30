//! What controllers that decide through a large language
//! model share: the conversation held with it about a task,
//! and how the tools it calls become a decision.
//!
//! Knows no provider: each is reached through its [`Llm`].

mod conversation;
pub mod translate;

pub use conversation::Conversation;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

use crate::{
    controllers::json::JsonTools,
    core::{
        controller::{ControllerError, DecideAgain},
        decision::{DecisionType, Reasoned},
        task::Task,
        tool::ToolDefinition,
    },
    image::Image,
};

/// How many replies the model gets to make one decision,
/// before the controller gives up on it.
const ATTEMPTS: usize = 3;

/// A model that can be asked for one decision, in the
/// format of whoever provides it.
pub trait Llm: Send {
    /// A message in the provider's own format.
    type Message: Serialize + DeserializeOwned + Send + Sync;

    /// Sends the conversation and returns the model's
    /// reply. A refusal, a reply that was cut off and a
    /// request that got no reply are errors, as asking
    /// again would not fare any better. Arguments of a call
    /// that cannot be read are not: see
    /// [`ToolCall::input`].
    fn ask(
        &mut self,
        system: &str,
        tools: &[Tool],
        messages: &[Self::Message],
    ) -> impl Future<
        Output = Result<
            Reply<Self::Message>,
            ControllerError,
        >,
    > + Send;

    /// `told` as messages in the provider's own format: one
    /// for all of it, or several for a provider that takes
    /// each result in a message of its own.
    fn tell(
        &self,
        told: Vec<Told>,
    ) -> Vec<Self::Message>;
}

/// A tool as it is offered to a model, which each
/// provider's [`Llm`] maps to its own format.
#[derive(Debug, Clone, PartialEq)]
pub struct Tool {
    pub name:         String,
    pub description:  String,
    pub input_schema: Value,
}

/// What a model is told.
#[derive(Debug, Clone, PartialEq)]
pub enum Told {
    Text(String),
    /// A text the conversation starts with that others may
    /// start with too, word for word. A provider that has
    /// to be told what to cache is told to cache up to its
    /// end.
    Prefix(String),
    /// The result of a call the model made.
    Result {
        /// The [`ToolCall::id`] of the call.
        call:     String,
        content:  String,
        /// An image to show along with `content`.
        image:    Option<Image>,
        is_error: bool,
    },
}

/// What a model replied, in messages of `M`.
#[derive(Debug)]
pub struct Reply<M> {
    /// The model that replied, which may not be the one
    /// that was asked.
    pub model:    String,
    pub usage:    Usage,
    /// The texts of the reply, its reasoning left out.
    pub said:     Vec<String>,
    /// The calls of the reply, in the order it made them.
    pub calls:    Vec<ToolCall>,
    /// The reply as it must be sent back to the provider.
    pub messages: Vec<M>,
}

/// A call a model made of one of the tools it was offered.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    /// What the result of the call names it by. Chosen by
    /// the provider's [`Llm`], which is the only one to
    /// read anything into it: where results are matched by
    /// more than an id, such as the name of the tool, it
    /// holds that too.
    pub id:    String,
    pub name:  String,
    /// The arguments of the call. Arguments that are not
    /// valid JSON are given as a [`Value::String`] of what
    /// the model wrote, rather than failing the reply: no
    /// call takes a string, so the model is told that its
    /// input is invalid and tries again.
    pub input: Value,
}

impl ToolCall {
    /// A call whose arguments the provider gives as the
    /// text the model wrote.
    pub fn from_text(
        id: String,
        name: String,
        arguments: &str,
    ) -> Self {
        let input = serde_json::from_str(arguments)
            .unwrap_or_else(|_| {
                Value::String(arguments.to_string())
            });
        ToolCall {
            id,
            name,
            input,
        }
    }
}

/// The tokens a reply was billed for. No token is counted
/// in more than one field.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Serialize,
)]
pub struct Usage {
    /// The tokens sent that were neither read from a cache
    /// nor written to one. A provider whose count includes
    /// those has to subtract them.
    pub input_tokens:                u64,
    pub output_tokens:               u64,
    pub cache_creation_input_tokens: u64,
    pub cache_read_input_tokens:     u64,
}

impl std::ops::AddAssign for Usage {
    fn add_assign(
        &mut self,
        other: Usage,
    ) {
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cache_creation_input_tokens +=
            other.cache_creation_input_tokens;
        self.cache_read_input_tokens +=
            other.cache_read_input_tokens;
    }
}

/// What a decision cost.
#[derive(Debug, Serialize)]
pub struct Cost {
    /// The model that made the decision.
    pub model: String,
    /// The tokens billed for it, over all the replies it
    /// took, and whatever else the controller spent on the
    /// conversation since the last decision, which another
    /// model than `model` may have been billed for.
    pub usage: Usage,
}

/// The API key in the environment variable `name`.
pub fn api_key(
    name: &str
) -> Result<String, ControllerError> {
    std::env::var(name).map_err(|_| {
        ControllerError::Unavailable(format!(
            "{name} is not set."
        ))
    })
}

/// Asks `llm` for one decision on `task`: tells it what
/// happened since `conversation` last left off, and reads
/// the tools it calls in reply as the decision. A reply
/// that is no decision is answered with why, and the model
/// asked again.
pub async fn decide<L: Llm>(
    llm: &mut L,
    task: &Task,
    definitions: &[ToolDefinition],
    views: &JsonTools,
    system_prompt: Option<&str>,
    decide_again: DecideAgain,
    conversation: &mut Conversation<L::Message>,
) -> Result<(Reasoned<DecisionType>, Cost), ControllerError>
{
    let tools = translate::tools(task, definitions, views)
        .map_err(ControllerError::InvalidTask)?;
    let system =
        translate::system(system_prompt, decide_again);

    let told = conversation
        .catch_up(task, views)
        .map_err(|error| {
            ControllerError::InvalidTask(format!(
                "The task's log cannot be told to the model: {error}"
            ))
        })?;
    conversation.say(llm.tell(told));

    let mut usage = Usage::default();
    for _ in 0..ATTEMPTS {
        let reply = llm
            .ask(&system, &tools, &conversation.messages)
            .await?;
        usage += reply.usage;

        let decided = translate::decision(
            &reply.said,
            &reply.calls,
            &conversation.running,
            &conversation.known,
            views,
        );
        conversation.say(reply.messages);
        match decided {
            Ok(decided) => {
                conversation.calls = decided.calls;
                return Ok((
                    decided.decision,
                    Cost {
                        model: reply.model,
                        usage,
                    },
                ));
            }
            Err(answer) => {
                tracing::debug!(
                    "The model's reply was no decision; asking again with: {answer:?}"
                );
                conversation.say(llm.tell(answer));
            }
        }
    }
    Err(ControllerError::Unavailable(format!(
        "The model made no decision in {ATTEMPTS} replies."
    )))
}
