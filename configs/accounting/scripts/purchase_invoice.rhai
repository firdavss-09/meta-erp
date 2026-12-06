// PurchaseInvoice posting (accounting pack): a purchase with input QQS/VAT.
// Each line's amount is VAT-inclusive: the net part books
// Dr 2910 (Goods) / Cr 6010 (Payables), the VAT slice books
// Dr 6410 (Taxes payable — input VAT recoverable) / Cr 6010.
// Example: amount 112, vat 12  =>  Dr 2910 100, Dr 6410 12, Cr 6010 112.
// Amounts are exact Decimals (dec()); post_entry rounds to 2 places.
// Returns no movements — a purchase invoice here moves no stock.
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
        post_entry("2910", "6010", net, `Purchase invoice ${doc.id}`);
    }
    if vat > 0 {
        post_entry("6410", "6010", vat, `QQS (input) — purchase invoice ${doc.id}`);
    }
}
[]
