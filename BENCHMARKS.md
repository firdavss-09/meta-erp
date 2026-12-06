# Benchmarks — meta-erp

Measured numbers for the 1M-row 1C import (v1.0, block 2). This section
is overwritten on every run of `./benches/bench-1m.sh` — the numbers
below are from the last run, not estimates.

## Last run

- **Machine:** Linux 7.0.0-44-generic x86_64 | 4 CPU(s) | 7934 MB RAM
- **Date (UTC):** 2026-12-06T19:58:27Z
- **Binary:** release build (`cargo build --release`), temp server on port 3022,
  temp schema copy in `/tmp/b2-bench/`, fresh DB `/tmp/b2-bench.db`
- **Commands:**
  - `./benches/bench-1m.sh`
  - (inside) `python3 benches/bench-1m.py --base-url http://127.0.0.1:3022 --csv /tmp/b2-bench/import-1m.csv --db /tmp/b2-bench.db --out /tmp/b2-bench/results.json`
  - Import: `POST /api/import/1c` with `Content-Type: text/csv`, deterministic
    synthetic CSV of 1,000,000 product rows (+ 1 client, 1,000 balances)
  - Latency probe: 100 parallel `GET /api/reports/stock`
    (chosen over `/api/products`, which has no pagination and would return
    the whole 1M-row table as JSON per request)

## Results

| Metric | Value |
|---|---|
| CSV generated | 1,000,000 products, 34.2 MB, 1.02 s |
| Import time | 66.73 s |
| Import throughput | 14,986.3 rows/sec |
| Imported (products / clients / balances) | 1000000 / 1 / 1000 |
| Skipped | {"clients": 0, "products": 0} |
| Import errors | 0 |
| Stock-report latency p50 | 1.2837 s |
| Stock-report latency p95 | 2.3719 s |
| Stock-report latency max | 2.3966 s |
| Stock-report latency mean | 1.2884 s |
| Stock-report throughput | 38.93 req/s over 2.57 s (100 requests) |
| DB file size after import | 130.0 MB (136,335,360 bytes; WAL 137,340,232 bytes at measure time) |
