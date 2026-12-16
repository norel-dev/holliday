//! The Responses API, as far as the controller uses it:
//! what OpenAI and the servers compatible with it speak.
//!
//! Knows nothing of tasks or decisions: it changes when the
//! API does.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::controllers::llm::{self, http};

#[derive(Serialize)]
pub struct Request<'a> {
    pub model:        &'a str,
    pub instructions: &'a str,
    /// The conversation so far. Its items are kept as the
    /// JSON the API speaks, since what the model put out,
    /// its reasoning included, has to be sent back as it
    /// was received.
    pub input:        &'a [Value],
    pub tools:        &'a [Tool],
    /// Whether the server keeps the response. The whole
    /// conversation is sent each time, so it need not.
    pub store:        bool,
    /// Further fields of the request, none of them one of
    /// [`RESERVED`].
    #[serde(flatten)]
    pub more:         &'a Map<String, Value>,
}

/// The fields of a request that are not up to the config:
/// those of [`Request`], and `stream`, as a streamed
/// response is not read.
pub const RESERVED: [&str; 6] = [
    "model",
    "instructions",
    "input",
    "tools",
    "store",
    "stream",
];

/// A tool as the API takes it.
#[derive(Debug, Clone, Serialize)]
pub struct Tool {
    #[serde(rename = "type")]
    kind:        &'static str,
    name:        String,
    description: String,
    parameters:  Value,
    /// Whether the model is held to the schema to the
    /// letter. The API tries to unless told not to, which
    /// takes a schema without optional fields.
    strict:      bool,
}

impl From<&llm::Tool> for Tool {
    fn from(tool: &llm::Tool) -> Self {
        let llm::Tool {
            name,
            description,
            input_schema,
        } = tool.clone();
        Tool {
            kind: "function",
            name,
            description,
            parameters: input_schema,
            strict: false,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct Response {
    /// The model that answered, which may be named more
    /// precisely than the one asked.
    pub model:              String,
    /// `completed`, unless something went wrong.
    pub status:             Option<String>,
    /// Why the response is `incomplete`, if it is.
    pub incomplete_details: Option<IncompleteDetails>,
    /// Why the response `failed`, if it did.
    pub error:              Option<Value>,
    #[serde(default)]
    pub output:             Vec<Value>,
    /// `None` from a server that does not count tokens.
    pub usage:              Option<Usage>,
}

#[derive(Debug, Deserialize)]
pub struct IncompleteDetails {
    pub reason: Option<String>,
}

/// The tokens a response was billed for, as the API counts
/// them.
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Usage {
    /// All the tokens sent, those of the details included.
    input_tokens:         u64,
    output_tokens:        u64,
    input_tokens_details: Option<InputTokensDetails>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
pub struct InputTokensDetails {
    cached_tokens:      Option<u64>,
    cache_write_tokens: Option<u64>,
}

impl From<Usage> for llm::Usage {
    fn from(usage: Usage) -> Self {
        let details =
            usage.input_tokens_details.unwrap_or_default();
        let read = details.cached_tokens.unwrap_or(0);
        let written =
            details.cache_write_tokens.unwrap_or(0);
        llm::Usage {
            input_tokens:                usage
                .input_tokens
                .saturating_sub(read)
                .saturating_sub(written),
            output_tokens:               usage
                .output_tokens,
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
        "{}/responses",
        base_url.trim_end_matches('/')
    );
    let mut builder =
        reqwest::Client::new().post(url).json(request);
    if let Some(api_key) = api_key {
        builder = builder.bearer_auth(api_key);
    }
    http::send(builder, &http::RETRY_DELAYS).await
}
