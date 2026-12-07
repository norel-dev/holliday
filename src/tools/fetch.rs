//! Fetch Tool

use std::{error::Error, time::Duration};

use reqwest::{
    Client,
    Url,
    header::CONTENT_TYPE,
    redirect::Policy,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::core::tool::{Progress, Tool};

/// How long a fetch may take.
const TIMEOUT: Duration = Duration::from_secs(30);
/// How many redirects a fetch follows.
const MAX_REDIRECTS: usize = 10;
/// How wide the text of a web page is laid out.
const PAGE_WIDTH: usize = 100;

#[derive(
    Serialize, Deserialize, JsonSchema, Clone, Debug,
)]
#[serde(deny_unknown_fields)]
pub struct FetchToolInput {
    #[schemars(
        description = "The http or https URL to fetch."
    )]
    pub url: String,
}

#[derive(
    Serialize,
    Deserialize,
    JsonSchema,
    Clone,
    Default,
    Debug,
)]
pub struct FetchToolOutput {
    #[schemars(
        description = "The HTTP status of the response."
    )]
    pub status:       u16,
    #[schemars(
        description = "The content type of the response, if it gave one."
    )]
    pub content_type: Option<String>,
    #[schemars(
        description = "The body of the response. A web page is given as its text, without its markup."
    )]
    pub text:         String,
    #[schemars(
        description = "Whether the body was longer than the tool gives, and was cut off."
    )]
    pub truncated:    bool,
}

/// Fetches a URL over http or https, from the hosts it
/// allows only, and gives a web page as its text, without
/// its markup.
#[derive(
    Debug, Serialize, Deserialize, JsonSchema, Clone,
)]
#[serde(deny_unknown_fields)]
pub struct FetchTool {
    /// The hosts that may be fetched from. A host allows
    /// its subdomains too, and `*` allows every host.
    pub allowed_hosts: Vec<String>,
    /// The most bytes of a response body that are read.
    #[serde(default = "default_max_bytes")]
    pub max_bytes:     usize,
}

fn default_max_bytes() -> usize { 100_000 }

impl Tool for FetchTool {
    type Input = FetchToolInput;
    type Output = FetchToolOutput;
    type Progress = ();

    const KIND: &'static str = "fetch";

    fn description(&self) -> String {
        format!(
            "Fetches a URL with an HTTP GET and gives the body of the response as text. Only these hosts \
             (and their subdomains) can be fetched from: {}.",
            self.allowed_hosts.join(", ")
        )
    }

    async fn execute(
        &self,
        input: &FetchToolInput,
        _progress: &dyn Progress<()>,
    ) -> Result<FetchToolOutput, String> {
        let url =
            Url::parse(&input.url).map_err(|error| {
                format!("Invalid `url`: {error}")
            })?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(format!(
                "Only http and https URLs can be fetched, not {}.",
                url.scheme()
            ));
        }
        if !allows(&self.allowed_hosts, &url) {
            return Err(format!(
                "The host of {url} is not one this tool may fetch from."
            ));
        }

        // A redirect is held to the same hosts as the URL
        // it came from.
        let hosts = self.allowed_hosts.clone();
        let redirects = Policy::custom(move |attempt| {
            if attempt.previous().len() >= MAX_REDIRECTS {
                attempt.error("too many redirects")
            } else if allows(&hosts, attempt.url()) {
                attempt.follow()
            } else {
                let refused = format!(
                    "redirected to {}, a host this tool may not fetch from",
                    attempt.url()
                );
                attempt.error(refused)
            }
        });
        let client = Client::builder()
            .redirect(redirects)
            .timeout(TIMEOUT)
            .build()
            .map_err(|error| {
                format!(
                    "The fetch could not be set up: {}",
                    chain(&error)
                )
            })?;

        let mut response =
            client.get(url.clone()).send().await.map_err(
                |error| {
                    format!(
                        "{url} could not be fetched: {}",
                        chain(&error)
                    )
                },
            )?;
        let status = response.status().as_u16();
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);

        let mut body = Vec::new();
        let mut truncated = false;
        while let Some(chunk) = response.chunk().await.map_err(|error| {
            format!("The response of {url} could not be read: {}", chain(&error))
        })? {
            body.extend_from_slice(&chunk);
            if body.len() > self.max_bytes {
                body.truncate(self.max_bytes);
                truncated = true;
                break;
            }
        }

        let is_page = content_type.as_deref().is_some_and(
            |content_type| content_type.contains("html"),
        );
        let text = match is_page.then(|| {
            html2text::from_read(
                body.as_slice(),
                PAGE_WIDTH,
            )
        }) {
            Some(Ok(text)) => text,
            // A page that cannot be laid out is given as it
            // came.
            _ => {
                String::from_utf8_lossy(&body).into_owned()
            }
        };
        Ok(FetchToolOutput {
            status,
            content_type,
            text,
            truncated,
        })
    }
}

/// Whether the host of `url` is one of `hosts`, or a
/// subdomain of one.
fn allows(
    hosts: &[String],
    url: &Url,
) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    hosts.iter().any(|allowed| {
        allowed == "*"
            || host == allowed
            || host.ends_with(&format!(".{allowed}"))
    })
}

/// The error and what caused it, as reqwest says little
/// without its causes.
fn chain(error: &dyn Error) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(error) = cause {
        text.push_str(&format!(": {error}"));
        cause = error.source();
    }
    text
}
