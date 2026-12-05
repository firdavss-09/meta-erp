// GoodsReceipt posting: every line adds +quantity to the Stock register.
//
// Inputs (provided by Rust):
//   doc   — Map: id, date, posted, warehouse, supplier, items: [{product, quantity, price}]
//   stock — Map: "product|warehouse" -> current balance (f64)
//
// Returns: Array of movements #{ product, warehouse, quantity }.
let movements = [];
for item in doc.items {
    movements.push(#{
        product: item.product,
        warehouse: doc.warehouse,
        quantity: item.quantity,
    });
}
movements
