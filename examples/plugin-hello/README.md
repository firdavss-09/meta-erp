# examples/plugin-hello/ — example plugin with a manifest (block 4, v1.0)

A minimal WASM plugin that approves every posting, with a note
(`"hello plugin: posting approved"`) the engine reports in the post
summary — so you can see the plugin actually ran.

## Files

| File | What it is |
|---|---|
| `plugin.toml` | The plugin manifest (see `docs/plugin-manifest.md`) |
| `Cargo.toml` + `src/lib.rs` | Rust cdylib source for `wasm32-unknown-unknown` |
| `hello.wasm` | The compiled plugin (built from the source above) |

## Install it

```bash
./meta-erp plugin install examples/plugin-hello/
./meta-erp plugin list
```

That copies `plugin.toml` + `hello.wasm` into
`plugins/hello/` next to your `schema.yaml` (plus a
`plugins/hello.wasm` copy the startup loader reads — see
`docs/plugin-manifest.md`, "Install layout"). Restart the server;
the next posting reports
`"plugin_notes": ["hello: hello plugin: posting approved"]`.

## Rebuilding

```bash
rustup target add wasm32-unknown-unknown   # once
cd examples/plugin-hello
cargo build --release --target wasm32-unknown-unknown
cp target/wasm32-unknown-unknown/release/hello.wasm .
```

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
