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
//   rates — Map: currency id -> latest rate (Decimal, base units per 1 foreign unit)
//   pkg_factor — Map: product id -> units in one package (Decimal; missing key = 1)
//   base_currency — String: the schema's base currency ("" = single-currency mode)
//
// Extra functions (provided by Rust):
//   get_latest("price_history", #{ product: "..." }) -> latest row Map, or () when none.
//   write_info("price_history", #{ product: ..., price: ... }) -> queues a row.
//   post_entry("2910", "1010", amount, "memo") -> queues a double entry.
//
// Returns: Array of movements #{ product, warehouse, quantity, ... }.
// The movement quantity is in BASE units (line quantity * pkg_factor);
// when the line carries batch_no / expiry_date they travel on the
// movement too, so FIFO can open a WMS batch for them (v1.0, block 1).
// A missing line field reads as () and is left out of the map — ()
// must never be stored as a batch value.
//
// Step 9.1: money totals are computed with dec() — exact decimal
// arithmetic (0.1 * 3 = 0.3). Plain f64 arithmetic would give
// 0.30000000000000004 for the same numbers.
let movements = [];
let total = dec(0);
for item in doc.items {
    let factor = pkg_factor[item.product];
    if factor == () {
        factor = dec(1);
    }
    let base_qty = dec(item.quantity) * dec(factor);
    // BUG-01: a zero or negative quantity is refused here too — the API
    // rejects it on create/propose/post, and a negative receipt must
    // never consume stock or write a bogus price_history row.
    if base_qty <= 0 {
        throw `Miqdor musbat bo'lishi kerak: ${item.product} (quantity: ${item.quantity})`;
    }
    let mv = #{ product: item.product, warehouse: doc.warehouse, quantity: base_qty };
    if item.batch_no != () {
        mv["batch_no"] = item.batch_no;
    }
    if item.expiry_date != () {
        mv["expiry_date"] = item.expiry_date;
    }
    movements.push(mv);
    if item.price != () {
        total = total + dec(item.quantity) * dec(item.price);
        let last = get_latest("price_history", #{ product: item.product });
        if last == () || last.price != item.price {
            write_info("price_history", #{ product: item.product, price: item.price });
        }
    }
}
// Multi-currency (v1.0, block 1): the ledger entry is booked in the
// base currency. No currency field (or the same currency, or no base
// currency configured) means the total is already in base currency
// and nothing changes. A missing rate means 1 (no conversion).
let total_base = total;
if doc.currency != () && base_currency != "" && doc.currency != base_currency {
    let rate = rates[doc.currency];
    if rate == () {
        rate = dec(1);
    }
    total_base = total * dec(rate);
}
if total_base > 0 {
    post_entry("2910", "1010", total_base, `Goods receipt ${doc.id}`);
}
emit_event("goods_receipt.posted", #{ document: "goods_receipt", id: doc.id, warehouse: doc.warehouse, total: total });
movements
