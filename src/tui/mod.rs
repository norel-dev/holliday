//! The terminal UI that draws a run. Today it draws a run
//! as it goes, for `holliday run --watch`.
//!
//! The watcher is told of a run only by the spans the
//! runner traces (see [`crate::core::log::TRACE_TARGET`])
//! and the entries its observer is told of (see
//! [`crate::runner::Observer`]), so it changes nothing of
//! how a task runs. What it is told flows one way through
//! it:
//!
//! - [`WatchLayer`], a tracing layer, and its observer turn
//!   what they are told into [`Event`]s and send them on,
//!   never waiting.
//! - [`Run`] takes in the events, and knows from them what
//!   each task and each controller is doing, and everything
//!   that happened.
//! - `summary` puts each action and what became of it in a
//!   few lines, its tool's data through the tool's
//!   [`ToolDisplay`].
//! - `view` draws a `Run` on a terminal frame.
//! - [`app`] keeps the terminal, and draws the run until it
//!   is over and whoever watches it is done looking.

pub mod app;
pub mod display;
mod event;
mod layer;
mod model;
mod summary;
mod view;

pub use display::ToolDisplay;
pub use event::{Event, EventKind, TaskId};
pub use layer::WatchLayer;
pub use model::{
    ActionState,
    ActionStatus,
    Activity,
    ControllerState,
    DecisionBody,
    DecisionItem,
    Item,
    ItemKind,
    Phase,
    Reply,
    Run,
    TaskEnd,
    TaskState,
    Tokens,
};
