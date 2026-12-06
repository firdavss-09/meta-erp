// JournalEntry posting: each line books its NET amount
// (amount - vat_amount) on its own debit/credit accounts, and the
// VAT slice on 6410 (Budjetga to'lovlar — QQS/VAT).
//
//   vat_kind "output" (VAT charged on a sale):
//       Dr <debit_account> / Cr 6410  (VAT payable to the budget)
//   vat_kind "input" (VAT paid on a purchase, recoverable):
//       Dr 6410 / Cr <credit_account> (VAT recoverable from the budget)
//
// Both splits keep the entry balanced: the debit side always equals
// the credit side. A line with no VAT (vat_amount missing or 0, or
// vat_kind "none") posts one plain entry. Amounts are exact Decimals
// (dec()); post_entry rounds each amount to 2 places.
// Returns no movements — a journal entry moves no stock.
let memo = doc.memo;
if memo == () {
    memo = `Journal entry ${doc.id}`;
}
for item in doc.items {
    let amount = dec(0);
    if item.amount != () {
        amount = dec(item.amount);
    }
    let vat = dec(0);
    if item.vat_amount != () {
        vat = dec(item.vat_amount);
    }
    let kind = "";
    if item.vat_kind != () {
        kind = item.vat_kind;
    }
    let net = amount - vat;
    if net > 0 {
        post_entry(item.debit_account, item.credit_account, net, memo);
    }
    if vat > 0 && kind == "output" {
        post_entry(item.debit_account, "6410", vat, `QQS (output) — ${memo}`);
    }
    if vat > 0 && kind == "input" {
        post_entry("6410", item.credit_account, vat, `QQS (input) — ${memo}`);
    }
}
[]
