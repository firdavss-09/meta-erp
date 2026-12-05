// CustomerReturn posting: returned goods go back into stock (+quantity).
// A return can never fail on stock — it only adds.
let movements = [];
for item in doc.items {
    movements.push(#{
        product: item.product,
        warehouse: doc.warehouse,
        quantity: item.quantity,
    });
}
movements
