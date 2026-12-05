# examples/wasm-plugin/ — WASM plugins for meta-erp (step 9.5)

Two example plugins, compiled from the Rust sources in `plugins-src/`:

| File | What it does |
|---|---|
| `allow-all.wasm` | Approves every posting (`{"ok": true}`). |
| `reject-expensive.wasm` | Rejects a posting whose total exceeds 1000 (`{"ok": false, "error": "total exceeds 1000"}`), otherwise approves with a note. |

## How to use

Copy one (or both) into the `plugins/` directory next to your `schema.yaml`
and start the server — the plugin runs on every document posting, after
the Rhai script and before any row is written. A rejecting plugin fails
the posting (400) and the transaction rolls back.

## The plugin ABI

- `memory` — the module's exported linear memory.
- `alloc(size: i32) -> i32` — bump-allocate `size` bytes, return the offset.
- `run(ptr: i32, len: i32) -> i32` — the input JSON is at `[ptr, ptr+len)`;
  write the output JSON at the same ptr and return its length (negative =
  host-level failure). The output must fit in the input buffer (it always
  does: the input is a whole document, the output is one short verdict).

Input: `{"document": {...}, "movements": [...], "total": N}` — total is the
exact Decimal sum of line quantity × price. Output: `{"ok": true}` (with an
optional `"note"`) or `{"ok": false, "error": "..."}`.

The module declares no imports (sandboxed: no host, network or filesystem
access) and every call has a fuel limit of 10M units.

## Rebuilding

```bash
rustup target add wasm32-unknown-unknown   # once
cd plugins-src/allow-all
cargo build --release --target wasm32-unknown-unknown
cp target/wasm32-unknown-unknown/release/allow_all.wasm ../../examples/wasm-plugin/
```
