//! The chat: what happened on one task, as messages. Each
//! decision is a message from its controller: its
//! reasoning, then its actions, each of which says what
//! became of it as soon as holliday tells. What answers an
//! action (a wait on it, a cancel of it, a message about
//! it, the answer of a controller it invoked) is in the
//! action's thread, under it, and leaves a line where it
//! was decided that points there. A subtask is a card in
//! the chat of the task that started it, and has a chat of
//! its own.
//!
//! ```text
//! ● engineer · decision 2                              ↑18.2k ↓412 · 8s
//!   Reasoning: The tests say whether the change works.
//!   ✓ Tool: shell(cargo test)  #a3f2                        exit 0 · 41s
//!     ⎿  test result: ok. 42 passed
//!     └─ ✓ Message: designer  they pass, but slowly
//!   ↪ Wait: #a3f2 shell(cargo test) ↑
//! ```
//!
//! A decision's text is led by `Reasoning:`, or by
//! `Report:` for one that ends the task, whose reasoning is
//! the report it ends it with. Each action's heading says
//! its kind in a word (`Tool`, `Task`, `Invoke`, `Wait`,
//! `Cancel`, `Message`), and is coloured as the action
//! stands: grey while it runs, green once it finished, red
//! if it failed.

use std::{
    collections::{HashMap, HashSet},
    time::Instant,
};

use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};
use uuid::Uuid;

use super::style;
use crate::{
    core::action::{ContinueActionType, EndActionType},
    tui::{
        ActionState,
        ActionStatus,
        DecisionBody,
        DecisionItem,
        Item,
        ItemKind,
        Reply,
        Run,
        summary::{
            self,
            Body,
            Call,
            Fold,
            Kind,
            LineStyle,
        },
    },
};

/// The most lines of reasoning or of a message shown while
/// folded.
const TEXT_FOLDED: usize = 6;

/// The narrowest a thread is drawn at: past it, a thread is
/// only counted.
const THREAD_FROM: usize = 20;

/// Something of the chat that can be selected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Entry {
    Decision(Uuid),
    Action(Uuid),
    /// The line a reply leaves where it was decided: the
    /// reply is the action or the decision (the answer of a
    /// controller on call) `id`.
    Stub(Uuid),
}

/// Where an entry is drawn: the `occurrence`th time it is
/// in the chat (a wait on several actions is in the thread
/// of each), on the lines `first..=last`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placed {
    pub entry:      Entry,
    pub occurrence: usize,
    pub first:      usize,
    pub last:       usize,
}

/// The chat, drawn: its lines, and where its entries are on
/// them.
pub struct Chat {
    pub lines:  Vec<Line<'static>>,
    pub placed: Vec<Placed>,
}

/// How the chat is drawn.
pub struct Options<'a> {
    /// Whether everything is unfolded.
    pub fold:     Fold,
    /// The entries unfolded, with what more there is to
    /// tell of them.
    pub expanded: &'a HashSet<Entry>,
    /// The columns of a line.
    pub width:    usize,
    pub now:      Instant,
}

/// The chat of the task `task`.
pub fn chat(
    run: &Run,
    task: usize,
    options: &Options,
) -> Chat {
    let writer = Writer {
        run,
        options,
        start: run.started_at().unwrap_or(options.now),
    };
    place(writer.messages(task, options.width))
}

/// A line of the chat, and the entry it is part of.
struct Row {
    line:  Line<'static>,
    entry: Option<Entry>,
}

fn row(
    spans: Vec<Span<'static>>,
    entry: Option<Entry>,
) -> Row {
    Row {
        line: Line::from(spans),
        entry,
    }
}

/// A row with `right` at the far end of its `width`
/// columns, in grey.
fn spread(
    left: Vec<Span<'static>>,
    right: String,
    width: usize,
    entry: Option<Entry>,
) -> Row {
    let line = style::spread(
        Line::from(left),
        vec![Span::styled(right, style::dim())],
        width,
    );
    Row {
        line,
        entry,
    }
}

/// The line a reply leaves where it was decided.
fn stub(
    text: &str,
    entry: Entry,
    width: usize,
) -> Row {
    row(
        vec![Span::styled(
            format!(
                "↪ {} ↑",
                style::truncate(
                    text,
                    width.saturating_sub(4)
                )
            ),
            style::dim(),
        )],
        Some(entry),
    )
}

/// `rows`, the first with `first` before it and the others
/// with `rest`.
fn indent(
    rows: Vec<Row>,
    first: &str,
    rest: &str,
) -> Vec<Row> {
    rows.into_iter()
        .enumerate()
        .map(|(at, mut row)| {
            let lead = if at == 0 {
                first
            } else {
                rest
            };
            row.line.spans.insert(
                0,
                Span::styled(
                    lead.to_string(),
                    style::dim(),
                ),
            );
            row
        })
        .collect()
}

/// The rows as lines, and where each entry is on them.
fn place(rows: Vec<Row>) -> Chat {
    let mut lines = Vec::with_capacity(rows.len());
    let mut placed: Vec<Placed> = Vec::new();
    let mut seen: HashMap<Entry, usize> = HashMap::new();
    for (at, row) in rows.into_iter().enumerate() {
        if let Some(entry) = row.entry {
            match placed.last_mut() {
                Some(last)
                    if last.entry == entry
                        && last.last + 1 == at =>
                {
                    last.last = at
                }
                _ => {
                    let occurrence =
                        seen.entry(entry).or_default();
                    placed.push(Placed {
                        entry,
                        occurrence: *occurrence,
                        first: at,
                        last: at,
                    });
                    *occurrence += 1;
                }
            }
        }
        lines.push(row.line);
    }
    Chat {
        lines,
        placed,
    }
}

/// Writes the rows of the chat.
struct Writer<'a> {
    run:     &'a Run,
    options: &'a Options<'a>,
    start:   Instant,
}

impl Writer<'_> {
    fn fold(
        &self,
        entry: Entry,
    ) -> Fold {
        match self.options.fold == Fold::Unfolded
            || self.options.expanded.contains(&entry)
        {
            true => Fold::Unfolded,
            false => Fold::Folded,
        }
    }

    fn messages(
        &self,
        task: usize,
        width: usize,
    ) -> Vec<Row> {
        let run = self.run;
        let mut rows: Vec<Row> = Vec::new();
        // How many decisions each controller has made on
        // the task so far.
        let mut decisions: HashMap<&str, usize> =
            HashMap::new();
        // Whether the item before was a post action, a pre
        // action, or neither: the fixed actions in a row
        // are one message from the task.
        let mut fixed_before: Option<bool> = None;
        for item in run
            .items()
            .iter()
            .filter(|item| item.task == task)
        {
            let fixed = match &item.kind {
                ItemKind::Fixed {
                    post,
                    ..
                } => Some(*post),
                _ => None,
            };
            let grouped =
                fixed.is_some() && fixed == fixed_before;
            fixed_before = fixed;
            let message = match &item.kind {
                ItemKind::Decision(decision) => {
                    let number = decisions
                        .entry(decision.controller.as_str())
                        .or_default();
                    *number += 1;
                    match run.answers(decision) {
                        Some(invocation) => {
                            vec![self.answer_stub(
                                decision, invocation, width,
                            )]
                        }
                        None => {
                            self.decision(
                                item.at,
                                decision,
                                Some(*number),
                                width,
                            )
                        }
                    }
                }
                ItemKind::Fixed {
                    post,
                    action,
                } => {
                    let mut message = Vec::new();
                    if !grouped {
                        let phase = if *post {
                            "post actions"
                        } else {
                            "pre actions"
                        };
                        message.push(row(
                            vec![
                                Span::styled(
                                    "◆ ",
                                    style::dim(),
                                ),
                                Span::styled(
                                    run.tasks()[task]
                                        .name
                                        .clone(),
                                    style::bold(),
                                ),
                                Span::styled(
                                    format!(" · {phase}"),
                                    style::dim(),
                                ),
                            ],
                            None,
                        ));
                    }
                    message.extend(self.placed(
                        action, action.at, false, width,
                    ));
                    message
                }
                ItemKind::Started => {
                    self.started(task, width)
                }
                ItemKind::Ended => self.ended(task),
                ItemKind::Warning(message) => {
                    self.warning(message, width)
                }
            };
            if !rows.is_empty()
                && !grouped
                && !message.is_empty()
            {
                rows.push(row(Vec::new(), None));
            }
            rows.extend(message);
        }
        rows
    }

    /// A decision as a message: `number` is which of its
    /// controller's it is on the task, left out for one in
    /// a thread.
    fn decision(
        &self,
        at: Instant,
        decision: &DecisionItem,
        number: Option<usize>,
        width: usize,
    ) -> Vec<Row> {
        let entry = Entry::Decision(decision.id);
        let fold = self.fold(entry);
        let colour =
            style::controller(&decision.controller);
        let mut head = vec![
            Span::styled("● ", colour),
            Span::styled(
                decision.controller.clone(),
                colour,
            ),
        ];
        if let Some(number) = number {
            head.push(Span::styled(
                format!(" · decision {number}"),
                style::dim(),
            ));
        }
        if let Some(invoker) =
            decision.invocation.and_then(|invocation| {
                self.run.decided_by(invocation)
            })
        {
            head.push(Span::styled(
                format!(" · answering {invoker}"),
                style::dim(),
            ));
        }
        let mut meta = Vec::new();
        if let Some(tokens) = decision
            .tokens
            .filter(|tokens| !tokens.is_empty())
        {
            meta.push(format!(
                "↑{} ↓{}",
                style::count(tokens.sent()),
                style::count(tokens.output)
            ));
        }
        if let Some(took) = decision.took {
            meta.push(style::duration(took));
        }
        let mut rows = vec![spread(
            head,
            meta.join(" · "),
            width,
            Some(entry),
        )];
        // The reasoning of a decision that ends the task is
        // the report its controller ends it with.
        let label = match &decision.body {
            DecisionBody::End {
                reasoning,
                ..
            } if reasoning.trim()
                == decision.reasoning.trim() =>
            {
                "Report"
            }
            _ => "Reasoning",
        };
        rows.extend(self.labelled(
            label,
            &decision.reasoning,
            2,
            width,
            fold,
            Some(entry),
        ));
        if self.options.expanded.contains(&entry) {
            rows.extend(self.text(
                &details(decision),
                2,
                width,
                style::dim(),
                Fold::Unfolded,
                Some(entry),
            ));
        }
        match &decision.body {
            DecisionBody::Continue {
                sequential,
                actions,
            } => {
                for (index, action) in
                    actions.iter().enumerate()
                {
                    // In order, an action starts once the
                    // one before it is over.
                    let queued = *sequential
                        && actions[..index].iter().any(
                            |before| {
                                before.ended_at.is_none()
                            },
                        );
                    let started = match (*sequential, index)
                    {
                        (true, 1..) => {
                            actions[index - 1]
                                .ended_at
                                .unwrap_or(at)
                        }
                        _ => at,
                    };
                    rows.extend(self.placed(
                        action, started, queued, width,
                    ));
                }
            }
            DecisionBody::End {
                action,
                reasoning,
            } => {
                let (word, colour) = match action {
                    EndActionType::Complete
                        if decision
                            .invocation
                            .is_some() =>
                    {
                        ("✓ answered", style::success())
                    }
                    EndActionType::Complete => {
                        ("✓ completed", style::success())
                    }
                    EndActionType::Reject => {
                        ("✗ rejected", style::failure())
                    }
                };
                rows.push(row(
                    vec![
                        Span::raw("  "),
                        Span::styled(word, colour),
                    ],
                    Some(entry),
                ));
                if !reasoning.trim().is_empty()
                    && reasoning.trim()
                        != decision.reasoning.trim()
                {
                    rows.extend(self.labelled(
                        "Report",
                        reasoning,
                        4,
                        width,
                        fold,
                        Some(entry),
                    ));
                }
            }
        }
        rows
    }

    /// An action of a message, under it: the action itself,
    /// or the line it leaves if it is a reply, which is in
    /// the threads of what it answers.
    fn placed(
        &self,
        action: &ActionState,
        started: Instant,
        queued: bool,
        width: usize,
    ) -> Vec<Row> {
        let room = width.saturating_sub(2);
        let rows = match action.replying_to.is_empty() {
            true => {
                self.action(action, started, queued, room)
            }
            false => {
                vec![stub(
                    &summary::stub(action, self.run),
                    Entry::Stub(action.id),
                    room,
                )]
            }
        };
        indent(rows, "  ", "  ")
    }

    /// The line a controller's answer leaves where it was
    /// decided.
    fn answer_stub(
        &self,
        decision: &DecisionItem,
        invocation: Uuid,
        width: usize,
    ) -> Row {
        let word = match &decision.body {
            DecisionBody::End {
                action: EndActionType::Reject,
                ..
            } => "rejected",
            _ => "answered",
        };
        let text = format!(
            "{} {word} {}",
            decision.controller,
            summary::short_id(invocation)
        );
        stub(&text, Entry::Stub(decision.id), width)
    }

    /// An action as a call, what became of it, and its
    /// thread.
    fn action(
        &self,
        action: &ActionState,
        started: Instant,
        queued: bool,
        width: usize,
    ) -> Vec<Row> {
        let entry = Entry::Action(action.id);
        let fold = self.fold(entry);
        if let ContinueActionType::Message {
            message,
            ..
        } = &action.action
        {
            let mut rows = self.message(
                action, None, message, width, fold, entry,
            );
            rows.extend(self.thread(action.id, width));
            return rows;
        }
        let call = summary::call(&action.action, self.run);
        let colour = style::status(&action.status, queued);
        let body = if queued {
            Body::default()
        } else {
            summary::body(action, self.run, fold)
        };
        let took = match &action.status {
            ActionStatus::Running => {
                style::duration(
                    self.options
                        .now
                        .saturating_duration_since(started),
                )
            }
            _ => {
                action
                    .ended_at
                    .map(|ended| {
                        style::duration(
                            ended
                                .saturating_duration_since(
                                    started,
                                ),
                        )
                    })
                    .unwrap_or_default()
            }
        };
        let right = match (queued, &body.status) {
            (true, _) => String::from("queued"),
            (false, Some(status)) => {
                format!("{status} · {took}")
            }
            (false, None) => took,
        };
        let id =
            format!("  {}", summary::short_id(action.id));
        // What it is about gives way, so that what became
        // of it fits.
        let kind = format!("{}: ", call.kind.word());
        let room = width.saturating_sub(
            2 + style::width(&kind)
                + style::width(&id)
                + style::width(&right)
                + 2,
        );
        let head = vec![
            self.glyph(action, queued),
            Span::raw(" "),
            Span::styled(
                kind,
                colour.add_modifier(Modifier::BOLD),
            ),
            Span::styled(text_within(&call, room), colour),
            Span::styled(id, style::dim()),
        ];
        let mut rows =
            vec![spread(head, right, width, Some(entry))];
        rows.extend(self.reasoning(
            &action.reasoning,
            width,
            fold,
            entry,
        ));
        if self.options.expanded.contains(&entry) {
            rows.extend(self.text(
                &format!("id {}", action.id),
                2,
                width,
                style::dim(),
                Fold::Unfolded,
                Some(entry),
            ));
            if let ContinueActionType::Tool {
                tool,
                input,
            } = &action.action
            {
                let input =
                    self.run.display(tool).input(input);
                for (at, line) in input.lines().enumerate()
                {
                    let lead = if at == 0 {
                        "  input "
                    } else {
                        "        "
                    };
                    let line = style::truncate(
                        line,
                        width.saturating_sub(8),
                    );
                    rows.push(row(
                        vec![Span::styled(
                            format!("{lead}{line}"),
                            style::dim(),
                        )],
                        Some(entry),
                    ));
                }
            }
        }
        let lines = match &action.action {
            ContinueActionType::Task {
                goal,
                ..
            } => self.card(action, goal, body.lines),
            _ => body.lines,
        };
        rows.extend(self.body(
            &lines,
            body.hidden,
            width,
            entry,
        ));
        rows.extend(self.thread(action.id, width));
        rows
    }

    /// What a subtask's card says under its call: what it
    /// is for, what it reported once over, who is thinking
    /// on it, and that it can be opened.
    fn card(
        &self,
        action: &ActionState,
        goal: &str,
        report: Vec<summary::Line>,
    ) -> Vec<summary::Line> {
        let note = |text: String| {
            summary::Line {
                text,
                style: LineStyle::Note,
            }
        };
        let mut lines = vec![note(summary::one_line(goal))];
        lines.extend(report);
        if let Some(subtask) = self.run.subtask(action.id) {
            let mut facts: Vec<String> = self
                .run
                .deciding()
                .filter(|(task, ..)| *task == subtask)
                .map(|(_, controller, since)| {
                    format!(
                        "{} thinking {}",
                        controller.name,
                        style::duration(
                            self.options
                                .now
                                .saturating_duration_since(
                                    since
                                )
                        )
                    )
                })
                .collect();
            facts.push(String::from("⏎ opens its chat"));
            lines.push(note(facts.join(" · ")));
        }
        lines
    }

    /// The thread of the action `id`: what answers it, each
    /// under the one before, as a tree.
    fn thread(
        &self,
        id: Uuid,
        width: usize,
    ) -> Vec<Row> {
        let replies = self.run.replies(id);
        if replies.is_empty() {
            return Vec::new();
        }
        let room = width.saturating_sub(5);
        if room < THREAD_FROM {
            let count = if replies.len() == 1 {
                String::from("1 reply")
            } else {
                format!("{} replies", replies.len())
            };
            return vec![row(
                vec![Span::styled(
                    format!("  ↳ {count}"),
                    style::dim(),
                )],
                None,
            )];
        }
        let mut rows = Vec::new();
        for (index, reply) in replies.iter().enumerate() {
            let child = match *reply {
                Reply::Action(reply) => {
                    self.run
                        .action(reply)
                        .map(|reply| {
                            self.reply(reply, id, room)
                        })
                        .unwrap_or_default()
                }
                Reply::Answer(decision) => {
                    match self.run.decision_item(decision) {
                        Some(Item {
                            at,
                            kind:
                                ItemKind::Decision(decision),
                            ..
                        }) => {
                            self.decision(
                                *at, decision, None, room,
                            )
                        }
                        _ => Vec::new(),
                    }
                }
            };
            let (first, rest) =
                if index + 1 == replies.len() {
                    ("  └─ ", "     ")
                } else {
                    ("  ├─ ", "  │  ")
                };
            rows.extend(indent(child, first, rest));
        }
        rows
    }

    /// A reply in the thread of the action `target`: who
    /// replied, and what.
    fn reply(
        &self,
        reply: &ActionState,
        target: Uuid,
        width: usize,
    ) -> Vec<Row> {
        let entry = Entry::Action(reply.id);
        let fold = self.fold(entry);
        let who = self.who(reply.id);
        let mut rows = match &reply.action {
            ContinueActionType::Message {
                message,
                ..
            } => {
                self.message(
                    reply,
                    Some(&who),
                    message,
                    width,
                    fold,
                    entry,
                )
            }
            _ => {
                let took = match &reply.status {
                    ActionStatus::Running => {
                        self.options
                            .now
                            .saturating_duration_since(
                                reply.at,
                            )
                    }
                    _ => {
                        reply
                            .ended_at
                            .unwrap_or(reply.at)
                            .saturating_duration_since(
                                reply.at,
                            )
                    }
                };
                let took = style::duration(took);
                let words =
                    summary::reply(reply, target, self.run);
                let kind = format!(
                    "{}: ",
                    summary::call(&reply.action, self.run)
                        .kind
                        .word()
                );
                let room = width
                    .saturating_sub(
                        2 + style::width(&kind)
                            + style::width(&who)
                            + 1
                            + style::width(&took)
                            + 2,
                    )
                    .max(10);
                let colour =
                    style::status(&reply.status, false);
                let head = vec![
                    self.glyph(reply, false),
                    Span::raw(" "),
                    Span::styled(
                        kind,
                        colour.add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        who.clone(),
                        style::controller(&who),
                    ),
                    Span::styled(
                        format!(
                            " {}",
                            style::truncate(&words, room)
                        ),
                        colour,
                    ),
                ];
                vec![spread(head, took, width, Some(entry))]
            }
        };
        rows.extend(self.reasoning(
            &reply.reasoning,
            width,
            fold,
            entry,
        ));
        if self.options.expanded.contains(&entry) {
            rows.extend(self.text(
                &format!("id {}", reply.id),
                2,
                width,
                style::dim(),
                Fold::Unfolded,
                Some(entry),
            ));
        }
        if let ActionStatus::Failed(error) = &reply.status {
            rows.extend(self.text(
                error,
                2,
                width,
                style::failure(),
                fold,
                Some(entry),
            ));
        }
        rows.extend(self.thread(reply.id, width));
        rows
    }

    /// A message: `Message:`, who left it if `who` says,
    /// then what it says, which is left plain, as it is
    /// what was said rather than a heading.
    fn message(
        &self,
        action: &ActionState,
        who: Option<&str>,
        message: &str,
        width: usize,
        fold: Fold,
        entry: Entry,
    ) -> Vec<Row> {
        let kind = format!("{}: ", Kind::Message.word());
        let lead = 2
            + style::width(&kind)
            + who.map_or(0, |who| style::width(who) + 2);
        let mut lines = style::wrap(
            message,
            width.saturating_sub(lead).max(10),
        );
        folded(&mut lines, fold);
        let colour = style::status(&action.status, false)
            .add_modifier(Modifier::BOLD);
        lines
            .into_iter()
            .enumerate()
            .map(|(at, line)| {
                let mut spans = Vec::new();
                if at == 0 {
                    spans.extend([
                        self.glyph(action, false),
                        Span::raw(" "),
                        Span::styled(kind.clone(), colour),
                    ]);
                    if let Some(who) = who {
                        spans.push(Span::styled(
                            format!("{who}  "),
                            style::controller(who),
                        ));
                    }
                } else {
                    spans.push(Span::raw(" ".repeat(lead)));
                }
                spans.push(Span::raw(line));
                row(spans, Some(entry))
            })
            .collect()
    }

    /// The reasoning of an action, in grey under it: its
    /// first line, or all of it unfolded.
    fn reasoning(
        &self,
        reasoning: &str,
        width: usize,
        fold: Fold,
        entry: Entry,
    ) -> Vec<Row> {
        if reasoning.trim().is_empty() {
            return Vec::new();
        }
        match fold {
            Fold::Folded => {
                let line = style::truncate(
                    &summary::one_line(reasoning),
                    width.saturating_sub(2),
                );
                vec![row(
                    vec![Span::styled(
                        format!("  {line}"),
                        style::dim(),
                    )],
                    Some(entry),
                )]
            }
            Fold::Unfolded => {
                self.text(
                    reasoning,
                    2,
                    width,
                    style::dim(),
                    fold,
                    Some(entry),
                )
            }
        }
    }

    /// What became of a call, under it: `⎿  ` and its
    /// lines.
    fn body(
        &self,
        lines: &[summary::Line],
        hidden: usize,
        width: usize,
        entry: Entry,
    ) -> Vec<Row> {
        let room = width.saturating_sub(5).max(10);
        let mut rows: Vec<Row> = lines
            .iter()
            .enumerate()
            .map(|(at, line)| {
                let lead = if at == 0 {
                    "  ⎿  "
                } else {
                    "     "
                };
                let colour = match line.style {
                    LineStyle::Plain => Style::new(),
                    LineStyle::Added => style::success(),
                    LineStyle::Removed
                    | LineStyle::Error => style::failure(),
                    LineStyle::Note => style::dim(),
                };
                row(
                    vec![
                        Span::styled(lead, style::dim()),
                        Span::styled(
                            style::truncate(
                                &line.text, room,
                            ),
                            colour,
                        ),
                    ],
                    Some(entry),
                )
            })
            .collect();
        if hidden > 0 {
            let lead = if lines.is_empty() {
                "  ⎿  "
            } else {
                "     "
            };
            rows.push(row(
                vec![Span::styled(
                    format!(
                        "{lead}… +{}",
                        summary::plural(hidden, "line")
                    ),
                    style::dim(),
                )],
                Some(entry),
            ));
        }
        rows
    }

    /// The glyph of an action: spinning while it runs, then
    /// how it ended.
    fn glyph(
        &self,
        action: &ActionState,
        queued: bool,
    ) -> Span<'static> {
        let glyph = match (&action.status, queued) {
            (ActionStatus::Running, true) => "○",
            (ActionStatus::Running, false) => {
                style::spinner(self.start, self.options.now)
            }
            (ActionStatus::Finished(_), _) => "✓",
            (ActionStatus::Failed(_), _) => "✗",
            (ActionStatus::Cancelled, _) => "⊘",
        };
        Span::styled(
            glyph,
            style::status(&action.status, queued),
        )
    }

    /// Who decided on the action `id`: its controller, or
    /// its task for a pre or post action.
    fn who(
        &self,
        id: Uuid,
    ) -> String {
        match self.run.decided_by(id) {
            Some(controller) => controller.to_string(),
            None => {
                self.run
                    .task_of(id)
                    .map(|task| {
                        self.run.tasks()[task].name.clone()
                    })
                    .unwrap_or_default()
            }
        }
    }

    /// The first message of a subtask's chat: who started
    /// it, and what for.
    fn started(
        &self,
        task: usize,
        width: usize,
    ) -> Vec<Row> {
        let state = &self.run.tasks()[task];
        let by = state.started_by.map(|action| {
            format!(
                " · started by {} with {}",
                self.who(action),
                summary::short_id(action)
            )
        });
        let mut rows = vec![row(
            vec![
                Span::styled("◆ ", style::dim()),
                Span::styled(
                    state.name.clone(),
                    style::bold(),
                ),
                Span::styled(
                    by.unwrap_or_default(),
                    style::dim(),
                ),
            ],
            None,
        )];
        if let Some(goal) = &state.goal {
            rows.extend(self.text(
                goal,
                2,
                width,
                style::dim(),
                Fold::Unfolded,
                None,
            ));
        }
        rows
    }

    /// The last message of a subtask's chat: how it ended.
    fn ended(
        &self,
        task: usize,
    ) -> Vec<Row> {
        let state = &self.run.tasks()[task];
        let (glyph, status) = style::task_status(
            state,
            self.start,
            self.options.now,
        );
        let mut spans = vec![
            Span::styled("◆ ", style::dim()),
            Span::styled(state.name.clone(), style::bold()),
            Span::raw(" "),
            glyph,
        ];
        spans.push(Span::raw(format!(" {status}")));
        if let Some(ended) = state.ended_at {
            spans.push(Span::styled(
                format!(
                    " · {}",
                    style::duration(
                        ended.saturating_duration_since(
                            state.started_at
                        )
                    )
                ),
                style::dim(),
            ));
        }
        if let Some(crate::tui::TaskEnd::Failed(why)) =
            &state.end
        {
            spans.push(Span::styled(
                format!(" · {}", summary::one_line(why)),
                style::failure(),
            ));
        }
        vec![row(spans, None)]
    }

    fn warning(
        &self,
        message: &str,
        width: usize,
    ) -> Vec<Row> {
        style::wrap(
            message,
            width.saturating_sub(2).max(10),
        )
        .into_iter()
        .enumerate()
        .map(|(at, line)| {
            let glyph = if at == 0 {
                "⚠ "
            } else {
                "  "
            };
            row(
                vec![Span::styled(
                    format!("{glyph}{line}"),
                    style::warning(),
                )],
                None,
            )
        })
        .collect()
    }

    /// `text`, led by `label` in bold (`Reasoning: …`), and
    /// wrapped under itself rather than under the label, so
    /// that the label stands out.
    fn labelled(
        &self,
        label: &str,
        text: &str,
        indent: usize,
        width: usize,
        fold: Fold,
        entry: Option<Entry>,
    ) -> Vec<Row> {
        if text.trim().is_empty() {
            return Vec::new();
        }
        let lead = format!("{label}: ");
        let hang = style::width(&lead);
        let mut lines = style::wrap(
            text,
            width.saturating_sub(indent + hang).max(10),
        );
        folded(&mut lines, fold);
        lines
            .into_iter()
            .enumerate()
            .map(|(at, line)| {
                let lead = if at == 0 {
                    Span::styled(
                        lead.clone(),
                        style::bold(),
                    )
                } else {
                    Span::raw(" ".repeat(hang))
                };
                row(
                    vec![
                        Span::raw(" ".repeat(indent)),
                        lead,
                        Span::raw(line),
                    ],
                    entry,
                )
            })
            .collect()
    }

    /// `text`, wrapped and indented by `indent`, and cut to
    /// a few lines if folded.
    fn text(
        &self,
        text: &str,
        indent: usize,
        width: usize,
        colour: Style,
        fold: Fold,
        entry: Option<Entry>,
    ) -> Vec<Row> {
        let mut lines = style::wrap(
            text,
            width.saturating_sub(indent).max(10),
        );
        folded(&mut lines, fold);
        lines
            .into_iter()
            .map(|line| {
                row(
                    vec![
                        Span::raw(" ".repeat(indent)),
                        Span::styled(line, colour),
                    ],
                    entry,
                )
            })
            .collect()
    }
}

/// What `call` is about, cut to `max` columns: a tool's
/// argument gives way before its name does.
fn text_within(
    call: &Call,
    max: usize,
) -> String {
    match call.kind {
        Kind::Tool => {
            let room = max
                .saturating_sub(
                    style::width(&call.name) + 2,
                )
                .max(8);
            format!(
                "{}({})",
                call.name,
                style::truncate(&call.argument, room)
            )
        }
        _ => style::truncate(&call.argument, max.max(8)),
    }
}

/// `lines`, cut to a few if folded, saying how many were
/// left out.
fn folded(
    lines: &mut Vec<String>,
    fold: Fold,
) {
    if fold == Fold::Folded && lines.len() > TEXT_FOLDED {
        let hidden = lines.len() - TEXT_FOLDED + 1;
        lines.truncate(TEXT_FOLDED - 1);
        lines.push(format!(
            "… +{}",
            summary::plural(hidden, "line")
        ));
    }
}

/// What more there is to tell of a decision: its model, the
/// tokens it was billed for, and its id.
fn details(decision: &DecisionItem) -> String {
    let mut facts = Vec::new();
    if let Some(model) = &decision.model {
        facts.push(model.clone());
    }
    if let Some(tokens) = decision.tokens {
        facts.push(format!(
            "input {}",
            style::count(tokens.input)
        ));
        if tokens.cache_read > 0 {
            facts.push(format!(
                "cache read {}",
                style::count(tokens.cache_read)
            ));
        }
        if tokens.cache_write > 0 {
            facts.push(format!(
                "cache write {}",
                style::count(tokens.cache_write)
            ));
        }
        facts.push(format!(
            "output {}",
            style::count(tokens.output)
        ));
    }
    facts.push(format!(
        "decision {}",
        summary::short_id(decision.id)
    ));
    facts.join(" · ")
}
