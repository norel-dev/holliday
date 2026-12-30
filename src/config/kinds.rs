//! The kinds of tool and controller a config can define,
//! by the name its `type` gives them.

use std::collections::HashMap;

use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{Serialize, de::DeserializeOwned};

use super::{
    schema::describe_input,
    views::{BuiltTool, BuiltTools},
};
use crate::{
    controllers::{
        claude::ClaudeController,
        json::UsesJsonTools,
        openai::OpenAiController,
    },
    core::{
        controller::{Controller, JsonController},
        tool::Tool,
    },
    tools::{
        command::CommandTool,
        edit::EditTool,
        fetch::FetchTool,
        http::HttpTool,
        read::ReadTool,
        search::SearchTool,
        shell::ShellTool,
        skill::SkillTool,
    },
    tui::ToolDisplay,
};

/// A kind of tool that a config can define.
pub struct ToolKind {
    /// Makes the tool from the settings of its entry, with
    /// every view of it the kind supports.
    pub construct: fn(
        toml::Table,
    )
        -> Result<BuiltTool, toml::de::Error>,
    /// The JSON schema of those settings, which `schema`
    /// puts in the config's.
    pub schema:    fn(&mut SchemaGenerator) -> Schema,
}

/// Makes a controller from the settings of its entry,
/// given the tools the config set up, to take the views of
/// them it uses.
pub type ConstructController =
    fn(
        toml::Table,
        &BuiltTools,
    )
        -> Result<Box<dyn JsonController>, toml::de::Error>;

/// A kind of controller that a config can define.
pub struct ControllerKind {
    /// Makes the controller from the settings of its
    /// entry.
    pub construct: ConstructController,
    /// The JSON schema of those settings, which `schema`
    /// puts in the config's.
    pub schema:    fn(&mut SchemaGenerator) -> Schema,
}

/// The kinds of a thing a config can define, by the name
/// its `type` gives them.
pub type Kinds<K> = HashMap<&'static str, K>;

/// Every kind of tool a config can define, by its
/// `Tool::KIND`.
pub fn tool_kinds() -> Kinds<ToolKind> {
    HashMap::from([
        displayed_tool::<CommandTool>(),
        displayed_tool::<EditTool>(),
        displayed_tool::<FetchTool>(),
        displayed_tool::<HttpTool>(),
        displayed_tool::<ReadTool>(),
        displayed_tool::<SearchTool>(),
        displayed_tool::<ShellTool>(),
        displayed_tool::<SkillTool>(),
    ])
}

/// Kinds of tool that were removed, with what to use
/// instead. A config that still names one is told so,
/// rather than that the kind is unknown.
pub(super) const REMOVED_TOOL_KINDS: &[(&str, &str)] =
    &[("bash", "shell")];

/// Every kind of controller a config can define, by its
/// `Controller::KIND`.
pub fn controller_kinds() -> Kinds<ControllerKind> {
    HashMap::from([
        json_tools_controller::<ClaudeController>(),
        json_tools_controller::<OpenAiController>(),
    ])
}

/// The schema of the settings of the tool `T`, with what
/// input it takes.
fn described<T>(generator: &mut SchemaGenerator) -> Schema
where
    T: Tool + JsonSchema,
    T::Input: JsonSchema,
{
    let mut schema = T::json_schema(generator);
    describe_input(
        &mut schema,
        &schemars::schema_for!(T::Input),
    );
    schema
}

/// The mapping entry for the tool `T`, whose data serde can
/// read and write: its name, how to make one from its
/// settings with every view, and their schema, which also
/// says what input the tool takes. The TUI shows its data
/// as JSON.
pub fn tool<T>() -> (&'static str, ToolKind)
where
    T: Tool + DeserializeOwned + JsonSchema,
    T::Input: Serialize + DeserializeOwned + JsonSchema,
    T::Output: Serialize + DeserializeOwned,
    T::Progress: Serialize + DeserializeOwned,
{
    let kind = ToolKind {
        construct: |settings| {
            Ok(BuiltTool::serde(settings.try_into::<T>()?))
        },
        schema:    described::<T>,
    };
    (T::KIND, kind)
}

/// As [`tool`], for a tool the TUI has a display of its own
/// for.
pub fn displayed_tool<T>() -> (&'static str, ToolKind)
where
    T: Tool + ToolDisplay + DeserializeOwned + JsonSchema,
    T::Input: Serialize + DeserializeOwned + JsonSchema,
    T::Output: Serialize + DeserializeOwned,
    T::Progress: Serialize + DeserializeOwned,
{
    let kind = ToolKind {
        construct: |settings| {
            Ok(BuiltTool::serde_displayed(
                settings.try_into::<T>()?,
            ))
        },
        schema:    described::<T>,
    };
    (T::KIND, kind)
}

/// The mapping entry for the tool `T`, whose data serde
/// cannot read or write: only its settings are read from
/// the config. See [`BuiltTool::opaque`] for what can use
/// it.
pub fn opaque_tool<
    T: Tool + DeserializeOwned + JsonSchema,
>() -> (&'static str, ToolKind) {
    let kind = ToolKind {
        construct: |settings| {
            Ok(BuiltTool::opaque(settings.try_into::<T>()?))
        },
        schema:    T::json_schema,
    };
    (T::KIND, kind)
}

/// The mapping entry for the controller `T`, which uses no
/// view of the tools: its name, how to make one from its
/// settings, and their schema.
pub fn controller<
    T: Controller + DeserializeOwned + JsonSchema + 'static,
>() -> (&'static str, ControllerKind) {
    let kind = ControllerKind {
        construct: |settings, _tools| {
            Ok(Box::new(settings.try_into::<T>()?))
        },
        schema:    T::json_schema,
    };
    (T::KIND, kind)
}

/// As [`controller`], for a controller that uses the tools
/// that have a JSON view.
fn json_tools_controller<
    T: UsesJsonTools + DeserializeOwned + JsonSchema + 'static,
>() -> (&'static str, ControllerKind) {
    let kind = ControllerKind {
        construct: |settings, tools| {
            let controller: T = settings.try_into()?;
            Ok(Box::new(
                controller.with_tools(tools.json()),
            ))
        },
        schema:    T::json_schema,
    };
    (T::KIND, kind)
}
