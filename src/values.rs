use std::str::FromStr;

use rust_decimal::Decimal;
use serde_json::Value as JsonValue;

use crate::metadata::{FieldDef, FieldType, Schema};

/// A single field value, typed by the schema. Used to bind parameters
/// safely (never string-interpolate values into SQL).
///
/// Step 9.1: numbers are `Decimal`, not f64. Money and quantities
/// are exact decimals end to end — 0.1 * 3 is 0.3, never
/// 0.30000000000000004. The only f64 in the system lives inside the
/// Rhai interpreter; every value crossing into Rust becomes a Decimal
/// through its shortest string form (see `dec_from_f64`).
#[derive(Debug, Clone)]
pub enum DynValue {
    Text(String),
    Dec(Decimal),
    Int(i64),
    Bool(bool),
    Null,
}

/// f64 -> Decimal through the float's shortest string form:
/// `0.30000000000000004` (the f64 result of 0.1 * 3 in Rhai) becomes
/// exactly 0.3, and 0.1 stays 0.1. `Decimal::from_f64` does exactly
/// this (it converts via the float's Display form).
pub fn dec_from_f64(value: f64) -> Option<Decimal> {
    use rust_decimal::prelude::FromPrimitive;
    Decimal::from_f64(value)
}

/// A JSON number -> Decimal through its literal text: the JSON text
/// `0.1` is the decimal 0.1, whatever binary float a parser made of it.
pub fn dec_from_json_number(n: &serde_json::Number) -> Result<Decimal, String> {
    Decimal::from_str(&n.to_string()).map_err(|_| format!("'{}' is not a decimal number", n))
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
            JsonValue::Number(n) => dec_from_json_number(n).map(DynValue::Dec),
            // A string holding a decimal ("0.1") is accepted too —
            // API clients that fear float rounding send numbers as strings.
            JsonValue::String(s) => Decimal::from_str(s)
                .map(DynValue::Dec)
                .map_err(|_| format!("'{}' is not a decimal number", s)),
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
    coerce_str_lang("en", field_type, value)
}

/// Like `coerce_str`, with error messages in `lang` (used by the UI
/// forms so a validation error follows the interface language).
pub fn coerce_str_lang(lang: &str, field_type: FieldType, value: &str) -> Result<DynValue, String> {
    if value.is_empty() {
        return Ok(DynValue::Null);
    }
    match field_type {
        FieldType::String | FieldType::Date | FieldType::Reference | FieldType::Uuid
        | FieldType::Enum => Ok(DynValue::Text(value.to_string())),
        FieldType::Number => value
            .parse::<Decimal>()
            .map(DynValue::Dec)
            .map_err(|_| {
                crate::i18n::t(lang, "err.not_number").replace("{value}", value)
            }),
        FieldType::Integer => value
            .parse::<i64>()
            .map(DynValue::Int)
            .map_err(|_| {
                crate::i18n::t(lang, "err.not_integer").replace("{value}", value)
            }),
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
    validate_enum_fields_lang("en", schema, fields, values)
}

/// Like `validate_enum_fields`, with the error message in `lang`.
pub fn validate_enum_fields_lang(
    lang: &str,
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
            return Err(crate::i18n::t(lang, "err.enum_value")
                .replace("{field}", &field.name)
                .replace("{value}", value)
                .replace("{enum}", &enum_def.name)
                .replace("{values}", &enum_def.values.join(", ")));
        }
    }
    Ok(())
}
