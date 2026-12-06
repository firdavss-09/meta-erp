//! Offline POS receipt (v1.0, block 3) — pure functions, no HTTP, no DB.
//!
//! The `configs/pos-offline` pack is the offline cash register; its
//! `cash_sale` document moves stock and books cash, and this module
//! formats the paper receipt the register prints. It is text only:
//! a 40-column plain-text receipt (the width of a common 58 mm
//! thermal printer). No ESC/POS bytes are produced — a real printer
//! driver feeds this text to the printer as-is, or wraps it in
//! ESC/POS commands itself.
//!
//! [`receipt_text`] takes plain data and returns the receipt string;
//! [`find_by_barcode`] resolves a scanned barcode to a product row
//! from a slice the caller loaded (e.g. from `GET /api/products`).

#![allow(dead_code)]
//! Library-style pure module for the pos-offline pack and its tests;
//! no handler calls it yet, so without this the binary build would
//! warn about dead code.

use rust_decimal::Decimal;

/// Receipt width in columns (58 mm thermal paper).
pub const RECEIPT_WIDTH: usize = 40;

/// One sold line on a receipt.
#[derive(Debug, Clone)]
pub struct ReceiptLine {
    /// Product name as printed (may be longer than the width — it wraps).
    pub name: String,
    /// Quantity sold.
    pub quantity: Decimal,
    /// Unit price.
    pub price: Decimal,
}

impl ReceiptLine {
    /// Line total: quantity x price, exact Decimal.
    pub fn total(&self) -> Decimal {
        (self.quantity * self.price).round_dp(2)
    }
}

/// Everything a receipt needs. All money is exact [`Decimal`].
#[derive(Debug, Clone)]
pub struct Receipt {
    /// Store name, printed centered on the first line.
    pub store_name: String,
    /// Optional second header line (address / phone), centered.
    pub header_extra: Option<String>,
    /// Cashier name.
    pub cashier: String,
    /// Sale date/time as a display string, e.g. "2026-12-07 10:15".
    pub date: String,
    /// Sold lines.
    pub lines: Vec<ReceiptLine>,
    /// Payment method as printed, e.g. "Cash" / "Card".
    pub payment_method: String,
    /// Cash handed over (cash sales only); `None` for card.
    pub cash_tendered: Option<Decimal>,
}

impl Receipt {
    /// Receipt total: the sum of the line totals.
    pub fn total(&self) -> Decimal {
        self.lines
            .iter()
            .map(|l| l.total())
            .sum::<Decimal>()
            .round_dp(2)
    }

    /// Change due on a cash sale, if the tendered amount covers the total.
    pub fn change(&self) -> Option<Decimal> {
        self.cash_tendered
            .map(|tendered| (tendered - self.total()).round_dp(2))
            .filter(|change| *change >= Decimal::ZERO)
    }
}

fn center(text: &str, width: usize) -> String {
    let len = text.chars().count();
    if len >= width {
        return text.to_string();
    }
    let pad = (width - len) / 2;
    format!("{}{}", " ".repeat(pad), text)
}

fn money(v: Decimal) -> String {
    // Two places, no thousands separators — thermal printers and
    // bookkeeping both prefer the plain form: 12500.00
    format!("{:.2}", v)
}

/// Wrap `text` to `width`-column lines, breaking on spaces when
/// possible and hard-wrapping over-long words.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        if current.is_empty() {
            if word.chars().count() > width {
                // Hard-wrap one over-long word.
                let mut rest = word;
                while rest.chars().count() > width {
                    let cut: String = rest.chars().take(width).collect();
                    let n = cut.len();
                    out.push(cut);
                    rest = &rest[n..];
                }
                current = rest.to_string();
            } else {
                current = word.to_string();
            }
        } else if current.chars().count() + 1 + word.chars().count() <= width {
            current.push(' ');
            current.push_str(word);
        } else {
            out.push(std::mem::take(&mut current));
            if word.chars().count() > width {
                let mut rest = word;
                while rest.chars().count() > width {
                    let cut: String = rest.chars().take(width).collect();
                    let n = cut.len();
                    out.push(cut);
                    rest = &rest[n..];
                }
                current = rest.to_string();
            } else {
                current = word.to_string();
            }
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// Format a left/right pair on one 40-column line, e.g.
/// `Laptop                  1500.00`. The left side is truncated
/// (never wrapped) when the pair does not fit.
fn left_right(left: &str, right: &str, width: usize) -> String {
    let right_len = right.chars().count();
    if right_len >= width {
        return right.to_string();
    }
    let left_width = width - right_len;
    let left: String = left.chars().take(left_width).collect();
    let pad = left_width - left.chars().count();
    format!("{}{}{}", left, " ".repeat(pad), right)
}

/// Render a [`Receipt`] as a 40-column plain-text receipt. No line
/// exceeds [`RECEIPT_WIDTH`] columns. Pure function: same input,
/// same text, no I/O.
pub fn receipt_text(receipt: &Receipt) -> String {
    let w = RECEIPT_WIDTH;
    let mut out: Vec<String> = Vec::new();
    out.push(center(&receipt.store_name, w));
    if let Some(extra) = &receipt.header_extra {
        out.push(center(extra, w));
    }
    out.push("-".repeat(w));
    out.push(left_right(
        &format!("Cashier: {}", receipt.cashier),
        &receipt.date,
        w,
    ));
    out.push("-".repeat(w));
    for line in &receipt.lines {
        for wrapped in wrap(&line.name, w) {
            out.push(wrapped);
        }
        // "2 x 1500.00" on the left, line total on the right.
        let qty_price = format!("{} x {}", line.quantity.normalize(), money(line.price));
        out.push(left_right(&qty_price, &money(line.total()), w));
    }
    out.push("-".repeat(w));
    out.push(left_right("TOTAL", &money(receipt.total()), w));
    out.push(format!("Payment: {}", receipt.payment_method));
    if let Some(tendered) = receipt.cash_tendered {
        out.push(left_right("Tendered", &money(tendered), w));
        if let Some(change) = receipt.change() {
            out.push(left_right("Change", &money(change), w));
        }
    }
    out.push("-".repeat(w));
    out.push(center("Thank you for shopping!", w));
    out.join("\n") + "\n"
}

/// A product row for barcode lookup: the fields the POS needs from
/// a catalog row. The caller loads the rows (e.g. `GET /api/products`)
/// and passes them in; this function only matches.
#[derive(Debug, Clone, PartialEq)]
pub struct BarcodeProduct {
    /// Catalog row id.
    pub id: String,
    /// Barcode as stored (EAN-13 etc.).
    pub barcode: String,
    /// Display name.
    pub name: String,
    /// Unit price.
    pub price: Decimal,
}

/// Find a product by its barcode. Exact match on the barcode as
/// stored; surrounding whitespace on the scanned value is ignored.
/// Returns `None` when no product carries that barcode.
pub fn find_by_barcode<'a>(
    products: &'a [BarcodeProduct],
    barcode: &str,
) -> Option<&'a BarcodeProduct> {
    let scanned = barcode.trim();
    if scanned.is_empty() {
        return None;
    }
    products.iter().find(|p| p.barcode == scanned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::Decimal;

    fn dec(s: &str) -> Decimal {
        s.parse().unwrap()
    }

    fn sample_receipt() -> Receipt {
        Receipt {
            store_name: "Corner Shop".to_string(),
            header_extra: Some("Tashkent, Amir Temur 12".to_string()),
            cashier: "Nodira".to_string(),
            date: "2026-12-07 10:15".to_string(),
            lines: vec![
                ReceiptLine {
                    name: "Laptop".to_string(),
                    quantity: dec("1"),
                    price: dec("1200"),
                },
                ReceiptLine {
                    name: "Mouse".to_string(),
                    quantity: dec("2"),
                    price: dec("25"),
                },
            ],
            payment_method: "Cash".to_string(),
            cash_tendered: Some(dec("1500")),
        }
    }

    #[test]
    fn receipt_is_40_columns_and_balances() {
        let text = receipt_text(&sample_receipt());
        for line in text.lines() {
            assert!(
                line.chars().count() <= RECEIPT_WIDTH,
                "line too wide: {:?}",
                line
            );
        }
        assert!(text.contains("Corner Shop"));
        assert!(text.contains("TOTAL"));
        assert!(text.contains("1250.00")); // 1200 + 2x25
        assert!(text.contains("Tendered"));
        assert!(text.contains("1500.00"));
        assert!(text.contains("Change"));
        assert!(text.contains("250.00")); // 1500 - 1250
    }

    #[test]
    fn receipt_card_sale_has_no_change_lines() {
        let mut r = sample_receipt();
        r.payment_method = "Card".to_string();
        r.cash_tendered = None;
        let text = receipt_text(&r);
        assert!(text.contains("Payment: Card"));
        assert!(!text.contains("Tendered"));
        assert!(!text.contains("Change"));
    }

    #[test]
    fn receipt_wraps_long_names() {
        let mut r = sample_receipt();
        r.lines = vec![ReceiptLine {
            name: "Wireless ergonomic keyboard with backlight".to_string(),
            quantity: dec("1"),
            price: dec("45"),
        }];
        let text = receipt_text(&r);
        assert!(text.contains("Wireless ergonomic keyboard with"));
        assert!(text.contains("backlight"));
        for line in text.lines() {
            assert!(line.chars().count() <= RECEIPT_WIDTH);
        }
    }

    #[test]
    fn receipt_total_is_exact_decimal() {
        // 0.1 x 3 must be 0.30, not 0.30000000000000004.
        let r = Receipt {
            store_name: "Shop".to_string(),
            header_extra: None,
            cashier: "A".to_string(),
            date: "2026-12-07".to_string(),
            lines: vec![ReceiptLine {
                name: "Candy".to_string(),
                quantity: dec("3"),
                price: dec("0.1"),
            }],
            payment_method: "Cash".to_string(),
            cash_tendered: Some(dec("1")),
        };
        assert_eq!(r.total(), dec("0.30"));
        assert!(receipt_text(&r).contains("0.30"));
    }

    #[test]
    fn receipt_exact_sample() {
        // The sample receipt printed in configs/pos-offline/README.md
        // is this function's exact output for this input.
        let expected = concat!(
            "              Corner Shop\n",
            "        Tashkent, Amir Temur 12\n",
            "----------------------------------------\n",
            "Cashier: Nodira         2026-12-07 10:15\n",
            "----------------------------------------\n",
            "Laptop\n",
            "1 x 1200.00                      1200.00\n",
            "Mouse\n",
            "2 x 25.00                          50.00\n",
            "----------------------------------------\n",
            "TOTAL                            1250.00\n",
            "Payment: Cash\n",
            "Tendered                         1500.00\n",
            "Change                            250.00\n",
            "----------------------------------------\n",
            "        Thank you for shopping!\n",
        );
        assert_eq!(receipt_text(&sample_receipt()), expected);
    }

    #[test]
    fn barcode_lookup_matches_exactly() {
        let products = vec![
            BarcodeProduct {
                id: "p1".to_string(),
                barcode: "4780001234567".to_string(),
                name: "Milk".to_string(),
                price: dec("12.5"),
            },
            BarcodeProduct {
                id: "p2".to_string(),
                barcode: "4780007654321".to_string(),
                name: "Bread".to_string(),
                price: dec("5"),
            },
        ];
        let found = find_by_barcode(&products, "4780007654321").unwrap();
        assert_eq!(found.name, "Bread");
        // Scanned values with stray whitespace still match.
        assert!(find_by_barcode(&products, " 4780001234567\n").is_some());
        // Unknown barcode and empty scan match nothing.
        assert!(find_by_barcode(&products, "0000000000000").is_none());
        assert!(find_by_barcode(&products, "   ").is_none());
    }
}
