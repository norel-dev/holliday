//! A stand-in for the HTTP API of a model's provider.

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

/// What the stand-in answers one request with.
pub struct Answer {
    pub status:  u16,
    /// Further header lines, each ended by `\r\n`.
    pub headers: &'static str,
    pub body:    Value,
}

pub fn ok(body: Value) -> Answer {
    Answer {
        status: 200,
        headers: "",
        body,
    }
}

/// Stands in for the API: answers each request with the
/// next of `answers`, and keeps the bodies of the requests
/// it got.
pub async fn serve(
    answers: Vec<Answer>
) -> (String, Arc<Mutex<Vec<Value>>>) {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let received = requests.clone();
    let base_url = stand_in(answers, move |_, body| {
        received.lock().unwrap().push(body);
    })
    .await;
    (base_url, requests)
}

/// As [`serve`], but keeps the heads of the requests, in
/// lower case.
pub async fn serve_heads(
    answers: Vec<Answer>
) -> (String, Arc<Mutex<Vec<String>>>) {
    let heads = Arc::new(Mutex::new(Vec::new()));
    let received = heads.clone();
    let base_url = stand_in(answers, move |head, _| {
        received.lock().unwrap().push(head);
    })
    .await;
    (base_url, heads)
}

/// Answers each request with the next of `answers`, once
/// `receive` was given its head and body.
async fn stand_in(
    answers: Vec<Answer>,
    receive: impl Fn(String, Value) + Send + 'static,
) -> String {
    let listener =
        TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!(
        "http://{}",
        listener.local_addr().unwrap()
    );
    let mut answers = VecDeque::from(answers);

    tokio::spawn(async move {
        while let Ok((mut stream, _)) =
            listener.accept().await
        {
            let mut request = Vec::new();
            let (head, body) = loop {
                let mut chunk = [0; 4096];
                let read =
                    stream.read(&mut chunk).await.unwrap();
                request.extend_from_slice(&chunk[..read]);
                let Some(end) =
                    request.windows(4).position(|window| {
                        window == b"\r\n\r\n"
                    })
                else {
                    continue;
                };
                let head = String::from_utf8_lossy(
                    &request[..end],
                )
                .to_lowercase();
                let length: usize = head
                    .lines()
                    .find_map(|line| {
                        line.strip_prefix("content-length:")
                    })
                    .map(|length| {
                        length.trim().parse().unwrap()
                    })
                    .unwrap_or(0);
                if request.len() >= end + 4 + length {
                    let body = serde_json::from_slice(
                        &request[end + 4..end + 4 + length],
                    )
                    .unwrap();
                    break (head, body);
                }
            };
            receive(head, body);

            let Answer {
                status,
                headers,
                body,
            } = answers.pop_front().unwrap_or_else(|| Answer {
                status: 500,
                headers: "",
                body: json!({ "error": "the stand-in has no answer left" }),
            });
            let body = body.to_string();
            let response = format!(
                "HTTP/1.1 {status} Status\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n{headers}\r\n{body}",
                body.len()
            );
            stream
                .write_all(response.as_bytes())
                .await
                .unwrap();
        }
    });
    base_url
}
