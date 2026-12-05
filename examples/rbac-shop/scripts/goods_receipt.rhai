// GoodsReceipt posting: every line adds +quantity to the Stock register.
// (The simple version — this example has no price_history register,
// so no write_info call here. See the main schema.yaml for the
// information-register variant.)
let movements = [];
for item in doc.items {
    movements.push(#{
        product: item.product,
        warehouse: doc.warehouse,
        quantity: item.quantity,
    });
}
movements
