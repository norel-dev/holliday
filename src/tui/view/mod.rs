//! Drawing a run on a terminal frame.
//!
//! ```text
//!  holliday ▸ feature  ⠋ working · 4:12 · 23 decisions · ↑182k ↓9.1k tokens
//!  ● engineer · decision 2          ↑18.2k ↓412 · 8s │ Controllers
//!    Reasoning: Add the flag, then test it.           │
//!    ⠋ Tool: shell(cargo test)  #a3f2            41s  │ ● engineer   ✻ thinking 12s
//!      ⎿  test runner::tests::cancel ... ok           │   in 18.2k · out 412
//!      └─ ✓ Message: designer  slow, but passing      │   └─ ⠋ feature/
//!  ↪ designer answered #c09e ↑                        │      └─ ⠋ Tool: shell(cargo test)
//!  ↑↓ select · ⏎ expand · tab controllers · G follow · e unfold all · s sidebar
//! ```
//!
//! On the left is the chat of the task shown (see `chat`),
//! on the right the controllers (see `controllers`).
//! Drawing is a function of the run, of what whoever
//! watches asked to see ([`View`]), and of the time, which
//! spinners and running clocks show.

mod chat;
mod controllers;
mod style;

use std::{collections::HashSet, time::Instant};

use chat::{Entry, Placed};
use controllers::{Pick, Target};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::Modifier,
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
};

use super::{
    Run,
    summary::{Fold, plural},
};
use crate::core::action::ContinueActionType;

/// The columns the controllers take.
const SIDEBAR_WIDTH: u16 = 44;
/// The narrowest terminal the controllers are shown on.
const SIDEBAR_FROM: u16 = 100;

/// What whoever watches the run asked to see.
#[derive(Debug, Clone)]
pub struct View {
    /// The task whose chat is shown. The task that was
    /// run, at first.
    scope:      usize,
    focus:      Focus,
    /// What is selected in the chat, if anything.
    selected:   Option<Selected>,
    /// The entries of the chat unfolded.
    expanded:   HashSet<Entry>,
    fold:       Fold,
    sidebar:    bool,
    /// Something to tell whoever watches, in place of the
    /// keys.
    notice:     Option<String>,
    /// The line of the chat at the top, or `None` to
    /// follow its end.
    top:        Option<usize>,
    /// How far the selected entry was drawn below the top,
    /// so that it stays put as the chat grows above it.
    /// `None` once the chat was scrolled.
    anchor:     Option<isize>,
    /// Whether to scroll the selected entry into sight
    /// when next drawn.
    reveal:     bool,
    /// The chat as last drawn.
    drawn:      Drawn,
    /// What is picked in the controllers, which the keys
    /// move while they have the focus.
    pick:       Option<Pick>,
    /// The line of the controllers at the top.
    pane_top:   usize,
    /// What could be picked in the controllers, as last
    /// drawn, and whether they were.
    picks:      Vec<Pick>,
    pane_drawn: bool,
}

/// Where the keys go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    Chat,
    Controllers,
}

/// An entry of the chat, where it is the `occurrence`th
/// time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Selected {
    entry:      Entry,
    occurrence: usize,
}

impl Selected {
    fn first(entry: Entry) -> Self {
        Selected {
            entry,
            occurrence: 0,
        }
    }
}

/// How the chat was last drawn: how many lines it had, how
/// many were shown, and where its entries were.
#[derive(Debug, Clone, Default)]
struct Drawn {
    total:  usize,
    shown:  usize,
    placed: Vec<Placed>,
}

impl Default for View {
    fn default() -> Self {
        View {
            scope:      0,
            focus:      Focus::Chat,
            selected:   None,
            expanded:   HashSet::new(),
            fold:       Fold::Folded,
            sidebar:    true,
            notice:     None,
            top:        None,
            anchor:     None,
            reveal:     false,
            drawn:      Drawn::default(),
            pick:       None,
            pane_top:   0,
            picks:      Vec::new(),
            pane_drawn: false,
        }
    }
}

impl View {
    pub fn is_following(&self) -> bool {
        self.top.is_none()
    }

    /// Selects the next thing, or the one before if not
    /// `forward`: of the chat, or of the controllers if
    /// they have the focus. Selecting past the end of the
    /// chat follows it again.
    pub fn select(
        &mut self,
        forward: bool,
    ) {
        if self.focus == Focus::Controllers {
            let at = self.pick.and_then(|pick| {
                self.picks.iter().position(|p| *p == pick)
            });
            let next = match (at, forward) {
                (None, _) => 0,
                (Some(at), true) => {
                    (at + 1).min(
                        self.picks.len().saturating_sub(1),
                    )
                }
                (Some(at), false) => at.saturating_sub(1),
            };
            self.pick = self.picks.get(next).copied();
            return;
        }
        let placed = &self.drawn.placed;
        let at = self.selected.and_then(|selected| {
            placed.iter().position(|placed| {
                placed.entry == selected.entry
                    && placed.occurrence
                        == selected.occurrence
            })
        });
        let next = match (at, forward) {
            (None, true) => return,
            (None, false) => placed.len().checked_sub(1),
            (Some(at), true) => {
                Some(at + 1)
                    .filter(|next| *next < placed.len())
            }
            (Some(at), false) => Some(at.saturating_sub(1)),
        };
        match next.and_then(|next| placed.get(next)) {
            Some(placed) => {
                self.selected = Some(Selected {
                    entry:      placed.entry,
                    occurrence: placed.occurrence,
                });
                self.top = Some(self.current_top());
                self.reveal = true;
            }
            None => self.follow(),
        }
    }

    /// Scrolls the chat a page up, or down if not `up`:
    /// down to its end follows it again.
    pub fn page(
        &mut self,
        up: bool,
    ) {
        let Drawn {
            total,
            shown,
            ..
        } = self.drawn;
        let page = shown.max(1);
        let top = self.current_top();
        self.anchor = None;
        self.top = match up {
            true => Some(top.saturating_sub(page)),
            false => {
                Some(top + page).filter(|top| {
                    top + shown < total
                        || self.selected.is_some()
                })
            }
        };
    }

    /// Goes to the start: of the chat, selecting its first
    /// entry, or of the controllers.
    pub fn scroll_to_start(&mut self) {
        match self.focus {
            Focus::Controllers => {
                self.pick = self.picks.first().copied()
            }
            Focus::Chat => {
                self.selected = self
                    .drawn
                    .placed
                    .first()
                    .map(|placed| {
                        Selected {
                            entry:      placed.entry,
                            occurrence: placed.occurrence,
                        }
                    });
                self.top = Some(0);
                self.anchor = None;
            }
        }
    }

    /// Follows the end of the chat, with nothing selected.
    pub fn follow(&mut self) {
        match self.focus {
            Focus::Controllers => {
                self.pick = self.picks.last().copied()
            }
            Focus::Chat => {
                self.selected = None;
                self.top = None;
                self.anchor = None;
            }
        }
    }

    /// Opens what is selected: a subtask's chat; where a
    /// reply is, from the line it left; or what more there
    /// is to tell of anything else. Picked
    /// in the controllers, a task or an action is shown in
    /// the chat.
    pub fn open(
        &mut self,
        run: &Run,
    ) {
        if self.focus == Focus::Controllers {
            match self.pick.map(|pick| pick.target) {
                Some(Target::Task(task)) => {
                    self.show_task(task)
                }
                Some(Target::Action(action)) => {
                    if let Some(task) = run.task_of(action)
                    {
                        self.show_task(task);
                        self.select_entry(Selected::first(
                            Entry::Action(action),
                        ));
                    }
                }
                None => {}
            }
            return;
        }
        let Some(selected) = self.selected else {
            self.notify("Select something with ↑↓ first.");
            return;
        };
        match selected.entry {
            Entry::Action(action) => {
                match run
                    .subtask(action)
                    .filter(|_| is_task(run, action))
                {
                    Some(subtask) => {
                        self.show_task(subtask)
                    }
                    None => {
                        self.toggle_expanded(selected.entry)
                    }
                }
            }
            Entry::Stub(reply) => {
                let is_action = self
                    .drawn
                    .placed
                    .iter()
                    .any(|placed| {
                        placed.entry == Entry::Action(reply)
                    });
                let entry = if is_action {
                    Entry::Action(reply)
                } else {
                    Entry::Decision(reply)
                };
                self.select_entry(Selected::first(entry));
            }
            Entry::Decision(_) => {
                self.toggle_expanded(selected.entry)
            }
        }
    }

    /// Goes back: from the controllers to the chat, or from
    /// a subtask's chat to that of the task that started
    /// it, or else stops selecting.
    pub fn back(
        &mut self,
        run: &Run,
    ) {
        if self.focus == Focus::Controllers {
            self.focus = Focus::Chat;
            return;
        }
        let task = &run.tasks()[self.scope];
        match task.parent {
            Some(parent) => {
                let started_by = task.started_by;
                self.show_task(parent);
                if let Some(action) = started_by {
                    self.select_entry(Selected::first(
                        Entry::Action(action),
                    ));
                }
            }
            None => self.follow(),
        }
    }

    /// Gives the focus to the controllers, or back to the
    /// chat.
    pub fn toggle_focus(&mut self) {
        match self.focus {
            Focus::Chat if !self.pane_drawn => self.notify(
                "The controllers are hidden: s shows them, on a terminal 100 columns wide or more.",
            ),
            Focus::Chat => {
                self.focus = Focus::Controllers;
                if self.pick.is_none_or(|pick| !self.picks.contains(&pick)) {
                    self.pick = self.picks.first().copied();
                }
            }
            Focus::Controllers => self.focus = Focus::Chat,
        }
    }

    pub fn toggle_fold(&mut self) {
        self.fold = match self.fold {
            Fold::Folded => Fold::Unfolded,
            Fold::Unfolded => Fold::Folded,
        };
        self.reveal = true;
    }

    pub fn toggle_sidebar(&mut self) {
        self.sidebar = !self.sidebar;
        self.focus = Focus::Chat;
    }

    pub fn notify(
        &mut self,
        notice: impl Into<String>,
    ) {
        self.notice = Some(notice.into());
    }

    pub fn clear_notice(&mut self) { self.notice = None; }

    fn show_task(
        &mut self,
        task: usize,
    ) {
        self.scope = task;
        self.focus = Focus::Chat;
        self.follow();
    }

    fn select_entry(
        &mut self,
        selected: Selected,
    ) {
        self.selected = Some(selected);
        self.top = Some(self.current_top());
        self.anchor = None;
        self.reveal = true;
    }

    fn toggle_expanded(
        &mut self,
        entry: Entry,
    ) {
        if !self.expanded.remove(&entry) {
            self.expanded.insert(entry);
        }
        self.reveal = true;
    }

    /// The line of the chat at the top, as last drawn.
    fn current_top(&self) -> usize {
        let Drawn {
            total,
            shown,
            ..
        } = self.drawn;
        self.top.unwrap_or(total.saturating_sub(shown))
    }
}

/// Whether the action `id` starts a subtask.
fn is_task(
    run: &Run,
    id: uuid::Uuid,
) -> bool {
    run.action(id).is_some_and(|action| {
        matches!(
            action.action,
            ContinueActionType::Task { .. }
        )
    })
}

/// Draws the run on the frame, as `view` asks, at `now`.
pub fn draw(
    frame: &mut Frame,
    run: &Run,
    view: &mut View,
    now: Instant,
) {
    let area = frame.area();
    if run.tasks().is_empty() {
        frame.render_widget(
            Paragraph::new(Line::styled(
                " holliday ▸ starting…",
                style::dim(),
            )),
            area,
        );
        return;
    }
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(area);

    frame.render_widget(
        Paragraph::new(header_line(run, view.scope, now)),
        header,
    );
    view.pane_drawn =
        view.sidebar && area.width >= SIDEBAR_FROM;
    if view.pane_drawn {
        let [chat, pane] = Layout::horizontal([
            Constraint::Min(40),
            Constraint::Length(SIDEBAR_WIDTH),
        ])
        .areas(body);
        draw_chat(frame, run, view, chat, now);
        draw_pane(frame, run, view, pane, now);
    } else {
        view.focus = Focus::Chat;
        draw_chat(frame, run, view, body, now);
    }
    frame.render_widget(
        Paragraph::new(footer_line(run, view)),
        footer,
    );
}

fn draw_chat(
    frame: &mut Frame,
    run: &Run,
    view: &mut View,
    area: Rect,
    now: Instant,
) {
    // A column at the right, as the chat has no border, and
    // one at the left for the mark beside what is selected.
    let area = Rect {
        width: area.width.saturating_sub(1),
        ..area
    };
    let width = area.width.saturating_sub(1) as usize;
    let options = chat::Options {
        fold: view.fold,
        expanded: &view.expanded,
        width,
        now,
    };
    let chat = chat::chat(run, view.scope, &options);
    let shown = area.height as usize;
    let total = chat.lines.len();
    let last_top = total.saturating_sub(shown);

    let selected = view.selected.and_then(|selected| {
        chat.placed
            .iter()
            .find(|placed| {
                placed.entry == selected.entry
                    && placed.occurrence
                        == selected.occurrence
            })
            .copied()
    });
    if selected.is_none() {
        view.selected = None;
    }
    let mut top =
        view.top.map_or(last_top, |top| top.min(last_top));
    if let Some(placed) = selected {
        if view.reveal {
            if placed.first < top {
                top = placed.first;
            } else if placed.last >= top + shown {
                // Its start, if it is too long to be shown
                // whole.
                top = (placed.last + 1)
                    .saturating_sub(shown)
                    .min(placed.first);
            }
        } else if let Some(anchor) = view.anchor {
            top = (placed.first as isize - anchor)
                .clamp(0, last_top as isize)
                as usize;
        }
        top = top.min(last_top);
        view.top = Some(top);
        view.anchor =
            Some(placed.first as isize - top as isize);
    }
    view.reveal = false;

    let below = total.saturating_sub(top + shown);
    let mut visible: Vec<Line> = chat
        .lines
        .into_iter()
        .enumerate()
        .skip(top)
        .take(shown)
        .map(|(at, mut line)| {
            let marked = selected.is_some_and(|placed| {
                (placed.first..=placed.last).contains(&at)
            });
            let mark = if marked {
                Span::styled("▌", style::selected())
            } else {
                Span::raw(" ")
            };
            line.spans.insert(0, mark);
            line
        })
        .collect();
    if below > 0 && !visible.is_empty() {
        let last = visible.len() - 1;
        visible[last] = Line::styled(
            format!(
                "  ↓ {} more · G to follow",
                plural(below, "line")
            ),
            style::warning(),
        );
    }
    view.drawn = Drawn {
        total,
        shown,
        placed: chat.placed,
    };
    frame.render_widget(Paragraph::new(visible), area);
}

fn draw_pane(
    frame: &mut Frame,
    run: &Run,
    view: &mut View,
    area: Rect,
    now: Instant,
) {
    let block = Block::new()
        .borders(Borders::LEFT)
        .border_style(style::dim());
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let pane = controllers::pane(
        run,
        view.scope,
        inner.width as usize,
        now,
    );
    view.picks =
        pane.picks.iter().map(|(_, pick)| *pick).collect();
    let focused = view.focus == Focus::Controllers;
    if focused
        && view
            .pick
            .is_none_or(|pick| !view.picks.contains(&pick))
    {
        view.pick = view.picks.first().copied();
    }
    let picked =
        view.pick.filter(|_| focused).and_then(|pick| {
            pane.picks
                .iter()
                .find(|(_, p)| *p == pick)
                .map(|(line, _)| *line)
        });
    let shown = inner.height as usize;
    if let Some(line) = picked {
        if line < view.pane_top {
            view.pane_top = line;
        } else if line >= view.pane_top + shown {
            view.pane_top = line + 1 - shown;
        }
    }
    view.pane_top = view
        .pane_top
        .min(pane.lines.len().saturating_sub(shown));
    let lines: Vec<Line> = pane
        .lines
        .into_iter()
        .enumerate()
        .skip(view.pane_top)
        .take(shown)
        .map(|(at, line)| {
            if Some(at) == picked {
                line.patch_style(
                    ratatui::style::Style::new()
                        .add_modifier(Modifier::REVERSED),
                )
            } else {
                line
            }
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), inner);
}

/// The name of the run, the task shown, and where the run
/// stands.
fn header_line(
    run: &Run,
    scope: usize,
    now: Instant,
) -> Vec<Line<'static>> {
    let start = run.started_at().unwrap_or(now);
    let root = &run.tasks()[0];
    let (glyph, status) = match run.ended() {
        Some((_, end)) => {
            let (glyph, word, colour) = style::end(end);
            (Span::styled(glyph, colour), word)
        }
        None => style::task_status(root, start, now),
    };
    let mut spans = vec![
        Span::styled(" holliday ▸ ", style::dim()),
        Span::styled(path(run, scope), style::bold()),
        Span::raw("  "),
    ];
    spans.extend([glyph, Span::raw(format!(" {status}"))]);
    spans.push(Span::styled(
        format!(" · {}", facts(run, now).join(" · ")),
        style::dim(),
    ));
    vec![Line::from(spans)]
}

/// How long the run took, and what it took: decisions and
/// tokens.
fn facts(
    run: &Run,
    now: Instant,
) -> Vec<String> {
    let start = run.started_at().unwrap_or(now);
    let elapsed = run
        .ended()
        .map_or(now, |(ended, _)| *ended)
        .saturating_duration_since(start);
    let tokens = run.tokens();
    let mut facts = vec![
        style::duration(elapsed),
        plural(run.decision_count(), "decision"),
    ];
    if run.tasks().len() > 1 {
        facts
            .push(plural(run.tasks().len() - 1, "subtask"));
    }
    if !tokens.is_empty() {
        facts.push(format!(
            "↑{} ↓{} tokens",
            style::count(tokens.sent()),
            style::count(tokens.output)
        ));
    }
    facts
}

/// One line on how the run went, as plain text, for once
/// the screen is given back.
pub fn summary(
    run: &Run,
    now: Instant,
) -> String {
    let name = run
        .tasks()
        .first()
        .map_or("", |task| task.name.as_str());
    let word = run
        .ended()
        .map_or("stopped", |(_, end)| style::end(end).1);
    format!(
        "holliday ▸ {name} {word} · {}",
        facts(run, now).join(" · ")
    )
}

/// The keys, or how the run ended, or a notice.
fn footer_line(
    run: &Run,
    view: &View,
) -> Line<'static> {
    if let Some(notice) = &view.notice {
        return Line::styled(
            format!(" {notice}"),
            style::warning(),
        );
    }
    let keys = match view.focus {
        Focus::Controllers => {
            String::from(
                "↑↓ pick · ⏎ show in the chat · tab chat",
            )
        }
        Focus::Chat => {
            let mut keys = vec!["↑↓ select"];
            if view.selected.is_some() {
                keys.push("⏎ open");
            }
            if run.tasks()[view.scope].parent.is_some() {
                keys.push("esc back");
            }
            if view.pane_drawn {
                keys.push("tab controllers");
            }
            keys.push(if view.is_following() {
                "following"
            } else {
                "G follow"
            });
            keys.push(if view.fold == Fold::Folded {
                "e unfold all"
            } else {
                "e fold all"
            });
            keys.push("s sidebar");
            keys.join(" · ")
        }
    };
    match run.ended() {
        Some((ended, end)) => {
            let took = style::duration(
                ended.saturating_duration_since(
                    run.started_at().unwrap_or(*ended),
                ),
            );
            let (_, word, colour) = style::end(end);
            Line::from(vec![
                Span::styled(
                    format!(" The task {word} in {took}"),
                    colour.add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    " · q to quit · ",
                    style::dim(),
                ),
                Span::styled(keys, style::dim()),
            ])
        }
        None => {
            Line::styled(
                format!(" {keys} · ctrl-c stop"),
                style::dim(),
            )
        }
    }
}

/// The names of the tasks from the one that was run down to
/// `task`.
fn path(
    run: &Run,
    task: usize,
) -> String {
    let mut names = Vec::new();
    let mut at = Some(task);
    while let Some(task) = at {
        names.push(run.tasks()[task].name.as_str());
        at = run.tasks()[task].parent;
    }
    names.reverse();
    names.join(" › ")
}
