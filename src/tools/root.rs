//! The directory a file tool is held to

use std::path::{Component, Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A directory that paths given to a tool are resolved in,
/// and may not leave.
///
/// In a config it is written as the directory itself: `dir
/// = "/some/where"`.
#[derive(
    Debug, Clone, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct Root(pub PathBuf);

impl Root {
    /// The directory itself, with its symlinks followed.
    pub fn dir(&self) -> Result<PathBuf, String> {
        std::fs::canonicalize(&self.0).map_err(|error| {
            format!(
                "The directory {} cannot be used: {error}",
                self.0.display()
            )
        })
    }

    /// Where `path` is inside the directory. The path may
    /// be relative to the directory or absolute, and need
    /// not exist yet, but once its symlinks are followed it
    /// must be inside the directory.
    pub fn resolve(
        &self,
        path: &str,
    ) -> Result<PathBuf, String> {
        let dir = self.dir()?;
        let wanted = tidy(&dir.join(path));

        // Only what exists can have its symlinks followed;
        // the rest is new.
        let mut existing = wanted.clone();
        let mut new = Vec::new();
        while existing.symlink_metadata().is_err() {
            match (existing.file_name(), existing.parent())
            {
                (Some(name), Some(parent)) => {
                    new.push(name.to_os_string());
                    existing = parent.to_path_buf();
                }
                _ => break,
            }
        }
        let mut resolved = std::fs::canonicalize(&existing)
            .map_err(|error| format!("The path {path:?} cannot be used: {error}"))?;
        resolved.extend(new.iter().rev());

        if resolved.starts_with(&dir) {
            Ok(resolved)
        } else {
            Err(format!(
                "The path {path:?} is outside the directory {}.",
                dir.display()
            ))
        }
    }
}

/// The path without its `.` and `..` parts.
fn tidy(path: &Path) -> PathBuf {
    let mut tidied = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                tidied.pop();
            }
            part => tidied.push(part),
        }
    }
    tidied
}
