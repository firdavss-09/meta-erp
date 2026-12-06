// CashSale posting: every line removes -quantity from the Stock
// register. Throws (and the whole transaction rolls back) when there
// is not enough stock. The total also writes one double entry to the
// general ledger: debit Cash, credit Revenue. A sale with no prices
// (total 0) writes no entry. Money totals are exact Decimals (dec()).
// The paper receipt for this sale is formatted by src/receipt.rs
// (`receipt_text` — 40 columns, text only, no ESC/POS bytes).
let movements = [];
let total = dec(0);
for item in doc.items {
    let qty = dec(item.quantity);
    let key = item.product + "|" + doc.warehouse;
    let have = stock[key];
    if have < qty {
        throw `Omborda tovar yetarli emas: ${item.product} (mavjud: ${have}, kerak: ${qty})`;
    }
    movements.push(#{ product: item.product, warehouse: doc.warehouse, quantity: -qty });
    if item.price != () {
        total = total + dec(item.quantity) * dec(item.price);
    }
}
if total > 0 {
    post_entry("1010", "9010", total, `Cash sale ${doc.id}`);
}
movements
