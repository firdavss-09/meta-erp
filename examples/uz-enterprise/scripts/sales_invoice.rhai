// SalesInvoice posting (uz-enterprise): every line removes -quantity
// from the Stock register. Throws (and the whole transaction rolls
// back) when there is not enough stock.
//
// QQS 12% (v1.0, block 3): line prices are VAT-exclusive (net). The
// sale books two double entries:
//   Dr 1010 Kassa / Cr 4010 Sotishdan tushum — the net total
//   Dr 1010 Kassa / Cr 6410 Byudjetga to'lovlar — QQS, 12% of net
//   Dr 9110 Sotilgan tovarlar tannarxi / Cr 2910 Tovarlar — FIFO COGS
// A sale with no prices (total 0) writes no revenue entry; the COGS
// entry is written when `cogs > 0` (BUG-11). `post_entry` rounds each
// amount to 2 places (tiyin) in Rust.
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
//   fifo_cost(product, warehouse, qty) -> exact FIFO/FEFO cost of
//     consuming `qty` from the pre-posting batches (used for COGS).
//
// Returns: Array of movements #{ product, warehouse, quantity, ... }.
// The movement quantity is in BASE units (line quantity * pkg_factor),
// checked against the base-unit stock balance.
//
// Step 9.1: money totals are computed with dec() — exact decimal
// arithmetic (0.1 * 3 = 0.3). Plain f64 arithmetic would give
// 0.30000000000000004 for the same numbers.
let movements = [];
let total = dec(0);
// FIFO cost of the goods sold (BUG-11): quoted against the pre-posting
// batches; each call consumes the same virtual batches in line order,
// so it matches what the engine books in its own FIFO step.
let cogs = dec(0);
for item in doc.items {
    let factor = pkg_factor[item.product];
    if factor == () {
        factor = dec(1);
    }
    let base_qty = dec(item.quantity) * dec(factor);
    // BUG-01: zero/negative quantity is never a valid sale line.
    if base_qty <= 0 {
        throw `Miqdor musbat bo'lishi kerak: ${item.product} (quantity: ${item.quantity})`;
    }
    let key = item.product + "|" + doc.warehouse;
    let have = stock[key];
    if have < base_qty {
        throw `Omborda tovar yetarli emas: ${item.product} (mavjud: ${have}, kerak: ${base_qty})`;
    }
    cogs = cogs + fifo_cost(item.product, doc.warehouse, base_qty);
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
    // QQS 12% of the net sale goes to the budget-payments account.
    post_entry("1010", "6410", total_base * dec("0.12"), `QQS 12% sales invoice ${doc.id}`);
}
// BHMS (BUG-11): the FIFO cost of the sold goods leaves 2910 Tovarlar
// and hits 9110 Sotilgan tovarlar tannarxi. No cost -> no entry.
if cogs > 0 {
    post_entry("9110", "2910", cogs, `COGS sales invoice ${doc.id}`);
}
emit_event("sales_invoice.posted", #{ document: "sales_invoice", id: doc.id, warehouse: doc.warehouse, client: doc.client, total: total });
movements
