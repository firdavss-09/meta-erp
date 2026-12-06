// GoodsReceipt posting (pos-offline pack): every line adds +quantity
// to the Stock register and records the received price in the
// price_history information register — but only when the price
// actually changed. get_latest reads the pre-posting snapshot.
// No ledger in this pack's receipt (cash moves only on a sale).
// Money totals are exact Decimals (dec()).
let movements = [];
for item in doc.items {
    movements.push(#{ product: item.product, warehouse: doc.warehouse, quantity: dec(item.quantity) });
    if item.price != () {
        let last = get_latest("price_history", #{ product: item.product });
        if last == () || last.price != item.price {
            write_info("price_history", #{ product: item.product, price: item.price });
        }
    }
}
movements
