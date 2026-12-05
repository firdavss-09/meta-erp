// SalesInvoice posting: every line removes -quantity from the Stock register.
// Throws (and the whole transaction rolls back) when there is not enough stock.
//
// Inputs (provided by Rust):
//   doc   — Map: id, date, posted, warehouse, client, items: [{product, quantity, price}]
//   stock — Map: "product|warehouse" -> current balance (f64)
//
// Returns: Array of movements #{ product, warehouse, quantity }.
let movements = [];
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
}
movements
