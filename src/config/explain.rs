//! `holliday explain`: the schema of a config, written out
//! for a person to read, one table of it at a time, looked
//! up by the dotted path of its keys in the TOML
//! (`task.pre.action`), with the `type` of a tool or
//! controller in place of the name it is set up under
//! (`tools.shell`).

use serde_json::{Map, Value};

use super::schema::{INPUT_INTRO, INPUT_KEY};

/// The width descriptions are wrapped to.
const WIDTH: usize = 100;
/// How many values an enum may have to be written out in
/// place of its name.
const INLINE_VALUES: usize = 5;

/// What the part of a config at `path` takes, from the
/// config's `schema` (as `config::schema` makes it), or why
/// there is no such part.
pub fn explain(
    schema: &Value,
    path: &str,
) -> Result<String, String> {
    let empty = Map::new();
    let schemas = Schemas {
        defs: schema
            .get("$defs")
            .and_then(Value::as_object)
            .unwrap_or(&empty),
    };
    let mut node = schema;
    let mut walked: Vec<&str> = Vec::new();
    for key in path.split('.').filter(|key| !key.is_empty())
    {
        node = match schemas.step(node, key) {
            Some(child) => child,
            None => {
                return Err(schemas.unknown(
                    node,
                    &walked.join("."),
                    key,
                ));
            }
        };
        walked.push(key);
    }
    Ok(schemas.render(node, &walked.join(".")))
}

struct Schemas<'a> {
    defs: &'a Map<String, Value>,
}

impl<'a> Schemas<'a> {
    /// `schema`, past any `$ref` and any `null` it may also
    /// be.
    fn resolve(
        &self,
        mut schema: &'a Value,
    ) -> &'a Value {
        loop {
            if let Some(name) = schema
                .get("$ref")
                .and_then(Value::as_str)
                .and_then(|r| r.strip_prefix("#/$defs/"))
            {
                match self.defs.get(name) {
                    Some(def) => schema = def,
                    None => return schema,
                }
            } else if let Some(only) =
                non_null_variant(schema)
            {
                schema = only;
            } else {
                return schema;
            }
        }
    }

    /// The description of `schema`: its own, or else that
    /// of what it refers to.
    fn description(
        &self,
        mut schema: &'a Value,
    ) -> Option<&'a str> {
        loop {
            if let Some(description) = schema
                .get("description")
                .and_then(Value::as_str)
            {
                return Some(description);
            }
            let next = self.resolve_once(schema)?;
            schema = next;
        }
    }

    fn resolve_once(
        &self,
        schema: &'a Value,
    ) -> Option<&'a Value> {
        if let Some(name) = schema
            .get("$ref")
            .and_then(Value::as_str)
            .and_then(|r| r.strip_prefix("#/$defs/"))
        {
            return self.defs.get(name);
        }
        non_null_variant(schema)
    }

    /// `schema` resolved, and if it is a list, what each
    /// item of it is.
    fn item(
        &self,
        schema: &'a Value,
    ) -> &'a Value {
        let schema = self.resolve(schema);
        match schema.get("items") {
            Some(items) if items.is_object() => {
                self.resolve(items)
            }
            _ => schema,
        }
    }

    /// The part of `schema` under `key`.
    fn step(
        &self,
        schema: &'a Value,
        key: &str,
    ) -> Option<&'a Value> {
        let schema = self.item(schema);
        if let Some(child) = properties(schema)
            .and_then(|properties| properties.get(key))
        {
            return Some(child);
        }
        for variant in variants(schema) {
            let resolved = self.resolve(variant);
            match self.label(resolved) {
                Some(Label::Type(name)) if name == key => {
                    return Some(variant);
                }
                Some(Label::Key(name)) if name == key => {
                    return properties(resolved)
                        .and_then(|p| p.get(name));
                }
                _ => {}
            }
        }
        // A variant that is not told apart by a key or a
        // type, but by its shape.
        for variant in variants(schema) {
            let resolved = self.resolve(variant);
            if self.label(resolved).is_none() {
                if let Some(child) = properties(resolved)
                    .and_then(|properties| {
                        properties.get(key)
                    })
                {
                    return Some(child);
                }
            }
        }
        match schema.get("additionalProperties") {
            Some(entries) if entries.is_object() => {
                self.step(entries, key)
            }
            _ => None,
        }
    }

    /// The keys `step` takes from `schema`.
    fn children(
        &self,
        schema: &'a Value,
    ) -> Vec<&'a str> {
        let schema = self.item(schema);
        let mut children: Vec<&str> = properties(schema)
            .into_iter()
            .flat_map(|p| p.keys().map(String::as_str))
            .collect();
        for variant in variants(schema) {
            let resolved = self.resolve(variant);
            match self.label(resolved) {
                Some(
                    Label::Type(name) | Label::Key(name),
                ) => children.push(name),
                Some(Label::Value(_)) => {}
                None => {
                    children.extend(
                        properties(resolved)
                            .into_iter()
                            .flat_map(|p| {
                                p.keys().map(String::as_str)
                            }),
                    )
                }
            }
        }
        if let Some(entries) = schema
            .get("additionalProperties")
            .filter(|entries| entries.is_object())
        {
            children.extend(
                self.children(entries)
                    .into_iter()
                    .filter(|child| *child != "type"),
            );
        }
        children.sort();
        children.dedup();
        children
    }

    /// Why `key` is not a part of `schema`, which is at
    /// `path`.
    fn unknown(
        &self,
        schema: &'a Value,
        path: &str,
        key: &str,
    ) -> String {
        let at = if path.is_empty() {
            String::from("the top of a config")
        } else {
            format!("`{path}`")
        };
        let children = self.children(schema);
        let mut message = format!("{at} has no `{key}`");
        if let Some(near) = children
            .iter()
            .filter(|child| distance(child, key) <= 2)
            .min_by_key(|child| distance(child, key))
        {
            let full = if path.is_empty() {
                near.to_string()
            } else {
                format!("{path}.{near}")
            };
            message.push_str(&format!(
                ": did you mean `{full}`?"
            ));
        }
        if children.is_empty() {
            message.push_str(&format!(
                "\n{at} has nothing under it."
            ));
        } else {
            message.push_str(&format!(
                "\nUnder {at}: {}",
                children.join(", ")
            ));
        }
        message
    }

    /// How a variant of a `oneOf` or `anyOf` is told apart
    /// from the others.
    fn label(
        &self,
        resolved: &'a Value,
    ) -> Option<Label<'a>> {
        if let Some(name) = properties(resolved)
            .and_then(|p| p.get("type"))
            .and_then(|t| t.get("const"))
            .and_then(Value::as_str)
        {
            return Some(Label::Type(name));
        }
        if let Some(value) = value_of(resolved) {
            return Some(Label::Value(value));
        }
        let properties = properties(resolved)?;
        let required = required(resolved);
        if properties.len() == 1
            && required.len() == 1
            && properties.contains_key(required[0])
        {
            return Some(Label::Key(required[0]));
        }
        None
    }

    /// The values `schema` may be, if it is one of a set of
    /// values.
    fn values(
        &self,
        schema: &'a Value,
    ) -> Option<Vec<String>> {
        let schema = self.resolve(schema);
        if let Some(Value::Array(values)) =
            schema.get("enum")
        {
            return Some(
                values
                    .iter()
                    .map(Value::to_string)
                    .collect(),
            );
        }
        if let Some(value) = schema.get("const") {
            return Some(vec![value.to_string()]);
        }
        let variants = variants(schema);
        if variants.is_empty() {
            return None;
        }
        variants
            .iter()
            .map(|variant| value_of(self.resolve(variant)))
            .collect()
    }

    /// A short name for what `schema` takes.
    fn type_name(
        &self,
        schema: &'a Value,
    ) -> String {
        if let Some(name) = schema
            .get("$ref")
            .and_then(Value::as_str)
            .and_then(|r| r.strip_prefix("#/$defs/"))
        {
            let resolved = self.resolve(schema);
            if let Some(values) =
                self.values(resolved).filter(|values| {
                    values.len() <= INLINE_VALUES
                })
            {
                return values.join(" | ");
            }
            if properties(resolved).is_none()
                && variants(resolved).is_empty()
                && resolved.get("enum").is_none()
            {
                return self.type_name(resolved);
            }
            return name.to_string();
        }
        if let Some(only) = non_null_variant(schema) {
            return self.type_name(only);
        }
        if let Some(values) = self
            .values(schema)
            .filter(|values| values.len() <= INLINE_VALUES)
        {
            return values.join(" | ");
        }
        let types: Vec<&str> = match schema.get("type") {
            Some(Value::String(name)) => {
                vec![name.as_str()]
            }
            Some(Value::Array(names)) => {
                names
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|name| *name != "null")
                    .collect()
            }
            _ => Vec::new(),
        };
        if types.is_empty() {
            let variants = variants(schema);
            if variants.is_empty() {
                return String::from("any");
            }
            let names: Vec<String> = variants
                .iter()
                .map(|variant| {
                    match self.label(self.resolve(variant))
                    {
                        Some(Label::Type(name)) => {
                            format!("type = \"{name}\"")
                        }
                        Some(Label::Key(name)) => {
                            name.to_string()
                        }
                        Some(Label::Value(value)) => value,
                        None => self.type_name(variant),
                    }
                })
                .collect();
            return names.join(" | ");
        }
        let names: Vec<String> = types
            .iter()
            .map(|name| {
                match *name {
                    "array" => {
                        match schema.get("items") {
                            Some(items)
                                if items.is_object() =>
                            {
                                format!(
                                    "[{}]",
                                    self.type_name(items)
                                )
                            }
                            _ => String::from("[any]"),
                        }
                    }
                    "object" => {
                        match schema
                            .get("additionalProperties")
                        {
                            Some(entries)
                                if entries.is_object() =>
                            {
                                format!(
                                    "{{<name>: {}}}",
                                    self.type_name(entries)
                                )
                            }
                            _ => String::from("table"),
                        }
                    }
                    "boolean" => String::from("bool"),
                    other => other.to_string(),
                }
            })
            .collect();
        names.join(" | ")
    }

    /// Whether `explain` has more to say about `schema`
    /// than its type does.
    fn explorable(
        &self,
        schema: &'a Value,
    ) -> bool {
        let item = self.item(schema);
        properties(item).is_some_and(|p| !p.is_empty())
            || item.get(INPUT_KEY).is_some()
            || item
                .get("additionalProperties")
                .is_some_and(Value::is_object)
            || match self.values(item) {
                Some(values) => {
                    values.len() > INLINE_VALUES
                }
                None => !variants(item).is_empty(),
            }
    }

    /// `schema`, at `path`, written out.
    fn render(
        &self,
        schema: &'a Value,
        path: &str,
    ) -> String {
        let mut out = String::new();
        let title = if path.is_empty() {
            "holliday config"
        } else {
            path
        };
        out.push_str(&format!(
            "{title}: {}\n",
            self.type_name(schema)
        ));
        let mut description =
            self.description(schema).unwrap_or_default();
        let item = self.item(schema);
        if item.get(INPUT_KEY).is_some() {
            // The input is written out below, so it is not
            // said twice.
            description = description
                .split(&format!("\n\n{INPUT_INTRO}"))
                .next()
                .unwrap_or(description);
            description = description
                .strip_prefix(INPUT_INTRO)
                .map(|_| "")
                .unwrap_or(description);
        }
        if !description.is_empty() {
            out.push_str(&wrap(description, 2));
        }
        let resolved = self.resolve(schema);
        if !std::ptr::eq(resolved, item) {
            out.push_str("\nA list. Each item:\n");
            if let Some(description) =
                self.description(item).filter(|d| {
                    Some(*d) != self.description(schema)
                })
            {
                out.push_str(&wrap(description, 2));
            }
        }
        self.render_body(&mut out, item, path);
        out
    }

    fn render_body(
        &self,
        out: &mut String,
        item: &'a Value,
        path: &str,
    ) {
        if let Some(entries) = item
            .get("additionalProperties")
            .filter(|entries| entries.is_object())
        {
            let table = if path.is_empty() {
                String::from("<name>")
            } else {
                format!("[{path}.<name>]")
            };
            out.push_str(&format!(
                "\nEach key is a name you choose, as in {table}.\n"
            ));
            let entries = self.resolve(entries);
            if !variants(entries).is_empty() {
                self.render_variants(
                    out,
                    entries,
                    path,
                    "Its `type` is one of:",
                );
            } else {
                self.render_body(out, entries, path);
            }
            return;
        }
        if let Some(properties) =
            properties(item).filter(|p| !p.is_empty())
        {
            out.push_str("\nKeys\n");
            self.render_fields(
                out,
                properties,
                &required(item),
                path,
                2,
            );
        }
        if let Some(input) = item.get(INPUT_KEY) {
            match properties(input).filter(|p| !p.is_empty()) {
                Some(properties) => {
                    out.push_str(
                        "\nInput, which a `Tool` action that runs it gives it as `input`\n",
                    );
                    self.render_fields(out, properties, &required(input), "", 2);
                }
                None => out.push_str(
                    "\nInput: none. A `Tool` action that runs it gives it `input = {}`.\n",
                ),
            }
        }
        if properties(item).is_none()
            && !variants(item).is_empty()
        {
            let heading = if self.values(item).is_some() {
                "One of the values:"
            } else {
                "One of:"
            };
            self.render_variants(out, item, path, heading);
        } else if let Some(values) =
            self.values(item).filter(|_| {
                variants(item).is_empty()
                    && properties(item).is_none()
            })
        {
            out.push_str(&format!(
                "\nOne of the values: {}\n",
                values.join(", ")
            ));
        }
    }

    fn render_variants(
        &self,
        out: &mut String,
        schema: &'a Value,
        path: &str,
        heading: &str,
    ) {
        out.push_str(&format!("\n{heading}\n"));
        for variant in variants(schema) {
            let resolved = self.resolve(variant);
            let (label, see) = match self.label(resolved) {
                Some(Label::Type(name)) => {
                    (
                        format!("type = \"{name}\""),
                        Some(join(path, name)),
                    )
                }
                Some(Label::Key(name)) => {
                    (
                        name.to_string(),
                        Some(join(path, name)),
                    )
                }
                Some(Label::Value(value)) => (value, None),
                None => (self.type_name(variant), None),
            };
            out.push_str(&format!("  {label}\n"));
            if let Some(description) =
                self.description(variant)
            {
                let summary = description
                    .split(&format!("\n\n{INPUT_INTRO}"))
                    .next()
                    .unwrap_or(description);
                out.push_str(&wrap(
                    first_paragraph(summary),
                    6,
                ));
            }
            match see {
                Some(see) => out.push_str(&format!(
                    "      see: holliday explain {see}\n"
                )),
                None => {
                    if let Some(properties) =
                        properties(resolved)
                            .filter(|p| !p.is_empty())
                    {
                        self.render_fields(
                            out,
                            properties,
                            &required(resolved),
                            path,
                            6,
                        );
                    }
                }
            }
        }
    }

    fn render_fields(
        &self,
        out: &mut String,
        properties: &'a Map<String, Value>,
        required: &[&str],
        path: &str,
        indent: usize,
    ) {
        let mut keys: Vec<&String> =
            properties.keys().collect();
        keys.sort_by_key(|key| {
            (
                !required.contains(&key.as_str()),
                key.as_str() == "type",
            )
        });
        let rows: Vec<(&str, String, String)> = keys
            .iter()
            .map(|key| {
                let field = &properties[key.as_str()];
                let need = if required
                    .contains(&key.as_str())
                {
                    String::from("required")
                } else {
                    match field
                        .get("default")
                        .or_else(|| {
                            self.resolve(field)
                                .get("default")
                        })
                        .filter(|d| !d.is_null())
                    {
                        Some(default) => format!(
                            "optional, default {default}"
                        ),
                        None => String::from("optional"),
                    }
                };
                (key.as_str(), self.type_name(field), need)
            })
            .collect();
        let name_width = rows
            .iter()
            .map(|(name, ..)| name.len())
            .max()
            .unwrap_or(0);
        let type_width = rows
            .iter()
            .map(|(_, type_name, _)| type_name.len())
            .max()
            .unwrap_or(0)
            .min(40);
        let pad = " ".repeat(indent);
        for (name, type_name, need) in rows {
            let field = &properties[name];
            out.push_str(&format!(
                "{pad}{name:name_width$}  {type_name:type_width$}  {need}\n"
            ));
            if let Some(description) =
                self.description(field)
            {
                out.push_str(&wrap(
                    description,
                    indent + 4,
                ));
            }
            if !path.is_empty() && self.explorable(field) {
                out.push_str(&format!(
                    "{pad}    see: holliday explain {}\n",
                    join(path, name)
                ));
            }
        }
    }
}

/// How a variant of a `oneOf` or `anyOf` is told apart from
/// the others.
enum Label<'a> {
    /// By its `type` key, as a tool or a controller is.
    Type(&'a str),
    /// By the one key it has, as an action is.
    Key(&'a str),
    /// By being this value.
    Value(String),
}

fn properties(
    schema: &Value
) -> Option<&Map<String, Value>> {
    schema.get("properties").and_then(Value::as_object)
}

fn required(schema: &Value) -> Vec<&str> {
    schema
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

fn variants(schema: &Value) -> &[Value] {
    schema
        .get("oneOf")
        .or_else(|| schema.get("anyOf"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// The one variant of `schema` that is not `null`, if it is
/// a thing or `null`.
fn non_null_variant(schema: &Value) -> Option<&Value> {
    let variants = variants(schema);
    let is_null = |variant: &Value| {
        variant.get("type").and_then(Value::as_str)
            == Some("null")
    };
    if variants.len() == 2 && variants.iter().any(is_null) {
        variants.iter().find(|variant| !is_null(variant))
    } else {
        None
    }
}

/// The value `schema` is, if it is only one.
fn value_of(schema: &Value) -> Option<String> {
    if let Some(value) = schema.get("const") {
        return Some(value.to_string());
    }
    match schema.get("enum") {
        Some(Value::Array(values)) if values.len() == 1 => {
            Some(values[0].to_string())
        }
        _ => None,
    }
}

fn join(
    path: &str,
    key: &str,
) -> String {
    if path.is_empty() {
        key.to_string()
    } else {
        format!("{path}.{key}")
    }
}

fn first_paragraph(text: &str) -> &str {
    text.split("\n\n").next().unwrap_or(text)
}

/// `text` wrapped to `WIDTH`, every line indented by
/// `indent`. Paragraphs are kept apart, and so are the
/// lines of a list.
fn wrap(
    text: &str,
    indent: usize,
) -> String {
    let pad = " ".repeat(indent);
    let width = WIDTH.saturating_sub(indent).max(40);
    let mut out = String::new();
    for (index, paragraph) in text.split("\n\n").enumerate()
    {
        if index > 0 {
            out.push('\n');
        }
        // A list item starts a line of its own; other lines
        // run on.
        let mut lines: Vec<String> = Vec::new();
        for line in paragraph.lines() {
            let line = line.trim();
            match lines.last_mut() {
                Some(last) if !line.starts_with("- ") => {
                    last.push(' ');
                    last.push_str(line);
                }
                _ => lines.push(line.to_string()),
            }
        }
        for line in lines {
            let mut current = String::new();
            for word in line.split_whitespace() {
                if !current.is_empty()
                    && current.len() + 1 + word.len()
                        > width
                {
                    out.push_str(&format!(
                        "{pad}{current}\n"
                    ));
                    current.clear();
                }
                if !current.is_empty() {
                    current.push(' ');
                }
                current.push_str(word);
            }
            if !current.is_empty() {
                out.push_str(&format!("{pad}{current}\n"));
            }
        }
    }
    out
}

/// How many letters must change to make `a` into `b`.
fn distance(
    a: &str,
    b: &str,
) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut current = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let substitute =
                previous[j] + usize::from(ca != *cb);
            current.push(
                substitute
                    .min(previous[j + 1] + 1)
                    .min(current[j] + 1),
            );
        }
        previous = current;
    }
    previous[b.len()]
}
