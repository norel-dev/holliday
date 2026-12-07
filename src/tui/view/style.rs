//! What the parts of the view share: colours, glyphs, and
//! how durations, token counts and text are put.

use std::time::{Duration, Instant};

use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};

use crate::tui::{
    ActionStatus,
    Activity,
    Phase,
    TaskEnd,
    TaskState,
};

/// The colours controllers are told apart by. A controller
/// has the same one wherever it appears, as it is picked by
/// its name.
const PALETTE: &[Color] = &[
    Color::Cyan,
    Color::Magenta,
    Color::Blue,
    Color::Green,
    Color::LightMagenta,
    Color::LightBlue,
];

/// A spinner for what is running, a frame each tenth of a
/// second.
const SPINNER: &[&str] =
    &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// A spinner for a controller thinking, slower.
const THINKING: &[&str] =
    &["·", "✢", "✳", "✶", "✻", "✽", "✻", "✶", "✳", "✢"];

pub fn controller(name: &str) -> Style {
    // FNV-1a: the same name gets the same colour on every
    // run.
    let hash = name.bytes().fold(
        0xcbf2_9ce4_8422_2325_u64,
        |hash, byte| {
            (hash ^ u64::from(byte))
                .wrapping_mul(0x100_0000_01b3)
        },
    );
    Style::new()
        .fg(PALETTE[(hash % PALETTE.len() as u64) as usize])
        .add_modifier(Modifier::BOLD)
}

pub fn dim() -> Style {
    Style::new().add_modifier(Modifier::DIM)
}

pub fn bold() -> Style {
    Style::new().add_modifier(Modifier::BOLD)
}

/// What is still at work: grey, beside a spinner. A grey of
/// the 256 colours, as the grey of the 16 is near white in
/// some themes, and the background in others.
pub fn working() -> Style {
    Style::new().fg(Color::Indexed(245))
}

/// The colour of an action as it stands: grey while it
/// runs, green once it finished, red if it failed (a
/// subtask that was rejected included), dim if it was
/// cancelled, or is queued behind the one before it.
pub fn status(
    status: &ActionStatus,
    queued: bool,
) -> Style {
    match (status, queued) {
        (ActionStatus::Running, true) => dim(),
        (ActionStatus::Running, false) => working(),
        (ActionStatus::Finished(_), _) => success(),
        (ActionStatus::Failed(_), _) => failure(),
        (ActionStatus::Cancelled, _) => dim(),
    }
}

/// The mark beside what is selected.
pub fn selected() -> Style {
    Style::new()
        .fg(Color::LightYellow)
        .add_modifier(Modifier::BOLD)
}

pub fn success() -> Style { Style::new().fg(Color::Green) }

pub fn failure() -> Style { Style::new().fg(Color::Red) }

pub fn warning() -> Style { Style::new().fg(Color::Yellow) }

/// The frame of a spinner at `now`, for a run that started
/// at `start`.
pub fn spinner(
    start: Instant,
    now: Instant,
) -> &'static str {
    SPINNER[frame(start, now, 100) % SPINNER.len()]
}

/// The frame of the thinking spinner at `now`.
pub fn thinking(
    start: Instant,
    now: Instant,
) -> &'static str {
    THINKING[frame(start, now, 150) % THINKING.len()]
}

fn frame(
    start: Instant,
    now: Instant,
    every_ms: u128,
) -> usize {
    (now.saturating_duration_since(start).as_millis()
        / every_ms) as usize
}

/// A duration as `12s`, `4:05` or `1:04:05`.
pub fn duration(duration: Duration) -> String {
    let secs = duration.as_secs();
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => {
            format!("{}:{:02}", secs / 60, secs % 60)
        }
        _ => {
            format!(
                "{}:{:02}:{:02}",
                secs / 3600,
                secs / 60 % 60,
                secs % 60
            )
        }
    }
}

/// A count of tokens as `412`, `18.2k`, `182k` or `1.2M`.
pub fn count(count: u64) -> String {
    match count {
        0..1_000 => count.to_string(),
        1_000..100_000 => {
            format!("{:.1}k", count as f64 / 1_000.0)
        }
        100_000..1_000_000 => format!("{}k", count / 1_000),
        _ => format!("{:.1}M", count as f64 / 1_000_000.0),
    }
}

/// How a task ended: a glyph, a word, and their colour.
pub fn end(
    end: &TaskEnd
) -> (&'static str, &'static str, Style) {
    match end {
        TaskEnd::Completed => ("✓", "completed", success()),
        TaskEnd::Rejected => ("✗", "rejected", failure()),
        TaskEnd::Cancelled => ("⊘", "cancelled", dim()),
        TaskEnd::Failed(_) => ("✗", "failed", failure()),
    }
}

/// How a task stands: a glyph and a word, styled.
pub fn task_status(
    task: &TaskState,
    start: Instant,
    now: Instant,
) -> (Span<'static>, &'static str) {
    if let Some(ended) = &task.end {
        let (glyph, word, colour) = end(ended);
        return (Span::styled(glyph, colour), word);
    }
    let word = match task.phase {
        // Over, but how is not known yet: the task that
        // started it is told first.
        Phase::Over => {
            return (Span::styled("✓", dim()), "over");
        }
        Phase::Starting => "starting",
        Phase::Pre => "pre actions",
        Phase::Working => "working",
        Phase::Post => "post actions",
    };
    (Span::styled(spinner(start, now), working()), word)
}

/// What a controller is doing: a glyph, styled, and what it
/// is doing.
pub fn activity(
    activity: Activity,
    standing: bool,
    start: Instant,
    now: Instant,
) -> (Span<'static>, String) {
    match activity {
        Activity::Idle if standing => {
            (
                Span::styled("○", dim()),
                String::from("not asked yet"),
            )
        }
        Activity::Idle => {
            (
                Span::styled("○", dim()),
                String::from("on call"),
            )
        }
        Activity::Deciding {
            since,
        } => {
            (
                Span::styled(
                    thinking(start, now),
                    working(),
                ),
                format!(
                    "thinking {}",
                    duration(
                        now.saturating_duration_since(
                            since
                        )
                    )
                ),
            )
        }
        Activity::Waiting {
            since,
        } => {
            (
                Span::styled("◷", dim()),
                format!(
                    "waiting {}",
                    duration(
                        now.saturating_duration_since(
                            since
                        )
                    )
                ),
            )
        }
        Activity::Completed => {
            (
                Span::styled("✓", success()),
                String::from("completed"),
            )
        }
        Activity::Rejected => {
            (
                Span::styled("✗", failure()),
                String::from("rejected"),
            )
        }
        Activity::Stopped => {
            (
                Span::styled("■", dim()),
                String::from("stopped"),
            )
        }
    }
}

/// The width `text` takes on a terminal.
pub fn width(text: &str) -> usize {
    Span::raw(text).width()
}

/// `text` cut to `max` columns, with `…` where anything was
/// left out.
pub fn truncate(
    text: &str,
    max: usize,
) -> String {
    if width(text) <= max {
        return text.to_string();
    }
    let mut cut = String::new();
    for c in text.chars() {
        if width(&cut)
            + width(c.encode_utf8(&mut [0; 4]))
            + 1
            > max
        {
            break;
        }
        cut.push(c);
    }
    cut.push('…');
    cut
}

/// `text`, wrapped at its spaces to lines of `max` columns
/// at most. A word longer than a line is broken where the
/// line ends.
pub fn wrap(
    text: &str,
    max: usize,
) -> Vec<String> {
    let max = max.max(1);
    let mut lines = Vec::new();
    for paragraph in text.lines() {
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            let space = usize::from(!line.is_empty());
            if width(&line) + space + width(word) <= max {
                if space == 1 {
                    line.push(' ');
                }
                line.push_str(word);
                continue;
            }
            if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
            }
            for c in word.chars() {
                if width(&line)
                    + width(c.encode_utf8(&mut [0; 4]))
                    > max
                {
                    lines.push(std::mem::take(&mut line));
                }
                line.push(c);
            }
        }
        lines.push(line);
    }
    // Blank lines between paragraphs are kept, but not at
    // the end.
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines
}

/// `left`, with `right` at the far end of a line `max`
/// columns wide, if both fit; `left` alone otherwise.
pub fn spread<'a>(
    mut left: Line<'a>,
    right: Vec<Span<'a>>,
    max: usize,
) -> Line<'a> {
    let right_width: usize =
        right.iter().map(Span::width).sum();
    let left_width = left.width();
    if right_width > 0 && left_width + right_width < max {
        left.spans.push(Span::raw(
            " ".repeat(max - left_width - right_width),
        ));
        left.spans.extend(right);
    }
    left
}
