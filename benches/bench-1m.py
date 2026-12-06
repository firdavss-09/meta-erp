#!/usr/bin/env python3
"""1M-row 1C-import benchmark harness (v1.0, block 2) — stdlib only.

Steps:
  1. Generate a deterministic synthetic CSV of N product rows
     (codes P-0000001.., names, prices) plus 1 client and a small
     balances section (1000 rows, so the stock report is non-trivial).
  2. POST it to /api/import/1c and time the import (rows/sec).
  3. Fire 100 parallel GETs at /api/reports/stock and report
     p50/p95/max latency + throughput.
  4. Record the SQLite file size.

Why /api/reports/stock for the latency probe (not /api/products):
/api/products has no pagination, so one request returns the whole
1M-row table as JSON; 100 parallel full-table scans would measure
JSON serialization of ~100 MB per request, not endpoint latency.
The stock report is the real aggregate read path for the imported
data (balances exist for 1000 of the products).

Usage:
    python3 benches/bench-1m.py --base-url http://127.0.0.1:3022 \
        --csv /tmp/b2-bench/import-1m.csv --db /tmp/b2-bench.db \
        --out /tmp/b2-bench/results.json [--products 1000000]
Prints a JSON summary to stdout and writes it to --out.
"""

import argparse
import concurrent.futures
import json
import os
import statistics
import sys
import time
import urllib.error
import urllib.request


def gen_csv(path, n_products, n_balances):
    """Deterministic synthetic 1C CSV: products + clients + balances."""
    with open(path, "w", encoding="utf-8", newline="") as f:
        f.write("products\ncode,name,price,unit\n")
        for i in range(1, n_products + 1):
            # Deterministic price: 100.10 .. 999.99, two decimals.
            price = f"{100 + (i % 900)}.{10 + (i % 90)}"
            f.write(f"P-{i:07d},Product {i},{price},pcs\n")
        f.write("clients\nname,phone\n")
        f.write("Bench Supplier,+998900000000\n")
        f.write("balances\nproduct,warehouse,quantity,price\n")
        for i in range(1, n_balances + 1):
            f.write(f"P-{i:07d},Main,10,100\n")


def post_import(base_url, csv_path):
    with open(csv_path, "rb") as f:
        body = f.read()
    req = urllib.request.Request(
        base_url + "/api/import/1c",
        data=body,
        headers={"Content-Type": "text/csv"},
        method="POST",
    )
    start = time.perf_counter()
    try:
        with urllib.request.urlopen(req, timeout=1200) as resp:
            payload = json.loads(resp.read().decode("utf-8"))
            status = resp.status
    except urllib.error.HTTPError as e:
        payload = json.loads(e.read().decode("utf-8", "replace"))
        status = e.code
    elapsed = time.perf_counter() - start
    return status, elapsed, payload


def one_get(url):
    start = time.perf_counter()
    with urllib.request.urlopen(url, timeout=300) as resp:
        resp.read()
    return time.perf_counter() - start


def latency_probe(base_url, n_requests=100, workers=100):
    url = base_url + "/api/reports/stock"
    # Warm-up (one request, untimed for the stats).
    one_get(url)
    latencies = []
    start = time.perf_counter()
    with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as pool:
        futures = [pool.submit(one_get, url) for _ in range(n_requests)]
        for fut in concurrent.futures.as_completed(futures):
            latencies.append(fut.result())
    total = time.perf_counter() - start
    latencies.sort()
    n = len(latencies)
    p50 = latencies[int(0.50 * (n - 1))]
    p95 = latencies[int(0.95 * (n - 1))]
    return {
        "requests": n,
        "p50_s": round(p50, 4),
        "p95_s": round(p95, 4),
        "max_s": round(latencies[-1], 4),
        "mean_s": round(statistics.fmean(latencies), 4),
        "throughput_rps": round(n / total, 2),
        "total_s": round(total, 2),
    }


def main():
    ap = argparse.ArgumentParser(description="meta-erp 1M-row import benchmark")
    ap.add_argument("--base-url", required=True)
    ap.add_argument("--csv", required=True)
    ap.add_argument("--db", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--products", type=int, default=1_000_000)
    ap.add_argument("--balances", type=int, default=1000)
    ap.add_argument("--requests", type=int, default=100)
    args = ap.parse_args()

    t0 = time.perf_counter()
    gen_csv(args.csv, args.products, args.balances)
    gen_s = time.perf_counter() - t0
    csv_bytes = os.path.getsize(args.csv)

    status, import_s, payload = post_import(args.base_url, args.csv)
    if status != 200:
        print(f"import failed: HTTP {status}: {payload}", file=sys.stderr)
        sys.exit(1)
    imported = payload.get("imported", {})
    if imported.get("products") != args.products:
        print(
            f"import count mismatch: expected {args.products} products, "
            f"got {imported}",
            file=sys.stderr,
        )
        sys.exit(1)

    probe = latency_probe(args.base_url, n_requests=args.requests)

    db_bytes = os.path.getsize(args.db)
    wal_bytes = os.path.getsize(args.db + "-wal") if os.path.exists(args.db + "-wal") else 0

    results = {
        "products": args.products,
        "balances": args.balances,
        "csv_bytes": csv_bytes,
        "csv_gen_s": round(gen_s, 2),
        "import_s": round(import_s, 2),
        "import_rows_per_sec": round(args.products / import_s, 1),
        "imported": imported,
        "skipped": payload.get("skipped", {}),
        "import_errors": len(payload.get("errors", [])),
        "latency": probe,
        "db_bytes": db_bytes,
        "db_wal_bytes": wal_bytes,
    }
    with open(args.out, "w", encoding="utf-8") as f:
        json.dump(results, f, indent=2)
    print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
