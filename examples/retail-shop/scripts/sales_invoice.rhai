// SalesInvoice posting: every line removes -quantity from the Stock register.
// Throws (and the whole transaction rolls back) when there is not enough stock.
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
