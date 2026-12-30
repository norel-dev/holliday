//! Claude as the model of one decision: what it is told and
//! replies, in the content blocks of its API.

use std::time::Instant;

use serde_json::{Value, json};

use super::{ClaudeController, api};
use crate::{
    controllers::llm::{Llm, Reply, Told, Tool, ToolCall},
    core::controller::ControllerError,
    image::Image,
};

/// What asking Claude for one decision takes and leaves
/// behind, which the controller cannot hold: it decides on
/// many tasks at once.
pub(super) struct Session<'a> {
    controller:         &'a ClaudeController,
    pub(super) api_key: String,
    /// The last request Claude replied to and when it was
    /// sent, so that it can be resent to keep the cache
    /// warm. `None` if the cache is not to be.
    pub(super) sent:    Option<(api::Sent, Instant)>,
}

impl<'a> Session<'a> {
    pub(super) fn new(
        controller: &'a ClaudeController,
        api_key: String,
    ) -> Self {
        Session {
            controller,
            api_key,
            sent: None,
        }
    }
}

impl Llm for Session<'_> {
    type Message = Value;

    async fn ask(
        &mut self,
        system: &str,
        tools: &[Tool],
        messages: &[Value],
    ) -> Result<Reply<Value>, ControllerError> {
        let ClaudeController {
            model,
            max_tokens,
            effort,
            fallbacks,
            base_url,
            keep_warm,
            ..
        } = self.controller;
        let tools: Vec<api::Tool> =
            tools.iter().map(api::Tool::from).collect();
        let request = api::Request {
            model,
            max_tokens: *max_tokens,
            system,
            messages,
            tools: &tools,
            output_config: api::OutputConfig {
                effort: *effort,
            },
            cache_control: api::CacheControl::default(),
            fallbacks: fallbacks.then_some("default"),
        };
        let sent_at = Instant::now();
        let response =
            api::send(base_url, &self.api_key, &request)
                .await
                .map_err(ControllerError::Unavailable)?;
        self.sent = keep_warm
            .then(|| (api::Sent::of(&request), sent_at));

        match response.stop_reason.as_deref() {
            Some("refusal") => {
                let details = response
                    .stop_details
                    .unwrap_or(Value::Null);
                Err(ControllerError::Unavailable(format!(
                    "Claude declined to decide: {details}"
                )))
            }
            Some("max_tokens") => {
                Err(ControllerError::Unavailable(format!(
                    "Claude's reply was cut off at max_tokens ({max_tokens})."
                )))
            }
            // Asking again would send the same
            // conversation, which is the one that does not
            // fit.
            Some("model_context_window_exceeded") => {
                Err(ControllerError::Unavailable(
                    String::from(
                        "The conversation about the task no longer fits in the model's context window.",
                    ),
                ))
            }
            _ => Ok(reply(response)),
        }
    }

    /// One message for all of `told`: Claude wants the
    /// results of all the calls of a reply in the message
    /// that follows it.
    fn tell(
        &self,
        told: Vec<Told>,
    ) -> Vec<Value> {
        let content: Vec<Value> =
            told.into_iter().map(block).collect();
        vec![json!({ "role": "user", "content": content })]
    }
}

/// `told` as a content block.
fn block(told: Told) -> Value {
    match told {
        Told::Text(text) => {
            json!({ "type": "text", "text": text })
        }
        // A breakpoint of its own, as that of the request
        // is at its end, which conversations that only
        // start alike do not share.
        Told::Prefix(text) => {
            json!({ "type": "text", "text": text, "cache_control": api::CacheControl::default() })
        }
        Told::Result {
            call,
            content,
            image,
            is_error,
        } => {
            let content = match image {
                None => Value::String(content),
                Some(Image {
                    media_type,
                    data,
                }) => {
                    json!([
                        { "type": "text", "text": content },
                        { "type": "image", "source": { "type": "base64", "media_type": media_type, "data": data } },
                    ])
                }
            };
            json!({ "type": "tool_result", "tool_use_id": call, "content": content, "is_error": is_error })
        }
    }
}

/// The texts and calls among the content blocks of
/// `response`, next to all of its blocks as they were
/// received.
fn reply(response: api::Response) -> Reply<Value> {
    let blocks = |kind: &'static str| {
        response
            .content
            .iter()
            .filter(move |block| block["type"] == kind)
    };
    let string = |value: &Value| {
        value.as_str().unwrap_or_default().to_string()
    };
    let said = blocks("text")
        .filter_map(|block| block["text"].as_str())
        .map(String::from)
        .collect();
    let calls = blocks("tool_use")
        .map(|block| {
            ToolCall {
                id:    string(&block["id"]),
                name:  string(&block["name"]),
                input: block["input"].clone(),
            }
        })
        .collect();
    Reply {
        model: response.model,
        usage: response.usage.into(),
        said,
        calls,
        messages: vec![
            json!({ "role": "assistant", "content": response.content }),
        ],
    }
}
