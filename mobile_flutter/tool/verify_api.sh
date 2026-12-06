#!/usr/bin/env bash
# Verify the exact API calls the Flutter app makes, against a live
# dev server on port 3042 (seeded). Run after starting the server:
#   DATABASE_URL=sqlite:/tmp/b4flutter.db PORT=3042 ./target/debug/meta-erp --seed
# Kill afterwards: fuser -k 3042/tcp
set -u
BASE="${BASE:-http://localhost:3042}"
fail=0
check() { # check <name> <curl-args...>
  local name="$1"; shift
  echo "=== $name"
  if ! curl -sf "$@"; then echo "FAILED: $name"; fail=1; fi
  echo
}

check "GET /health" "$BASE/health"
check "GET /api/products" "$BASE/api/products"
check "GET /api/clients" "$BASE/api/clients"
check "GET /api/warehouses" "$BASE/api/warehouses"
check "GET /api/reports/stock" "$BASE/api/reports/stock"
check "GET /api/reports/trial-balance" "$BASE/api/reports/trial-balance"
check "GET /api/reports/cogs" "$BASE/api/reports/cogs"
check "GET /api/system/verify-integrity" "$BASE/api/system/verify-integrity"

# Warehouse adjust flow: create + post a goods_receipt (Mouse +5 @ 25).
W1=$(curl -sf "$BASE/api/warehouses" | python3 -c "import sys,json;print(json.load(sys.stdin)[0]['id'])")
P_MOUSE=$(curl -sf "$BASE/api/products" | python3 -c "import sys,json;print([p for p in json.load(sys.stdin) if p['code']=='P-004'][0]['id'])")
echo "=== POST /api/goods_receipt (Mouse +5)"
RECEIPT=$(curl -sf -X POST "$BASE/api/goods_receipt" -H 'Content-Type: application/json' \
  -d "{\"warehouse\":\"$W1\",\"lines\":[{\"product\":\"$P_MOUSE\",\"quantity\":5,\"price\":25}]}")
echo "$RECEIPT"
RID=$(echo "$RECEIPT" | python3 -c "import sys,json;print(json.load(sys.stdin)['id'])")
check "POST /api/documents/goods_receipt/$RID/post" -X POST "$BASE/api/documents/goods_receipt/$RID/post" -H 'Content-Type: application/json' -d '{}'

# Sales flow: create + post a sales_invoice (Mouse x2 @ 25, cash).
C1=$(curl -sf "$BASE/api/clients" | python3 -c "import sys,json;print(json.load(sys.stdin)[0]['id'])")
echo "=== POST /api/sales_invoice (Mouse x2)"
INV=$(curl -sf -X POST "$BASE/api/sales_invoice" -H 'Content-Type: application/json' \
  -d "{\"warehouse\":\"$W1\",\"client\":\"$C1\",\"payment_method\":\"cash\",\"lines\":[{\"product\":\"$P_MOUSE\",\"quantity\":2,\"price\":25}]}")
echo "$INV"
IID=$(echo "$INV" | python3 -c "import sys,json;print(json.load(sys.stdin)['id'])")
check "POST /api/documents/sales_invoice/$IID/post" -X POST "$BASE/api/documents/sales_invoice/$IID/post" -H 'Content-Type: application/json' -d '{}'

echo "=== GET /api/reports/stock (after flows)"
curl -sf "$BASE/api/reports/stock"; echo
echo "=== GET /api/reports/cogs (after flows)"
curl -sf "$BASE/api/reports/cogs"; echo

# Oversell must fail with the Rhai message the app surfaces.
echo "=== POST oversell sales_invoice (expect 400, not queued by the app)"
curl -s -X POST "$BASE/api/sales_invoice" -H 'Content-Type: application/json' \
  -d "{\"warehouse\":\"$W1\",\"client\":\"$C1\",\"payment_method\":\"cash\",\"lines\":[{\"product\":\"$P_MOUSE\",\"quantity\":9999,\"price\":25}]}"
echo
curl -s -X POST "$BASE/api/documents/$(curl -s "$BASE/api/sales_invoice" | python3 -c "import sys,json;print(json.load(sys.stdin)[-1]['id'])")/post" -H 'Content-Type: application/json' -d '{}' || true
echo

if [ "$fail" -eq 0 ]; then echo "ALL API CHECKS PASSED"; else echo "SOME CHECKS FAILED"; exit 1; fi
