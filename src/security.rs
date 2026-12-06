//! v1.0, block 2 — enterprise security helpers: row-level security
//! (RLS), field-level security (FLS) and TOTP primitives.
//!
//! The policy itself lives in `schema.yaml`, on each role:
//!   row_filters: {<entity>: {<field>: "$user.organization"}}
//!   hidden_fields: {<entity>: [<field>, ...]}
//! Enforcement points are deliberately few (see AGENTS.md §1 — the
//! schema is the source of truth, the code only enforces it):
//!   - `api.rs` list/get handlers (row filter on list AND get-by-id,
//!     field strip on list + get),
//!   - `api.rs` entity CSV export (same row filter + field strip,
//!     hidden columns dropped from the header too),
//!   - `ui.rs` table/detail rendering helpers (field strip only).
//! The earlier get-by-id / CSV gaps were closed by the coordinator
//! during block-2 integration — see the notes in `api.rs`.

use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value as JsonValue;

use crate::metadata::Schema;

/// A user with no organization matches no row of a filtered entity.
/// This sentinel is returned as the filter value in that case: no
/// real organization is ever this string (organizations are short
/// codes like "HQ" / "Branch-1"), and NULL never equals it either.
const NO_ORGANIZATION: &str = "\u{1f}__no_organization__";

/// Row filter for (role, entity): `Some((column, value))` means the
/// list query must add `WHERE "column" = value`; `None` means no
/// restriction for this role on this entity.
///
/// - The `admin` role is never filtered (it sees everything, by
///   design — the schema's row_filters are for restricted roles).
/// - A role with no `row_filters` entry for the entity is unfiltered.
/// - Only `$user.organization` is supported as a filter value (any
///   other value is rejected at schema validation, so reaching here
///   with one is impossible — it is treated as no filter).
/// - A user whose `organization` is NULL gets the `NO_ORGANIZATION`
///   sentinel: they see no rows of a filtered entity. That is the
///   correct fail-closed behavior — e.g. seeded demo invoices have
///   NULL organization, so a cashier's filtered list is empty until
///   invoices are created with an explicit organization.
pub fn apply_row_filter(
    schema: &Schema,
    role: &str,
    entity: &str,
    user_org: Option<&str>,
) -> Option<(String, String)> {
    if role.eq_ignore_ascii_case("admin") {
        return None;
    }
    let role_def = schema.find_role(role)?;
    let filters = role_def.row_filters.get(entity)?;
    // One filter per (role, entity) is all the schema supports today;
    // take the single entry (validation guarantees field + value).
    let (field, value) = filters.iter().next()?;
    if value != "$user.organization" {
        return None;
    }
    let org = user_org.unwrap_or(NO_ORGANIZATION);
    Some((field.clone(), org.to_string()))
}

/// Remove every field the role must not see from one row (in place).
/// No-op in open mode (`role` is `None`) and for roles with no
/// `hidden_fields` entry for the entity. Only top-level keys are
/// stripped — a document's nested `lines` array is untouched.
pub fn strip_hidden_fields(
    schema: &Schema,
    role: Option<&str>,
    entity: &str,
    row: &mut JsonValue,
) {
    let Some(role_name) = role else {
        return;
    };
    let Some(role_def) = schema.find_role(role_name) else {
        return;
    };
    let Some(hidden) = role_def.hidden_fields.get(entity) else {
        return;
    };
    if hidden.is_empty() {
        return;
    }
    if let JsonValue::Object(map) = row {
        for field in hidden {
            map.remove(field);
        }
    }
}

/// Field names the role must not see on this entity (empty in open
/// mode or when the role hides nothing). Used by the CSV export to
/// drop the hidden columns from the header entirely, not just their
/// values.
pub fn hidden_fields_for(schema: &Schema, role: Option<&str>, entity: &str) -> Vec<String> {
    let Some(role_name) = role else {
        return vec![];
    };
    let Some(role_def) = schema.find_role(role_name) else {
        return vec![];
    };
    role_def
        .hidden_fields
        .get(entity)
        .cloned()
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// TOTP (RFC 6238, 6 digits, 30 s steps). The secret is stored base32
// (RFC 4648, no padding — the form authenticator apps accept) and the
// code is verified with `totp-lite` over a ±1 step window.
// ---------------------------------------------------------------------------

const B32_ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// Base32-encode bytes (RFC 4648 alphabet, no `=` padding).
pub fn base32_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity((data.len() * 8).div_ceil(5));
    let mut buffer: u32 = 0;
    let mut bits: u32 = 0;
    for &byte in data {
        buffer = (buffer << 8) | byte as u32;
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(B32_ALPHABET[((buffer >> bits) & 0x1f) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(B32_ALPHABET[((buffer << (5 - bits)) & 0x1f) as usize] as char);
    }
    out
}

/// Base32-decode (accepts upper/lower case, with or without padding).
/// Returns Err(()) on any character outside the alphabet.
pub fn base32_decode(input: &str) -> Result<Vec<u8>, ()> {
    let mut out = Vec::with_capacity(input.len() * 5 / 8);
    let mut buffer: u32 = 0;
    let mut bits: u32 = 0;
    for ch in input.chars() {
        if ch == '=' {
            break;
        }
        let value = match ch.to_ascii_uppercase() {
            'A'..='Z' => ch.to_ascii_uppercase() as u32 - 'A' as u32,
            '2'..='7' => ch as u32 - '2' as u32 + 26,
            _ => return Err(()),
        };
        buffer = (buffer << 5) | value;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((buffer >> bits) & 0xff) as u8);
        }
    }
    Ok(out)
}

/// Is `code` a valid TOTP code for the base32 `secret` right now,
/// allowing one 30 s step of clock skew either way? The code must be
/// exactly 6 digits — anything else is rejected without a lookup.
pub fn totp_code_valid(secret_b32: &str, code: &str) -> bool {
    let code = code.trim();
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let Ok(secret) = base32_decode(secret_b32) else {
        return false;
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64;
    [-30, 0, 30].iter().any(|offset| {
        let t = now + offset;
        if t < 0 {
            return false;
        }
        totp_lite::totp_custom::<totp_lite::Sha1>(30, 6, &secret, t as u64) == code
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base32_roundtrip() {
        // RFC 4648 test vectors ("f", "fo", "foo", "foob", "fooba",
        // "foobar") — without padding, as stored for TOTP secrets.
        for (raw, encoded) in [
            ("f", "MY"),
            ("fo", "MZXQ"),
            ("foo", "MZXW6"),
            ("foob", "MZXW6YQ"),
            ("fooba", "MZXW6YTB"),
            ("foobar", "MZXW6YTBOI"),
        ] {
            assert_eq!(base32_encode(raw.as_bytes()), encoded);
            assert_eq!(base32_decode(encoded).unwrap(), raw.as_bytes());
        }
        // 20 random-ish bytes round-trip, and lowercase decodes too.
        let bytes: Vec<u8> = (0..20).map(|i| i * 13 + 7).collect();
        let encoded = base32_encode(&bytes);
        assert_eq!(encoded.len(), 32);
        assert_eq!(base32_decode(&encoded).unwrap(), bytes);
        assert_eq!(
            base32_decode(&encoded.to_lowercase()).unwrap(),
            bytes
        );
        assert!(base32_decode("MZXW6!@#").is_err());
    }

    #[test]
    fn totp_rejects_garbage() {
        assert!(!totp_code_valid("JBSWY3DPEHPK3PXP", "12345"));
        assert!(!totp_code_valid("JBSWY3DPEHPK3PXP", "1234567"));
        assert!(!totp_code_valid("JBSWY3DPEHPK3PXP", "abcdef"));
        assert!(!totp_code_valid("!!!not-base32!!!", "123456"));
    }
}
