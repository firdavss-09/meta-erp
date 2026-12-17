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
//   rates — Map: currency id -> latest rate (Decimal, base units per 1 foreign unit)
//   pkg_factor — Map: product id -> units in one package (Decimal; missing key = 1)
//   base_currency — String: the schema's base currency ("" = single-currency mode)
//
// Extra functions (provided by Rust):
//   post_entry("1010", "4010", amount, "memo") -> queues a double entry.
//
// Returns: Array of movements #{ product, warehouse, quantity, ... }.
// The movement quantity is in BASE units (line quantity * pkg_factor),
// checked against the base-unit stock balance; when the line carries
// batch_no / expiry_date they travel on the movement too (v1.0,
// block 1). A missing line field reads as () and is left out of the
// map — () must never be stored as a batch value.
//
// Step 9.1: money totals are computed with dec() — exact decimal
// arithmetic (0.1 * 3 = 0.3). Plain f64 arithmetic would give
// 0.30000000000000004 for the same numbers.
let movements = [];
let total = dec(0);
// Running quantity planned per "product|warehouse" in THIS document: two
// lines for the same product must be checked against what is left after
// the earlier lines, not against the pre-posting balance twice (6 + 6
// against stock 10 must not both pass and leave the stock at -2).
let planned = #{};
for item in doc.items {
    let factor = pkg_factor[item.product];
    if factor == () {
        factor = dec(1);
    }
    let base_qty = dec(item.quantity) * dec(factor);
    // BUG-01: a zero or negative quantity is refused here too — the API
    // rejects it on create/propose/post, and the script must never turn
    // a negative sale into a stock increase (quantity: -base_qty).
    if base_qty <= 0 {
        throw `Miqdor musbat bo'lishi kerak: ${item.product} (quantity: ${item.quantity})`;
    }
    let key = item.product + "|" + doc.warehouse;
    let have = dec(0);
    let raw_have = stock[key];
    if raw_have != () {
        have = dec(raw_have);
    }
    let already = dec(0);
    let raw_planned = planned[key];
    if raw_planned != () {
        already = dec(raw_planned);
    }
    let left = have - already;
    if left < base_qty {
        throw `Omborda tovar yetarli emas: ${item.product} (mavjud: ${left}, kerak: ${base_qty})`;
    }
    planned[key] = already + base_qty;
    let mv = #{ product: item.product, warehouse: doc.warehouse, quantity: -base_qty };
    if item.batch_no != () {
        mv["batch_no"] = item.batch_no;
    }
    if item.expiry_date != () {
        mv["expiry_date"] = item.expiry_date;
    }
    movements.push(mv);
    if item.price != () {
        total = total + dec(item.quantity) * dec(item.price);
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
    post_entry("1010", "4010", total_base, `Sales invoice ${doc.id}`);
}
emit_event("sales_invoice.posted", #{ document: "sales_invoice", id: doc.id, warehouse: doc.warehouse, client: doc.client, total: total });
movements
