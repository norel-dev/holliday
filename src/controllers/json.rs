//! The view of a tool that a controller speaking JSON has:
//! the schema of its input, its input read out of JSON, and
//! its data written as JSON. Any tool whose types serde can
//! read and write has it; a tool that has not cannot be
//! used by such a controller.

use std::{collections::HashMap, sync::Arc};

use schemars::JsonSchema;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

use crate::{
    core::{
        controller::Controller,
        tool::{Tool, ToolValue},
    },
    serial::{ToolData, ToolDecoder, ToolEncoder},
};

/// A tool, as a controller that speaks JSON sees it.
pub trait JsonTool: Send + Sync {
    /// The JSON schema of the input the tool takes.
    fn input_schema(&self) -> Value;
    /// The tool's input, read out of JSON.
    fn decode_input(
        &self,
        input: Value,
    ) -> Result<ToolValue, String>;
    fn encode_input(
        &self,
        input: &ToolValue,
    ) -> Result<Value, String>;
    fn encode_output(
        &self,
        output: &ToolValue,
    ) -> Result<Value, String>;
    fn encode_progress(
        &self,
        progress: &ToolValue,
    ) -> Result<Value, String>;
}

impl<T: Tool> JsonTool for T
where
    T::Input: DeserializeOwned + Serialize + JsonSchema,
    T::Output: Serialize,
    T::Progress: Serialize,
{
    fn input_schema(&self) -> Value {
        schemars::schema_for!(T::Input).to_value()
    }

    fn decode_input(
        &self,
        input: Value,
    ) -> Result<ToolValue, String> {
        serde_json::from_value::<T::Input>(input)
            .map(ToolValue::new)
            .map_err(|error| error.to_string())
    }

    fn encode_input(
        &self,
        input: &ToolValue,
    ) -> Result<Value, String> {
        encode::<T::Input>(input, T::KIND)
    }

    fn encode_output(
        &self,
        output: &ToolValue,
    ) -> Result<Value, String> {
        encode::<T::Output>(output, T::KIND)
    }

    fn encode_progress(
        &self,
        progress: &ToolValue,
    ) -> Result<Value, String> {
        encode::<T::Progress>(progress, T::KIND)
    }
}

impl std::fmt::Debug for dyn JsonTool {
    fn fmt(
        &self,
        f: &mut std::fmt::Formatter<'_>,
    ) -> std::fmt::Result {
        f.write_str("<JSON view of a tool>")
    }
}

/// `value` as JSON, if it is a `D` of a tool of `kind`.
fn encode<D: Serialize + 'static>(
    value: &ToolValue,
    kind: &str,
) -> Result<Value, String> {
    let value = value.get::<D>().ok_or_else(|| {
        format!(
            "The value was made for another kind of tool than {kind}."
        )
    })?;
    serde_json::to_value(value).map_err(|error| {
        format!("It could not be turned into JSON: {error}")
    })
}

/// The JSON views of the tools a controller can use, by the
/// names they are registered under.
pub type JsonTools = HashMap<String, Arc<dyn JsonTool>>;

/// A controller that uses the tools that have a JSON view.
pub trait UsesJsonTools: Controller + Sized {
    /// The controller, able to use `tools`.
    fn with_tools(
        self,
        tools: JsonTools,
    ) -> Self;
}

fn view<'a>(
    tools: &'a JsonTools,
    tool: &str,
) -> Result<&'a Arc<dyn JsonTool>, String> {
    tools.get(tool).ok_or_else(|| {
        format!(
            "The tool {tool:?} cannot be told of in JSON."
        )
    })
}

impl ToolEncoder<Value> for JsonTools {
    fn encode(
        &self,
        tool: &str,
        data: ToolData,
        value: &ToolValue,
    ) -> Result<Value, String> {
        let view = view(self, tool)?;
        match data {
            ToolData::Input => view.encode_input(value),
            ToolData::Output => view.encode_output(value),
            ToolData::Progress => {
                view.encode_progress(value)
            }
        }
    }
}

/// Reads only inputs: a controller makes them, and is told
/// of the rest.
impl ToolDecoder<Value> for JsonTools {
    fn decode(
        &self,
        tool: &str,
        data: ToolData,
        value: Value,
    ) -> Result<ToolValue, String> {
        match data {
            ToolData::Input => {
                view(self, tool)?.decode_input(value)
            }
            ToolData::Output | ToolData::Progress => {
                Err(format!(
                    "Only a tool's input is read out of JSON here, not its {data:?}."
                ))
            }
        }
    }
}
