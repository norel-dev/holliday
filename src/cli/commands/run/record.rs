//! Writing the run log as the run goes: a row for each
//! action as it starts and another as it ends (see
//! `holliday::serial::rows`), to a CSV file, to a webhook,
//! or to both.

use std::{
    fs::File,
    path::{Path, PathBuf},
    sync::{
        Arc,
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use chrono::Utc;
use holliday::{
    config::LogCodecs,
    controllers::llm::http,
    core::log::LogEntry,
    runner::{Observer, RunError},
    serial::rows::{Row, RowBuilder, Status},
};
use reqwest::Url;
use serde_json::Value;
use tokio::{
    sync::mpsc::{
        UnboundedReceiver,
        UnboundedSender,
        unbounded_channel,
    },
    task::JoinHandle,
};
use uuid::Uuid;

/// The environment variable with the token the webhook is
/// sent, if it is set.
const TOKEN_ENV: &str = "HOLLIDAY_WEBHOOK_TOKEN";

/// How long the webhook may take to answer a request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// How long rows not sent yet are waited for once the run
/// is over.
const LAST_ROWS_TIMEOUT: Duration = Duration::from_secs(10);

/// Where rows go. It is made before the run, so that one
/// that cannot be written to fails before anything is
/// spent.
pub(super) struct Outputs {
    csv:     Option<CsvFile>,
    webhook: Option<Webhook>,
}

impl Outputs {
    pub(super) fn open(
        csv: Option<PathBuf>,
        webhook: Option<Url>,
    ) -> Result<Self, String> {
        Ok(Outputs {
            csv:     csv
                .map(CsvFile::create)
                .transpose()?,
            webhook: webhook
                .map(Webhook::new)
                .transpose()?,
        })
    }

    /// Starts recording a run of the task `name`, given
    /// `input`, whose tool data is written by `tools`.
    /// `None` if rows go nowhere.
    pub(super) fn record(
        self,
        name: &str,
        input: Value,
        tools: LogCodecs,
    ) -> Option<Recording> {
        if self.csv.is_none() && self.webhook.is_none() {
            return None;
        }
        let mut outputs = Vec::new();
        let mut output = || {
            let (sender, rows) = unbounded_channel();
            outputs.push(sender);
            rows
        };
        let csv = self.csv.map(|file| {
            let rows = output();
            tokio::task::spawn_blocking(move || {
                file.write_all(rows)
            })
        });
        let webhook = self.webhook.map(|webhook| {
            let delivered = webhook.delivered.clone();
            let rows = output();
            (
                tokio::spawn(webhook.send_all(rows)),
                delivered,
            )
        });

        let rows =
            RowBuilder::new(name, input, tools, Utc::now());
        let mut recorded = Recorded {
            rows,
            outputs,
            count: 0,
        };
        let started = recorded.rows.run_started();
        recorded.write(started);
        Some(Recording {
            recorder: Arc::new(Recorder(Mutex::new(
                recorded,
            ))),
            csv,
            webhook,
        })
    }
}

/// A run being recorded.
pub(super) struct Recording {
    recorder: Arc<Recorder>,
    csv:      Option<JoinHandle<Result<(), String>>>,
    /// With how many rows it was sent so far.
    webhook:  Option<(JoinHandle<()>, Arc<AtomicUsize>)>,
}

impl Recording {
    /// The observer to give the runner for it.
    pub(super) fn observer(&self) -> Arc<dyn Observer> {
        self.recorder.clone()
    }

    /// Records the end of the run, and sees to it that
    /// every row is written. Rows the webhook was not sent
    /// are only told of on stderr; that the file could not
    /// be written is an error.
    pub(super) async fn finish(
        self,
        status: Status,
        error: Option<String>,
    ) -> Result<(), String> {
        let count = self.recorder.end(status, error);
        if let Some((mut sending, delivered)) = self.webhook
        {
            if tokio::time::timeout(
                LAST_ROWS_TIMEOUT,
                &mut sending,
            )
            .await
            .is_err()
            {
                sending.abort();
            }
            let lost =
                count - delivered.load(Ordering::SeqCst);
            if lost > 0 {
                eprintln!(
                    "{lost} of the {count} rows of the run log were not sent to the webhook."
                );
            }
        }
        match self.csv {
            Some(writing) => {
                writing.await.unwrap_or_else(|error| {
                    Err(format!(
                        "The run log could not be written: {error}"
                    ))
                })
            }
            None => Ok(()),
        }
    }
}

/// How a run that ended so is recorded.
pub(super) fn ending(
    ended: &Result<Vec<LogEntry>, RunError>
) -> (Status, Option<String>) {
    match ended {
        Ok(_) => (Status::Finished, None),
        Err(error) => {
            let status = match error {
                RunError::Rejected {
                    ..
                } => Status::Rejected,
                RunError::Cancelled {
                    ..
                } => Status::Cancelled,
                _ => Status::Failed,
            };
            (status, Some(error.to_string()))
        }
    }
}

/// Turns what it is told of the run into rows, and hands
/// them to the outputs, which write them on their own time.
struct Recorder(Mutex<Recorded>);

struct Recorded {
    rows:    RowBuilder<LogCodecs>,
    /// Emptied as the run ends, which is how the outputs
    /// know that no more rows are to come.
    outputs: Vec<UnboundedSender<Arc<Row>>>,
    /// How many rows there were.
    count:   usize,
}

impl Recorded {
    fn write(
        &mut self,
        row: Row,
    ) {
        self.count += 1;
        let row = Arc::new(row);
        for output in &self.outputs {
            // One that is gone has told of why itself.
            let _ = output.send(row.clone());
        }
    }
}

impl Recorder {
    /// Writes the row of the run's end, the last one. Gives
    /// back how many rows there were.
    fn end(
        &self,
        status: Status,
        error: Option<String>,
    ) -> usize {
        let mut recorded = self.0.lock().unwrap();
        let row = recorded.rows.run_ended(
            Utc::now(),
            status,
            error,
        );
        recorded.write(row);
        recorded.outputs.clear();
        recorded.count
    }
}

impl Observer for Recorder {
    fn task_started(
        &self,
        task: Uuid,
        name: &str,
        action: Option<Uuid>,
    ) {
        self.0
            .lock()
            .unwrap()
            .rows
            .task_started(task, name, action);
    }

    fn logged(
        &self,
        task: Uuid,
        entry: &LogEntry,
    ) {
        let mut recorded = self.0.lock().unwrap();
        // Read under the lock, so that rows are in order of
        // time.
        for row in
            recorded.rows.logged(Utc::now(), task, entry)
        {
            recorded.write(row);
        }
    }
}

/// A CSV file of rows, under a line that names the columns.
struct CsvFile {
    path:   PathBuf,
    writer: csv::Writer<File>,
}

impl CsvFile {
    /// Makes the file, or empties it if it exists.
    fn create(path: PathBuf) -> Result<Self, String> {
        let file = File::create(&path)
            .map_err(|error| cannot_write(&path, error))?;
        let mut file = CsvFile {
            path,
            writer: Row::csv_writer(file),
        };
        file.write(Row::COLUMNS)?;
        Ok(file)
    }

    /// Writes each row as it comes, until there are no
    /// more. It blocks meanwhile.
    fn write_all(
        mut self,
        mut rows: UnboundedReceiver<Arc<Row>>,
    ) -> Result<(), String> {
        while let Some(row) = rows.blocking_recv() {
            self.write(row.values())?;
        }
        Ok(())
    }

    /// Writes a line, at once, so that a run that is killed
    /// leaves what it did until then.
    fn write(
        &mut self,
        values: [impl AsRef<[u8]>; 17],
    ) -> Result<(), String> {
        self.writer
            .write_record(values)
            .map_err(std::io::Error::from)
            .and_then(|()| self.writer.flush())
            .map_err(|error| {
                cannot_write(&self.path, error)
            })
    }
}

fn cannot_write(
    path: &Path,
    error: std::io::Error,
) -> String {
    format!(
        "The run log cannot be written to {}: {error}",
        path.display()
    )
}

/// A URL that each row is sent to as JSON, one request
/// each.
struct Webhook {
    client:    reqwest::Client,
    url:       Url,
    token:     Option<String>,
    /// How many rows it was sent.
    delivered: Arc<AtomicUsize>,
}

impl Webhook {
    fn new(url: Url) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|error| {
                format!(
                    "The webhook cannot be used: {error}"
                )
            })?;
        Ok(Webhook {
            client,
            url,
            token: std::env::var(TOKEN_ENV).ok(),
            delivered: Arc::default(),
        })
    }

    /// Sends each row as it comes, in order, until there
    /// are no more. One that could not be sent, after a few
    /// tries, is left out, and the first is warned of.
    async fn send_all(
        self,
        mut rows: UnboundedReceiver<Arc<Row>>,
    ) {
        let mut warned = false;
        while let Some(row) = rows.recv().await {
            let mut request = self
                .client
                .post(self.url.clone())
                .json(&*row);
            if let Some(token) = &self.token {
                request = request.bearer_auth(token);
            }
            match http::deliver(
                request,
                &http::RETRY_DELAYS,
            )
            .await
            {
                Ok(_) => {
                    self.delivered
                        .fetch_add(1, Ordering::SeqCst);
                }
                Err(error) if !warned => {
                    warned = true;
                    tracing::warn!(
                        "A row of the run log could not be sent to the webhook: {error}"
                    );
                }
                Err(_) => {}
            }
        }
    }
}
