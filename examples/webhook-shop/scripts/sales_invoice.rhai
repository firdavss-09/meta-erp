// SalesInvoice posting: every line removes -quantity from the Stock register.
// Throws (and the whole transaction rolls back) when there is not enough stock.
//
// The sale also writes one double entry to the general ledger
// (step 8.2): debit Cash, credit Revenue, for the total price.
// A sale with no prices (total 0) writes no entry.
//
// Inputs (provided by Rust):
//   doc   — Map: id, date, posted, warehouse, client, items: [{product, quantity, price}]
//   stock — Map: "product|warehouse" -> current balance (f64)
//
// Extra functions (provided by Rust):
//   post_entry("1010", "4010", amount, "memo") -> queues a double entry.
//
// Returns: Array of movements #{ product, warehouse, quantity }.
let movements = [];
let total = 0.0;
for item in doc.items {
    let key = item.product + "|" + doc.warehouse;
    let have = stock[key];
    if have < item.quantity {
        throw `Omborda tovar yetarli emas: ${item.product} (mavjud: ${have}, kerak: ${item.quantity})`;
    }
    movements.push(#{
        product: item.product,
        warehouse: doc.warehouse,
        quantity: -item.quantity,
    });
    if item.price != () {
        total += item.quantity * item.price;
    }
}
if total > 0 {
    post_entry("1010", "4010", total, `Sales invoice ${doc.id}`);
}
emit_event("sales_invoice.posted", #{ document: "sales_invoice", id: doc.id, warehouse: doc.warehouse, client: doc.client, total: total });
movements
