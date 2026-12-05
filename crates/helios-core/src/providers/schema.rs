//! OpenAI's "strict" structured output needs every property required and no additional ones.

use serde_json::{Value, json};

/// Rewrite a JSON Schema into the strict subset.
pub fn strict(schema: Value) -> Value {
    match schema {
        Value::Object(mut map) => {
            for key in ["default", "format", "title", "$schema", "minimum"] {
                // `title` is also a legitimate property name, but then its value is a schema.
                if map.get(key).is_some_and(|v| !v.is_object()) {
                    map.remove(key);
                }
            }
            let mut map: serde_json::Map<String, Value> = map.into_iter().map(|(k, v)| (k, strict(v))).collect();
            if let Some(Value::Object(properties)) = map.get("properties") {
                let names: Vec<Value> = properties.keys().map(|k| Value::String(k.clone())).collect();
                map.insert("required".into(), Value::Array(names));
                map.insert("additionalProperties".into(), json!(false));
            }
            // `oneOf` is not accepted; for the plan's enums `anyOf` means the same.
            if let Some(options) = map.remove("oneOf") {
                map.insert("anyOf".into(), options);
            }
            Value::Object(map)
        }
        Value::Array(items) => Value::Array(items.into_iter().map(strict).collect()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_object_becomes_closed_and_fully_required() {
        let schema = json!({"$schema": "x", "type": "object", "required": ["a"], "properties": {
            "a": {"type": "string", "default": "z"},
            "title": {"type": "array", "items": {"type": "object", "properties": {"n": {"type": "integer", "format": "uint32", "minimum": 0}}}}
        }});
        assert_eq!(
            strict(schema),
            json!({"type": "object", "additionalProperties": false, "required": ["a", "title"], "properties": {
                "a": {"type": "string"},
                "title": {"type": "array", "items": {"type": "object", "additionalProperties": false,
                    "required": ["n"], "properties": {"n": {"type": "integer"}}}}
            }})
        );
    }
}
