use serde_json::Value as JsonValue;

use crate::metadata::{FieldDef, FieldType, Schema};

/// A single field value, typed by the schema. Used to bind parameters
/// safely (never string-interpolate values into SQL).
#[derive(Debug, Clone)]
pub enum DynValue {
    Text(String),
    Real(f64),
    Int(i64),
    Bool(bool),
    Null,
}

/// Convert a JSON body value to a typed value, following the schema field type.
/// Enum values coerce like strings; membership is checked separately
/// by `validate_enum_fields` (it needs the schema's enum definitions).
pub fn coerce_json(field_type: FieldType, value: &JsonValue) -> Result<DynValue, String> {
    match field_type {
        FieldType::String
        | FieldType::Date
        | FieldType::Reference
        | FieldType::Uuid
        | FieldType::Enum => match value {
            JsonValue::String(s) => Ok(DynValue::Text(s.clone())),
            JsonValue::Null => Ok(DynValue::Null),
            other => Err(format!("expected a string, got {}", other)),
        },
        FieldType::Number => match value {
            JsonValue::Number(n) => n
                .as_f64()
                .map(DynValue::Real)
                .ok_or_else(|| format!("'{}' is not a number", n)),
            JsonValue::Null => Ok(DynValue::Null),
            other => Err(format!("expected a number, got {}", other)),
        },
        FieldType::Integer => match value {
            JsonValue::Number(n) => n
                .as_i64()
                .map(DynValue::Int)
                .ok_or_else(|| format!("'{}' is not an integer", n)),
            JsonValue::Null => Ok(DynValue::Null),
            other => Err(format!("expected an integer, got {}", other)),
        },
        FieldType::Boolean => match value {
            JsonValue::Bool(b) => Ok(DynValue::Bool(*b)),
            JsonValue::Null => Ok(DynValue::Null),
            other => Err(format!("expected a boolean, got {}", other)),
        },
    }
}

/// Coerce a JSON object's fields for one entity's field list.
/// Missing fields become NULL. Keys not in the field list (and not in
/// `skip_keys`, e.g. "id", "date", "lines") are an error.
pub fn coerce_fields(
    fields: &[FieldDef],
    obj: &serde_json::Map<String, JsonValue>,
    skip_keys: &[&str],
) -> Result<Vec<(String, DynValue)>, String> {
    let mut out: Vec<(String, DynValue)> = vec![];
    for field in fields {
        let value = match obj.get(&field.name) {
            Some(v) => coerce_json(field.field_type, v)
                .map_err(|e| format!("field '{}': {}", field.name, e))?,
            None => DynValue::Null,
        };
        out.push((field.name.clone(), value));
    }
    for key in obj.keys() {
        if skip_keys.contains(&key.as_str()) {
            continue;
        }
        if !fields.iter().any(|f| &f.name == key) {
            return Err(format!("unknown field '{}'", key));
        }
    }
    Ok(out)
}
pub fn coerce_str(field_type: FieldType, value: &str) -> Result<DynValue, String> {
    if value.is_empty() {
        return Ok(DynValue::Null);
    }
    match field_type {
        FieldType::String | FieldType::Date | FieldType::Reference | FieldType::Uuid
        | FieldType::Enum => Ok(DynValue::Text(value.to_string())),
        FieldType::Number => value
            .parse::<f64>()
            .map(DynValue::Real)
            .map_err(|_| format!("'{}' is not a number", value)),
        FieldType::Integer => value
            .parse::<i64>()
            .map(DynValue::Int)
            .map_err(|_| format!("'{}' is not an integer", value)),
        FieldType::Boolean => Ok(DynValue::Bool(matches!(
            value,
            "on" | "true" | "1" | "yes"
        ))),
    }
}

/// Check enum-typed values against their enum definitions.
/// NULL (missing field) is always allowed — only a present value must
/// be one of the enum's values. `load_schema` already guarantees the
/// enum exists, so a missing definition here is treated as "no check".
pub fn validate_enum_fields(
    schema: &Schema,
    fields: &[FieldDef],
    values: &[(String, DynValue)],
) -> Result<(), String> {
    for field in fields {
        if field.field_type != FieldType::Enum {
            continue;
        }
        let Some((_, DynValue::Text(value))) =
            values.iter().find(|(name, _)| name == &field.name)
        else {
            continue;
        };
        let Some(enum_def) = field
            .enum_name
            .as_deref()
            .and_then(|name| schema.find_enum(name))
        else {
            continue;
        };
        if !enum_def.values.iter().any(|v| v == value) {
            return Err(format!(
                "field '{}': value '{}' is not in enum {} ({})",
                field.name,
                value,
                enum_def.name,
                enum_def.values.join(", ")
            ));
        }
    }
    Ok(())
}
