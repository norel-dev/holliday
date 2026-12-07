//! The controllers: each one of the run, what it is doing,
//! and what it took all told: the tokens it was billed for,
//! its decisions, and how long it thought over them. Under
//! each, the tasks it takes part in, as folders,
//! with the actions it decided on in each as files: green
//! once done, and grey and spinning while at work. The
//! folder of a task it is done with is folded, unless it is
//! the task shown.
//!
//! ```text
//!  ● engineer                         ✻ thinking 12s
//!    in 48.2k · out 1.9k · cache 40.1k
//!    12 decisions · 3:40 thinking
//!    └─ ⠋ add-feature/
//!       ├─ ✓ Tool: read(Cargo.toml)
//!       ├─ ⠋ Tool: shell(cargo test)
//!       └─ ✓ lint/                          4 actions
//! ```

use std::time::{Duration, Instant};

use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};
use uuid::Uuid;

use super::style;
use crate::tui::{
    ActionState,
    ActionStatus,
    Activity,
    ControllerState,
    DecisionBody,
    ItemKind,
    Phase,
    Run,
    Tokens,
    summary,
};

/// The most actions shown in an open folder: the latest.
const FILES_SHOWN: usize = 6;

/// What a line of the pane is about, which can be shown in
/// the chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Task(usize),
    Action(Uuid),
}

/// A line that can be picked: what it is about, under which
/// controller (by its place in the pane), as a task is
/// under each that takes part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pick {
    pub controller: usize,
    pub target:     Target,
}

/// The pane, drawn: its lines, and those that can be
/// picked.
pub struct Pane {
    pub lines: Vec<Line<'static>>,
    pub picks: Vec<(usize, Pick)>,
}

/// The pane, `width` columns wide, with the task `shown`
/// standing out.
pub fn pane(
    run: &Run,
    shown: usize,
    width: usize,
    now: Instant,
) -> Pane {
    let start = run.started_at().unwrap_or(now);
    let mut pane = Pane {
        lines: vec![Line::from(Span::styled(
            " Controllers",
            style::bold(),
        ))],
        picks: Vec::new(),
    };
    for (index, name) in controllers(run).iter().enumerate()
    {
        pane.lines.push(Line::default());
        Drawer {
            run,
            name,
            index,
            shown,
            width,
            start,
            now,
        }
        .controller(&mut pane);
    }
    pane
}

/// The names of the controllers of the run: those of the
/// task that was run, in order, then the others as they
/// first appear in the tree.
fn controllers(run: &Run) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for task in run.tree() {
        for controller in &run.tasks()[task].controllers {
            if !names.contains(&controller.name) {
                names.push(controller.name.clone());
            }
        }
    }
    names
}

/// Draws one controller.
struct Drawer<'a> {
    run:   &'a Run,
    name:  &'a str,
    /// Its place in the pane.
    index: usize,
    shown: usize,
    width: usize,
    start: Instant,
    now:   Instant,
}

/// Where a controller is in its part in a task.
struct Part {
    glyph: Span<'static>,
    style: Style,
    done:  bool,
}

/// Something in a folder: an action, or the folder of a
/// subtask.
enum Child<'a> {
    Action(&'a ActionState),
    Task(usize),
}

impl Drawer<'_> {
    fn controller(
        &self,
        pane: &mut Pane,
    ) {
        let tasks = self.run.tasks();
        let states: Vec<&ControllerState> = self
            .run
            .tree()
            .into_iter()
            .filter_map(|task| self.state(task))
            .collect();
        // What it is doing: thinking anywhere, or else
        // waiting anywhere, or else what it is doing on the
        // first task it takes part in.
        let now_doing = states
            .iter()
            .find(|state| {
                matches!(
                    state.activity,
                    Activity::Deciding { .. }
                )
            })
            .or_else(|| {
                states.iter().find(|state| {
                    matches!(
                        state.activity,
                        Activity::Waiting { .. }
                    )
                })
            })
            .or(states.first());
        let colour = style::controller(self.name);
        let left = Line::from(vec![
            Span::styled(" ● ", colour),
            Span::styled(self.name.to_string(), colour),
        ]);
        let right = match now_doing {
            Some(state) => {
                let (glyph, doing) = style::activity(
                    state.activity,
                    state.standing,
                    self.start,
                    self.now,
                );
                vec![
                    glyph,
                    Span::styled(
                        format!(" {doing}"),
                        style::dim(),
                    ),
                ]
            }
            None => Vec::new(),
        };
        pane.lines
            .push(style::spread(left, right, self.width));

        let mut tokens = Tokens::default();
        let (mut decisions, mut thinking) =
            (0, Duration::ZERO);
        for state in &states {
            tokens += state.tokens;
            decisions += state.decisions;
            thinking += state.thinking;
        }
        if !tokens.is_empty() {
            let mut facts = vec![
                format!(
                    "in {}",
                    style::count(tokens.sent())
                ),
                format!(
                    "out {}",
                    style::count(tokens.output)
                ),
            ];
            if tokens.cache_read > 0 {
                facts.push(format!(
                    "cache {}",
                    style::count(tokens.cache_read)
                ));
            }
            pane.lines.push(self.facts(&facts));
        }
        let mut facts = vec![summary::plural(
            decisions as usize,
            "decision",
        )];
        if !thinking.is_zero() {
            facts.push(format!(
                "{} thinking",
                style::duration(thinking)
            ));
        }
        pane.lines.push(self.facts(&facts));

        let roots: Vec<usize> = (0..tasks.len())
            .filter(|task| {
                tasks[*task].parent.is_none()
                    && self.involved(*task)
            })
            .collect();
        for (at, root) in roots.iter().enumerate() {
            let (first, rest) =
                branch(at + 1 == roots.len());
            self.folder(
                *root,
                &format!("   {first}"),
                &format!("   {rest}"),
                pane,
            );
        }
    }

    fn facts(
        &self,
        facts: &[String],
    ) -> Line<'static> {
        Line::from(Span::styled(
            style::truncate(
                &format!("   {}", facts.join(" · ")),
                self.width,
            ),
            style::dim(),
        ))
    }

    /// The folder of `task`, its first line led by `first`
    /// and the others by `rest`.
    fn folder(
        &self,
        task: usize,
        first: &str,
        rest: &str,
        pane: &mut Pane,
    ) {
        let part = self.part(task);
        let collapsed = part.done && task != self.shown;
        let actions = self.actions(task);
        let mut name_style = part.style;
        if task == self.shown {
            name_style = name_style.add_modifier(
                Modifier::BOLD | Modifier::UNDERLINED,
            );
        }
        let room = self
            .width
            .saturating_sub(style::width(first) + 3 + 12);
        let left = Line::from(vec![
            Span::styled(first.to_string(), style::dim()),
            part.glyph,
            Span::raw(" "),
            Span::styled(
                style::truncate(
                    &format!(
                        "{}/",
                        self.run.tasks()[task].name
                    ),
                    room,
                ),
                name_style,
            ),
        ]);
        let right = match collapsed && !actions.is_empty() {
            true => {
                vec![Span::styled(
                    summary::plural(
                        actions.len(),
                        "action",
                    ),
                    style::dim(),
                )]
            }
            false => Vec::new(),
        };
        pane.picks.push((
            pane.lines.len(),
            Pick {
                controller: self.index,
                target:     Target::Task(task),
            },
        ));
        pane.lines
            .push(style::spread(left, right, self.width));
        if collapsed {
            return;
        }

        let subtasks: Vec<usize> = self.run.tasks()[task]
            .children
            .iter()
            .copied()
            .filter(|child| self.involved(*child))
            .collect();
        // A subtask it takes part in is its folder, rather
        // than the action that started it.
        let actions: Vec<(Instant, &ActionState)> = actions
            .into_iter()
            .filter(|(_, action)| {
                !self.run.subtask(action.id).is_some_and(
                    |subtask| subtasks.contains(&subtask),
                )
            })
            .collect();
        let earlier =
            actions.len().saturating_sub(FILES_SHOWN);
        let mut children: Vec<(Instant, Child)> = actions
            .into_iter()
            .skip(earlier)
            .map(|(at, action)| (at, Child::Action(action)))
            .collect();
        children.extend(subtasks.into_iter().map(
            |child| {
                (
                    self.run.tasks()[child].started_at,
                    Child::Task(child),
                )
            },
        ));
        children.sort_by_key(|(at, _)| *at);

        if earlier > 0 {
            let more = if children.is_empty() {
                "└─ "
            } else {
                "├─ "
            };
            pane.lines.push(Line::from(Span::styled(
                format!("{rest}{more}… {earlier} earlier"),
                style::dim(),
            )));
        }
        for (at, (_, child)) in children.iter().enumerate()
        {
            let (branch, below) =
                branch(at + 1 == children.len());
            match child {
                Child::Action(action) => {
                    self.file(
                        action,
                        &format!("{rest}{branch}"),
                        pane,
                    )
                }
                Child::Task(child) => {
                    self.folder(
                        *child,
                        &format!("{rest}{branch}"),
                        &format!("{rest}{below}"),
                        pane,
                    )
                }
            }
        }
    }

    fn file(
        &self,
        action: &ActionState,
        lead: &str,
        pane: &mut Pane,
    ) {
        let glyph = match action.status {
            ActionStatus::Running => {
                style::spinner(self.start, self.now)
            }
            ActionStatus::Finished(_) => "✓",
            ActionStatus::Failed(_) => "✗",
            ActionStatus::Cancelled => "⊘",
        };
        let colour = style::status(&action.status, false);
        let call = summary::call(&action.action, self.run);
        let kind = format!("{}: ", call.kind.word());
        let room = self.width.saturating_sub(
            style::width(lead) + 2 + style::width(&kind),
        );
        let line = Line::from(vec![
            Span::styled(lead.to_string(), style::dim()),
            Span::styled(glyph, colour),
            Span::raw(" "),
            Span::styled(
                kind,
                colour.add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                style::truncate(&call.text(), room),
                colour,
            ),
        ]);
        pane.picks.push((
            pane.lines.len(),
            Pick {
                controller: self.index,
                target:     Target::Action(action.id),
            },
        ));
        pane.lines.push(line);
    }

    /// Where the controller is in its part in `task`: done
    /// once it ended its part, or the task ended; at work
    /// while it decides or waits, or an action it decided
    /// on runs.
    fn part(
        &self,
        task: usize,
    ) -> Part {
        let state = &self.run.tasks()[task];
        let controller = self.state(task);
        let done = |glyph: &'static str, style: Style| {
            Part {
                glyph: Span::styled(glyph, style),
                style,
                done: true,
            }
        };
        let working = Part {
            glyph: Span::styled(
                style::spinner(self.start, self.now),
                style::working(),
            ),
            style: style::working(),
            done:  false,
        };
        match controller
            .map(|controller| controller.activity)
        {
            Some(Activity::Completed) => {
                return done("✓", style::success());
            }
            Some(Activity::Rejected) => {
                return done("✗", style::failure());
            }
            _ => {}
        }
        if let Some(end) = &state.end {
            let (glyph, _, colour) = style::end(end);
            return done(glyph, colour);
        }
        if state.phase == Phase::Over {
            return done("✓", style::dim());
        }
        match controller
            .map(|controller| controller.activity)
        {
            Some(
                Activity::Deciding {
                    ..
                }
                | Activity::Waiting {
                    ..
                },
            ) => working,
            Some(Activity::Stopped) => {
                done("■", style::dim())
            }
            // A task it is not in, but a subtask of it is:
            // it is at work as the task is.
            None => working,
            _ if self.actions(task).iter().any(
                |(_, action)| action.status.is_running(),
            ) =>
            {
                working
            }
            _ => {
                Part {
                    glyph: Span::styled("○", style::dim()),
                    style: style::dim(),
                    done:  false,
                }
            }
        }
    }

    /// The controller on `task`, if it takes part in it.
    fn state(
        &self,
        task: usize,
    ) -> Option<&ControllerState> {
        self.run.tasks()[task]
            .controllers
            .iter()
            .find(|controller| controller.name == self.name)
    }

    /// Whether the controller takes part in `task`, or in a
    /// task under it.
    fn involved(
        &self,
        task: usize,
    ) -> bool {
        self.state(task).is_some()
            || self.run.tasks()[task]
                .children
                .iter()
                .any(|child| self.involved(*child))
    }

    /// The actions the controller decided on on `task`,
    /// with when.
    fn actions(
        &self,
        task: usize,
    ) -> Vec<(Instant, &ActionState)> {
        self.run
            .items()
            .iter()
            .filter(|item| item.task == task)
            .filter_map(|item| {
                match &item.kind {
                    ItemKind::Decision(decision)
                        if decision.controller
                            == self.name =>
                    {
                        match &decision.body {
                            DecisionBody::Continue {
                                actions,
                                ..
                            } => {
                                Some(actions.iter().map(
                                    move |action| {
                                        (item.at, action)
                                    },
                                ))
                            }
                            DecisionBody::End {
                                ..
                            } => None,
                        }
                    }
                    _ => None,
                }
            })
            .flatten()
            .collect()
    }
}

/// The branch before the last thing in a folder, or
/// another, and what leads the lines under it.
fn branch(last: bool) -> (&'static str, &'static str) {
    if last {
        ("└─ ", "   ")
    } else {
        ("├─ ", "│  ")
    }
}
