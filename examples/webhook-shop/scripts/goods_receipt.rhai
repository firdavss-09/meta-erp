// GoodsReceipt posting: every line adds +quantity to the Stock register
// and records the received price in the price_history information
// register — but only when the price actually changed. get_latest reads
// the pre-posting snapshot, so a repeated receipt at the same price
// writes nothing; a price change writes one new dated row.
//
// The receipt also writes one double entry to the general ledger
// (step 8.2): debit Inventory, credit Cash, for the total cost.
// A receipt with no prices (total 0) writes no entry.
//
// Inputs (provided by Rust):
//   doc   — Map: id, date, posted, warehouse, supplier, items: [{product, quantity, price}]
//   stock — Map: "product|warehouse" -> current balance (f64)
//
// Extra functions (provided by Rust):
//   get_latest("price_history", #{ product: "..." }) -> latest row Map, or () when none.
//   write_info("price_history", #{ product: ..., price: ... }) -> queues a row.
//   post_entry("2910", "1010", amount, "memo") -> queues a double entry.
//
// Returns: Array of movements #{ product, warehouse, quantity }.
//
// Step 9.1: money totals are computed with dec() — exact decimal
// arithmetic (0.1 * 3 = 0.3). Plain f64 arithmetic would give
// 0.30000000000000004 for the same numbers.
let movements = [];
let total = dec(0);
for item in doc.items {
    movements.push(#{
        product: item.product,
        warehouse: doc.warehouse,
        quantity: item.quantity,
    });
    if item.price != () {
        total = total + dec(item.quantity) * dec(item.price);
        let last = get_latest("price_history", #{ product: item.product });
        if last == () || last.price != item.price {
            write_info("price_history", #{ product: item.product, price: item.price });
        }
    }
}
if total > 0 {
    post_entry("2910", "1010", total, `Goods receipt ${doc.id}`);
}
emit_event("goods_receipt.posted", #{ document: "goods_receipt", id: doc.id, warehouse: doc.warehouse, total: total });
movements
