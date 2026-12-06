#!/usr/bin/env bash
# 1M-row 1C-import benchmark driver (v1.0, block 2).
#
#   ./benches/bench-1m.sh
#
# Starts a temp server on port 3022 against a temp schema copy in
# /tmp/b2-bench/ (fresh DB /tmp/b2-bench.db), generates a deterministic
# 1,000,000-product CSV, imports it via POST /api/import/1c, fires 100
# parallel GETs at /api/reports/stock, and writes the measured numbers
# into BENCHMARKS.md (repo root) + prints them.
#
# Why /api/reports/stock for the latency probe: /api/products has no
# pagination, so one request returns the whole 1M-row table as JSON;
# 100 parallel full-table scans would measure JSON serialization of
# ~100 MB per request, not endpoint latency. The stock report is the
# real aggregate read path (the bench CSV includes balances for 1000
# of the products, so the report is non-trivial).
#
# Requirements: the import must use ONE transaction + multi-row VALUES
# batches (500 rows per INSERT) — per-row HTTP or per-row transactions
# would be far too slow. Total bench runtime: a few minutes at most
# (excluding a one-off release build, if the binary is not built yet).
set -euo pipefail

PORT=3022
BENCH_DIR=/tmp/b2-bench
DB_FILE=/tmp/b2-bench.db
REPO_DIR="$(cd "$(dirname "$0")/.." && pwd)"
BIN="$REPO_DIR/target/release/meta-erp"
RESULTS="$BENCH_DIR/results.json"

cd "$REPO_DIR"

# Release binary (the numbers must come from an optimized build).
# Always (re)build: cargo no-ops when nothing changed, and a stale
# binary would silently benchmark old code.
echo "==> building release binary..."
export PATH="$HOME/.cargo/bin:$PATH"
cargo build --release

echo "==> setting up temp schema + fresh DB in $BENCH_DIR"
rm -rf "$BENCH_DIR" "$DB_FILE" "$DB_FILE-wal" "$DB_FILE-shm"
mkdir -p "$BENCH_DIR"
cp "$REPO_DIR/schema.yaml" "$BENCH_DIR/schema.yaml"
cp -r "$REPO_DIR/scripts" "$BENCH_DIR/scripts"

echo "==> starting temp server on port $PORT"
DATABASE_URL="sqlite:$DB_FILE" PORT="$PORT" "$BIN" "$BENCH_DIR/schema.yaml" &
SERVER_PID=$!
cleanup() {
    kill "$SERVER_PID" 2>/dev/null || true
    fuser -k "$PORT/tcp" 2>/dev/null || true
}
trap cleanup EXIT

# Wait for /health (up to 60 s).
for _ in $(seq 1 120); do
    if curl -fsS "http://127.0.0.1:$PORT/health" >/dev/null 2>&1; then
        break
    fi
    sleep 0.5
done
curl -fsS "http://127.0.0.1:$PORT/health" >/dev/null || {
    echo "server did not come up on port $PORT" >&2
    exit 1
}

# The bench CSV references warehouse "Main" — it must exist first.
curl -fsS -X POST "http://127.0.0.1:$PORT/api/warehouses" \
    -H 'Content-Type: application/json' \
    -d '{"name": "Main"}' >/dev/null

echo "==> running benchmark (generate 1M-row CSV, import, latency probe)"
python3 "$REPO_DIR/benches/bench-1m.py" \
    --base-url "http://127.0.0.1:$PORT" \
    --csv "$BENCH_DIR/import-1m.csv" \
    --db "$DB_FILE" \
    --out "$RESULTS"

# Stop the server before measuring the DB file (WAL checkpoint on close).
kill "$SERVER_PID" 2>/dev/null || true
wait "$SERVER_PID" 2>/dev/null || true
trap - EXIT
sleep 1

echo "==> writing BENCHMARKS.md"
MACHINE="$(uname -srm) | $(nproc) CPU(s) | $(free -m | awk '/^Mem:/ {print $2}') MB RAM"
DATE="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
python3 - "$RESULTS" "$REPO_DIR/BENCHMARKS.md" "$MACHINE" "$DATE" <<'PYEOF'
import json, sys
results_path, md_path, machine, date = sys.argv[1:5]
with open(results_path) as f:
    r = json.load(f)
lat = r["latency"]
db_mb = r["db_bytes"] / (1024 * 1024)
csv_mb = r["csv_bytes"] / (1024 * 1024)
md = f"""# Benchmarks — meta-erp

Measured numbers for the 1M-row 1C import (v1.0, block 2). This section
is overwritten on every run of `./benches/bench-1m.sh` — the numbers
below are from the last run, not estimates.

## Last run

- **Machine:** {machine}
- **Date (UTC):** {date}
- **Binary:** release build (`cargo build --release`), temp server on port 3022,
  temp schema copy in `/tmp/b2-bench/`, fresh DB `/tmp/b2-bench.db`
- **Commands:**
  - `./benches/bench-1m.sh`
  - (inside) `python3 benches/bench-1m.py --base-url http://127.0.0.1:3022 --csv /tmp/b2-bench/import-1m.csv --db /tmp/b2-bench.db --out /tmp/b2-bench/results.json`
  - Import: `POST /api/import/1c` with `Content-Type: text/csv`, deterministic
    synthetic CSV of {r["products"]:,} product rows (+ 1 client, {r["balances"]:,} balances)
  - Latency probe: {lat["requests"]} parallel `GET /api/reports/stock`
    (chosen over `/api/products`, which has no pagination and would return
    the whole 1M-row table as JSON per request)

## Results

| Metric | Value |
|---|---|
| CSV generated | {r["products"]:,} products, {csv_mb:.1f} MB, {r["csv_gen_s"]} s |
| Import time | {r["import_s"]} s |
| Import throughput | {r["import_rows_per_sec"]:,} rows/sec |
| Imported (products / clients / balances) | {r["imported"].get("products")} / {r["imported"].get("clients")} / {r["imported"].get("balances")} |
| Skipped | {json.dumps(r["skipped"])} |
| Import errors | {r["import_errors"]} |
| Stock-report latency p50 | {lat["p50_s"]} s |
| Stock-report latency p95 | {lat["p95_s"]} s |
| Stock-report latency max | {lat["max_s"]} s |
| Stock-report latency mean | {lat["mean_s"]} s |
| Stock-report throughput | {lat["throughput_rps"]} req/s over {lat["total_s"]} s ({lat["requests"]} requests) |
| DB file size after import | {db_mb:.1f} MB ({r["db_bytes"]:,} bytes; WAL {r["db_wal_bytes"]:,} bytes at measure time) |
"""
with open(md_path, "w") as f:
    f.write(md)
print(md)
PYEOF
