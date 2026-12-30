//! HTTP Tool

use std::{
    collections::BTreeMap,
    num::NonZeroU64,
    pin::pin,
    time::Duration,
};

use reqwest::{
    Client,
    RequestBuilder,
    Url,
    header::{
        AUTHORIZATION,
        CONTENT_LENGTH,
        CONTENT_TYPE,
        HeaderMap,
        HeaderName,
        HeaderValue,
        LOCATION,
    },
    redirect::Policy,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::time::timeout;

use super::process::REPORT_EVERY;
use crate::{
    core::tool::{Progress, Tool},
    http::{describe, read_up_to},
};

/// Sent unless the config's headers say otherwise, as some
/// APIs refuse a request without one.
const USER_AGENT: &str =
    concat!("holliday/", env!("CARGO_PKG_VERSION"));

#[derive(
    Serialize,
    Deserialize,
    JsonSchema,
    Clone,
    Default,
    Debug,
)]
#[serde(deny_unknown_fields)]
pub struct HttpToolInput {
    #[schemars(
        description = "The params of the request, by name. The tool's description says which there are."
    )]
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub params: BTreeMap<String, String>,
    #[schemars(
        description = "The JSON body of the request, for a tool whose description says it takes one."
    )]
    #[serde(
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub body:   Option<HttpBody>,
}

// Not any JSON value, so that a body written as a string by
// mistake is refused, not sent. This is no doc comment, as
// controllers would be told it with the schema.
#[derive(
    Serialize, Deserialize, JsonSchema, Clone, Debug,
)]
#[serde(untagged)]
#[schemars(inline)]
pub enum HttpBody {
    Object(Map<String, Value>),
    List(Vec<Value>),
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct HttpToolOutput {
    /// The HTTP status of the response, which is one of
    /// success: any other fails the action.
    pub status:       u16,
    pub content_type: Option<String>,
    /// The body of the response, as it came.
    pub text:         String,
    /// Whether the body was longer than the tool gives,
    /// and was cut off.
    pub truncated:    bool,
}

#[derive(
    Serialize,
    Deserialize,
    JsonSchema,
    Clone,
    Copy,
    Default,
    Debug,
)]
#[serde(rename_all = "UPPERCASE")]
pub enum HttpMethod {
    #[default]
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

impl From<HttpMethod> for reqwest::Method {
    fn from(method: HttpMethod) -> Self {
        match method {
            HttpMethod::Get => reqwest::Method::GET,
            HttpMethod::Post => reqwest::Method::POST,
            HttpMethod::Put => reqwest::Method::PUT,
            HttpMethod::Patch => reqwest::Method::PATCH,
            HttpMethod::Delete => reqwest::Method::DELETE,
        }
    }
}

/// What a config writes to set up an endpoint.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HttpToolSettings {
    /// What calling the endpoint does, which controllers
    /// are told.
    pub description:    String,
    /// The method of the request. Defaults to `GET`.
    #[serde(default)]
    pub method:         HttpMethod,
    /// The http or https URL of the endpoint.
    pub url:            String,
    /// The params the controller may give, each with what
    /// it is, which controllers are told. They are sent in
    /// the query string.
    #[serde(default)]
    pub params:         BTreeMap<String, String>,
    /// What the JSON body of the request holds, which
    /// controllers are told, and must then give. Left out,
    /// the tool takes no body.
    #[serde(default)]
    pub body:           Option<String>,
    /// Headers sent with every request, as they are
    /// written here. Keep secrets out of them: use
    /// `api_key_env`.
    #[serde(default)]
    pub headers:        BTreeMap<String, String>,
    /// The environment variable the API key is read from.
    /// Leave out for an endpoint that needs no key.
    /// Controllers are not told the key.
    #[serde(default)]
    pub api_key_env:    Option<String>,
    /// The header the API key is sent in, as it is. Left
    /// out, it is sent as `Authorization: Bearer <key>`.
    #[serde(default)]
    pub api_key_header: Option<String>,
    /// How many seconds a request may take.
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs:   NonZeroU64,
    /// The most bytes of a response body that are read.
    #[serde(default = "default_max_bytes")]
    pub max_bytes:      usize,
}

const fn default_timeout_secs() -> NonZeroU64 {
    NonZeroU64::new(30).unwrap()
}

fn default_max_bytes() -> usize { 100_000 }

/// Calls one endpoint of an HTTP API, set up ahead of time
/// with its URL, headers and API key, so that a controller
/// gives only the params and the JSON body. A response
/// whose status is not one of success fails the action, a
/// redirect included, as none is followed. A request is
/// never sent again by itself.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(try_from = "HttpToolSettings")]
pub struct HttpTool {
    settings:       HttpToolSettings,
    #[schemars(skip)]
    url:            Url,
    #[schemars(skip)]
    headers:        HeaderMap,
    #[schemars(skip)]
    api_key_header: Option<HeaderName>,
}

impl TryFrom<HttpToolSettings> for HttpTool {
    type Error = String;

    fn try_from(
        settings: HttpToolSettings
    ) -> Result<HttpTool, String> {
        if settings.description.trim().is_empty() {
            return Err(String::from(
                "its `description` is empty, but controllers decide from it when to call the endpoint",
            ));
        }
        let url =
            Url::parse(&settings.url).map_err(|error| {
                format!("invalid `url`: {error}")
            })?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(format!(
                "`url` must be http or https, not {}",
                url.scheme()
            ));
        }
        // Sent twice, which one counts would be up to the
        // server.
        for (name, _) in url.query_pairs() {
            if settings.params.contains_key(name.as_ref()) {
                return Err(format!(
                    "the query string of `url` already sets the param {name:?}"
                ));
            }
        }

        let mut headers = HeaderMap::new();
        for (name, value) in &settings.headers {
            let value = HeaderValue::from_str(value)
                .map_err(|error| {
                    format!(
                        "invalid header {name:?}: {error}"
                    )
                })?;
            headers.insert(header_name(name)?, value);
        }
        let api_key_header = settings
            .api_key_header
            .as_deref()
            .map(header_name)
            .transpose()?;
        if api_key_header.is_some()
            && settings.api_key_env.is_none()
        {
            return Err(String::from(
                "`api_key_header` is set, but not the `api_key_env` that the key is read from",
            ));
        }
        Ok(HttpTool {
            settings,
            url,
            headers,
            api_key_header,
        })
    }
}

impl HttpTool {
    /// The URL to call, with `params` in its query string.
    fn url(
        &self,
        params: &BTreeMap<String, String>,
    ) -> Result<Url, String> {
        if let Some(name) = params.keys().find(|name| {
            !self.settings.params.contains_key(*name)
        }) {
            return Err(format!(
                "There is no param {name:?}."
            ));
        }

        let mut url = self.url.clone();
        // Asking for the pairs alone adds a `?`.
        if !params.is_empty() {
            url.query_pairs_mut().extend_pairs(params);
        }
        Ok(url)
    }

    /// The headers to send, the API key's included.
    fn headers(&self) -> Result<HeaderMap, String> {
        let mut headers = self.headers.clone();
        if let Some(env) = &self.settings.api_key_env {
            let key = std::env::var(env).map_err(|_| {
                format!("{env} is not set.")
            })?;
            let (name, value) = match &self.api_key_header {
                Some(name) => (name.clone(), key),
                None => {
                    (AUTHORIZATION, format!("Bearer {key}"))
                }
            };
            let mut value = HeaderValue::from_str(&value)
                .map_err(|_| {
                    format!(
                        "The key in {env} cannot be sent in a header."
                    )
                })?;
            value.set_sensitive(true);
            headers.insert(name, value);
        }
        Ok(headers)
    }

    /// Sends the request, and reads what the endpoint
    /// answers.
    async fn answer(
        &self,
        request: RequestBuilder,
    ) -> Result<HttpToolOutput, String> {
        let response =
            request.send().await.map_err(|error| {
                format!(
                    "The request failed: {}",
                    describe(error)
                )
            })?;

        let status = response.status();
        let header = |name| {
            response
                .headers()
                .get(name)
                .and_then(|value| value.to_str().ok())
                .map(str::to_string)
        };
        let content_type = header(CONTENT_TYPE);
        let location = header(LOCATION);
        let (body, truncated) =
            read_up_to(response, self.settings.max_bytes)
                .await
                .map_err(|error| {
                    format!(
                        "The endpoint answered {status}, but its response could not be read: {}",
                        describe(error)
                    )
                })?;
        let text =
            String::from_utf8_lossy(&body).into_owned();
        if !status.is_success() {
            let mut error =
                format!("The endpoint answered {status}");
            if let Some(location) = location {
                error.push_str(&format!(
                    ", a redirect to {location}, which is not followed"
                ));
            }
            if !text.is_empty() {
                error.push_str(&format!(": {text}"));
            }
            if truncated {
                error.push_str(" (cut off)");
            }
            return Err(error);
        }
        Ok(HttpToolOutput {
            status: status.as_u16(),
            content_type,
            text,
            truncated,
        })
    }
}

impl Tool for HttpTool {
    type Input = HttpToolInput;
    type Output = HttpToolOutput;
    type Progress = ();

    const KIND: &'static str = "http";

    fn description(&self) -> String {
        let mut description =
            self.settings.description.trim().to_string();
        if self.settings.params.is_empty() {
            description.push_str("\n\nIt takes no params.");
        } else {
            description.push_str(
                "\n\nIts `params`, each optional:",
            );
            for (name, what) in &self.settings.params {
                description.push_str(&format!(
                    "\n- `{name}`: {what}"
                ));
            }
        }
        match &self.settings.body {
            Some(body) => {
                description.push_str(&format!(
                    "\n\nIts JSON `body` (required): {body}"
                ))
            }
            None => {
                description
                    .push_str("\n\nIt takes no `body`.")
            }
        }
        description
    }

    async fn execute(
        &self,
        input: &HttpToolInput,
        progress: &dyn Progress<()>,
    ) -> Result<HttpToolOutput, String> {
        match (&self.settings.body, &input.body) {
            (None, Some(_)) => {
                return Err(String::from(
                    "This tool takes no `body`.",
                ));
            }
            (Some(_), None) => {
                return Err(String::from(
                    "This tool must be given a `body`.",
                ));
            }
            _ => {}
        }
        let url = self.url(&input.params)?;
        let headers = self.headers()?;

        // A redirect is not followed, as it could take the
        // API key to another host.
        let client = Client::builder()
            .user_agent(USER_AGENT)
            .redirect(Policy::none())
            .timeout(Duration::from_secs(
                self.settings.timeout_secs.get(),
            ))
            .build()
            .map_err(|error| {
                format!(
                    "The request could not be set up: {}",
                    describe(error)
                )
            })?;
        let mut request = client
            .request(self.settings.method.into(), url)
            .headers(headers);
        if let Some(body) = &input.body {
            request = request.json(body);
        } else if matches!(
            self.settings.method,
            HttpMethod::Post
                | HttpMethod::Put
                | HttpMethod::Patch
        ) {
            // Some servers refuse these without a length,
            // which is not sent by itself for no body.
            request = request.header(CONTENT_LENGTH, 0);
        }

        // Only a call that takes a while says so, as that
        // may have its controller asked to decide again.
        let mut answer = pin!(self.answer(request));
        match timeout(REPORT_EVERY, &mut answer).await {
            Ok(answered) => answered,
            Err(_) => {
                progress.running();
                answer.await
            }
        }
    }
}

fn header_name(name: &str) -> Result<HeaderName, String> {
    HeaderName::from_bytes(name.as_bytes()).map_err(
        |error| format!("invalid header {name:?}: {error}"),
    )
}
