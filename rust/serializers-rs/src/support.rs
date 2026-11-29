//! JavaScript semantics the platform serializers share: Node's `TypeError` texts,
//! property reads that throw on `null`, object spread, and the `SerializedFile` shape.

use crate::js::JsResult;
use emit_rs::js::ordered_entries;
use serde_json::{Map, Value, json};

pub(crate) fn type_error(message: impl AsRef<str>) -> String {
    format!("TypeError: {}", message.as_ref())
}

/// The `Received ...` tail of Node's `ERR_INVALID_ARG_TYPE`.
pub(crate) fn received(value: &Value) -> String {
    match value {
        Value::Null => "Received null".to_owned(),
        Value::Object(_) => "Received an instance of Object".to_owned(),
        Value::Array(_) => "Received an instance of Array".to_owned(),
        Value::Bool(b) => format!("Received type boolean ({b})"),
        Value::Number(n) => {
            let shown = if emit_rs::js::is_negative_zero(n) {
                "-0".to_owned()
            } else {
                emit_rs::js::number_to_string(n)
            };
            format!("Received type number ({shown})")
        }
        Value::String(s) => format!("Received type string ('{s}')"),
    }
}

/// A `path.join` argument: anything but a string throws as Node does.
pub(crate) fn path_arg(value: &Value) -> JsResult<&str> {
    value.as_str().ok_or_else(|| {
        type_error(format!(
            "The \"path\" argument must be of type string. {}",
            received(value)
        ))
    })
}

/// `value.key` where reading a property of `null` or `undefined` throws.
pub(crate) fn read<'a>(value: Option<&'a Value>, key: &str) -> JsResult<Option<&'a Value>> {
    match value {
        None => Err(type_error(format!(
            "Cannot read properties of undefined (reading '{key}')"
        ))),
        Some(Value::Null) => Err(type_error(format!(
            "Cannot read properties of null (reading '{key}')"
        ))),
        Some(Value::Object(map)) => Ok(map.get(key)),
        Some(_) => Ok(None),
    }
}

/// `{ ...value }`.
pub(crate) fn spread(value: &Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => ordered_entries(map)
            .into_iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(i, v)| (i.to_string(), v.clone()))
            .collect(),
        Value::String(s) => s
            .chars()
            .enumerate()
            .map(|(i, c)| (i.to_string(), Value::String(c.to_string())))
            .collect(),
        _ => Map::new(),
    }
}

pub(crate) fn str_field<'a>(resource: &'a Value, key: &str) -> &'a str {
    resource
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

pub(crate) fn file(path: &str, content: String) -> Value {
    json!({ "path": path, "content": content })
}
