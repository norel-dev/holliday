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
    image::Image,
};

/// Decides by holding one conversation with a model per
/// task, through the Responses API: the model is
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
    /// as they are, such as `max_output_tokens`,
    /// `reasoning` or `temperature`. Which there are is up
    /// to the server and the model. `model`,
    /// `instructions`, `input`, `tools`, `store` and
    /// `stream` cannot be set here.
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
/// messages are items in the JSON the API speaks: see
/// [`api::Request::input`].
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
        let tools: Vec<api::Tool> =
            tools.iter().map(api::Tool::from).collect();
        let request = api::Request {
            model:        &self.model,
            instructions: system,
            input:        messages,
            tools:        &tools,
            store:        false,
            more:         &self.request,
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

    /// An item for each of `told`, as the API takes the
    /// result of each call in one of its own. It has no
    /// field for whether a result is an error, which the
    /// content of each that is says. Nor does it have to be
    /// told what to cache.
    fn tell(
        &self,
        told: Vec<Told>,
    ) -> Vec<Value> {
        told.into_iter()
            .map(|told| {
                match told {
                    Told::Text(text)
                    | Told::Prefix(text) => {
                        json!({ "role": "user", "content": text })
                    }
                    Told::Result {
                        call,
                        content,
                        image,
                        is_error: _,
                    } => {
                        let content = match image {
                            None => Value::String(content),
                            Some(Image { media_type, data }) => {
                                json!([
                                    { "type": "input_text", "text": content },
                                    { "type": "input_image", "image_url": format!("data:{media_type};base64,{data}") },
                                ])
                            }
                        };
                        json!({ "type": "function_call_output", "call_id": call, "output": content })
                    }
                }
            })
            .collect()
    }
}

/// What the model replied in `response`, or why that is
/// nothing to decide by.
fn reply(
    mut response: api::Response
) -> Result<Reply<Value>, String> {
    if let Some(why) = unfinished(&response) {
        return Err(why);
    }
    if let Some(refusal) =
        parts(&response.output, "refusal").next()
    {
        return Err(format!(
            "The model declined to decide: {refusal}"
        ));
    }

    let said = parts(&response.output, "output_text")
        .map(String::from)
        .collect();
    let calls = response
        .output
        .iter_mut()
        .filter(|item| item["type"] == "function_call")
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
        messages: response.output,
    })
}

/// Why `response` is not all the model meant to reply, if
/// it is not.
fn unfinished(response: &api::Response) -> Option<String> {
    let reason = response
        .incomplete_details
        .as_ref()
        .and_then(|details| details.reason.as_deref());
    match (response.status.as_deref(), reason) {
        (None | Some("completed"), _) => None,
        (Some("incomplete"), Some("max_output_tokens")) => {
            Some(String::from(
                "The model's reply was cut off: it reached the most tokens a reply can take, or the end of the \
                 context window.",
            ))
        }
        (Some("incomplete"), Some("content_filter")) => {
            Some(String::from(
                "The model's reply was withheld by the server's content filter.",
            ))
        }
        (Some(status), reason) => {
            let error = response
                .error
                .as_ref()
                .map(Value::to_string);
            Some(format!(
                "The model's reply is {status}: {}",
                error.as_deref().or(reason).unwrap_or(
                    "the server does not say why"
                )
            ))
        }
    }
}

/// The texts of the parts of `kind` in the messages among
/// `output`. The text of a part is in the field named after
/// its kind, save for `output_text`.
fn parts<'a>(
    output: &'a [Value],
    kind: &'static str,
) -> impl Iterator<Item = &'a str> {
    let field = match kind {
        "output_text" => "text",
        kind => kind,
    };
    output
        .iter()
        .filter(|item| item["type"] == "message")
        .filter_map(|item| item["content"].as_array())
        .flatten()
        .filter(move |part| part["type"] == kind)
        .filter_map(move |part| part[field].as_str())
        .filter(|text| !text.is_empty())
}

/// The call that `item` of a reply is. Arguments that are
/// not a JSON object are wrapped in one in `item`: a server
/// may read the arguments of every call it is sent back,
/// and would fail each later request of the conversation.
fn call(item: &mut Value) -> ToolCall {
    let string = |value: &Value| {
        value.as_str().unwrap_or_default().to_string()
    };
    let arguments = string(&item["arguments"]);
    let call = ToolCall::from_text(
        string(&item["call_id"]),
        string(&item["name"]),
        &arguments,
    );
    if !call.input.is_object() {
        item["arguments"] = Value::String(
            json!({ "invalid_arguments": arguments })
                .to_string(),
        );
    }
    call
}
