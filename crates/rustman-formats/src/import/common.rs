//! Small builders shared by the collection importers.

use rustman_core::domain::environment::{EnvVariable, VariableKind};
use rustman_core::domain::request::{FormField, FormFieldType, KeyValue};
use serde_json::Value;

pub(crate) fn key_value(key: &str, value: &str, enabled: bool) -> KeyValue {
    KeyValue {
        id: uuid::Uuid::new_v4().to_string(),
        key: key.to_owned(),
        value: value.to_owned(),
        enabled,
    }
}

pub(crate) fn form_text(key: &str, value: &str, enabled: bool) -> FormField {
    FormField {
        id: uuid::Uuid::new_v4().to_string(),
        key: key.to_owned(),
        value: value.to_owned(),
        field_type: FormFieldType::Text,
        enabled,
        file_name: None,
        file_data: None,
        mime_type: None,
    }
}

pub(crate) fn env_var(key: &str, value: &str, enabled: bool, description: &str) -> EnvVariable {
    let mut var = EnvVariable::new(key.to_owned(), value.to_owned());
    var.enabled = enabled;
    description.clone_into(&mut var.description);
    var
}

/// How a scalar value is written in an environment variable: strings as
/// themselves, other JSON values in their JSON spelling, and `null` as
/// nothing.
pub(crate) fn value_text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        other => Some(other.to_string()),
    }
}

/// A variable value that may be a plain string or a typed object
/// (`{"type": "number", "data": "42"}`), as `OpenCollection` writes them.
pub(crate) fn typed_value_text(value: &Value) -> Option<String> {
    if let Some(data) = value.get("data") {
        let text = value_text(data)?;
        return Some(match value.get("type").and_then(Value::as_str) {
            Some("null") => String::new(),
            _ => text,
        });
    }
    value_text(value)
}

/// The [`VariableKind`] a typed `OpenCollection` value names.
pub(crate) fn typed_value_kind(value: &Value) -> VariableKind {
    match value
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
    {
        "number" => VariableKind::Number,
        "boolean" => VariableKind::Boolean,
        "object" => VariableKind::Object,
        _ => VariableKind::String,
    }
}
