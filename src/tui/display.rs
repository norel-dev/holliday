//! The view of a tool that the TUI has: what its calls are
//! about, what became of them, and what they report as they
//! go, in a few lines of text. The built-in tools have
//! their own, against their typed data. Whoever sets a run
//! up gives every other tool one too, if only [`Opaque`].

use super::summary::{
    Body,
    Fold,
    Line,
    LineStyle,
    folded,
    lines,
    one_line,
    plural,
};
use crate::{
    core::tool::{Tool, ToolValue},
    tools::{
        command::{
            CommandProgress,
            CommandTool,
            CommandToolInput,
            CommandToolOutput,
            GivenFlag,
        },
        edit::{EditTool, EditToolInput, EditToolOutput},
        fetch::{
            FetchTool,
            FetchToolInput,
            FetchToolOutput,
        },
        http::{HttpTool, HttpToolInput, HttpToolOutput},
        read::{ReadTool, ReadToolInput, ReadToolOutput},
        search::{
            SearchTool,
            SearchToolInput,
            SearchToolOutput,
        },
        shell::{
            ShellProgress,
            ShellTool,
            ShellToolInput,
            ShellToolOutput,
        },
        skill::{SkillTool, SkillToolOutput},
    },
};

/// A tool, as the TUI shows it.
pub trait ToolDisplay: Send + Sync {
    /// What a call with `input` is about, in a line: the
    /// argument of `name(argument)`.
    fn argument(
        &self,
        input: &ToolValue,
    ) -> String;
    /// `input` in full, as many lines as it takes.
    fn input(
        &self,
        input: &ToolValue,
    ) -> String;
    /// What a call with `input` gave.
    fn result(
        &self,
        input: &ToolValue,
        output: &ToolValue,
        fold: Fold,
    ) -> Body;
    /// What the tool reported as it ran.
    fn progress(
        &self,
        progress: &ToolValue,
    ) -> Reported;
}

/// What a tool reported, as text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reported {
    /// More of the output it is writing, to add to what it
    /// wrote so far as it is.
    Output(String),
    /// A report of its own, on a line of its own.
    Line(String),
}

/// A display for a tool the TUI knows nothing of: it shows
/// that there is data, and not what.
pub struct Opaque;

const OPAQUE: &str = "<tool value>";

impl ToolDisplay for Opaque {
    fn argument(
        &self,
        _input: &ToolValue,
    ) -> String {
        String::new()
    }

    fn input(
        &self,
        _input: &ToolValue,
    ) -> String {
        String::from(OPAQUE)
    }

    fn result(
        &self,
        _input: &ToolValue,
        _output: &ToolValue,
        _fold: Fold,
    ) -> Body {
        Body {
            lines: vec![Line {
                text:  String::from(OPAQUE),
                style: LineStyle::Note,
            }],
            ..Body::default()
        }
    }

    fn progress(
        &self,
        _progress: &ToolValue,
    ) -> Reported {
        Reported::Line(String::from(OPAQUE))
    }
}

/// A display for a tool whose data can be written as text,
/// as JSON say: shown as that text.
pub struct AsText<F>(pub F);

/// Writes a tool's input, output or progress as text, as
/// [`AsText`] shows it. `None` for a value it cannot write.
pub trait WriteText: Send + Sync {
    fn input(
        &self,
        input: &ToolValue,
    ) -> Option<String>;
    fn output(
        &self,
        output: &ToolValue,
    ) -> Option<String>;
    fn progress(
        &self,
        progress: &ToolValue,
    ) -> Option<String>;
}

impl<F: WriteText> ToolDisplay for AsText<F> {
    fn argument(
        &self,
        input: &ToolValue,
    ) -> String {
        match self.0.input(input) {
            Some(input)
                if input == "{}" || input == "null" =>
            {
                String::new()
            }
            Some(input) => one_line(&input),
            None => String::from(OPAQUE),
        }
    }

    fn input(
        &self,
        input: &ToolValue,
    ) -> String {
        self.0
            .input(input)
            .unwrap_or_else(|| String::from(OPAQUE))
    }

    fn result(
        &self,
        input: &ToolValue,
        output: &ToolValue,
        fold: Fold,
    ) -> Body {
        match self.0.output(output) {
            Some(output) if output == "null" => {
                Body::default()
            }
            Some(output) => {
                lines(
                    &output,
                    LineStyle::Plain,
                    fold.keep(4),
                    false,
                )
            }
            None => Opaque.result(input, output, fold),
        }
    }

    fn progress(
        &self,
        progress: &ToolValue,
    ) -> Reported {
        Reported::Line(
            self.0
                .progress(progress)
                .unwrap_or_else(|| String::from(OPAQUE)),
        )
    }
}

/// A display written against a tool's own types. Values of
/// other types, which no run gives it, show as [`Opaque`].
trait Typed: Tool {
    fn typed_argument(input: &Self::Input) -> String;
    fn typed_input(input: &Self::Input) -> String;
    fn typed_result(
        input: &Self::Input,
        output: &Self::Output,
        fold: Fold,
    ) -> Body;
    fn typed_progress(
        progress: &Self::Progress
    ) -> Reported;
}

impl<T: Typed> ToolDisplay for T {
    fn argument(
        &self,
        input: &ToolValue,
    ) -> String {
        input
            .get::<T::Input>()
            .map(T::typed_argument)
            .unwrap_or_else(|| Opaque.argument(input))
    }

    fn input(
        &self,
        input: &ToolValue,
    ) -> String {
        input
            .get::<T::Input>()
            .map(T::typed_input)
            .unwrap_or_else(|| Opaque.input(input))
    }

    fn result(
        &self,
        input: &ToolValue,
        output: &ToolValue,
        fold: Fold,
    ) -> Body {
        match (
            input.get::<T::Input>(),
            output.get::<T::Output>(),
        ) {
            (Some(typed_input), Some(typed_output)) => {
                T::typed_result(
                    typed_input,
                    typed_output,
                    fold,
                )
            }
            _ => Opaque.result(input, output, fold),
        }
    }

    fn progress(
        &self,
        progress: &ToolValue,
    ) -> Reported {
        progress
            .get::<T::Progress>()
            .map(T::typed_progress)
            .unwrap_or_else(|| Opaque.progress(progress))
    }
}

/// A tool that reports nothing as it runs.
fn no_progress(_: &()) -> Reported {
    Reported::Line(String::new())
}

fn http_status(
    status: u16,
    content_type: Option<&str>,
) -> String {
    match content_type {
        Some(kind) => format!("HTTP {status} · {kind}"),
        None => format!("HTTP {status}"),
    }
}

/// An input as the chat shows it in full: as pretty JSON.
fn pretty<I: serde::Serialize>(input: &I) -> String {
    serde_json::to_string_pretty(input).unwrap_or_default()
}

/// The output a process wrote, and its exit code.
fn exited(
    output: &str,
    exit_code: Option<i32>,
    fold: Fold,
) -> Body {
    let mut body =
        lines(output, LineStyle::Plain, fold.keep(4), true);
    body.status = Some(match exit_code {
        Some(code) => format!("exit {code}"),
        None => String::from("stopped by a signal"),
    });
    if output.is_empty() {
        body.lines.push(Line {
            text:  String::from("(no output)"),
            style: LineStyle::Note,
        });
    }
    body
}

impl Typed for CommandTool {
    /// The flags and arguments it is given: `size=10
    /// verbose --all`.
    fn typed_argument(input: &CommandToolInput) -> String {
        let given: Vec<String> = input
            .flags
            .iter()
            .map(
                |GivenFlag {
                     name,
                     value,
                 }| {
                    match value {
                        Some(value) => {
                            format!("{name}={value}")
                        }
                        None => name.clone(),
                    }
                },
            )
            .chain(input.args.iter().cloned())
            .collect();
        one_line(&given.join(" "))
    }

    fn typed_input(input: &CommandToolInput) -> String {
        pretty(input)
    }

    /// What it wrote to stdout, then to stderr, and its
    /// exit code.
    fn typed_result(
        _input: &CommandToolInput,
        output: &CommandToolOutput,
        fold: Fold,
    ) -> Body {
        let mut text = output.stdout.clone();
        if !text.is_empty()
            && !text.ends_with('\n')
            && !output.stderr.is_empty()
        {
            text.push('\n');
        }
        text.push_str(&output.stderr);
        exited(&text, output.exit_code, fold)
    }

    fn typed_progress(
        progress: &CommandProgress
    ) -> Reported {
        Reported::Output(progress.output.clone())
    }
}

impl Typed for ShellTool {
    fn typed_argument(input: &ShellToolInput) -> String {
        one_line(&input.command)
    }

    fn typed_input(input: &ShellToolInput) -> String {
        pretty(input)
    }

    /// Its output and exit code. Its end says how it went.
    fn typed_result(
        _input: &ShellToolInput,
        output: &ShellToolOutput,
        fold: Fold,
    ) -> Body {
        exited(&output.output, output.exit_code, fold)
    }

    fn typed_progress(
        progress: &ShellProgress
    ) -> Reported {
        Reported::Output(progress.output.clone())
    }
}

impl Typed for ReadTool {
    fn typed_argument(input: &ReadToolInput) -> String {
        one_line(&input.path)
    }

    fn typed_input(input: &ReadToolInput) -> String {
        pretty(input)
    }

    fn typed_result(
        _input: &ReadToolInput,
        output: &ReadToolOutput,
        fold: Fold,
    ) -> Body {
        if output.image.is_some() {
            return Body {
                status: Some(String::from("read an image")),
                ..Body::default()
            };
        }
        let mut body = lines(
            &output.content,
            LineStyle::Plain,
            fold.keep(0),
            false,
        );
        body.status = Some(format!(
            "read {} of {}",
            output.content.lines().count(),
            plural(output.total_lines, "line")
        ));
        body
    }

    fn typed_progress(progress: &()) -> Reported {
        no_progress(progress)
    }
}

impl Typed for EditTool {
    fn typed_argument(input: &EditToolInput) -> String {
        one_line(&input.path)
    }

    fn typed_input(input: &EditToolInput) -> String {
        pretty(input)
    }

    /// The text it replaced, and what it put in its place.
    fn typed_result(
        input: &EditToolInput,
        output: &EditToolOutput,
        fold: Fold,
    ) -> Body {
        let diff: Vec<Line> = input
            .old
            .lines()
            .map(|line| {
                Line {
                    text:  format!("- {line}"),
                    style: LineStyle::Removed,
                }
            })
            .chain(input.new.lines().map(|line| {
                Line {
                    text:  format!("+ {line}"),
                    style: LineStyle::Added,
                }
            }))
            .collect();
        let mut body = folded(diff, fold.keep(6), false);
        body.status = Some(if output.created {
            String::from("created")
        } else {
            plural(output.replacements, "replacement")
        });
        body
    }

    fn typed_progress(progress: &()) -> Reported {
        no_progress(progress)
    }
}

impl Typed for SearchTool {
    fn typed_argument(input: &SearchToolInput) -> String {
        input
            .pattern
            .as_deref()
            .or(input.glob.as_deref())
            .map(one_line)
            .unwrap_or_default()
    }

    fn typed_input(input: &SearchToolInput) -> String {
        pretty(input)
    }

    /// The matches of a search, or the files of a listing.
    fn typed_result(
        _input: &SearchToolInput,
        output: &SearchToolOutput,
        fold: Fold,
    ) -> Body {
        let (found, what, truncated): (Vec<String>, _, _) =
            match output {
                SearchToolOutput::Matches {
                    matches,
                    truncated,
                } => {
                    (
                        matches
                            .iter()
                            .map(|found| {
                                format!(
                                    "{}:{}: {}",
                                    found.path,
                                    found.line,
                                    found.text.trim()
                                )
                            })
                            .collect(),
                        "match",
                        *truncated,
                    )
                }
                SearchToolOutput::Files {
                    files,
                    truncated,
                } => (files.clone(), "file", *truncated),
            };
        let count = plural(found.len(), what);
        let found = found
            .into_iter()
            .map(|text| {
                Line {
                    text,
                    style: LineStyle::Plain,
                }
            })
            .collect();
        let mut body = folded(found, fold.keep(4), false);
        // More were found than were given.
        body.status = Some(if truncated {
            count.replacen(' ', "+ ", 1)
        } else {
            count
        });
        body
    }

    fn typed_progress(progress: &()) -> Reported {
        no_progress(progress)
    }
}

impl Typed for FetchTool {
    fn typed_argument(input: &FetchToolInput) -> String {
        one_line(&input.url)
    }

    fn typed_input(input: &FetchToolInput) -> String {
        pretty(input)
    }

    fn typed_result(
        _input: &FetchToolInput,
        output: &FetchToolOutput,
        fold: Fold,
    ) -> Body {
        let mut body = lines(
            &output.text,
            LineStyle::Plain,
            fold.keep(3),
            false,
        );
        body.status = Some(http_status(
            output.status,
            output.content_type.as_deref(),
        ));
        body
    }

    fn typed_progress(progress: &()) -> Reported {
        no_progress(progress)
    }
}

impl Typed for HttpTool {
    /// The params and files, or the body if there are none.
    fn typed_argument(input: &HttpToolInput) -> String {
        if let (true, Some(body)) = (
            input.params.is_empty()
                && input.files.is_empty(),
            &input.body,
        ) {
            return one_line(
                &serde_json::to_string(body)
                    .unwrap_or_default(),
            );
        }
        let params: Vec<String> = input
            .params
            .iter()
            .chain(&input.files)
            .map(|(name, value)| format!("{name}={value}"))
            .collect();
        one_line(&params.join(", "))
    }

    fn typed_input(input: &HttpToolInput) -> String {
        pretty(input)
    }

    fn typed_result(
        _input: &HttpToolInput,
        output: &HttpToolOutput,
        fold: Fold,
    ) -> Body {
        let mut body = lines(
            &output.text,
            LineStyle::Plain,
            fold.keep(3),
            false,
        );
        body.status = Some(http_status(
            output.status,
            output.content_type.as_deref(),
        ));
        body
    }

    fn typed_progress(progress: &()) -> Reported {
        no_progress(progress)
    }
}

impl Typed for SkillTool {
    fn typed_argument(_input: &Self::Input) -> String {
        String::new()
    }

    fn typed_input(input: &Self::Input) -> String {
        pretty(input)
    }

    fn typed_result(
        _input: &Self::Input,
        output: &SkillToolOutput,
        fold: Fold,
    ) -> Body {
        let mut body = lines(
            &output.instructions,
            LineStyle::Plain,
            fold.keep(0),
            false,
        );
        body.status = Some(format!(
            "loaded {} of instructions",
            plural(
                output.instructions.lines().count(),
                "line"
            )
        ));
        body
    }

    fn typed_progress(progress: &()) -> Reported {
        no_progress(progress)
    }
}
