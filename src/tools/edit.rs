//! Edit Tool

use std::io::ErrorKind;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::root::Root;
use crate::core::tool::{Progress, Tool};

#[derive(
    Serialize, Deserialize, JsonSchema, Clone, Debug,
)]
#[serde(deny_unknown_fields)]
pub struct EditToolInput {
    #[schemars(
        description = "The file to edit, relative to the tool's directory."
    )]
    pub path:        String,
    #[schemars(
        description = "The exact text to replace. Empty to create the file with `new` as its content."
    )]
    pub old:         String,
    #[schemars(
        description = "The text to put in its place."
    )]
    pub new:         String,
    #[schemars(
        description = "Replace every occurrence of `old`, rather than the only one. Defaults to false."
    )]
    pub replace_all: Option<bool>,
}

#[derive(
    Serialize,
    Deserialize,
    JsonSchema,
    Clone,
    Default,
    Debug,
)]
pub struct EditToolOutput {
    #[schemars(
        description = "Whether the file was created by this edit."
    )]
    pub created:      bool,
    #[schemars(
        description = "How many occurrences of `old` were replaced."
    )]
    pub replacements: usize,
}

/// Edits text files in its directory by replacing exact
/// text, and creates new ones. A path that leads outside
/// the directory, through a symlink included, is refused.
#[derive(
    Debug, Serialize, Deserialize, JsonSchema, Clone,
)]
#[serde(deny_unknown_fields)]
pub struct EditTool {
    /// The directory files are edited in.
    pub dir: Root,
}

impl Tool for EditTool {
    type Input = EditToolInput;
    type Output = EditToolOutput;
    type Progress = ();

    const KIND: &'static str = "edit";

    fn description(&self) -> String {
        format!(
            "Edits a text file in the directory {} by replacing the exact text `old` with `new`. `old` must \
             occur exactly once, unless `replace_all` is set. An empty `old` creates the file, with `new` as \
             its content.",
            self.dir.0.display()
        )
    }

    async fn execute(
        &self,
        input: &EditToolInput,
        _progress: &dyn Progress<()>,
    ) -> Result<EditToolOutput, String> {
        let path = self.dir.resolve(&input.path)?;
        let name = &input.path;
        let existing = match tokio::fs::read_to_string(
            &path,
        )
        .await
        {
            Ok(text) => Some(text),
            Err(error)
                if error.kind() == ErrorKind::NotFound =>
            {
                None
            }
            Err(error) => {
                return Err(format!(
                    "The file {name:?} could not be read: {error}"
                ));
            }
        };

        let (text, output) = match existing {
            None if input.old.is_empty() => {
                (
                    input.new.clone(),
                    EditToolOutput {
                        created:      true,
                        replacements: 0,
                    },
                )
            }
            None => {
                return Err(format!(
                    "The file {name:?} does not exist. To create it, leave `old` empty."
                ));
            }
            Some(text) => {
                let replacements = replaced(
                    name,
                    &text,
                    &input.old,
                    &input.new,
                    input.replace_all.unwrap_or(false),
                )?;
                (
                    text.replace(&input.old, &input.new),
                    EditToolOutput {
                        created: false,
                        replacements,
                    },
                )
            }
        };

        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(|error| {
                format!("The directory of {name:?} could not be created: {error}")
            })?;
        }
        tokio::fs::write(&path, text)
            .await
            .map_err(|error| format!("The file {name:?} could not be written: {error}"))?;
        Ok(output)
    }
}

/// How many occurrences of `old` in `text` the edit
/// replaces, or why the edit cannot be made.
fn replaced(
    name: &str,
    text: &str,
    old: &str,
    new: &str,
    all: bool,
) -> Result<usize, String> {
    if old.is_empty() {
        return Err(format!(
            "The file {name:?} already exists. To change it, give the text to replace as `old`."
        ));
    }
    if old == new {
        return Err(String::from(
            "`old` and `new` are the same, so there is nothing to edit.",
        ));
    }
    match text.matches(old).count() {
        0 => {
            Err(format!(
                "`old` does not occur in {name:?}. It must match the file exactly, whitespace included."
            ))
        }
        1 => Ok(1),
        occurrences if all => Ok(occurrences),
        occurrences => {
            Err(format!(
                "`old` occurs {occurrences} times in {name:?}. Give more of the text around the one to replace, \
             or set `replace_all`."
            ))
        }
    }
}
