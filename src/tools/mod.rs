//! The kinds of tool a config can set up. The `Tool` trait
//! they implement is in [`crate::core::tool`].

pub mod command;
pub mod edit;
pub mod fetch;
pub mod http;
mod process;
pub mod read;
pub mod root;
pub mod search;
pub mod shell;
pub mod skill;
