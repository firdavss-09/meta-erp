// GoodsReceipt posting (production pack): every line adds +quantity
// to the Stock register and records the received price in the
// price_history information register — but only when the price
// actually changed. get_latest reads the pre-posting snapshot, so a
// repeated receipt at the same price writes nothing; a price change
// writes one new dated row. No ledger in this pack (stock-only).
// Note: the movement map uses the literal `product` key — the engine
// reads that key as the item-dimension value whatever the dimension
// is named (here `item`); see examples/service-center.
// Money totals are exact Decimals (dec()).
let movements = [];
for item in doc.items {
    let mv = #{ product: item.item, warehouse: doc.warehouse, quantity: dec(item.quantity) };
    movements.push(mv);
    if item.price != () {
        let last = get_latest("price_history", #{ item: item.item });
        if last == () || last.price != item.price {
            write_info("price_history", #{ item: item.item, price: item.price });
        }
    }
}
movements
