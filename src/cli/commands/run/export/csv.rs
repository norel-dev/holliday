use std::path::PathBuf;

use ::csv::{Terminator, WriterBuilder};
use async_trait::async_trait;
use indexmap::IndexMap;
use serde_json::Value;

use super::{ExportFile, Exporter, RunEvent};

/// The columns that hold JSON. A string in one keeps its
/// quotes, which tell `"1"` from `1`.
const JSON_COLUMNS: [&str; 5] =
    ["input", "progress", "output", "metadata", "labels"];

pub(super) struct CsvExporter {
    file:       ExportFile,
    has_header: bool,
}

impl CsvExporter {
    pub(super) fn create(
        path: PathBuf
    ) -> Result<Self, String> {
        Ok(CsvExporter {
            file:       ExportFile::create(path)?,
            has_header: false,
        })
    }
}

#[async_trait]
impl Exporter for CsvExporter {
    fn name(&self) -> String {
        self.file.path.display().to_string()
    }

    async fn export(
        &mut self,
        event: &RunEvent,
    ) -> Result<(), String> {
        let row = columns(event)
            .map_err(|error| error.to_string())?;
        let mut lines = Vec::new();
        if !self.has_header {
            lines.extend(line(row.keys())?);
            self.has_header = true;
        }
        lines.extend(line(row.values())?);
        self.file.write(&lines).await
    }
}

fn columns(
    event: &RunEvent
) -> serde_json::Result<IndexMap<String, String>> {
    // Read back from text, as a `Value` would sort the
    // fields by name.
    let fields: IndexMap<String, Value> =
        serde_json::from_str(&serde_json::to_string(
            event,
        )?)?;
    Ok(fields
        .into_iter()
        .map(|(name, value)| {
            let text = match value {
                Value::Null => String::new(),
                Value::String(text)
                    if !JSON_COLUMNS
                        .contains(&name.as_str()) =>
                {
                    text
                }
                value => value.to_string(),
            };
            (name, text)
        })
        .collect())
}

/// A line of CSV, as RFC 4180 has it.
fn line<'a>(
    cells: impl Iterator<Item = &'a String>
) -> Result<Vec<u8>, String> {
    let mut writer = WriterBuilder::new()
        .terminator(Terminator::CRLF)
        .from_writer(Vec::new());
    writer
        .write_record(cells)
        .map_err(|error| error.to_string())?;
    writer.into_inner().map_err(|error| error.to_string())
}
