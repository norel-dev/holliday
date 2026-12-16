//! The Chat Completions API, as far as the controller uses
//! it: what OpenAI and the servers compatible with it
//! speak.
//!
//! Knows nothing of tasks or decisions: it changes when the
//! API does.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::controllers::llm::{self, http};

#[derive(Serialize)]
pub struct Request<'a> {
    pub model:    &'a str,
    /// The system message, then the conversation. Messages
    /// are kept as the JSON the API speaks, since servers
    /// add fields of their own to a reply, which some want
    /// back.
    pub messages: Vec<&'a Value>,
    pub tools:    &'a [Tool],
    /// Further fields of the request, none of them one of
    /// [`RESERVED`].
    #[serde(flatten)]
    pub more:     &'a Map<String, Value>,
}

/// The fields of a request that are not up to the config:
/// those of [`Request`], and `stream`, as a streamed
/// response is not read.
pub const RESERVED: [&str; 4] =
    ["model", "messages", "tools", "stream"];

/// A tool as the API takes it.
#[derive(Debug, Clone, Serialize)]
pub struct Tool {
    #[serde(rename = "type")]
    kind:     &'static str,
    function: Function,
}

#[derive(Debug, Clone, Serialize)]
pub struct Function {
    name:        String,
    description: String,
    parameters:  Value,
}

impl From<&llm::Tool> for Tool {
    fn from(tool: &llm::Tool) -> Self {
        let llm::Tool {
            name,
            description,
            input_schema,
        } = tool.clone();
        Tool {
            kind:     "function",
            function: Function {
                name,
                description,
                parameters: input_schema,
            },
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct Response {
    /// The model that answered, which may be named more
    /// precisely than the one asked.
    pub model:   String,
    pub choices: Vec<Choice>,
    /// `None` from a server that does not count tokens.
    pub usage:   Option<Usage>,
}

#[derive(Debug, Deserialize)]
pub struct Choice {
    pub message:       Value,
    pub finish_reason: Option<String>,
}

/// The tokens a response was billed for, as the API counts
/// them.
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Usage {
    /// All the tokens sent, those of the details included.
    prompt_tokens:         u64,
    completion_tokens:     u64,
    prompt_tokens_details: Option<PromptTokensDetails>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
pub struct PromptTokensDetails {
    cached_tokens:      Option<u64>,
    cache_write_tokens: Option<u64>,
}

impl From<Usage> for llm::Usage {
    fn from(usage: Usage) -> Self {
        let details =
            usage.prompt_tokens_details.unwrap_or_default();
        let read = details.cached_tokens.unwrap_or(0);
        let written =
            details.cache_write_tokens.unwrap_or(0);
        llm::Usage {
            input_tokens:                usage
                .prompt_tokens
                .saturating_sub(read)
                .saturating_sub(written),
            output_tokens:               usage
                .completion_tokens,
            cache_creation_input_tokens: written,
            cache_read_input_tokens:     read,
        }
    }
}

/// Sends `request`, returning the response or why there is
/// none. `api_key` is left out for a server that needs
/// none. A request that was rate limited, or that failed
/// through no fault of its own, is sent again a few times
/// before giving up.
pub async fn send(
    base_url: &str,
    api_key: Option<&str>,
    request: &Request<'_>,
) -> Result<Response, String> {
    let url = format!(
        "{}/chat/completions",
        base_url.trim_end_matches('/')
    );
    let mut builder =
        reqwest::Client::new().post(url).json(request);
    if let Some(api_key) = api_key {
        builder = builder.bearer_auth(api_key);
    }
    http::send(builder, &http::RETRY_DELAYS).await
}
