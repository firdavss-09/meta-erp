// Low-stock check (background job, step 7.4): log every item whose
// total balance across all warehouses is below the threshold.
//
// Inputs (provided by Rust):
//   stock  — Map: "item|warehouse" -> balance (all pairs)
//   totals — Map: item-id -> total balance across warehouses
//   items  — Array of { id, name } for the stock register's item catalog
//
// Functions (provided by Rust):
//   log(msg) — append a line to the job run's output.
//   get_latest(register, filter) — same as in posting scripts.
//
// The job is read-only: it cannot write to registers.
let threshold = 5;
let low = 0;
for item in items {
    let total = totals[item.id];
    if total == () {
        total = 0.0;
    }
    if total < threshold {
        log(`LOW: ${item.name} — ${total} left`);
        low += 1;
    }
}
if low == 0 {
    log("OK: all stock above threshold");
}
log(`checked ${items.len()} items, ${low} low`);
