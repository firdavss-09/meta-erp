// ServiceOrder posting: parts used in the repair leave the stock (-quantity).
// Throws (and the whole transaction rolls back) when a part is out of stock.
// Labor (doc.labor_price) is money, not stock — it never touches the register.
let movements = [];
for item in doc.items {
    let key = item.part + "|" + doc.warehouse;
    let have = stock[key];
    if have < item.quantity {
        throw `Omborda ehtiyot qism yetarli emas: ${item.part} (mavjud: ${have}, kerak: ${item.quantity})`;
    }
    movements.push(#{
        product: item.part,
        warehouse: doc.warehouse,
        quantity: -item.quantity,
    });
}
movements
