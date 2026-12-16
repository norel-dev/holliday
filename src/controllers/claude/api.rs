//! The Messages API of Claude, as far as the controller
//! uses it.
//!
//! Knows nothing of tasks or decisions: it changes when the
//! API does.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::controllers::llm::{Tool, Usage, http};

const API_VERSION: &str = "2026-10-21";
const FALLBACK_BETA: &str =
    "server-side-fallback-2026-07-01";

#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    Low,
    Medium,
    #[default]
    High,
    XHigh,
    Max,
}

#[derive(Serialize)]
pub struct Request<'a> {
    pub model:         &'a str,
    pub max_tokens:    u32,
    pub system:        &'a str,
    /// Messages are kept as the JSON the API speaks, since
    /// what Claude said has to be sent back to it exactly
    /// as it was received.
    pub messages:      &'a [Value],
    pub tools:         &'a [Tool],
    pub output_config: OutputConfig,
    pub cache_control: CacheControl,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallbacks:     Option<&'static str>,
}

#[derive(Serialize)]
pub struct OutputConfig {
    pub effort: Effort,
}

/// Caches the request up to its last block, so that a
/// conversation that only grows is read from the cache up
/// to where it last ended.
#[derive(Serialize)]
pub struct CacheControl {
    #[serde(rename = "type")]
    pub kind: &'static str,
}

impl Default for CacheControl {
    fn default() -> Self {
        CacheControl {
            kind: "ephemeral",
        }
    }
}

/// How long the API keeps a cache entry after it was last
/// read or written.
pub const CACHE_TTL: Duration = Duration::from_secs(300);

/// A request as it was sent, owned so that it can be sent
/// again later.
#[derive(Debug, Clone)]
pub struct Sent {
    model:     String,
    system:    String,
    messages:  Vec<Value>,
    tools:     Vec<Tool>,
    effort:    Effort,
    fallbacks: Option<&'static str>,
}

impl Sent {
    pub fn of(request: &Request<'_>) -> Sent {
        Sent {
            model:     request.model.to_owned(),
            system:    request.system.to_owned(),
            messages:  request.messages.to_vec(),
            tools:     request.tools.to_vec(),
            effort:    request.output_config.effort,
            fallbacks: request.fallbacks,
        }
    }

    /// The request as it was sent, but with the given
    /// `max_tokens` and a fresh cache breakpoint.
    pub fn request(
        &self,
        max_tokens: u32,
    ) -> Request<'_> {
        Request {
            model: &self.model,
            max_tokens,
            system: &self.system,
            messages: &self.messages,
            tools: &self.tools,
            output_config: OutputConfig {
                effort: self.effort,
            },
            cache_control: CacheControl::default(),
            fallbacks: self.fallbacks,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct Response {
    /// The model that answered, which is not the one asked
    /// if a fallback did.
    pub model:        String,
    pub content:      Vec<Value>,
    pub stop_reason:  Option<String>,
    pub stop_details: Option<Value>,
    #[serde(default)]
    pub usage:        Usage,
}

/// Sends `request`, returning Claude's response or why
/// there is none. A request that was rate limited, or that
/// failed through no fault of its own, is sent again a few
/// times before giving up.
pub async fn send(
    base_url: &str,
    api_key: &str,
    request: &Request<'_>,
) -> Result<Response, String> {
    http::send(
        post(base_url, api_key, request),
        &http::RETRY_DELAYS,
    )
    .await
}

/// Sends `request` once, without the retries of `send`, for
/// a request that is only worth sending on time.
pub async fn send_once(
    base_url: &str,
    api_key: &str,
    request: &Request<'_>,
) -> Result<Response, String> {
    http::send(post(base_url, api_key, request), &[]).await
}

/// `request` as it is posted to the API.
fn post(
    base_url: &str,
    api_key: &str,
    request: &Request<'_>,
) -> reqwest::RequestBuilder {
    let url = format!(
        "{}/v1/messages",
        base_url.trim_end_matches('/')
    );
    let mut builder = reqwest::Client::new()
        .post(url)
        .header("x-api-key", api_key)
        .header("anthropic-version", API_VERSION)
        .json(request);
    if request.fallbacks.is_some() {
        builder =
            builder.header("anthropic-beta", FALLBACK_BETA);
    }
    builder
}
