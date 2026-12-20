//! Sends requests to the HTTP API of a model's provider.
//!
//! Knows nothing of what is in them.

use std::time::Duration;

use serde::de::DeserializeOwned;

/// How long to wait before each retry of a request that may
/// succeed if sent again.
pub const RETRY_DELAYS: [Duration; 2] =
    [Duration::from_secs(2), Duration::from_secs(8)];

/// Sends `request`, returning the response read out of JSON
/// or why there is none. It is sent again as [`deliver`]
/// says.
pub async fn send<T: DeserializeOwned>(
    request: reqwest::RequestBuilder,
    retry_delays: &[Duration],
) -> Result<T, String> {
    deliver(request, retry_delays)
        .await?
        .json()
        .await
        .map_err(|error| {
            format!(
                "Unreadable response: {}",
                describe(&error)
            )
        })
}

/// Sends `request`, returning the response if it succeeded,
/// or why it did not. A request that was rate limited,
/// or that failed through no fault of its own, is sent
/// again after each of `retry_delays` before giving up. One
/// that cannot be copied, such as one with a streamed body,
/// is sent only once.
pub async fn deliver(
    mut request: reqwest::RequestBuilder,
    retry_delays: &[Duration],
) -> Result<reqwest::Response, String> {
    let mut delays = retry_delays.iter().copied();
    loop {
        let again = request.try_clone();
        let (error, retry_after) = match request
            .send()
            .await
        {
            Ok(response)
                if response.status().is_success() =>
            {
                return Ok(response);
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
            // not be any better sent again.
            Err(error) if error.is_builder() => {
                return Err(describe(&error));
            }
            Err(error) => (describe(&error), None),
        };

        let (Some(delay), Some(again)) =
            (delays.next(), again)
        else {
            return Err(error);
        };
        tracing::debug!(
            "Sending the request again after: {error}"
        );
        tokio::time::sleep(retry_after.unwrap_or(delay))
            .await;
        request = again;
    }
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
