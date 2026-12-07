//! A controller that asks Claude what to do.

pub mod api;
pub mod translate;
pub mod warm;

use std::{
    collections::HashSet,
    num::NonZeroU64,
    time::{Duration, Instant},
};

pub use api::{Effort, Usage};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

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
    log::LogEntry,
    outcome::OutcomeStatus,
    task::Task,
    tool::ToolDefinition,
};
use crate::{
    controllers::json::JsonTools,
    serial::log::LogEncoder,
};

/// How many replies Claude gets to make one decision,
/// before the controller gives up on it.
const ATTEMPTS: usize = 3;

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

/// The conversation with Claude about a task, and where it
/// stands.
#[derive(Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Conversation {
    /// Tells this conversation apart from others of the
    /// same task, and keys its warmer. Kept with the
    /// memory, so that it is the same across decisions.
    pub id:    Uuid,
    /// The messages so far. Only ever added to, as Claude
    /// does not take a conversation that was changed
    /// behind it.
    messages:  Vec<Value>,
    /// How many entries of the task's log Claude has been
    /// told of.
    told:      usize,
    /// The calls of Claude's last reply, which are owed
    /// results once the runner has recorded the decision
    /// it made.
    calls:     Vec<Value>,
    /// The calls of Claude's last reply with the actions
    /// the runner recorded them as, which are answered
    /// when Claude is next told where the task
    /// stands: with how each action ended, if it is done
    /// by then.
    owed:      Vec<translate::Owed>,
    /// The ids of the decisions Claude made, which are no
    /// news to it.
    decisions: HashSet<Uuid>,
    /// The actions Claude started that are not done, as
    /// far as it has been told.
    running:   HashSet<Uuid>,
    /// Every action in the log Claude has been told of:
    /// those it can cancel or wait on.
    known:     HashSet<Uuid>,
}

impl Default for Conversation {
    fn default() -> Self {
        Conversation {
            id:        Uuid::new_v4(),
            messages:  Vec::new(),
            told:      0,
            calls:     Vec::new(),
            owed:      Vec::new(),
            decisions: HashSet::new(),
            running:   HashSet::new(),
            known:     HashSet::new(),
        }
    }
}

impl Conversation {
    /// Adds a message telling Claude where the task stands
    /// now.
    fn catch_up(
        &mut self,
        task: &Task,
        tools: &JsonTools,
    ) -> Result<(), String> {
        let log = LogEncoder::new(tools, &task.log.entries);
        let entries = &task.log.entries;
        let unseen =
            &entries[self.told.min(entries.len())..];
        for entry in unseen {
            self.known.extend(entry.started());
            if let LogEntry::Outcome(outcome) = entry
                && matches!(
                    outcome.status,
                    OutcomeStatus::Done(_)
                )
            {
                self.running.remove(&outcome.action_id);
            }
        }

        let (mut content, answered) = translate::results(
            &std::mem::take(&mut self.owed),
            unseen,
            &log,
        );
        if self.messages.is_empty() {
            content.push(translate::text(
                translate::briefing(task, &log)?,
            ));
        } else if let Some(news) = translate::news(
            unseen,
            &self.decisions,
            &answered,
            &log,
        )? {
            content.push(translate::text(news));
        } else if content.is_empty() {
            content.push(translate::text(
                "Nothing has happened on the task since your last decision.",
            ));
        }
        self.told = entries.len();
        self.say("user", content);
        Ok(())
    }

    fn say(
        &mut self,
        role: &str,
        content: Vec<Value>,
    ) {
        self.messages.push(
            json!({ "role": role, "content": content }),
        );
    }

    /// Takes in the ids the runner gave Claude's last
    /// decision and its actions, which its calls are
    /// answered with.
    fn recorded(
        &mut self,
        decision: &Identified<RecordedDecisionType>,
    ) {
        self.owed = translate::owed(
            &std::mem::take(&mut self.calls),
            decision,
        );
        self.decisions.insert(decision.id);
        if let DecisionType::Continue {
            actions,
            ..
        } = &decision.data
        {
            self.running.extend(
                actions.iter().map(|action| action.id),
            );
        }
    }
}

/// What a decision cost.
#[derive(Debug, Serialize)]
pub struct Cost {
    /// The model that made the decision.
    pub model: String,
    /// The tokens billed for it, over all the replies it
    /// took, and the spend of keeping the cache warm since
    /// the last decision. If fallbacks changed the
    /// model, those pings may have been answered by
    /// another model than `model`.
    pub usage: Usage,
}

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
        let tools =
            translate::tools(task, tools, &self.tools)
                .map_err(ControllerError::InvalidTask)?;

        let system =
            translate::system(system_prompt, decide_again);

        // Task names repeat (every run has a "plan", say),
        // and `Task` has no id of its own. The conversation
        // id, a fresh UUID per conversation, is what keeps
        // two conversations apart; the name only separates
        // copies of one memory that run under different
        // tasks. Do not drop the id from the key on the
        // belief that the name is enough.
        let key = (task.name.clone(), conversation.id);
        self.warmers.stop(key.clone());

        conversation.catch_up(task, &self.tools).map_err(
            |error| {
                ControllerError::InvalidTask(format!(
                    "The task's log cannot be told to Claude: {error}"
                ))
            },
        )?;
        let mut usage =
            self.warmers.take_usage(key.clone());
        for _ in 0..ATTEMPTS {
            let request = api::Request {
                model:         &self.model,
                max_tokens:    self.max_tokens,
                system:        &system,
                messages:      &conversation.messages,
                tools:         &tools,
                output_config: api::OutputConfig {
                    effort: self.effort,
                },
                cache_control: api::CacheControl::default(),
                fallbacks:     self
                    .fallbacks
                    .then_some("default"),
            };
            let sent_at = Instant::now();
            let reply = api::send(
                &self.base_url,
                &api_key,
                &request,
            )
            .await
            .map_err(ControllerError::Unavailable)?;
            // Kept as sent, so that it can be resent to
            // keep the cache warm.
            let sent = self.keep_warm.then(|| {
                (api::Sent::of(&request), sent_at)
            });
            usage += reply.usage;

            // Error and refusal paths schedule no warmer:
            // the controller is failing, and its
            // conversation is left cold rather than pinged.
            match reply.stop_reason.as_deref() {
                Some("refusal") => {
                    let details = reply
                        .stop_details
                        .unwrap_or(Value::Null);
                    return Err(
                        ControllerError::Unavailable(
                            format!(
                                "Claude declined to decide: {details}"
                            ),
                        ),
                    );
                }
                Some("max_tokens") => {
                    return Err(
                        ControllerError::Unavailable(
                            format!(
                                "Claude's reply was cut off at max_tokens ({}).",
                                self.max_tokens
                            ),
                        ),
                    );
                }
                // Asking again would send the same
                // conversation, which is the one that does
                // not fit.
                Some("model_context_window_exceeded") => {
                    return Err(
                        ControllerError::Unavailable(
                            String::from(
                                "The conversation about the task no longer fits in the model's context window.",
                            ),
                        ),
                    );
                }
                _ => {}
            }

            let decided = translate::decision(
                &reply.content,
                &conversation.running,
                &conversation.known,
                &self.tools,
            );
            conversation.say("assistant", reply.content);
            match decided {
                Ok(decided) => {
                    conversation.calls = decided.calls;
                    match (&decided.decision.data, sent) {
                        // An ending task has no further
                        // decision to save a cache for, so
                        // the warmer is dropped. This holds
                        // for on-call controllers too:
                        // `DecideAgain` does not tell them
                        // from standing ones, so an on-call
                        // end is not kept warm.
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
                                self.warm_settings(
                                    &api_key,
                                ),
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
                        "Claude's reply was no decision; asking again with: {}",
                        json!(answer)
                    );
                    conversation.say("user", answer);
                }
            }
        }
        Err(ControllerError::Unavailable(format!(
            "Claude made no decision in {ATTEMPTS} replies."
        )))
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
