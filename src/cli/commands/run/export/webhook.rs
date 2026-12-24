use std::time::Duration;

use async_trait::async_trait;
use holliday::http;
use reqwest::Url;

use super::{Exporter, RunEvent};

const TOKEN_ENV: &str = "HOLLIDAY_WEBHOOK_TOKEN";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) struct WebhookExporter {
    client: reqwest::Client,
    url:    Url,
    token:  Option<String>,
}

impl WebhookExporter {
    pub(super) fn new(url: Url) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            // Following a redirect may drop the event and
            // still succeed.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| {
                format!(
                    "The webhook cannot be used: {error}"
                )
            })?;
        Ok(WebhookExporter {
            client,
            url,
            token: std::env::var(TOKEN_ENV).ok(),
        })
    }
}

#[async_trait]
impl Exporter for WebhookExporter {
    fn name(&self) -> String { String::from("the webhook") }

    /// A webhook that is down must not end the export.
    async fn export(
        &mut self,
        event: &RunEvent,
    ) -> Result<(), String> {
        let mut request =
            self.client.post(self.url.clone()).json(event);
        if let Some(token) = &self.token {
            request = request.bearer_auth(token);
        }
        if let Err(error) =
            http::deliver(request, &http::RETRY_DELAYS)
                .await
        {
            tracing::warn!(
                "An event of the run could not be sent to the webhook: {error}"
            );
        }
        Ok(())
    }
}
