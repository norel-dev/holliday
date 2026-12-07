//! The data model of holliday and the traits that extend
//! it: tasks, their logs, the actions and decisions on
//! them, and what a tool and a controller must be. Nothing
//! here does I/O; the runner carries a task out, and the
//! kinds of tool and controller live in `tools` and
//! `controllers`.

pub mod action;
pub mod controller;
pub mod decision;
pub mod log;
pub mod outcome;
pub mod task;
pub mod tool;
