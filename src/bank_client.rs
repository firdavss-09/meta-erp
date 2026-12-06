//! Bank-Client (1C Client-Bank exchange) import/export (v1.0, block 3).
//!
//! The 1C "Client-Bank" (Клиент-Банк) exchange file is the text format
//! Uzbek banks and 1C use to move payment orders back and forth:
//! a header (`1CClientBankExchange`, `ВерсияФормата=1.02`, …) followed
//! by one `СекцияДокумент=Платежное поручение` section per payment
//! order, closed by `КонецДокумента`, and `КонецФайла` at the end.
//!
//! Pure functions only: `export_bank_client` builds the text from
//! `BankPayment` values, `parse_bank_client` reads it back. The
//! handler that serves it over HTTP lives in `uz_payments.rs`
//! (`GET /api/payments/bank-client?from=…&to=…`).
//!
//! Only the `Платежное поручение` (payment order) document type is
//! supported — the format's other types (bank statements,
//! `Платежное требование`, …) are out of scope for this step. Field
//! names follow the 1C 1.02 format as used by Uzbek banks; unknown
//! keys inside a section are ignored on import so a file from a newer
//! 1C version still parses.

use chrono::{Datelike, Timelike};
use rust_decimal::Decimal;
use std::str::FromStr;

/// One payment order (платежное поручение) in the exchange file.
#[derive(Debug, Clone, PartialEq)]
pub struct BankPayment {
    /// Payment order number (`Номер`).
    pub number: String,
    /// Date in 1C form `DD.MM.YYYY` (`Дата`).
    pub date: String,
    /// Amount in soums (`Сумма`), exact Decimal.
    pub amount: Decimal,
    /// Payer's 20-digit settlement account (`ПлательщикСчет`).
    pub payer_account: String,
    /// Payer's name (`Плательщик`).
    pub payer_name: String,
    /// Payer's STIR, 9 digits (`ПлательщикИНН`).
    pub payer_inn: String,
    /// Payer's bank name (`ПлательщикБанк1`).
    pub payer_bank: String,
    /// Payer's bank MFO, 5 digits (`ПлательщикБИК`).
    pub payer_bik: String,
    /// Receiver's 20-digit settlement account (`ПолучательСчет`).
    pub receiver_account: String,
    /// Receiver's name (`Получатель`).
    pub receiver_name: String,
    /// Receiver's STIR (`ПолучательИНН`).
    pub receiver_inn: String,
    /// Receiver's bank name (`ПолучательБанк1`).
    pub receiver_bank: String,
    /// Receiver's bank MFO (`ПолучательБИК`).
    pub receiver_bik: String,
    /// Payment purpose (`НазначениеПлатежа`).
    pub purpose: String,
}

impl BankPayment {
    /// An empty payment — callers fill the fields they have; the
    /// export writes empty values for the rest.
    pub fn empty() -> Self {
        Self {
            number: String::new(),
            date: String::new(),
            amount: Decimal::ZERO,
            payer_account: String::new(),
            payer_name: String::new(),
            payer_inn: String::new(),
            payer_bank: String::new(),
            payer_bik: String::new(),
            receiver_account: String::new(),
            receiver_name: String::new(),
            receiver_inn: String::new(),
            receiver_bank: String::new(),
            receiver_bik: String::new(),
            purpose: String::new(),
        }
    }
}

/// `YYYY-MM-DD` (ISO, as the engine stores dates) -> `DD.MM.YYYY`
/// (1C form). Returns the input unchanged when it is not an ISO date.
pub fn iso_to_1c_date(iso: &str) -> String {
    let parts: Vec<&str> = iso.split('-').collect();
    if parts.len() == 3 && parts[0].len() == 4 && parts[1].len() == 2 && parts[2].len() == 2 {
        format!("{}.{}.{}", parts[2], parts[1], parts[0])
    } else {
        iso.to_string()
    }
}

/// `DD.MM.YYYY` -> `YYYY-MM-DD`. Returns the input unchanged when it
/// is not a 1C date.
//
// Public entry point of this module; allow(dead_code) until a caller
// (e.g. an import handler) uses it.
#[allow(dead_code)]
pub fn date_1c_to_iso(d: &str) -> String {
    let parts: Vec<&str> = d.split('.').collect();
    if parts.len() == 3 && parts[0].len() == 2 && parts[1].len() == 2 && parts[2].len() == 4 {
        format!("{}-{}-{}", parts[2], parts[1], parts[0])
    } else {
        d.to_string()
    }
}

/// The current date in 1C form, for the file header.
fn today_1c() -> String {
    let now = chrono::Utc::now();
    format!("{:02}.{:02}.{}", now.day(), now.month(), now.year())
}

/// The current time (`HH:MM:SS`), for the file header.
fn now_time() -> String {
    let now = chrono::Utc::now();
    format!("{:02}:{:02}:{:02}", now.hour(), now.minute(), now.second())
}

fn esc_value(s: &str) -> String {
    // The 1C format has no escaping: values are single lines. A value
    // carrying a newline would corrupt the file, so newlines become
    // spaces (the purpose field is the usual suspect).
    s.replace('\r', " ").replace('\n', " ")
}

/// Build a 1C Client-Bank exchange file (version 1.02) for the given
/// payment orders. `date_from`/`date_to` are the period covered by the
/// file, in 1C `DD.MM.YYYY` form (empty = not stated).
pub fn export_bank_client(
    payments: &[BankPayment],
    sender: &str,
    receiver: &str,
    date_from: &str,
    date_to: &str,
) -> String {
    let mut out = String::new();
    out.push_str("1CClientBankExchange\n");
    out.push_str("ВерсияФормата=1.02\n");
    out.push_str("Кодировка=Windows\n");
    out.push_str(&format!("Отправитель={}\n", esc_value(sender)));
    out.push_str(&format!("Получатель={}\n", esc_value(receiver)));
    out.push_str(&format!("ДатаСоздания={}\n", today_1c()));
    out.push_str(&format!("ВремяСоздания={}\n", now_time()));
    if !date_from.is_empty() {
        out.push_str(&format!("ДатаНачала={}\n", esc_value(date_from)));
    }
    if !date_to.is_empty() {
        out.push_str(&format!("ДатаКонца={}\n", esc_value(date_to)));
    }
    if let Some(first) = payments.first() {
        if !first.payer_account.is_empty() {
            out.push_str(&format!("РасчСчет={}\n", esc_value(&first.payer_account)));
        }
    }
    out.push_str("Документ=Платежное поручение\n");
    for p in payments {
        out.push_str("СекцияДокумент=Платежное поручение\n");
        out.push_str(&format!("Номер={}\n", esc_value(&p.number)));
        out.push_str(&format!("Дата={}\n", esc_value(&p.date)));
        // 1C writes amounts with two decimals and a dot.
        out.push_str(&format!("Сумма={}\n", p.amount.round_dp(2)));
        out.push_str(&format!("ПлательщикСчет={}\n", esc_value(&p.payer_account)));
        out.push_str(&format!("ДатаСписано={}\n", esc_value(&p.date)));
        out.push_str(&format!("Плательщик={}\n", esc_value(&p.payer_name)));
        out.push_str(&format!("ПлательщикИНН={}\n", esc_value(&p.payer_inn)));
        out.push_str(&format!("Плательщик1={}\n", esc_value(&p.payer_name)));
        out.push_str(&format!("ПлательщикРасчСчет={}\n", esc_value(&p.payer_account)));
        out.push_str(&format!("ПлательщикБанк1={}\n", esc_value(&p.payer_bank)));
        out.push_str(&format!("ПлательщикБИК={}\n", esc_value(&p.payer_bik)));
        out.push_str(&format!("ПлательщикКорсчет={}\n", esc_value(&p.payer_account)));
        out.push_str(&format!("ПолучательСчет={}\n", esc_value(&p.receiver_account)));
        out.push_str(&format!("ДатаПоступило={}\n", esc_value(&p.date)));
        out.push_str(&format!("Получатель={}\n", esc_value(&p.receiver_name)));
        out.push_str(&format!("ПолучательИНН={}\n", esc_value(&p.receiver_inn)));
        out.push_str(&format!("Получатель1={}\n", esc_value(&p.receiver_name)));
        out.push_str(&format!("ПолучательРасчСчет={}\n", esc_value(&p.receiver_account)));
        out.push_str(&format!("ПолучательБанк1={}\n", esc_value(&p.receiver_bank)));
        out.push_str(&format!("ПолучательБИК={}\n", esc_value(&p.receiver_bik)));
        out.push_str(&format!("ПолучательКорсчет={}\n", esc_value(&p.receiver_account)));
        out.push_str(&format!("НазначениеПлатежа={}\n", esc_value(&p.purpose)));
        out.push_str("КонецДокумента\n");
    }
    out.push_str("КонецФайла\n");
    out
}

/// Parse a 1C Client-Bank exchange file. Returns the payment orders
/// in file order. A file without the `1CClientBankExchange` header is
/// rejected; a section missing `Номер`, `Дата` or `Сумма` is rejected
/// with the document number (or its position) in the message; unknown
/// keys are ignored. `\r\n` and `\n` line endings both work.
//
// Public entry point — see the note on `date_1c_to_iso`.
#[allow(dead_code)]
pub fn parse_bank_client(text: &str) -> Result<Vec<BankPayment>, String> {
    let mut lines = text.lines();
    let first = lines.next().unwrap_or("").trim();
    if first != "1CClientBankExchange" {
        return Err(
            "not a 1C Client-Bank file: first line must be '1CClientBankExchange'".to_string(),
        );
    }
    let mut payments = Vec::new();
    let mut current: Option<BankPayment> = None;
    let mut section_no = 0usize;
    let mut in_doc = false;
    for raw_line in lines {
        let line = raw_line.trim_end_matches('\r');
        if line == "КонецФайла" {
            break;
        }
        if line == "СекцияДокумент=Платежное поручение" {
            if current.is_some() {
                return Err(format!(
                    "document {} is missing КонецДокумента",
                    section_no
                ));
            }
            section_no += 1;
            current = Some(BankPayment::empty());
            in_doc = true;
            continue;
        }
        if line == "КонецДокумента" {
            let Some(p) = current.take() else {
                return Err("КонецДокумента without an open section".to_string());
            };
            in_doc = false;
            if p.number.is_empty() {
                return Err(format!("document {}: missing Номер", section_no));
            }
            if p.date.is_empty() {
                return Err(format!(
                    "document {} (Номер {}): missing Дата",
                    section_no, p.number
                ));
            }
            payments.push(p);
            continue;
        }
        if !in_doc {
            continue; // header lines and other sections
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let Some(p) = current.as_mut() else { continue };
        match key {
            "Номер" => p.number = value.to_string(),
            "Дата" => p.date = value.to_string(),
            "Сумма" => {
                p.amount = Decimal::from_str(value.trim().replace(',', ".").as_str())
                    .map_err(|_| {
                        format!(
                            "document {} (Номер {}): invalid Сумма '{}'",
                            section_no, p.number, value
                        )
                    })?;
            }
            "ПлательщикСчет" | "ПлательщикРасчСчет" => p.payer_account = value.to_string(),
            "Плательщик" | "Плательщик1" => p.payer_name = value.to_string(),
            "ПлательщикИНН" => p.payer_inn = value.to_string(),
            "ПлательщикБанк1" => p.payer_bank = value.to_string(),
            "ПлательщикБИК" => p.payer_bik = value.to_string(),
            "ПолучательСчет" | "ПолучательРасчСчет" => p.receiver_account = value.to_string(),
            "Получатель" | "Получатель1" => p.receiver_name = value.to_string(),
            "ПолучательИНН" => p.receiver_inn = value.to_string(),
            "ПолучательБанк1" => p.receiver_bank = value.to_string(),
            "ПолучательБИК" => p.receiver_bik = value.to_string(),
            "НазначениеПлатежа" => p.purpose = value.to_string(),
            _ => {} // unknown keys are ignored (newer 1C versions)
        }
    }
    if current.is_some() {
        return Err(format!(
            "document {} is missing КонецДокумента",
            section_no
        ));
    }
    Ok(payments)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_payment() -> BankPayment {
        BankPayment {
            number: "123".to_string(),
            date: "07.12.2026".to_string(),
            amount: Decimal::from_str("5107.20").unwrap(),
            payer_account: "20208000123456789012".to_string(),
            payer_name: "ACME Corp".to_string(),
            payer_inn: "123456789".to_string(),
            payer_bank: "Test Bank".to_string(),
            payer_bik: "00444".to_string(),
            receiver_account: "20208000987654321098".to_string(),
            receiver_name: "Globex Ltd".to_string(),
            receiver_inn: "987654321".to_string(),
            receiver_bank: "Other Bank".to_string(),
            receiver_bik: "00444".to_string(),
            purpose: "Payment for invoice SI-0001, incl. QQS 547.20".to_string(),
        }
    }

    #[test]
    fn export_shape_matches_1c_format() {
        let text = export_bank_client(
            &[sample_payment()],
            "ACME Corp",
            "Test Bank",
            "01.12.2026",
            "07.12.2026",
        );
        assert!(text.starts_with("1CClientBankExchange\nВерсияФормата=1.02\n"));
        assert!(text.contains("СекцияДокумент=Платежное поручение\n"));
        assert!(text.contains("Номер=123\n"));
        assert!(text.contains("Дата=07.12.2026\n"));
        assert!(text.contains("Сумма=5107.20\n"));
        assert!(text.contains("ПлательщикИНН=123456789\n"));
        assert!(text.contains("Получатель=Globex Ltd\n"));
        assert!(text.contains("НазначениеПлатежа=Payment for invoice SI-0001, incl. QQS 547.20\n"));
        assert!(text.trim_end().ends_with("КонецФайла"));
    }

    #[test]
    fn round_trip_export_parse() {
        let payments = vec![sample_payment(), {
            let mut p = sample_payment();
            p.number = "124".to_string();
            p.amount = Decimal::from_str("134.40").unwrap();
            p.purpose = "Payment for invoice SI-0002".to_string();
            p
        }];
        let text = export_bank_client(&payments, "ACME", "Bank", "", "");
        let parsed = parse_bank_client(&text).unwrap();
        assert_eq!(parsed, payments);
    }

    #[test]
    fn parse_hand_written_file() {
        let text = "1CClientBankExchange\r\nВерсияФормата=1.02\r\nКодировка=Windows\r\n\
            СекцияДокумент=Платежное поручение\r\nНомер=7\r\nДата=07.12.2026\r\n\
            Сумма=1000.00\r\nПлательщикСчет=20208000111111111111\r\nПлательщик=ACME\r\n\
            ПолучательСчет=20208000222222222222\r\nПолучатель=Globex\r\n\
            НазначениеПлатежа=Test\r\nКонецДокумента\r\nКонецФайла\r\n";
        let parsed = parse_bank_client(text).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].number, "7");
        assert_eq!(parsed[0].amount, Decimal::from_str("1000.00").unwrap());
        assert_eq!(parsed[0].payer_account, "20208000111111111111");
    }

    #[test]
    fn parse_rejects_bad_files() {
        assert!(parse_bank_client("hello\n").is_err());
        // Missing КонецДокумента.
        assert!(parse_bank_client(
            "1CClientBankExchange\nСекцияДокумент=Платежное поручение\nНомер=1\n"
        )
        .is_err());
        // Missing Номер.
        assert!(parse_bank_client(
            "1CClientBankExchange\nСекцияДокумент=Платежное поручение\nДата=07.12.2026\nКонецДокумента\nКонецФайла\n"
        )
        .is_err());
        // Invalid Сумма.
        assert!(parse_bank_client(
            "1CClientBankExchange\nСекцияДокумент=Платежное поручение\nНомер=1\nДата=07.12.2026\nСумма=abc\nКонецДокумента\nКонецФайла\n"
        )
        .is_err());
    }

    #[test]
    fn date_conversions() {
        assert_eq!(iso_to_1c_date("2026-12-07"), "07.12.2026");
        assert_eq!(date_1c_to_iso("07.12.2026"), "2026-12-07");
        assert_eq!(iso_to_1c_date("garbage"), "garbage");
    }
}
