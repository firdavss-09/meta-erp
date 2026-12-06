// scripts/purchase_order.rhai — a purchase order moves no stock.
// It exists so a sales invoice can be created from it with
// "Create Based On" (v1.0, block 1); the invoice moves the stock.
// Returning an empty movement list posts the order as a draft->posted
// record with no register rows.
[]
