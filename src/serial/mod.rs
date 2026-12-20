//! The serialized forms of holliday's data that carry tool
//! data: actions, and the log. They are what whoever reads
//! or writes that data at an edge uses (the config, a
//! controller that speaks JSON, the exported log), and they
//! keep the shape the core types had when they were
//! serialized directly.
//!
//! Each form is generic over `V`, what tool data is written
//! as. Turning a tool's data into or out of `V` is up to
//! whoever reads or writes the form, through its own view
//! of each tool: see [`ToolEncoder`] and [`ToolDecoder`].
//! Nothing here knows a tool's types.

pub mod action;
pub mod csv;
pub mod log;
pub mod rows;

use crate::core::tool::ToolValue;

/// Which of a tool's data a value is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolData {
    Input,
    Output,
    Progress,
}

/// Writes tool data as a `V`, by the name of the tool it
/// belongs to.
pub trait ToolEncoder<V> {
    fn encode(
        &self,
        tool: &str,
        data: ToolData,
        value: &ToolValue,
    ) -> Result<V, String>;
}

/// Reads tool data out of a `V`, by the name of the tool it
/// belongs to.
pub trait ToolDecoder<V> {
    fn decode(
        &self,
        tool: &str,
        data: ToolData,
        value: V,
    ) -> Result<ToolValue, String>;
}

impl<V, T: ToolEncoder<V> + ?Sized> ToolEncoder<V> for &T {
    fn encode(
        &self,
        tool: &str,
        data: ToolData,
        value: &ToolValue,
    ) -> Result<V, String> {
        (**self).encode(tool, data, value)
    }
}
