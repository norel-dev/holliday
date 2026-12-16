//! The kinds of controller a config can set up, and what
//! they share. The `Controller` trait they implement is in
//! [`crate::core::controller`].

pub mod claude;
pub mod json;
pub mod llm;
pub mod openai;
