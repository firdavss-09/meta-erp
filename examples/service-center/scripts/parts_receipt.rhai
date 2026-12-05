// PartsReceipt posting: every line adds +quantity to the Parts Stock register.
// NOTE: the register's item dimension is `part`, so movements carry
// `product: item.part` — `product` means "item-dimension value" (see AGENTS.md).
let movements = [];
for item in doc.items {
    movements.push(#{
        product: item.part,
        warehouse: doc.warehouse,
        quantity: item.quantity,
    });
}
movements
