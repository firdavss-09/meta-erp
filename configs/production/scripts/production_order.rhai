// ProductionOrder posting: every line consumes -quantity of its
// material from the Stock register (throws, and the whole transaction
// rolls back, when there is not enough material), and the finished
// goods — output_quantity units of doc.product — are added to stock.
// The item dimension here is `item` (not `product`): the movement
// map key is still the literal `product` — the engine reads that key
// as the item-dimension value whatever the dimension is named (see
// examples/service-center). Amounts are exact Decimals (dec()).
let movements = [];
for item in doc.items {
    let qty = dec(item.quantity);
    let key = item.material + "|" + doc.warehouse;
    let have = stock[key];
    if have < qty {
        throw `Omborda tovar yetarli emas: ${item.material} (mavjud: ${have}, kerak: ${qty})`;
    }
    movements.push(#{ product: item.material, warehouse: doc.warehouse, quantity: -qty });
}
let output = dec(0);
if doc.output_quantity != () {
    output = dec(doc.output_quantity);
}
if output > 0 {
    movements.push(#{ product: doc.product, warehouse: doc.warehouse, quantity: output });
}
movements
