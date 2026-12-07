//! Search Tool

use std::path::Path;

use globset::{Glob, GlobMatcher};
use ignore::WalkBuilder;
use regex::Regex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::root::Root;
use crate::core::tool::{Progress, Tool};

/// How many results are given when the input does not say.
const DEFAULT_MAX_RESULTS: usize = 100;
/// The most characters of a matching line that are given.
const MAX_LINE_CHARS: usize = 300;

#[derive(
    Serialize, Deserialize, JsonSchema, Clone, Debug,
)]
#[serde(deny_unknown_fields)]
pub struct SearchToolInput {
    #[schemars(
        description = "A regular expression to find in the lines of files. Left out to list files instead."
    )]
    pub pattern:     Option<String>,
    #[schemars(
        description = "A glob that the paths of files must match, such as `*.rs` or `src/**/*.toml`."
    )]
    pub glob:        Option<String>,
    #[schemars(
        description = "The most results to give. Defaults to 100."
    )]
    pub max_results: Option<usize>,
}

/// A line that the pattern was found in.
#[derive(
    Serialize,
    Deserialize,
    JsonSchema,
    Clone,
    Debug,
    PartialEq,
)]
pub struct Match {
    pub path: String,
    #[schemars(
        description = "The number of the line in the file, from 1."
    )]
    pub line: usize,
    pub text: String,
}

#[derive(
    Serialize, Deserialize, JsonSchema, Clone, Debug,
)]
#[serde(untagged)]
pub enum SearchToolOutput {
    /// What a search with a pattern gives.
    Matches {
        matches:   Vec<Match>,
        #[schemars(
            description = "Whether there were more matches than were asked for."
        )]
        truncated: bool,
    },
    /// What a search without one gives.
    Files {
        files:     Vec<String>,
        #[schemars(
            description = "Whether there were more files than were asked for."
        )]
        truncated: bool,
    },
}

/// Searches the files in its directory for a regular
/// expression, or lists them. Files that git ignores are
/// left out. A path that leads outside the directory,
/// through a symlink included, is refused.
#[derive(
    Debug, Serialize, Deserialize, JsonSchema, Clone,
)]
#[serde(deny_unknown_fields)]
pub struct SearchTool {
    /// The directory that is searched.
    pub dir: Root,
}

impl Tool for SearchTool {
    type Input = SearchToolInput;
    type Output = SearchToolOutput;
    type Progress = ();

    const KIND: &'static str = "search";

    fn description(&self) -> String {
        format!(
            "Searches the files in the directory {}. With `pattern`, gives the lines the regular expression \
             is found in; without it, lists the files whose paths match `glob`. Files that git ignores are \
             left out.",
            self.dir.0.display()
        )
    }

    async fn execute(
        &self,
        input: &SearchToolInput,
        _progress: &dyn Progress<()>,
    ) -> Result<SearchToolOutput, String> {
        if input.pattern.is_none() && input.glob.is_none() {
            return Err(String::from(
                "Give a `pattern` to find in files, a `glob` to list files by, or both.",
            ));
        }
        let pattern = match &input.pattern {
            Some(pattern) => {
                Some(Regex::new(pattern).map_err(
                    |error| {
                        format!(
                            "Invalid `pattern`: {error}"
                        )
                    },
                )?)
            }
            None => None,
        };
        let glob =
            match &input.glob {
                Some(glob) => Some(
                    Glob::new(glob)
                        .map_err(|error| {
                            format!(
                                "Invalid `glob`: {error}"
                            )
                        })?
                        .compile_matcher(),
                ),
                None => None,
            };
        let dir = self.dir.dir()?;
        let max = input
            .max_results
            .unwrap_or(DEFAULT_MAX_RESULTS);

        // Walking a directory blocks, so it is kept off the
        // threads that run the tasks.
        tokio::task::spawn_blocking(move || {
            search(
                &dir,
                pattern.as_ref(),
                glob.as_ref(),
                max,
            )
        })
        .await
        .map_err(|error| {
            format!(
                "The search stopped unexpectedly: {error}"
            )
        })
    }
}

fn search(
    dir: &Path,
    pattern: Option<&Regex>,
    glob: Option<&GlobMatcher>,
    max: usize,
) -> SearchToolOutput {
    let files = files(dir, glob);
    let Some(pattern) = pattern else {
        // One more than asked for, to know whether there
        // are more.
        let mut files: Vec<String> =
            files.take(max.saturating_add(1)).collect();
        let truncated = files.len() > max;
        files.truncate(max);
        return SearchToolOutput::Files {
            files,
            truncated,
        };
    };

    let mut matches = Vec::new();
    for path in files {
        // A file that cannot be read as text has no lines
        // to find anything in.
        let Ok(text) =
            std::fs::read_to_string(dir.join(&path))
        else {
            continue;
        };
        for (number, line) in text.lines().enumerate() {
            if pattern.is_match(line) {
                if matches.len() == max {
                    return SearchToolOutput::Matches {
                        matches,
                        truncated: true,
                    };
                }
                let text = line
                    .chars()
                    .take(MAX_LINE_CHARS)
                    .collect();
                matches.push(Match {
                    path: path.clone(),
                    line: number + 1,
                    text,
                });
            }
        }
    }
    SearchToolOutput::Matches {
        matches,
        truncated: false,
    }
}

/// The files in `dir` whose paths match `glob`, relative to
/// `dir` and in order of path.
fn files<'a>(
    dir: &'a Path,
    glob: Option<&'a GlobMatcher>,
) -> impl Iterator<Item = String> + 'a {
    WalkBuilder::new(dir)
        .hidden(false)
        .filter_entry(|entry| entry.file_name() != ".git")
        .sort_by_file_name(|a, b| a.cmp(b))
        .build()
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_type()
                .is_some_and(|kind| kind.is_file())
        })
        .filter_map(move |entry| {
            let path =
                entry.path().strip_prefix(dir).ok()?;
            glob.is_none_or(|glob| glob.is_match(path))
                .then(|| path.display().to_string())
        })
}
