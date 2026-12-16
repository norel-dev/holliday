//! A controller that asks Claude what to do.

pub mod api;
mod session;
pub mod warm;

use std::{num::NonZeroU64, time::Duration};

pub use api::Effort;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use session::Session;
use uuid::Uuid;

pub use crate::controllers::llm::{Cost, Usage};
use crate::controllers::{json::JsonTools, llm};
use crate::core::{
    controller::{
        Controller,
        ControllerError,
        DecideAgain,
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

/// Decides by holding one conversation with Claude per
/// task: Claude is told what has happened on the task since
/// it last decided, and the tools it calls in reply are the
/// decision.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClaudeController {
    /// The Claude model that decides, by its id.
    #[serde(default = "default_model")]
    pub model:                   String,
    /// The most tokens one reply can take, thinking
    /// included.
    #[serde(default = "default_max_tokens")]
    pub max_tokens:              u32,
    /// How much effort Claude spends on each decision.
    #[serde(default)]
    pub effort:                  Effort,
    /// Whether a request the model declines is handed to
    /// another model. Not every model can do so; turn it
    /// off for one that rejects it.
    #[serde(default = "default_fallbacks")]
    pub fallbacks:               bool,
    /// The environment variable the API key is read from.
    #[serde(default = "default_api_key_env")]
    pub api_key_env:             String,
    /// Where the Claude API is reached.
    #[serde(default = "default_base_url")]
    pub base_url:                String,
    /// Whether an idle conversation's prompt cache is kept
    /// warm. While the task waits on something else, the
    /// conversation's last request is resent with
    /// `max_tokens` of 0, so that the cache it was read
    /// from does not expire. Each such ping is billed as a
    /// cache read, and its cost is added to the
    /// usage of the next decision.
    #[serde(default = "default_keep_warm")]
    pub keep_warm:               bool,
    /// How many seconds before the prompt cache expires
    /// each ping is sent. The cache expires 5 minutes
    /// after its last use, so this margin is measured
    /// before that expiry. Must be at least 1.
    #[serde(default = "default_keep_warm_margin_secs")]
    pub keep_warm_margin_secs:   NonZeroU64,
    /// How many seconds after a decision the conversation
    /// is kept warm. Past this, pings stop and the cache
    /// is left to expire, which is cheaper for a
    /// conversation that stays idle for long.
    #[serde(default = "default_keep_warm_max_idle_secs")]
    pub keep_warm_max_idle_secs: NonZeroU64,
    /// The warmers of the conversations, each keyed by its
    /// task's name and the conversation's id.
    #[serde(skip)]
    #[schemars(skip)]
    pub warmers: warm::Warmers<(String, Uuid)>,
    /// The tools Claude can use, by the names they are
    /// registered under: those with a JSON view. Given by
    /// whoever sets the controller up, as the settings do
    /// not say.
    #[serde(skip)]
    #[schemars(skip)]
    pub tools:                   JsonTools,
}

fn default_model() -> String {
    String::from("claude-opus-5-5")
}

fn default_max_tokens() -> u32 { 16000 }

fn default_fallbacks() -> bool { true }

fn default_api_key_env() -> String {
    String::from("ANTHROPIC_API_KEY")
}

fn default_base_url() -> String {
    String::from("https://api.anthropic.com")
}

const fn default_keep_warm() -> bool { true }

const fn default_keep_warm_margin_secs() -> NonZeroU64 {
    NonZeroU64::new(60).unwrap()
}

const fn default_keep_warm_max_idle_secs() -> NonZeroU64 {
    NonZeroU64::new(1800).unwrap()
}

impl ClaudeController {
    /// The controller, able to use `tools`.
    pub fn with_tools(
        mut self,
        tools: JsonTools,
    ) -> Self {
        self.tools = tools;
        self
    }

    /// The settings of the warmer that keeps a
    /// conversation's cache warm, sent with `api_key`.
    fn warm_settings(
        &self,
        api_key: &str,
    ) -> warm::Settings {
        let margin = Duration::from_secs(
            self.keep_warm_margin_secs.get(),
        );
        warm::Settings {
            interval: api::CACHE_TTL
                .saturating_sub(margin)
                .max(Duration::from_secs(1)),
            max_idle: Duration::from_secs(
                self.keep_warm_max_idle_secs.get(),
            ),
            base_url: self.base_url.clone(),
            api_key:  api_key.to_owned(),
        }
    }
}

/// The conversation with Claude about a task. Its messages
/// are kept as the JSON the API speaks, since what Claude
/// said has to be sent back to it exactly as it was
/// received.
pub type Conversation = llm::Conversation<Value>;

impl Controller for ClaudeController {
    type Memory = Conversation;
    type Metadata = Cost;

    const KIND: &'static str = "claude";

    async fn decide(
        &self,
        task: &Task,
        tools: &[ToolDefinition],
        system_prompt: Option<&str>,
        decide_again: DecideAgain,
        conversation: &mut Conversation,
    ) -> Result<
        (Reasoned<DecisionType>, Cost),
        ControllerError,
    > {
        let api_key = std::env::var(&self.api_key_env)
            .map_err(|_| {
                ControllerError::Unavailable(format!(
                    "{} is not set.",
                    self.api_key_env
                ))
            })?;
        // Task names repeat (every run has a "plan", say),
        // and `Task` has no id of its own. The conversation
        // id, a fresh UUID per conversation, is what keeps
        // two conversations apart; the name only separates
        // copies of one memory that run under different
        // tasks. Do not drop the id from the key on the
        // belief that the name is enough.
        let key = (task.name.clone(), conversation.id);
        self.warmers.stop(key.clone());
        let warming = self.warmers.take_usage(key.clone());

        let mut session = Session::new(self, api_key);
        let (decision, mut cost) = llm::decide(
            &mut session,
            task,
            tools,
            &self.tools,
            system_prompt,
            decide_again,
            conversation,
        )
        .await?;
        cost.usage += warming;

        // A decision that failed schedules no warmer: the
        // controller is failing, and its conversation is
        // left cold rather than pinged.
        match (&decision.data, session.sent) {
            // An ending task has no further decision to
            // save a cache for, so the warmer is dropped.
            // This holds for on-call controllers too:
            // `DecideAgain` does not tell them from
            // standing ones, so an on-call end is not kept
            // warm.
            (
                DecisionType::End {
                    ..
                },
                _,
            ) => self.warmers.forget(key),
            (
                DecisionType::Continue {
                    ..
                },
                Some((sent, sent_at)),
            ) => {
                tracing::debug!(
                    "Keeping the cache of a conversation warm while it is idle"
                );
                self.warmers.start(
                    key,
                    self.warm_settings(&session.api_key),
                    sent,
                    sent_at,
                );
            }
            (
                DecisionType::Continue {
                    ..
                },
                None,
            ) => {}
        }
        Ok((decision, cost))
    }

    fn can_use(
        &self,
        tool: &str,
    ) -> bool {
        self.tools.contains_key(tool)
    }

    fn recorded(
        &self,
        decision: &Identified<RecordedDecisionType>,
        conversation: &mut Conversation,
    ) {
        conversation.recorded(decision);
    }
}
