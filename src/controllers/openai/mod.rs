//! A controller that asks a model what to do through the
//! API of OpenAI, or of any server compatible with it.

pub mod api;

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, de::Error};
use serde_json::{Map, Value, json};

use crate::{
    controllers::{
        json::{JsonTools, UsesJsonTools},
        llm::{
            self,
            Cost,
            Llm,
            Reply,
            Told,
            Tool,
            ToolCall,
        },
    },
    core::{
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
    },
};

/// Decides by holding one conversation with a model per
/// task, through the Chat Completions API: the model is
/// told what has happened on the task since it last
/// decided, and the tools it calls in reply are the
/// decision.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpenAiController {
    /// The model that decides, by the name the server has
    /// for it.
    pub model:       String,
    /// Where the API is reached, up to and including its
    /// version, e.g. `https://api.openai.com/v1`.
    pub base_url:    String,
    /// The environment variable the API key is read from.
    /// Leave out for a server that needs no key.
    #[serde(default)]
    pub api_key_env: Option<String>,
    /// Further fields of each request, sent to the server
    /// as they are, such as `max_completion_tokens`,
    /// `reasoning_effort` or `temperature`. Which there
    /// are is up to the server and the model. `model`,
    /// `messages`, `tools` and `stream` cannot be set
    /// here.
    #[serde(default, deserialize_with = "request_fields")]
    pub request:     Map<String, Value>,
    /// The tools the model can use, by the names they are
    /// registered under: those with a JSON view. Given by
    /// whoever sets the controller up, as the settings do
    /// not say.
    #[serde(skip)]
    #[schemars(skip)]
    pub tools:       JsonTools,
}

/// The further fields of a request, refusing those the
/// controller depends on.
fn request_fields<'de, D: Deserializer<'de>>(
    deserializer: D
) -> Result<Map<String, Value>, D::Error> {
    let fields = Map::deserialize(deserializer)?;
    match api::RESERVED
        .iter()
        .find(|name| fields.contains_key(**name))
    {
        Some(name) => {
            Err(D::Error::custom(format!(
                "`{name}` cannot be set in `request`: it is up to the controller"
            )))
        }
        None => Ok(fields),
    }
}

/// The conversation with the model about a task. Its
/// messages are kept as the JSON the API speaks: see
/// [`api::Request::messages`].
pub type Conversation = llm::Conversation<Value>;

impl UsesJsonTools for OpenAiController {
    fn with_tools(
        mut self,
        tools: JsonTools,
    ) -> Self {
        self.tools = tools;
        self
    }
}

impl Controller for OpenAiController {
    type Memory = Conversation;
    type Metadata = Cost;

    const KIND: &'static str = "openai";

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
        let mut model = self;
        llm::decide(
            &mut model,
            task,
            tools,
            &self.tools,
            system_prompt,
            decide_again,
            conversation,
        )
        .await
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

/// The settings are all that asking takes: nothing is left
/// behind by one request that another needs.
impl Llm for &OpenAiController {
    type Message = Value;

    async fn ask(
        &mut self,
        system: &str,
        tools: &[Tool],
        messages: &[Value],
    ) -> Result<Reply<Value>, ControllerError> {
        let api_key = self
            .api_key_env
            .as_deref()
            .map(llm::api_key)
            .transpose()?;
        let system =
            json!({ "role": "system", "content": system });
        let tools: Vec<api::Tool> =
            tools.iter().map(api::Tool::from).collect();
        let request = api::Request {
            model:    &self.model,
            messages: std::iter::once(&system)
                .chain(messages)
                .collect(),
            tools:    &tools,
            more:     &self.request,
        };
        let response = api::send(
            &self.base_url,
            api_key.as_deref(),
            &request,
        )
        .await
        .map_err(ControllerError::Unavailable)?;
        reply(response)
            .map_err(ControllerError::Unavailable)
    }

    /// A message for each of `told`, as the API takes the
    /// result of each call in one of its own. It has no
    /// field for whether a result is an error, which the
    /// content of each that is says.
    fn tell(
        &self,
        told: Vec<Told>,
    ) -> Vec<Value> {
        told.into_iter()
            .map(|told| {
                match told {
                    Told::Text(text) => {
                        json!({ "role": "user", "content": text })
                    }
                    Told::Result {
                        call,
                        content,
                        is_error: _,
                    } => {
                        json!({ "role": "tool", "tool_call_id": call, "content": content })
                    }
                }
            })
            .collect()
    }
}

/// What the model replied in `response`, or why that is
/// nothing to decide by.
fn reply(
    response: api::Response
) -> Result<Reply<Value>, String> {
    let api::Choice {
        mut message,
        finish_reason,
    } = response.choices.into_iter().next().ok_or_else(
        || String::from("The response has no reply."),
    )?;
    if let Some(refusal) = text(&message["refusal"]) {
        return Err(format!(
            "The model declined to decide: {refusal}"
        ));
    }
    match finish_reason.as_deref() {
        Some("length") => {
            return Err(String::from(
                "The model's reply was cut off: it reached the most tokens a reply can take, or the end of the \
                 context window.",
            ));
        }
        Some("content_filter") => {
            return Err(String::from(
                "The model's reply was withheld by the server's content filter.",
            ));
        }
        _ => {}
    }

    let said = text(&message["content"])
        .map(String::from)
        .into_iter()
        .collect();
    let calls = message
        .get_mut("tool_calls")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
        .map(call)
        .collect();
    Ok(Reply {
        model: response.model,
        usage: response
            .usage
            .map(llm::Usage::from)
            .unwrap_or_default(),
        said,
        calls,
        messages: vec![message],
    })
}

/// The text `value` holds, if it holds any.
fn text(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| !text.is_empty())
}

/// A call of a reply, read out of `sent`. Arguments that
/// are not a JSON object are wrapped in one there: a server
/// may read the arguments of every call it is sent back,
/// and would fail each later request of the conversation.
fn call(sent: &mut Value) -> ToolCall {
    let string = |value: &Value| {
        value.as_str().unwrap_or_default().to_string()
    };
    let arguments = string(&sent["function"]["arguments"]);
    let call = ToolCall::from_text(
        string(&sent["id"]),
        string(&sent["function"]["name"]),
        &arguments,
    );
    if !call.input.is_object() {
        sent["function"]["arguments"] = Value::String(
            json!({ "invalid_arguments": arguments })
                .to_string(),
        );
    }
    call
}
