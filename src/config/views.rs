//! The tools a config sets up, each with every view of it
//! that a party of the run needs and the tool supports.
//!
//! This is the one place that sees a tool's concrete type,
//! so it is where the tool is made into each view: one
//! `Arc<T>` coerced into the runner's [`ErasedTool`], a
//! controller's [`JsonTool`], the config's own
//! [`ConfigInput`], the log's [`LogCodec`] and the TUI's
//! [`ToolDisplay`]. Once a tool is held as one view, the
//! others cannot be had from it.

use std::{collections::HashMap, sync::Arc};

use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

use crate::{
    controllers::json::{JsonTool, JsonTools},
    core::{
        log::LogEntry,
        tool::{ErasedTool, Tool, ToolValue},
    },
    serial::{
        ToolData,
        ToolDecoder,
        ToolEncoder,
        log::{EntryForm, LogEncoder},
    },
    tui::display::{
        AsText,
        Opaque,
        ToolDisplay,
        WriteText,
    },
};

/// The view of a tool that a config has: the input of a
/// pre or post action that runs it, read out of the
/// config's TOML.
pub trait ConfigInput: Send + Sync {
    fn decode(
        &self,
        input: toml::Value,
    ) -> Result<ToolValue, String>;
}

impl<T: Tool> ConfigInput for T
where
    T::Input: DeserializeOwned,
{
    fn decode(
        &self,
        input: toml::Value,
    ) -> Result<ToolValue, String> {
        input
            .try_into::<T::Input>()
            .map(ToolValue::new)
            .map_err(|error| error.to_string())
    }
}

/// The view of a tool that the log has, as a run exports
/// it and a config imports it: each of the tool's data
/// written as JSON and read back out of it, as it was.
pub trait LogCodec: Send + Sync {
    fn encode(
        &self,
        data: ToolData,
        value: &ToolValue,
    ) -> Result<Value, String>;
    fn decode(
        &self,
        data: ToolData,
        value: Value,
    ) -> Result<ToolValue, String>;
}

impl<T: Tool> LogCodec for T
where
    T::Input: Serialize + DeserializeOwned,
    T::Output: Serialize + DeserializeOwned,
    T::Progress: Serialize + DeserializeOwned,
{
    fn encode(
        &self,
        data: ToolData,
        value: &ToolValue,
    ) -> Result<Value, String> {
        match data {
            ToolData::Input => encode::<T::Input>(value),
            ToolData::Output => encode::<T::Output>(value),
            ToolData::Progress => {
                encode::<T::Progress>(value)
            }
        }
    }

    fn decode(
        &self,
        data: ToolData,
        value: Value,
    ) -> Result<ToolValue, String> {
        match data {
            ToolData::Input => decode::<T::Input>(value),
            ToolData::Output => decode::<T::Output>(value),
            ToolData::Progress => {
                decode::<T::Progress>(value)
            }
        }
    }
}

fn encode<D: Serialize + 'static>(
    value: &ToolValue
) -> Result<Value, String> {
    let value = value.get::<D>().ok_or_else(|| {
        String::from(
            "The value was made for another kind of tool.",
        )
    })?;
    serde_json::to_value(value)
        .map_err(|error| error.to_string())
}

fn decode<D: DeserializeOwned + Send + Sync + 'static>(
    value: Value
) -> Result<ToolValue, String> {
    serde_json::from_value::<D>(value)
        .map(ToolValue::new)
        .map_err(|error| error.to_string())
}

/// A tool a config set up, as every party of the run sees
/// it. A view the tool does not support is `None`.
pub struct BuiltTool {
    /// The runner's.
    pub erased:  Arc<dyn ErasedTool>,
    /// That of the controllers that speak JSON.
    pub json:    Option<Arc<dyn JsonTool>>,
    /// The config's, for the pre and post actions it
    /// writes.
    pub config:  Option<Arc<dyn ConfigInput>>,
    /// The log's, as it is exported and imported.
    pub log:     Option<Arc<dyn LogCodec>>,
    /// The TUI's.
    pub display: Arc<dyn ToolDisplay>,
}

impl BuiltTool {
    /// A tool whose data serde can read and write, with
    /// every view. The TUI shows its data as its log's
    /// JSON.
    pub fn serde<T>(tool: T) -> Self
    where
        T: Tool,
        T::Input: Serialize
            + DeserializeOwned
            + schemars::JsonSchema,
        T::Output: Serialize + DeserializeOwned,
        T::Progress: Serialize + DeserializeOwned,
    {
        let tool = Arc::new(tool);
        let log: Arc<dyn LogCodec> = tool.clone();
        Self::serde_shown(
            tool,
            Arc::new(AsText(LogText(log))),
        )
    }

    /// As [`BuiltTool::serde`], for a tool the TUI has a
    /// display of its own for.
    pub fn serde_displayed<T>(tool: T) -> Self
    where
        T: Tool + ToolDisplay,
        T::Input: Serialize
            + DeserializeOwned
            + schemars::JsonSchema,
        T::Output: Serialize + DeserializeOwned,
        T::Progress: Serialize + DeserializeOwned,
    {
        let tool = Arc::new(tool);
        Self::serde_shown(tool.clone(), tool)
    }

    fn serde_shown<T>(
        tool: Arc<T>,
        display: Arc<dyn ToolDisplay>,
    ) -> Self
    where
        T: Tool,
        T::Input: Serialize
            + DeserializeOwned
            + schemars::JsonSchema,
        T::Output: Serialize + DeserializeOwned,
        T::Progress: Serialize + DeserializeOwned,
    {
        BuiltTool {
            erased: tool.clone(),
            json: Some(tool.clone()),
            config: Some(tool.clone()),
            log: Some(tool),
            display,
        }
    }

    /// A tool whose data serde cannot read or write: only
    /// the runner can use it, and the TUI shows that it has
    /// data, not what. No controller that speaks JSON can
    /// use it, no config can give it an input, and the log
    /// cannot say what it was given or gave.
    pub fn opaque<T: Tool>(tool: T) -> Self {
        BuiltTool {
            erased:  Arc::new(tool),
            json:    None,
            config:  None,
            log:     None,
            display: Arc::new(Opaque),
        }
    }
}

/// Shows a tool in the TUI as its data's JSON in the log.
struct LogText(Arc<dyn LogCodec>);

impl LogText {
    fn text(
        &self,
        data: ToolData,
        value: &ToolValue,
    ) -> Option<String> {
        let value = self.0.encode(data, value).ok()?;
        match value {
            Value::String(text) => Some(text),
            value => {
                serde_json::to_string_pretty(&value).ok()
            }
        }
    }
}

impl WriteText for LogText {
    fn input(
        &self,
        input: &ToolValue,
    ) -> Option<String> {
        self.text(ToolData::Input, input)
    }

    fn output(
        &self,
        output: &ToolValue,
    ) -> Option<String> {
        self.text(ToolData::Output, output)
    }

    fn progress(
        &self,
        progress: &ToolValue,
    ) -> Option<String> {
        self.text(ToolData::Progress, progress)
    }
}

/// The tools a config set up, by the names it gave them.
#[derive(Default)]
pub struct BuiltTools(pub HashMap<String, BuiltTool>);

impl BuiltTools {
    /// The runner's view of each tool.
    pub fn erased(
        &self
    ) -> HashMap<String, Arc<dyn ErasedTool>> {
        self.0
            .iter()
            .map(|(name, tool)| {
                (name.clone(), tool.erased.clone())
            })
            .collect()
    }

    /// The JSON view of each tool that has one.
    pub fn json(&self) -> JsonTools {
        self.0
            .iter()
            .filter_map(|(name, tool)| {
                Some((name.clone(), tool.json.clone()?))
            })
            .collect()
    }

    /// The TUI's view of each tool.
    pub fn displays(
        &self
    ) -> HashMap<String, Arc<dyn ToolDisplay>> {
        self.0
            .iter()
            .map(|(name, tool)| {
                (name.clone(), tool.display.clone())
            })
            .collect()
    }

    /// The tools as the config reads the inputs of its pre
    /// and post actions.
    pub fn config_inputs(&self) -> ConfigInputs {
        ConfigInputs(
            self.0
                .iter()
                .map(|(name, tool)| {
                    (name.clone(), tool.config.clone())
                })
                .collect(),
        )
    }

    /// The tools as the log writes and reads their data.
    pub fn log_codecs(&self) -> LogCodecs {
        LogCodecs(
            self.0
                .iter()
                .map(|(name, tool)| {
                    (name.clone(), tool.log.clone())
                })
                .collect(),
        )
    }

    /// `log` in the JSON form it is exported in.
    pub fn export_log(
        &self,
        log: &[LogEntry],
    ) -> Result<Vec<EntryForm>, String> {
        LogEncoder::new(self.log_codecs(), log).entries(log)
    }
}

/// The view of each tool set up that `T` is, by name:
/// `None` for a tool that does not support it.
fn view<'a, T: ?Sized>(
    views: &'a HashMap<String, Option<Arc<T>>>,
    tool: &str,
) -> Result<Option<&'a Arc<T>>, String> {
    views.get(tool).map(Option::as_ref).ok_or_else(|| {
        format!("The tool {tool:?} is not set up.")
    })
}

/// Reads the inputs a config gives the tools it set up.
pub struct ConfigInputs(
    HashMap<String, Option<Arc<dyn ConfigInput>>>,
);

impl ToolDecoder<toml::Value> for ConfigInputs {
    /// The input of a tool that is not set up is kept as it
    /// is written, unread: the task names a tool that is
    /// not set up, which `validate` refuses it for, as it
    /// would wherever the task named it. That way a
    /// misspelt name is told as such.
    fn decode(
        &self,
        tool: &str,
        data: ToolData,
        value: toml::Value,
    ) -> Result<ToolValue, String> {
        let Some(view) = self.0.get(tool) else {
            return Ok(ToolValue::new(value));
        };
        match (data, view) {
            (ToolData::Input, Some(view)) => {
                view.decode(value)
            }
            (ToolData::Input, None) => {
                Err(format!(
                    "The tool {tool:?} cannot be given an input in a config."
                ))
            }
            (data, _) => {
                Err(format!(
                    "A config gives a tool its input, not its {data:?}."
                ))
            }
        }
    }
}

/// Writes and reads the data of the tools a config set up,
/// as the log has it.
pub struct LogCodecs(
    HashMap<String, Option<Arc<dyn LogCodec>>>,
);

/// What the log says of data of a tool that has no log
/// view: that there was some.
const UNWRITTEN: &str = "<tool value>";

impl ToolEncoder<Value> for LogCodecs {
    /// Data of a tool with no log view is written as
    /// [`UNWRITTEN`], so that a run that used one still has
    /// its log written; that log cannot be read back.
    fn encode(
        &self,
        tool: &str,
        data: ToolData,
        value: &ToolValue,
    ) -> Result<Value, String> {
        match view(&self.0, tool)? {
            Some(view) => view.encode(data, value),
            None => Ok(Value::from(UNWRITTEN)),
        }
    }
}

impl ToolDecoder<Value> for LogCodecs {
    fn decode(
        &self,
        tool: &str,
        data: ToolData,
        value: Value,
    ) -> Result<ToolValue, String> {
        match view(&self.0, tool)? {
            Some(view) => view.decode(data, value),
            None => {
                Err(format!(
                    "The tool {tool:?} cannot be read out of a log."
                ))
            }
        }
    }
}
