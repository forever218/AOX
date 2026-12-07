use serde_json::Value;

pub fn validate_schema(schema: &Value, value: &Value) -> Result<(), String> {
    validate_at(schema, value, "$")
}

fn validate_at(schema: &Value, value: &Value, path: &str) -> Result<(), String> {
    let Some(object) = schema.as_object() else {
        return Ok(());
    };

    if let Some(expected) = object.get("type") {
        let valid = match expected {
            Value::String(kind) => type_matches(kind, value),
            Value::Array(kinds) => kinds
                .iter()
                .filter_map(Value::as_str)
                .any(|kind| type_matches(kind, value)),
            _ => true,
        };
        if !valid {
            return Err(format!("{path}: expected {}", describe_type(expected)));
        }
    }

    if let Some(values) = object.get("enum").and_then(Value::as_array) {
        if !values.iter().any(|candidate| candidate == value) {
            return Err(format!("{path}: value is not one of the allowed values"));
        }
    }

    if let Some(minimum) = object.get("minimum").and_then(Value::as_f64) {
        if value.as_f64().is_some_and(|number| number < minimum) {
            return Err(format!("{path}: value is below {minimum}"));
        }
    }
    if let Some(maximum) = object.get("maximum").and_then(Value::as_f64) {
        if value.as_f64().is_some_and(|number| number > maximum) {
            return Err(format!("{path}: value is above {maximum}"));
        }
    }
    if let Some(min_length) = object.get("minLength").and_then(Value::as_u64) {
        if value
            .as_str()
            .is_some_and(|text| text.chars().count() < min_length as usize)
        {
            return Err(format!("{path}: string is shorter than {min_length}"));
        }
    }
    if let Some(max_length) = object.get("maxLength").and_then(Value::as_u64) {
        if value
            .as_str()
            .is_some_and(|text| text.chars().count() > max_length as usize)
        {
            return Err(format!("{path}: string is longer than {max_length}"));
        }
    }

    if let Some(required) = object.get("required").and_then(Value::as_array) {
        let Some(record) = value.as_object() else {
            return Ok(());
        };
        for name in required.iter().filter_map(Value::as_str) {
            if !record.contains_key(name) {
                return Err(format!("{path}: missing required field '{name}'"));
            }
        }
    }

    if let Some(record) = value.as_object() {
        let properties = object.get("properties").and_then(Value::as_object);
        if let Some(properties) = properties {
            for (name, property_schema) in properties {
                if let Some(property_value) = record.get(name) {
                    validate_at(property_schema, property_value, &format!("{path}.{name}"))?;
                }
            }
        }
        if let Some(additional) = object.get("additionalProperties") {
            for (name, property_value) in record {
                if properties.is_some_and(|props| props.contains_key(name)) {
                    continue;
                }
                match additional {
                    Value::Bool(false) => {
                        return Err(format!("{path}: unknown field '{name}'"));
                    }
                    Value::Object(_) => {
                        validate_at(additional, property_value, &format!("{path}.{name}"))?;
                    }
                    _ => {}
                }
            }
        }
    }

    if let Some(array) = value.as_array() {
        if let Some(min_items) = object.get("minItems").and_then(Value::as_u64) {
            if (array.len() as u64) < min_items {
                return Err(format!("{path}: array has fewer than {min_items} items"));
            }
        }
        if let Some(max_items) = object.get("maxItems").and_then(Value::as_u64) {
            if (array.len() as u64) > max_items {
                return Err(format!("{path}: array has more than {max_items} items"));
            }
        }
        if let Some(items) = object.get("items") {
            for (index, item) in array.iter().enumerate() {
                validate_at(items, item, &format!("{path}[{index}]"))?;
            }
        }
    }

    Ok(())
}

fn type_matches(kind: &str, value: &Value) -> bool {
    match kind {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        _ => true,
    }
}

fn describe_type(value: &Value) -> String {
    match value {
        Value::String(kind) => kind.clone(),
        Value::Array(kinds) => kinds
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" or "),
        _ => "a valid type".to_string(),
    }
}
