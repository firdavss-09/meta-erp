// SalesInvoice posting (accounting pack): a sale with output QQS/VAT.
// Each line's amount is VAT-inclusive: the net part books
// Dr 4010 (Receivables) / Cr 9010 (Revenue), the VAT slice books
// Dr 4010 / Cr 6410 (Taxes payable — output VAT owed to the budget).
// Example: amount 112, vat 12  =>  Dr 4010 112, Cr 9010 100, Cr 6410 12.
// Amounts are exact Decimals (dec()); post_entry rounds to 2 places.
// Returns no movements — a sales invoice here moves no stock.
for item in doc.items {
    let amount = dec(0);
    if item.amount != () {
        amount = dec(item.amount);
    }
    let vat = dec(0);
    if item.vat_amount != () {
        vat = dec(item.vat_amount);
    }
    let net = amount - vat;
    if net > 0 {
        post_entry("4010", "9010", net, `Sales invoice ${doc.id}`);
    }
    if vat > 0 {
        post_entry("4010", "6410", vat, `QQS (output) — sales invoice ${doc.id}`);
    }
}
[]
