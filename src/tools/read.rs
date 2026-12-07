//! Read Tool

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::root::Root;
use crate::core::tool::{Progress, Tool};

/// How many lines are read when the input does not say.
const DEFAULT_LIMIT: usize = 2000;
/// The most characters of one line that are given.
const MAX_LINE_CHARS: usize = 2000;
/// About the most bytes one read gives, whatever its limit.
const MAX_BYTES: usize = 100_000;

#[derive(
    Serialize, Deserialize, JsonSchema, Clone, Debug,
)]
#[serde(deny_unknown_fields)]
pub struct ReadToolInput {
    #[schemars(
        description = "The file to read, relative to the tool's directory."
    )]
    pub path:   String,
    #[schemars(
        description = "The line to start reading at, from 1. Defaults to the first line."
    )]
    pub offset: Option<usize>,
    #[schemars(
        description = "The most lines to read. Defaults to 2000."
    )]
    pub limit:  Option<usize>,
}

#[derive(
    Serialize,
    Deserialize,
    JsonSchema,
    Clone,
    Default,
    Debug,
)]
pub struct ReadToolOutput {
    #[schemars(
        description = "The lines read, each after its line number and a tab."
    )]
    pub content:     String,
    #[schemars(
        description = "How many lines the whole file has."
    )]
    pub total_lines: usize,
    #[schemars(
        description = "The offset to read on from, if the file has lines after the ones read."
    )]
    pub next_offset: Option<usize>,
}

/// Reads text files in its directory, giving their lines
/// with their line numbers. A path that leads outside the
/// directory, through a symlink included, is refused.
#[derive(
    Debug, Serialize, Deserialize, JsonSchema, Clone,
)]
#[serde(deny_unknown_fields)]
pub struct ReadTool {
    /// The directory files are read from.
    pub dir: Root,
}

impl Tool for ReadTool {
    type Input = ReadToolInput;
    type Output = ReadToolOutput;
    type Progress = ();

    const KIND: &'static str = "read";

    fn description(&self) -> String {
        format!(
            "Reads a text file in the directory {}, giving its lines with their line numbers. \
             Long files are read a part at a time, with `offset` and `limit`.",
            self.dir.0.display()
        )
    }

    async fn execute(
        &self,
        input: &ReadToolInput,
        _progress: &dyn Progress<()>,
    ) -> Result<ReadToolOutput, String> {
        let path = self.dir.resolve(&input.path)?;
        let bytes = tokio::fs::read(&path)
            .await
            .map_err(|error| format!("The file {:?} could not be read: {error}", input.path))?;
        let text = String::from_utf8_lossy(&bytes);

        let first = input.offset.unwrap_or(1).max(1);
        let limit = input.limit.unwrap_or(DEFAULT_LIMIT);
        let total_lines = text.lines().count();

        let mut content = String::new();
        let mut next = first;
        for line in text.lines().skip(first - 1).take(limit)
        {
            if content.len() >= MAX_BYTES {
                break;
            }
            content.push_str(&format!(
                "{next}\t{}\n",
                shortened(line)
            ));
            next += 1;
        }

        Ok(ReadToolOutput {
            content,
            total_lines,
            next_offset: (next <= total_lines)
                .then_some(next),
        })
    }
}

/// The line, cut off where it is too long to be worth
/// giving whole.
fn shortened(line: &str) -> String {
    match line.char_indices().nth(MAX_LINE_CHARS) {
        Some((end, _)) => {
            format!(
                "{} [line cut off at {MAX_LINE_CHARS} characters]",
                &line[..end]
            )
        }
        None => line.to_string(),
    }
}
