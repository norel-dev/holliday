//! The tool traits: how a tool runs, and the one view of
//! it the runner has.
//!
//! A tool has real types for what it takes, returns and
//! reports. The runner only routes them, as [`ToolValue`]s
//! it cannot look into. Whoever needs to turn tool data
//! into or out of some representation, such as JSON for a
//! controller or text for the TUI, defines its own view of
//! a tool next to itself: nothing here names a format.

use std::{any::Any, fmt, sync::Arc};

use async_trait::async_trait;

/// A tool's input, output or progress, as the runner
/// carries it: typed, but opaque to it. Cloning it is
/// cheap, as it shares the value.
#[derive(Clone)]
pub struct ToolValue(Arc<dyn Any + Send + Sync>);

impl ToolValue {
    pub fn new<T: Any + Send + Sync>(value: T) -> Self {
        ToolValue(Arc::new(value))
    }

    /// The value, if it is a `T`.
    pub fn get<T: Any>(&self) -> Option<&T> {
        self.0.downcast_ref()
    }
}

impl fmt::Debug for ToolValue {
    fn fmt(
        &self,
        f: &mut fmt::Formatter<'_>,
    ) -> fmt::Result {
        f.write_str("<tool value>")
    }
}

/// The tool trait defines how a tool operates.
///
/// A tool does not know its own name: it is registered
/// under one, and the same kind of tool registered twice
/// under different names is two tools. Instead of a name,
/// it holds its "kind", i.e the implementation.
pub trait Tool: Send + Sync + 'static {
    const KIND: &'static str;

    type Input: Send + Sync + 'static;
    type Output: Send + Sync + 'static;
    type Progress: Send + Sync + 'static;

    /// What this tool does, as told to controllers. Tools
    /// of the same kind that are set up differently should
    /// say how they differ.
    fn description(&self) -> String;

    fn execute(
        &self,
        input: &Self::Input,
        progress: &dyn Progress<Self::Progress>,
    ) -> impl Future<Output = Result<Self::Output, String>> + Send;
}

/// The definition of a tool, as a controller sees it. How
/// to call it is the controller's to know, from its own
/// view of the tool.
#[derive(Debug, Clone)]
pub struct ToolDefinition {
    /// The name the tool is registered under, which
    /// actions run it by.
    pub name:        String,
    pub description: String,
}

/// Erased trait for tools. This is needed in order
/// to build an abstraction which can be used even though
/// multiple different concrete implementations exist.
/// This trait uses the abstracted types.
#[async_trait]
pub trait ErasedTool: Send + Sync {
    fn description(&self) -> String;
    async fn execute(
        &self,
        input: &ToolValue,
        progress: &dyn ErasedProgress,
    ) -> Result<ToolValue, String>;
}

#[async_trait]
impl<T: Tool> ErasedTool for T {
    fn description(&self) -> String {
        Tool::description(self)
    }

    async fn execute(
        &self,
        input: &ToolValue,
        progress: &dyn ErasedProgress,
    ) -> Result<ToolValue, String> {
        let input = input.get::<T::Input>().ok_or_else(|| {
            format!(
                "The input given to this {} tool was made for another kind of tool.",
                T::KIND
            )
        })?;
        let output =
            Tool::execute(self, input, &Typed(progress))
                .await?;
        Ok(ToolValue::new(output))
    }
}

/// Progress are result a tool can send
/// while its running but isn't complete
pub trait Progress<P>: Send + Sync {
    /// Says how far along the action is.
    fn report(
        &self,
        progress: P,
    );
    /// Says that the action is still going, with nothing to
    /// show for it yet. An action that takes a while says
    /// so early, by this or by `report`: until it has an
    /// outcome, the controller that started it is not asked
    /// to decide again.
    fn running(&self);
}

/// The erased abstraction for progress. Like
/// the ErasedTool, it is useful when needing to build
/// an abstraction in one place while having mixed
/// implementations.
pub trait ErasedProgress: Send + Sync {
    fn report(
        &self,
        progress: ToolValue,
    );
    fn running(&self);
}

struct Typed<'a>(&'a dyn ErasedProgress);

impl<P: Send + Sync + 'static> Progress<P> for Typed<'_> {
    fn report(
        &self,
        progress: P,
    ) {
        self.0.report(ToolValue::new(progress));
    }

    fn running(&self) { self.0.running(); }
}
