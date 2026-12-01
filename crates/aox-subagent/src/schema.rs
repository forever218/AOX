//! Object-rooted JSON Schema validation for structured subagent results.
//!
//! The supported subset is deliberately small and closed: a subagent result is
//! untrusted text, so the provider validates the schema before a child starts
//! and validates the parsed result before delivering it.

use serde_json::Value;

pub const MAX_SCHEMA_BYTES: usize = 32 * 1024;
pub const MAX_SCHEMA_DEPTH: usize = 16;
pub const MAX_SCHEMA_PROPERTIES: usize = 64;

const ROOT_TYPES: &[&str] = &[
    "type",
    "properties",
    "required",
    "additionalProperties",
    "items",
    "enum",
    "const",
    "oneOf",
    "anyOf",
    "allOf",
    "minimum",
    "maximum",
    "minLength",
    "maxLength",
    "minItems",
    "maxItems",
    "description",
    "title",
];

/// Validates that `schema` is an object-rooted schema inside the supported
/// subset. `$ref`, pattern properties, and other unbounded keywords are
/// rejected rather than silently ignored.
pub fn validate_object_schema(schema: &Value) -> Result<(), String> {
    let size = serde_json::to_vec(schema)
        .map_err(|error| format!("schema is not serializable: {error}"))?
        .len();
    if size > MAX_SCHEMA_BYTES {
        return Err(format!(
            "schema is {size} bytes, above the {MAX_SCHEMA_BYTES}-byte limit"
        ));
    }
    let Some(object) = schema.as_object() else {
        return Err("schema must be a JSON object".to_string());
    };
    if object.get("type").and_then(Value::as_str) != Some("object") {
        return Err("the schema root must have type \"object\"".to_string());
    }
    validate_schema(schema, 0)
}

fn validate_schema(schema: &Value, depth: usize) -> Result<(), String> {
    if depth > MAX_SCHEMA_DEPTH {
        return Err(format!("schema nesting exceeds {MAX_SCHEMA_DEPTH} levels"));
    }
    let Some(object) = schema.as_object() else {
        return Err("every schema node must be an object".to_string());
    };
    if let Some(unknown) = object
        .keys()
        .find(|key| !ROOT_TYPES.contains(&key.as_str()))
    {
        return Err(format!("unsupported schema keyword: {unknown}"));
    }
    if let Some(kind) = object.get("type") {
        let kind = kind
            .as_str()
            .ok_or_else(|| "type must be a string".to_string())?;
        if !matches!(
            kind,
            "object" | "array" | "string" | "number" | "integer" | "boolean" | "null"
        ) {
            return Err(format!("unsupported type: {kind}"));
        }
    }
    if let Some(properties) = object.get("properties") {
        let properties = properties
            .as_object()
            .ok_or_else(|| "properties must be an object".to_string())?;
        if properties.len() > MAX_SCHEMA_PROPERTIES {
            return Err(format!(
                "a schema object may declare at most {MAX_SCHEMA_PROPERTIES} properties"
            ));
        }
        for (name, nested) in properties {
            if name.is_empty() || name.chars().any(char::is_control) {
                return Err("property names must be non-empty printable strings".to_string());
            }
            validate_schema(nested, depth + 1)?;
        }
    }
    if let Some(required) = object.get("required") {
        let required = required
            .as_array()
            .ok_or_else(|| "required must be an array".to_string())?;
        if required.iter().any(|name| !name.is_string()) {
            return Err("required entries must be strings".to_string());
        }
    }
    match object.get("additionalProperties") {
        None | Some(Value::Bool(_)) => {}
        Some(schema) => validate_schema(schema, depth + 1)?,
    }
    if let Some(items) = object.get("items") {
        validate_schema(items, depth + 1)?;
    }
    for keyword in ["oneOf", "anyOf", "allOf"] {
        if let Some(branches) = object.get(keyword) {
            let branches = branches
                .as_array()
                .ok_or_else(|| format!("{keyword} must be an array"))?;
            if branches.is_empty() {
                return Err(format!("{keyword} must not be empty"));
            }
            for branch in branches {
                validate_schema(branch, depth + 1)?;
            }
        }
    }
    if let Some(values) = object.get("enum") {
        if !values.is_array() {
            return Err("enum must be an array".to_string());
        }
    }
    Ok(())
}

/// Validates a parsed child result against a schema previously accepted by
/// [`validate_object_schema`].
pub fn validate_instance(schema: &Value, instance: &Value) -> Result<(), String> {
    validate_value(schema, instance, 0)
}

fn validate_value(schema: &Value, value: &Value, depth: usize) -> Result<(), String> {
    if depth > MAX_SCHEMA_DEPTH {
        return Err("value nesting exceeds the schema limit".to_string());
    }
    let object = schema
        .as_object()
        .ok_or_else(|| "schema node is not an object".to_string())?;
    if let Some(expected) = object.get("type").and_then(Value::as_str) {
        let matches = match expected {
            "object" => value.is_object(),
            "array" => value.is_array(),
            "string" => value.is_string(),
            "number" => value.is_number(),
            "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
            "boolean" => value.is_boolean(),
            "null" => value.is_null(),
            _ => false,
        };
        if !matches {
            return Err(format!("expected {expected}"));
        }
    }
    if let Some(constant) = object.get("const") {
        if value != constant {
            return Err("value does not equal the required constant".to_string());
        }
    }
    if let Some(values) = object.get("enum").and_then(Value::as_array) {
        if !values.contains(value) {
            return Err("value is outside the declared enum".to_string());
        }
    }
    if let Some(branches) = object.get("allOf").and_then(Value::as_array) {
        for branch in branches {
            validate_value(branch, value, depth + 1)?;
        }
    }
    if let Some(branches) = object.get("anyOf").and_then(Value::as_array) {
        if !branches
            .iter()
            .any(|branch| validate_value(branch, value, depth + 1).is_ok())
        {
            return Err("value does not match any anyOf branch".to_string());
        }
    }
    if let Some(branches) = object.get("oneOf").and_then(Value::as_array) {
        let matches = branches
            .iter()
            .filter(|branch| validate_value(branch, value, depth + 1).is_ok())
            .count();
        if matches != 1 {
            return Err(format!(
                "value matches {matches} oneOf branches; exactly one is required"
            ));
        }
    }
    if let Some(value) = value.as_object() {
        if let Some(properties) = object.get("properties").and_then(Value::as_object) {
            for (name, nested) in properties {
                if let Some(field) = value.get(name) {
                    validate_value(nested, field, depth + 1)
                        .map_err(|error| format!("property {name}: {error}"))?;
                }
            }
            if object.get("additionalProperties") == Some(&Value::Bool(false)) {
                if let Some(extra) = value.keys().find(|key| !properties.contains_key(*key)) {
                    return Err(format!("unexpected property: {extra}"));
                }
            }
        }
        if let Some(required) = object.get("required").and_then(Value::as_array) {
            for name in required.iter().filter_map(Value::as_str) {
                if !value.contains_key(name) {
                    return Err(format!("missing required property: {name}"));
                }
            }
        }
    }
    if let Some(items) = value.as_array() {
        if let Some(schema) = object.get("items") {
            for (index, item) in items.iter().enumerate() {
                validate_value(schema, item, depth + 1)
                    .map_err(|error| format!("item {index}: {error}"))?;
            }
        }
        if let Some(max) = object.get("maxItems").and_then(Value::as_u64) {
            if items.len() as u64 > max {
                return Err(format!("array exceeds maxItems {max}"));
            }
        }
        if let Some(min) = object.get("minItems").and_then(Value::as_u64) {
            if (items.len() as u64) < min {
                return Err(format!("array is below minItems {min}"));
            }
        }
    }
    if let Some(text) = value.as_str() {
        if let Some(max) = object.get("maxLength").and_then(Value::as_u64) {
            if text.chars().count() as u64 > max {
                return Err(format!("string exceeds maxLength {max}"));
            }
        }
        if let Some(min) = object.get("minLength").and_then(Value::as_u64) {
            if (text.chars().count() as u64) < min {
                return Err(format!("string is below minLength {min}"));
            }
        }
    }
    if let Some(number) = value.as_f64() {
        if let Some(max) = object.get("maximum").and_then(Value::as_f64) {
            if number > max {
                return Err(format!("number exceeds maximum {max}"));
            }
        }
        if let Some(min) = object.get("minimum").and_then(Value::as_f64) {
            if number < min {
                return Err(format!("number is below minimum {min}"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn object_rooted_schemas_accept_and_reject_values() {
        let schema = json!({
            "type": "object",
            "properties": {
                "answer": {"type": "integer", "minimum": 1},
                "tags": {"type": "array", "items": {"type": "string"}, "maxItems": 2}
            },
            "required": ["answer"],
            "additionalProperties": false
        });
        validate_object_schema(&schema).unwrap();
        validate_instance(&schema, &json!({"answer": 2, "tags": ["a", "b"]})).unwrap();
        assert!(validate_instance(&schema, &json!({"answer": 0})).is_err());
        assert!(validate_instance(&schema, &json!({"answer": 2, "extra": true})).is_err());
        assert!(validate_instance(&schema, &json!({})).is_err());
    }

    #[test]
    fn unsupported_or_non_object_schemas_are_rejected() {
        assert!(validate_object_schema(&json!({"type": "string"})).is_err());
        assert!(validate_object_schema(&json!({"type": "object", "$ref": "#/x"})).is_err());
        assert!(validate_object_schema(&json!({"type": "object", "properties": []})).is_err());
    }

    #[test]
    fn union_branches_are_enforced() {
        let schema = json!({
            "type": "object",
            "properties": {
                "value": {"oneOf": [{"type": "string"}, {"type": "integer"}]}
            },
            "required": ["value"],
            "additionalProperties": false
        });
        validate_instance(&schema, &json!({"value": "text"})).unwrap();
        validate_instance(&schema, &json!({"value": 3})).unwrap();
        assert!(validate_instance(&schema, &json!({"value": true})).is_err());
    }
}
