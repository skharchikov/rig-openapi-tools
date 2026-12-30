//! Hidden context applied to the top-level fields of a JSON request body.

use std::collections::HashMap;

use serde_json::{Map, Value};

const COMPOSITION_KEYWORDS: [&str; 3] = ["allOf", "anyOf", "oneOf"];

/// Remove hidden fields from an inlined body schema, including composed branches.
pub(crate) fn hide_fields(schema: &mut Value, hidden: &HashMap<String, String>) {
    if let Some(Value::Object(properties)) = schema.get_mut("properties") {
        properties.retain(|name, _| !hidden.contains_key(name));
    }
    if let Some(Value::Array(required)) = schema.get_mut("required") {
        required.retain(|name| !name.as_str().is_some_and(|n| hidden.contains_key(n)));
    }
    for keyword in COMPOSITION_KEYWORDS {
        if let Some(Value::Array(branches)) = schema.get_mut(keyword) {
            for branch in branches {
                hide_fields(branch, hidden);
            }
        }
    }
}

/// Set hidden fields on the body, replacing any LLM-provided values.
///
/// Declared fields are always set. Undeclared ones are only set when already present,
/// so a forged value never gets through and strict APIs see no unknown fields.
pub(crate) fn inject_fields(
    body: Option<Value>,
    schema: Option<&Value>,
    hidden: &HashMap<String, String>,
) -> Result<Option<Value>, String> {
    let declared: Vec<(&String, Value)> = hidden
        .iter()
        .filter_map(|(name, raw)| {
            let field = find_field(schema?, name)?;
            Some((name, typed_value(field, raw)))
        })
        .collect();

    let mut fields = match body {
        Some(Value::Object(fields)) => fields,
        None | Some(Value::Null) if !declared.is_empty() => Map::new(),
        Some(_) if !declared.is_empty() => return Err("`body` must be a JSON object".into()),
        other => return Ok(other),
    };

    for (name, raw) in hidden {
        if let Some(value) = fields.get_mut(name) {
            *value = Value::String(raw.clone());
        }
    }
    for (name, value) in declared {
        fields.insert(name.clone(), value);
    }
    Ok(Some(Value::Object(fields)))
}

fn find_field<'a>(schema: &'a Value, name: &str) -> Option<&'a Value> {
    if let Some(field) = schema.get("properties").and_then(|p| p.get(name)) {
        return Some(field);
    }
    COMPOSITION_KEYWORDS
        .iter()
        .filter_map(|keyword| schema.get(keyword)?.as_array())
        .flatten()
        .find_map(|branch| find_field(branch, name))
}

/// Convert a context string to the field's declared scalar type, or keep it a string.
fn typed_value(field: &Value, raw: &str) -> Value {
    let parsed = serde_json::from_str::<Value>(raw).ok();
    match field.get("type").and_then(Value::as_str) {
        Some("integer" | "number") => parsed.filter(Value::is_number),
        Some("boolean") => parsed.filter(Value::is_boolean),
        _ => None,
    }
    .unwrap_or_else(|| Value::String(raw.to_string()))
}
