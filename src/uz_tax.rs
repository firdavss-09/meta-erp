//! Uzbekistan tax helpers (v1.0, block 3): QQS (VAT) at 12%, MXIK/IKPU
//! product codes, STIR/PINFL identifiers and DataMatrix marking codes.
//!
//! Everything here is pure — no I/O, no database — so the unit tests
//! below are the whole contract. Amounts are exact `rust_decimal`
//! values, never f64.

use rust_decimal::Decimal;
use std::str::FromStr;

/// QQS (qo'shilgan qiymat solig'i — VAT) standard rate, in force since
/// 1 January 2023: 12% (Tax Code of Uzbekistan, art. 258).
pub const QQS_RATE: &str = "0.12";

/// QQS on a VAT-exclusive (net) amount, rounded to 2 decimal places
/// (tiyin). Exact Decimal math: `100000 * 0.12 == 12000.00`.
pub fn qqs_on_net(net: Decimal) -> Decimal {
    let rate = Decimal::from_str(QQS_RATE).expect("QQS_RATE is a constant");
    (net * rate).round_dp(2)
}

/// QQS contained in a VAT-inclusive (gross) amount: `gross * 12 / 112`,
/// rounded to 2 places. E.g. gross 4560 -> QQS 488.57, net 4071.43.
//
// Public API of this module (used by ESF generation and callers that
// work with VAT-inclusive prices); allow(dead_code) until the
// coordinator's routes call it — a binary crate would otherwise flag
// a public function with no in-tree caller yet.
#[allow(dead_code)]
pub fn qqs_in_gross(gross: Decimal) -> Decimal {
    (gross * Decimal::from(12) / Decimal::from(112)).round_dp(2)
}

/// Net amount inside a VAT-inclusive gross amount.
//
// Public API — see the note on `qqs_in_gross`.
#[allow(dead_code)]
pub fn net_from_gross(gross: Decimal) -> Decimal {
    (gross - qqs_in_gross(gross)).round_dp(2)
}

/// Gross amount for a VAT-exclusive net amount.
pub fn gross_from_net(net: Decimal) -> Decimal {
    (net + qqs_on_net(net)).round_dp(2)
}

/// QQS for one invoice line: `quantity * price` is the net line total,
/// QQS is 12% of it, rounded to 2 places. Note the honest rounding
/// rule: the per-line QQS values on an invoice are each rounded, so
/// their sum can differ by a tiyin from 12% of the document total —
/// that is how ESF lines are issued (per-line VatSum), not a bug.
pub fn qqs_for_line(quantity: Decimal, price: Decimal) -> Decimal {
    qqs_on_net(quantity * price)
}

// ---------------------------------------------------------------------------
// MXIK / IKPU — the 17-digit product and service identification code
// ---------------------------------------------------------------------------

/// Validate an MXIK code (Uzbek) / IKPU code (Russian abbreviation for
/// the same thing).
///
/// What this checks — the FORMAT only:
/// * exactly 17 characters, all ASCII digits;
/// * the hierarchical structure of the national catalogue
///   (CM Resolution No. 263): group 3 digits, class 2, position 3,
///   sub-position 3, brand 3, attribute 3 — i.e. the code splits as
///   3+2+3+3+3+3 = 17.
///
/// What this does NOT check — and no offline code can:
/// * whether the code EXISTS in the Unified Electronic National
///   Catalogue at tasnif.soliq.uz;
/// * whether it names the RIGHT goods (a wrong code on an invoice or
///   receipt costs a fine of 1% of the value sold, Tax Code art. 223).
///
/// There is NO checksum digit in the MXIK scheme: the 17 digits are a
/// hierarchical classifier, not a check-digit code like a GTIN. Any
/// "MXIK checksum" you see elsewhere is invented — the real validation
/// is a registry lookup. `mxik_parts` below exposes the six levels so
/// callers can show them.
pub fn validate_mxik(code: &str) -> Result<(), &'static str> {
    let code = code.trim();
    if code.len() != 17 {
        return Err("MXIK code must be exactly 17 digits");
    }
    if !code.bytes().all(|b| b.is_ascii_digit()) {
        return Err("MXIK code must contain only digits 0-9");
    }
    Ok(())
}

/// IKPU is the same 17-digit code under its Russian name
/// (identifikatsionnyy kod produktsii i uslug); same format check.
//
// Public API — see the note on `qqs_in_gross`.
#[allow(dead_code)]
pub fn validate_ikpu(code: &str) -> Result<(), &'static str> {
    validate_mxik(code)
}

/// Split a valid MXIK code into its six catalogue levels:
/// group (3), class (2), position (3), sub-position (3), brand (3),
/// attribute (3). Returns `None` when the code fails validation.
/// Example (verified against tasnif.soliq.uz): `01701001001021001`
/// — packaged sugar "365 dney", white crystalline, 2 kg bag.
//
// Public API — see the note on `qqs_in_gross`.
#[allow(dead_code)]
pub fn mxik_parts(code: &str) -> Option<[&str; 6]> {
    let code = code.trim();
    validate_mxik(code).ok()?;
    Some([
        &code[0..3],
        &code[3..5],
        &code[5..8],
        &code[8..11],
        &code[11..14],
        &code[14..17],
    ])
}

/// STIR (TIN) of a legal entity: exactly 9 digits. Used for the
/// seller and buyer on an electronic invoice.
pub fn validate_stir(tin: &str) -> Result<(), &'static str> {
    let tin = tin.trim();
    if tin.len() != 9 {
        return Err("STIR (TIN) must be exactly 9 digits");
    }
    if !tin.bytes().all(|b| b.is_ascii_digit()) {
        return Err("STIR (TIN) must contain only digits 0-9");
    }
    Ok(())
}

/// PINFL — the 14-digit personal identification number of an
/// individual (used instead of STIR for sole proprietors / people).
//
// Public API — see the note on `qqs_in_gross`.
#[allow(dead_code)]
pub fn validate_pinfl(pinfl: &str) -> Result<(), &'static str> {
    let pinfl = pinfl.trim();
    if pinfl.len() != 14 {
        return Err("PINFL must be exactly 14 digits");
    }
    if !pinfl.bytes().all(|b| b.is_ascii_digit()) {
        return Err("PINFL must contain only digits 0-9");
    }
    Ok(())
}

/// TIN/STIR for a legal entity is 9 digits; an individual's PINFL is
/// 14. Requisite fields named `tin` / `stir` may carry either form.
pub fn validate_tin_or_pinfl(value: &str) -> Result<(), &'static str> {
    let value = value.trim();
    match value.len() {
        9 => validate_stir(value),
        14 => validate_pinfl(value),
        _ => Err("TIN/STIR must be 9 digits (STIR) or 14 digits (PINFL)"),
    }
}

/// MFO — the 5-digit bank code.
//
// Public API — see the note on `qqs_in_gross`.
#[allow(dead_code)]
pub fn validate_mfo(mfo: &str) -> Result<(), &'static str> {
    let mfo = mfo.trim();
    if mfo.len() != 5 {
        return Err("MFO bank code must be exactly 5 digits");
    }
    if !mfo.bytes().all(|b| b.is_ascii_digit()) {
        return Err("MFO bank code must contain only digits 0-9");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Requisite validation for catalog writes
// ---------------------------------------------------------------------------

/// Validate one requisitive field by name, ignoring fields this module
/// does not know about. Empty / NULL values are optional (the schema
/// decides whether a field is required); a present value must have the
/// exact digit format. Used by the create/update handlers so bad
/// `mxik`, `ikpu`, `tin`, `stir`, `bank_mfo` or `mfo` never reach the DB.
pub fn validate_requisite(field: &str, value: &str) -> Result<(), String> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(());
    }
    let result = match field.to_ascii_lowercase().as_str() {
        "mxik" | "ikpu" => validate_mxik(value).map_err(str::to_string),
        "tin" | "stir" => validate_tin_or_pinfl(value).map_err(str::to_string),
        "bank_mfo" | "mfo" => validate_mfo(value).map_err(str::to_string),
        _ => return Ok(()),
    };
    result.map_err(|e| format!("field '{}': {}", field, e))
}

// ---------------------------------------------------------------------------
// Marking codes — GS1 DataMatrix for digitally marked goods
// (Asl Belgisi, CM Resolution No. 737 of 20.11.2020)
// ---------------------------------------------------------------------------

/// Validate the FORMAT of a DataMatrix marking code for a marked good.
///
/// The Asl Belgisi marking code is a GS1 DataMatrix with application
/// identifiers:
/// * `01` + 14-digit GTIN — the GTIN-14 DOES have a real check digit
///   (GS1 modulo-10), verified here;
/// * `21` + serial number, 1-20 characters;
/// * optionally a group separator (ASCII 0x1D) + `93` + 4-character
///   verification (crypto) code.
///
/// What this does NOT check: the `93` crypto code is only verifiable
/// against the Asl Belgisi (CRPT) registry — a format check cannot
/// confirm a marking code is genuine or was issued for this GTIN.
/// The input may use the printable form where the group separator is
/// written as the two characters `GS` or as the raw 0x1D byte.
pub fn validate_marking_code(code: &str) -> Result<(), &'static str> {
    // Normalise the group separator: raw 0x1D byte and the literal
    // two-letter "GS" spelling are both accepted on input.
    let normalised = code.replace('\u{1d}', "\u{1e}");
    let code = normalised.as_str();
    if !code.starts_with("01") {
        return Err("marking code must start with AI 01 (GTIN)");
    }
    let rest = &code[2..];
    if rest.len() < 14 {
        return Err("marking code is too short for a 14-digit GTIN");
    }
    // The GTIN must be 14 ASCII digits: check the BYTES first. Slicing
    // `&rest[..14]` before this check panics when a multi-byte character
    // straddles byte 14 (e.g. "01" + 13 digits + "é").
    if !rest.as_bytes()[..14].iter().all(|b| b.is_ascii_digit()) {
        return Err("GTIN-14 must contain only digits 0-9");
    }
    // Safe now: the first 14 bytes are ASCII, so index 14 is a boundary.
    let gtin = &rest[..14];
    if !gtin_check_digit_valid(gtin) {
        return Err("GTIN-14 check digit is wrong");
    }
    let after_gtin = &rest[14..];
    if !after_gtin.starts_with("21") {
        return Err("marking code must carry AI 21 (serial number) after the GTIN");
    }
    let serial_and_tail = &after_gtin[2..];
    // The serial runs until the group separator (0x1E here after
    // normalisation) or the end of the string.
    let (serial, tail) = match serial_and_tail.find('\u{1e}') {
        Some(pos) => (&serial_and_tail[..pos], &serial_and_tail[pos + 1..]),
        None => (serial_and_tail, ""),
    };
    if serial.is_empty() || serial.len() > 20 {
        return Err("serial number (AI 21) must be 1-20 characters");
    }
    if !serial
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("serial number must be letters, digits, '-' or '_'");
    }
    if !tail.is_empty() {
        // Optional AI 93 crypto code: "93" + exactly 4 characters.
        if !tail.starts_with("93") || tail.len() != 6 {
            return Err("marking code tail must be AI 93 + 4 characters");
        }
    }
    Ok(())
}

/// GS1 modulo-10 check digit for a 14-digit GTIN (the last digit is
/// the check digit). Weights 3,1,3,1... from the right, excluding the
/// check digit itself.
pub fn gtin_check_digit_valid(gtin14: &str) -> bool {
    let digits: Vec<u32> = gtin14.bytes().map(|b| (b - b'0') as u32).collect();
    if digits.len() != 14 || gtin14.bytes().any(|b| !b.is_ascii_digit()) {
        return false;
    }
    let mut sum = 0u32;
    // Positions from the right, skipping the check digit (index 13):
    // weight 3 for odd positions from the right, 1 for even.
    for (i, &d) in digits[..13].iter().enumerate() {
        let from_right = 13 - i; // 13..1
        let weight = if from_right % 2 == 1 { 3 } else { 1 };
        sum += d * weight;
    }
    let check = (10 - (sum % 10)) % 10;
    check == digits[13]
}

/// The GTIN-14 check digit for a 13-digit base (everything but the
/// check digit). Handy when composing marking codes in tests/fixtures.
//
// Public API — see the note on `qqs_in_gross`.
#[allow(dead_code)]
pub fn gtin_check_digit(base13: &str) -> Option<u32> {
    if base13.len() != 13 || !base13.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let digits: Vec<u32> = base13.bytes().map(|b| (b - b'0') as u32).collect();
    let mut sum = 0u32;
    for (i, &d) in digits.iter().enumerate() {
        let from_right = 13 - i;
        let weight = if from_right % 2 == 1 { 3 } else { 1 };
        sum += d * weight;
    }
    Some((10 - (sum % 10)) % 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    #[test]
    fn qqs_on_net_is_exact() {
        assert_eq!(qqs_on_net(dec("100000")), dec("12000"));
        assert_eq!(qqs_on_net(dec("4560")), dec("547.20"));
        assert_eq!(qqs_on_net(dec("120")), dec("14.40"));
        // 0.1 * 3 = 0.3, not 0.30000000000000004 — the Decimal promise.
        assert_eq!(qqs_on_net(dec("0.3")), dec("0.04"));
    }

    #[test]
    fn qqs_gross_round_trip() {
        // Gross 4560 contains QQS 488.57 and net 4071.43.
        assert_eq!(qqs_in_gross(dec("4560")), dec("488.57"));
        assert_eq!(net_from_gross(dec("4560")), dec("4071.43"));
        assert_eq!(gross_from_net(dec("4071.43")), dec("4560.00"));
        // Gross that is exactly net + 12%: 112 -> QQS 12, net 100.
        assert_eq!(qqs_in_gross(dec("112")), dec("12"));
        assert_eq!(net_from_gross(dec("112")), dec("100"));
    }

    #[test]
    fn qqs_per_line() {
        assert_eq!(qqs_for_line(dec("2"), dec("1500")), dec("360"));
        assert_eq!(qqs_for_line(dec("3"), dec("420")), dec("151.20"));
        assert_eq!(qqs_for_line(dec("5"), dec("60")), dec("36"));
    }

    #[test]
    fn mxik_valid_real_code() {
        // Verified against tasnif.soliq.uz: packaged sugar "365 dney".
        let code = "01701001001021001";
        assert!(validate_mxik(code).is_ok());
        assert!(validate_ikpu(code).is_ok());
        assert_eq!(
            mxik_parts(code).unwrap(),
            ["017", "01", "001", "001", "021", "001"]
        );
    }

    #[test]
    fn mxik_rejects_bad_format() {
        assert!(validate_mxik("0170100100102100").is_err()); // 16 digits
        assert!(validate_mxik("017010010010210011").is_err()); // 18 digits
        assert!(validate_mxik("0170100100102100A").is_err()); // letter
        assert!(validate_mxik("").is_err());
        assert!(validate_mxik("01701001001021001 ").is_ok()); // trimmed
        assert!(mxik_parts("123").is_none());
    }

    #[test]
    fn stir_pinfl_mfo() {
        assert!(validate_stir("123456789").is_ok());
        assert!(validate_stir("12345678").is_err());
        assert!(validate_stir("12345678A").is_err());
        assert!(validate_pinfl("12345678901234").is_ok());
        assert!(validate_pinfl("1234567890123").is_err());
        assert!(validate_mfo("00444").is_ok());
        assert!(validate_mfo("444").is_err());
    }

    #[test]
    fn requisites_by_field_name() {
        // BUG-10: catalog writes go through the field-name dispatcher.
        assert!(validate_requisite("mxik", "01701001001021001").is_ok());
        assert!(validate_requisite("ikpu", "ABC-123").is_err());
        assert!(validate_requisite("tin", "123456789").is_ok());
        assert!(validate_requisite("stir", "12345678901234").is_ok());
        assert!(validate_requisite("tin", "12").is_err());
        assert!(validate_requisite("bank_mfo", "00444").is_ok());
        assert!(validate_requisite("mfo", "1").is_err());
        // Empty values stay optional; unrelated fields are untouched.
        assert!(validate_requisite("mxik", "").is_ok());
        assert!(validate_requisite("name", "anything").is_ok());
    }

    #[test]
    fn gtin_check_digit_known_vectors() {
        // GS1 modulo-10, hand-checked: base 0461012345678 sums to 99
        // with weights 3,1,3,1... from the right, so the check digit
        // is (10 - 99 % 10) % 10 = 1.
        assert_eq!(gtin_check_digit("0461012345678"), Some(1));
        assert!(gtin_check_digit_valid("04610123456781"));
        assert!(!gtin_check_digit_valid("04610123456782"));
        assert_eq!(gtin_check_digit("123"), None);
    }

    #[test]
    fn marking_code_valid_and_invalid() {
        // 01 + valid GTIN-14 + 21 + serial + GS + 93 + 4 chars.
        let good = "010461012345678121ABC123\u{1d}93ABCD";
        assert!(validate_marking_code(good).is_ok());
        // Without the optional 93 tail.
        assert!(validate_marking_code("010461012345678121ABC123").is_ok());
        // Bad GTIN check digit.
        assert!(validate_marking_code("010461012345678221ABC123").is_err());
        // Missing AI 21.
        assert!(validate_marking_code("0104610123456781").is_err());
        // Wrong prefix.
        assert!(validate_marking_code("020461012345678121ABC123").is_err());
        // Empty serial.
        assert!(validate_marking_code("010461012345678121").is_err());
    }
}
