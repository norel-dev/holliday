//! The JSON schema of a config file, for an editor to check
//! a config against, and for `explain` to write out.

use schemars::{
    JsonSchema,
    Schema,
    SchemaGenerator,
    generate::SchemaSettings,
};
use serde_json::{Map, Value, json};

use super::{
    ControllerEntry,
    ControllerKind,
    Kinds,
    TaskSpec,
    ToolKind,
};

/// How the description of a tool's settings starts to say
/// what input it takes.
pub(super) const INPUT_INTRO: &str =
    "A `Tool` action that runs it gives it";

/// The key of a tool's settings schema that holds the
/// schema of its input.
pub(super) const INPUT_KEY: &str = "x-input";

/// Adds to the description of a tool's settings what
/// `input` a `Tool` action that runs it gives it, as a
/// config cannot say which tool a `Tool` action runs until
/// it names one. The required keys come first. The input's
/// schema is also kept under `INPUT_KEY`, for `explain` to
/// write out.
pub(super) fn describe_input(
    settings: &mut Schema,
    input: &Schema,
) {
    let mut kept = input.clone();
    if let Some(object) = kept.as_object_mut() {
        object.remove("$schema");
        object.remove("title");
    }
    settings.insert(INPUT_KEY.into(), kept.to_value());
    let mut keys: Vec<(&String, &Value)> = match input
        .get("properties")
    {
        Some(Value::Object(keys)) => keys.iter().collect(),
        // An object that takes no key at all.
        _ if input.get("additionalProperties")
            == Some(&Value::Bool(false)) =>
        {
            Vec::new()
        }
        _ => return,
    };
    let required: Vec<&str> = input
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    keys.sort_by_key(|(key, _)| {
        !required.contains(&key.as_str())
    });
    let described = if keys.is_empty() {
        format!("{INPUT_INTRO} an empty `input`: `{{}}`.")
    } else {
        let mut described =
            vec![format!("{INPUT_INTRO} an `input` with:")];
        for (key, schema) in keys {
            let needed = if required.contains(&key.as_str())
            {
                " (required)"
            } else {
                ""
            };
            let description = schema
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default();
            described.push(format!(
                "- `{key}`{needed}: {description}"
            ));
        }
        described.join("\n")
    };
    let description = match settings
        .get("description")
        .and_then(Value::as_str)
    {
        Some(description) => {
            format!("{description}\n\n{described}")
        }
        None => described,
    };
    settings
        .insert("description".into(), description.into());
}

/// The JSON schema of a config file whose entries are of
/// the kinds given, for an editor to check a config
/// against, and to complete and explain it,
/// as it is written. A config it accepts can still be
/// refused by `parse`, for what a schema cannot say: that
/// the names it uses are set up, and what `validate` holds
/// a task to.
pub fn schema(
    tools: &Kinds<ToolKind>,
    controllers: &Kinds<ControllerKind>,
) -> Value {
    let mut generator = SchemaSettings::draft2020_12()
        .for_deserialize()
        .into_generator();
    let tools = entry_schema(
        &mut generator,
        &tools
            .iter()
            .map(|(name, kind)| (*name, kind.schema))
            .collect(),
        "tool",
        &Map::new(),
    );
    let common =
        match ControllerEntry::json_schema(&mut generator)
            .get("properties")
        {
            Some(Value::Object(common)) => common.clone(),
            _ => Map::new(),
        };
    let controllers = entry_schema(
        &mut generator,
        &controllers
            .iter()
            .map(|(name, kind)| (*name, kind.schema))
            .collect(),
        "controller",
        &common,
    );
    let task =
        generator.subschema_for::<TaskSpec>().to_value();
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "Holliday config",
        "description": "The tools and controllers to set up, and the task to run with them.",
        "type": "object",
        "properties": {
            "tools": {
                "description": "The tools to set up, each under the name that tasks allow it and actions run it by. \
                                The same type set up under two names is two tools.",
                "type": "object",
                "additionalProperties": tools,
            },
            "controllers": {
                "description": "The controllers to set up, each under the name that tasks name it by.",
                "type": "object",
                "additionalProperties": controllers,
            },
            "task": task,
        },
        "required": ["task"],
        "additionalProperties": false,
        "$defs": generator.take_definitions(true),
    })
}

/// The schema of one `[tools.x]` or `[controllers.x]`
/// table: a `type` that names one of `kinds`, and the
/// settings of that kind, next to the keys in
/// `common`, which every kind takes.
fn entry_schema(
    generator: &mut SchemaGenerator,
    kinds: &Kinds<fn(&mut SchemaGenerator) -> Schema>,
    what: &str,
    common: &Map<String, Value>,
) -> Value {
    let mut names: Vec<&str> =
        kinds.keys().copied().collect();
    names.sort();
    let each: Vec<Value> = names
        .iter()
        .map(|name| {
            let mut schema = (kinds[name])(generator);
            let object = schema.ensure_object();
            let mut properties =
                match object.remove("properties") {
                    Some(Value::Object(properties)) => {
                        properties
                    }
                    _ => Map::new(),
                };
            properties.insert(
                "type".into(),
                json!({ "const": name }),
            );
            properties.extend(common.clone());
            object.insert(
                "properties".into(),
                properties.into(),
            );
            match object
                .entry("required")
                .or_insert_with(|| json!([]))
            {
                Value::Array(required) => {
                    required.push("type".into())
                }
                _ => {
                    unreachable!(
                        "a schema's `required` is a list"
                    )
                }
            }
            schema.to_value()
        })
        .collect();
    json!({
        "type": "object",
        "properties": {
            "type": {
                "description": format!("The kind of {what} it is, which says what settings it takes."),
                "enum": names,
            },
        },
        "required": ["type"],
        "oneOf": each,
    })
}
