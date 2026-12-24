//! The terminal while a run is watched: it takes the screen
//! on stderr, so that stdout still carries the log and
//! nothing else, draws the run as it goes, and gives the
//! screen back however watching ends, a panic included.

use std::{
    collections::HashMap,
    io::{self, IsTerminal, Stderr},
    panic,
    sync::{
        Arc,
        Mutex,
        Once,
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, ThreadId},
    time::{Duration, Instant},
};

use ratatui::{
    Terminal,
    backend::CrosstermBackend,
    crossterm::{
        cursor::{Hide, Show},
        event::{
            self,
            Event as TerminalEvent,
            KeyCode,
            KeyEvent,
            KeyEventKind,
            KeyModifiers,
        },
        execute,
        terminal::{
            EnterAlternateScreen,
            LeaveAlternateScreen,
            disable_raw_mode,
            enable_raw_mode,
        },
    },
};
use tokio::sync::mpsc::UnboundedReceiver;

use super::{
    Event,
    EventKind,
    Run,
    TaskEnd,
    ToolDisplay,
    view,
};
use crate::{
    core::{log::LogEntry, task::Participant},
    runner::{self, RunError},
};

/// How often the screen is drawn, and keys are read.
const FRAME: Duration = Duration::from_millis(50);

/// How watching ended.
pub enum Watched {
    /// The run ended, and whoever watched it was done
    /// looking: how the run ended.
    Ended(Result<Vec<LogEntry>, RunError>),
    /// Whoever watched stopped the run with ctrl-c before
    /// it ended.
    Interrupted,
}

/// Whether the run can be watched here: the screen is drawn
/// on stderr, which must be a terminal.
pub fn check_terminal() -> Result<(), &'static str> {
    if io::stderr().is_terminal() {
        Ok(())
    } else {
        Err(
            "the run is drawn on stderr, but stderr is not a terminal",
        )
    }
}

/// Runs `run`, and draws it on the terminal from `events`
/// as it goes, until it is over and whoever watches quits,
/// or stops it. `controllers` are those of the task run,
/// which nothing traced says, and `displays` how each of
/// its tools is shown, by the name it is set up under.
pub async fn watch(
    mut events: UnboundedReceiver<Event>,
    controllers: Vec<Participant>,
    displays: HashMap<String, Arc<dyn ToolDisplay>>,
    run: runner::Run,
) -> io::Result<Watched> {
    let mut screen = Screen::take()?;
    let mut running = tokio::spawn(run);
    let mut model = Run::new(controllers, displays);
    let mut view = view::View::default();
    let mut ended: Option<Result<Vec<LogEntry>, RunError>> =
        None;
    let mut frames = tokio::time::interval(FRAME);
    frames.set_missed_tick_behavior(
        tokio::time::MissedTickBehavior::Skip,
    );
    // Whether something changed since the screen was last
    // drawn. While the run goes, it is drawn on every frame
    // all the same, for its spinners and clocks.
    let mut changed = true;
    // How many of the panics held back are shown.
    let mut panicked = 0;

    loop {
        tokio::select! {
            joined = &mut running, if ended.is_none() => {
                // What was traced before the run ended belongs to it.
                while let Ok(event) = events.try_recv() {
                    model.apply(event);
                }
                let result = match joined {
                    Ok(result) => result,
                    Err(error) if error.is_panic() => {
                        drop(screen);
                        panic::resume_unwind(error.into_panic());
                    }
                    Err(error) => return Err(io::Error::other(format!("The run stopped unexpectedly: {error}"))),
                };
                model.finish(Instant::now(), end_of(&result));
                ended = Some(result);
                changed = true;
            }
            Some(event) = events.recv() => {
                model.apply(event);
                while let Ok(event) = events.try_recv() {
                    model.apply(event);
                }
                changed = true;
                continue;
            }
            _ = frames.tick() => {}
        }
        // Panics the runner caught are shown where they
        // happened in the run.
        for message in panics_since(panicked) {
            panicked += 1;
            model.apply(Event {
                at:   Instant::now(),
                kind: EventKind::Warning {
                    task: None,
                    message,
                },
            });
            changed = true;
        }
        while event::poll(Duration::ZERO)? {
            let key = match event::read()? {
                TerminalEvent::Key(key)
                    if key.kind == KeyEventKind::Press =>
                {
                    key
                }
                TerminalEvent::Resize(..) => {
                    changed = true;
                    continue;
                }
                _ => continue,
            };
            changed = true;
            view.clear_notice();
            match command(key) {
                Some(Command::Stop) => return Ok(Watched::Interrupted),
                Some(Command::Quit) => match ended.take() {
                    Some(result) => {
                        drop(screen);
                        eprintln!("{}", view::summary(&model, Instant::now()));
                        return Ok(Watched::Ended(result));
                    }
                    None => view.notify(
                        "The task is still running. Ctrl-c stops it; q quits once it is over.",
                    ),
                },
                Some(Command::Select { forward }) => view.select(forward),
                Some(Command::Page { up }) => view.page(up),
                Some(Command::Start) => view.scroll_to_start(),
                Some(Command::Follow) => view.follow(),
                Some(Command::Open) => view.open(&model),
                Some(Command::Back) => view.back(&model),
                Some(Command::Focus) => view.toggle_focus(),
                Some(Command::Fold) => view.toggle_fold(),
                Some(Command::Sidebar) => view.toggle_sidebar(),
                None => {}
            }
        }
        if changed || ended.is_none() {
            screen.terminal.draw(|frame| {
                view::draw(
                    frame,
                    &model,
                    &mut view,
                    Instant::now(),
                )
            })?;
            changed = false;
        }
    }
}

/// What a key asks for.
#[derive(Debug, PartialEq, Eq)]
enum Command {
    Stop,
    Quit,
    /// Select the next thing, or the one before.
    Select {
        forward: bool,
    },
    /// Scroll the chat a page up, or down.
    Page {
        up: bool,
    },
    Start,
    Follow,
    /// Open what is selected.
    Open,
    Back,
    /// Move the focus between the chat and the controllers.
    Focus,
    Fold,
    Sidebar,
}

fn command(key: KeyEvent) -> Option<Command> {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return match key.code {
            KeyCode::Char('c') => Some(Command::Stop),
            KeyCode::Char('u') => {
                Some(Command::Page {
                    up: true,
                })
            }
            KeyCode::Char('d') => {
                Some(Command::Page {
                    up: false,
                })
            }
            _ => None,
        };
    }
    Some(match key.code {
        KeyCode::Char('q') => Command::Quit,
        KeyCode::Esc => Command::Back,
        KeyCode::Enter => Command::Open,
        KeyCode::Up | KeyCode::Char('k') => {
            Command::Select {
                forward: false,
            }
        }
        KeyCode::Down | KeyCode::Char('j') => {
            Command::Select {
                forward: true,
            }
        }
        KeyCode::PageUp | KeyCode::Char('b') => {
            Command::Page {
                up: true,
            }
        }
        KeyCode::PageDown | KeyCode::Char(' ') => {
            Command::Page {
                up: false,
            }
        }
        KeyCode::Home | KeyCode::Char('g') => {
            Command::Start
        }
        KeyCode::End | KeyCode::Char('G') => {
            Command::Follow
        }
        KeyCode::Tab | KeyCode::BackTab => Command::Focus,
        KeyCode::Char('e') => Command::Fold,
        KeyCode::Char('s') => Command::Sidebar,
        _ => return None,
    })
}

/// How the run ended, as the view tells it.
fn end_of(
    result: &Result<Vec<LogEntry>, RunError>
) -> TaskEnd {
    match result {
        Ok(_) => TaskEnd::Completed,
        Err(RunError::Rejected {
            ..
        }) => TaskEnd::Rejected,
        Err(RunError::Cancelled {
            ..
        }) => TaskEnd::Cancelled,
        Err(error) => TaskEnd::Failed(error.to_string()),
    }
}

/// Whether the screen is taken, so that it is given back
/// only once.
static TAKEN: AtomicBool = AtomicBool::new(false);

/// The thread the screen is drawn from.
static DRAWING: OnceLock<ThreadId> = OnceLock::new();

/// What panics told while the screen was taken, on threads
/// other than the one that draws: those of tools and
/// controllers, which the runner catches.
static PANICS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Warnings held back while the screen was taken.
static WARNINGS: Mutex<Vec<String>> =
    Mutex::new(Vec::new());

/// Writes a warning to stderr, once the screen is given
/// back if it is taken.
pub(super) fn write_warning(message: String) {
    let Ok(mut held) = WARNINGS.lock() else {
        return;
    };
    // Read under the lock, so that none is held back after
    // `give_back` wrote those that were.
    if TAKEN.load(Ordering::SeqCst) {
        held.push(message);
    } else {
        eprintln!("{message}");
    }
}

/// The panics told while the screen was taken, from the
/// `from`th on.
fn panics_since(from: usize) -> Vec<String> {
    PANICS
        .lock()
        .map(|panics| {
            panics.get(from..).unwrap_or_default().to_vec()
        })
        .unwrap_or_default()
}

/// The screen, taken for drawing on, and given back once
/// dropped.
struct Screen {
    terminal: Terminal<CrosstermBackend<Stderr>>,
}

impl Screen {
    fn take() -> io::Result<Self> {
        static HOOK: Once = Once::new();
        HOOK.call_once(|| {
            let told = panic::take_hook();
            panic::set_hook(Box::new(move |info| {
                let drawing =
                    DRAWING.get().is_some_and(|drawing| {
                        *drawing == thread::current().id()
                    });
                if TAKEN.load(Ordering::SeqCst) && !drawing
                {
                    // Told over the screen, it would only
                    // garble it. It is shown as a warning,
                    // and told once the screen is given
                    // back.
                    let thread = thread::current()
                        .name()
                        .unwrap_or("<unnamed>")
                        .to_string();
                    if let Ok(mut panics) = PANICS.lock() {
                        panics.push(format!(
                            "thread '{thread}' {info}"
                        ));
                    }
                    return;
                }
                // A panic of the thread that draws ends
                // watching: the screen is given back before
                // it is told, so that it can be read.
                give_back();
                told(info);
            }));
        });
        let _ = DRAWING.set(thread::current().id());
        enable_raw_mode()?;
        TAKEN.store(true, Ordering::SeqCst);
        let taken = execute!(
            io::stderr(),
            EnterAlternateScreen,
            Hide
        )
        .and_then(|()| {
            Terminal::new(CrosstermBackend::new(
                io::stderr(),
            ))
        })
        .map(|terminal| {
            Screen {
                terminal,
            }
        });
        if taken.is_err() {
            give_back();
        }
        taken
    }
}

impl Drop for Screen {
    fn drop(&mut self) { give_back(); }
}

/// Gives the screen back as it was, if it was taken, and
/// tells the panics and warnings that were held back while
/// it was.
fn give_back() {
    if TAKEN.swap(false, Ordering::SeqCst) {
        let _ = disable_raw_mode();
        let _ = execute!(
            io::stderr(),
            LeaveAlternateScreen,
            Show
        );
        for panic in panics_since(0) {
            eprintln!("{panic}");
        }
        if let Ok(mut held) = WARNINGS.lock() {
            for warning in held.drain(..) {
                eprintln!("{warning}");
            }
        }
    }
}
