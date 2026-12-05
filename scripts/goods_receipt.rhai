// GoodsReceipt posting: every line adds +quantity to the Stock register
// and records the received price in the price_history information
// register — but only when the price actually changed. get_latest reads
// the pre-posting snapshot, so a repeated receipt at the same price
// writes nothing; a price change writes one new dated row.
//
// Inputs (provided by Rust):
//   doc   — Map: id, date, posted, warehouse, supplier, items: [{product, quantity, price}]
//   stock — Map: "product|warehouse" -> current balance (f64)
//
// Extra functions (provided by Rust):
//   get_latest("price_history", #{ product: "..." }) -> latest row Map, or () when none.
//   write_info("price_history", #{ product: ..., price: ... }) -> queues a row.
//
// Returns: Array of movements #{ product, warehouse, quantity }.
let movements = [];
for item in doc.items {
    movements.push(#{
        product: item.product,
        warehouse: doc.warehouse,
        quantity: item.quantity,
    });
    if item.price != () {
        let last = get_latest("price_history", #{ product: item.product });
        if last == () || last.price != item.price {
            write_info("price_history", #{ product: item.product, price: item.price });
        }
    }
}
movements
