use std::path::PathBuf;

use async_trait::async_trait;

use super::{ExportFile, Exporter, RunEvent};

/// Writes a line for each event, so that the file can be
/// read however the run ended.
pub(super) struct JsonExporter(ExportFile);

impl JsonExporter {
    pub(super) fn create(
        path: PathBuf
    ) -> Result<Self, String> {
        ExportFile::create(path).map(JsonExporter)
    }
}

#[async_trait]
impl Exporter for JsonExporter {
    fn name(&self) -> String {
        self.0.path.display().to_string()
    }

    async fn export(
        &mut self,
        event: &RunEvent,
    ) -> Result<(), String> {
        let mut line = serde_json::to_vec(event)
            .map_err(|error| error.to_string())?;
        line.push(b'\n');
        self.0.write(&line).await
    }
}
