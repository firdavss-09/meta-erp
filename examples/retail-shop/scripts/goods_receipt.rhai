// GoodsReceipt posting: every line adds +quantity to the Stock register.
let movements = [];
for item in doc.items {
    movements.push(#{
        product: item.product,
        warehouse: doc.warehouse,
        quantity: item.quantity,
    });
}
movements
