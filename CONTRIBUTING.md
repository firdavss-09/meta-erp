# Contributing to meta-erp

Meta-ERP is a metadata-driven ERP engine (the 1C:Enterprise business
architecture — Catalog → Document → Register) rebuilt in Rust as a
**single binary with no system dependencies**. This guide is the
short version of `AGENTS.md` — read that file first, it is the
operating manual and it wins over this one when they disagree.

## Build, test, smoke

```bash
cargo check                         # fast typecheck
cargo test                          # unit + property tests
./smoke-test.sh                     # full end-to-end suite — MUST pass after every change
cargo build --release               # release binary

# Run a config:
cargo run                           # schema.yaml + sqlite:data.db on :3000
cargo run examples/rbac-shop/schema.yaml --seed
DATABASE_URL=<redacted> ./meta-erp --mcp examples/rbac-shop/schema.yaml   # MCP over stdio
```

Rust toolchain: stable, edition 2021. `cargo` is at
`~/.cargo/bin` if it is not on your `PATH` already.

## Commit conventions

- One logical change per commit; the commit message starts with the
  area (`v1.0 block 2: ...`, `step 9.1: ...`) and says what changed
  and why, not just what was touched.
- Never commit `data.db`, `backups/`, `*.db`, or anything under
  `/tmp` — they are gitignored for a reason.
- Never commit a GitHub token, password, or any credential. Tokens
  are used transiently for a single push and removed from the remote
  URL immediately afterwards; they are never stored in the repo.
- Run `./smoke-test.sh` before pushing. A commit that breaks the
  smoke suite is a revert, not a follow-up.

## Design rules

- **The schema is the source of truth.** A new catalog, document or
  register is added only in `schema.yaml` (+ a Rhai script for
  documents). Never hard-code entities in handlers — the API, UI and
  MCP pick them up automatically.
- **Decimal, not f64.** Every money and quantity value is
  `rust_decimal::Decimal` (`DynValue::Dec`). Decimals enter through
  `dec_from_f64` / `dec_from_json_number` (string form, never binary
  f64) and leave through `db::decimal_json` (a JSON number — Decimal
  serde would emit a string). Never let a raw Decimal reach `json!()`
  or a response.
- **Posting is one transaction; unposting is its mirror.** A failed
  posting rolls everything back; stock can never go below zero.
- **Values are always bound as SQL parameters**, never interpolated.
  Report SQL is built only from schema-validated identifiers.
- **Rhai is `!Send`.** Evaluate scripts inside a block that ends
  before any `.await`, or the handler future is not `Send`.
- **Axum 0.8 routes use `{param}`, not `:param`.**
- **In `--mcp` mode stdout is pure JSON-RPC** — logs go to stderr.
- **`PPID` is a readonly bash variable** — never use it as a PID
  variable in a script. Kill test servers by port
  (`fuser -k <port>/tcp`).
- **Scripts live next to the schema file** (`{schema-dir}/scripts/`),
  not in a hard-coded `scripts/`.

## NO AI SLOP — UI design rules

The UI is strict, on purpose: light is white `#FFFFFF` + `#F8FAFC`
sidebar + 1px `#E2E8F0` borders + one blue accent `#2563EB`; dark
is zinc `#09090B`/`#111113` + `#27272A` borders. No gradients, no
heavy shadows, no emoji. Numbers, prices, balances and hashes render
monospace with tabular figures (`.num`, `.hash`). Icons are inline
Lucide-style SVGs (`stroke-width="1.5"`, via `ui::icon(name)`).

**No CDN anywhere** (`grep -r unpkg src/ static/` must be empty).
htmx 1.9.12 + uPlot 1.6.32 are vendored in `static/vendor/` and
served embedded by rust-embed. The whole UI works 100% offline.

## Security rules (v1.0, block 2)

- Passwords are Argon2 hashes in `_users`; never plaintext, never
  logged. A freshly created admin must change their password at
  first login (limited session, see `src/auth.rs`).
- 2FA is TOTP (RFC 6238, `totp-lite`, 6 digits, 30 s steps, ±1 step
  window); secrets are base32, stored in `_users.totp_secret`.
- Row-level security (`row_filters`) and field-level security
  (`hidden_fields`) are declared per role in `schema.yaml` and
  enforced in `src/security.rs` — the API list/get handlers and the
  UI table/detail helpers are the only enforcement points. Do not
  add a new read path (report, export, MCP tool) without checking
  whether it needs the same filter/strip.
- The MCP server is a trusted local stdio channel. When a token is
  set (`MCP_TOKEN` / `--mcp-token`) every request must carry
  `params._token`; `--mcp-readonly` rejects mutating tools.
