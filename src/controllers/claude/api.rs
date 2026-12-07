//! The Messages API of Claude, as far as the controller
//! uses it.
//!
//! Knows nothing of tasks or decisions: it changes when the
//! API does.

use std::time::Duration;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

const API_VERSION: &str = "2026-10-21";
const FALLBACK_BETA: &str =
    "server-side-fallback-2026-07-01";
/// How long to wait before each retry of a request that may
/// succeed if sent again.
const RETRY_DELAYS: [Duration; 2] =
    [Duration::from_secs(2), Duration::from_secs(8)];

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

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Tool {
    pub name:         String,
    pub description:  String,
    pub input_schema: Value,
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

/// The tokens a response was billed for.
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Serialize,
    Deserialize,
)]
pub struct Usage {
    #[serde(default, deserialize_with = "null_as_zero")]
    pub input_tokens:                u64,
    #[serde(default, deserialize_with = "null_as_zero")]
    pub output_tokens:               u64,
    #[serde(default, deserialize_with = "null_as_zero")]
    pub cache_creation_input_tokens: u64,
    #[serde(default, deserialize_with = "null_as_zero")]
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

fn null_as_zero<'de, D: Deserializer<'de>>(
    deserializer: D
) -> Result<u64, D::Error> {
    Ok(Option::<u64>::deserialize(deserializer)?
        .unwrap_or(0))
}

/// The error with what caused it, which reqwest leaves out
/// of its own message.
fn describe(error: &reqwest::Error) -> String {
    let mut described = error.to_string();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        described.push_str(": ");
        described.push_str(&cause.to_string());
        source = cause.source();
    }
    described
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
    send_with_delays(
        base_url,
        api_key,
        request,
        &RETRY_DELAYS,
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
    send_with_delays(base_url, api_key, request, &[]).await
}

async fn send_with_delays(
    base_url: &str,
    api_key: &str,
    request: &Request<'_>,
    retry_delays: &[Duration],
) -> Result<Response, String> {
    let client = reqwest::Client::new();
    let url = format!(
        "{}/v1/messages",
        base_url.trim_end_matches('/')
    );

    let mut delays = retry_delays.iter().copied();
    loop {
        let mut builder = client
            .post(&url)
            .header("x-api-key", api_key)
            .header("anthropic-version", API_VERSION)
            .json(request);
        if request.fallbacks.is_some() {
            builder = builder
                .header("anthropic-beta", FALLBACK_BETA);
        }

        let (error, retry_after) = match builder
            .send()
            .await
        {
            Ok(response)
                if response.status().is_success() =>
            {
                return response.json().await.map_err(
                    |error| {
                        format!(
                            "Unreadable response: {}",
                            describe(&error)
                        )
                    },
                );
            }
            Ok(response) => {
                let status = response.status();
                let retry_after = response
                    .headers()
                    .get("retry-after")
                    .and_then(|value| {
                        value.to_str().ok()?.parse().ok()
                    })
                    .map(Duration::from_secs);
                let body = match response.text().await {
                    Ok(body) => body,
                    Err(error) => {
                        format!(
                            "(the body could not be read: {})",
                            describe(&error)
                        )
                    }
                };
                let error = format!("{status}: {body}");
                if !(status.as_u16() == 429
                    || status.is_server_error())
                {
                    return Err(error);
                }
                (error, retry_after)
            }
            // A request that could not even be built will
            // not be any better built again.
            Err(error) if error.is_builder() => {
                return Err(describe(&error));
            }
            Err(error) => (describe(&error), None),
        };

        let Some(delay) = delays.next() else {
            return Err(error);
        };
        tracing::debug!(
            "Asking Claude again after: {error}"
        );
        tokio::time::sleep(retry_after.unwrap_or(delay))
            .await;
    }
}
