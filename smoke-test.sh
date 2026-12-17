#!/usr/bin/env bash
# End-to-end smoke test for steps 2 (dynamic CRUD + HTMX UI) and
# 3 (posting + Rhai + transactions). Starts the server on a fresh
# data.db, exercises the API, and checks the results.
set -u
BASE=http://localhost:3000
cd "$(dirname "$0")"
rm -f data.db

./target/debug/meta-erp > /tmp/meta-erp-test.log 2>&1 &
PID=$!
trap 'kill $PID 2>/dev/null || true' EXIT
sleep 2

PASS=0
FAIL=0
check() { # check <name> <command...>
  local name="$1"; shift
  if "$@" > /tmp/check.out 2>&1; then
    PASS=$((PASS+1)); echo "PASS: $name"
  else
    FAIL=$((FAIL+1)); echo "FAIL: $name"; cat /tmp/check.out
  fi
}
jget() { python3 -c "import sys,json; print(json.load(sys.stdin)$1)"; }

# UI text helpers. After the full i18n pass, visible strings come from
# locales/*.json — never hard-code a translated phrase in a check again.
locale_text() { # locale_text <lang> <key>
  python3 -c "import json,sys; print(json.load(open('locales/'+sys.argv[1]+'.json',encoding='utf-8'))[sys.argv[2]])" "$1" "$2"
}
html_has() { # html_has <url> <literal>...
  local url="$1"; shift
  local body
  body=$(curl -sf "$url") || return 1
  for needle in "$@"; do
    grep -qF -- "$needle" <<<"$body" || { echo "missing literal: $needle" >&2; return 1; }
  done
}
html_has_i() { # case-insensitive variant
  local url="$1"; shift
  local body
  body=$(curl -sf "$url") || return 1
  for needle in "$@"; do
    grep -qiF -- "$needle" <<<"$body" || { echo "missing literal (ci): $needle" >&2; return 1; }
  done
}
html_has_locale() { # html_has_locale <url> <lang> <key>...
  local url="$1" lang="$2"; shift 2
  local body key text
  body=$(curl -sf "$url") || return 1
  for key in "$@"; do
    text=$(locale_text "$lang" "$key") || return 1
    grep -qF -- "$text" <<<"$body" || { echo "missing $lang:$key => $text" >&2; return 1; }
  done
}
export -f locale_text html_has html_has_i html_has_locale

echo "== step 2: dynamic CRUD =="
PROD=$(curl -sf -X POST $BASE/api/products -H 'Content-Type: application/json' -d '{"code":"P-001","name":"Laptop","price":1200}' | jget "['id']")
CLIENT=$(curl -sf -X POST $BASE/api/clients -H 'Content-Type: application/json' -d '{"name":"ACME Corp","phone":"+998901234567"}' | jget "['id']")
WH=$(curl -sf -X POST $BASE/api/warehouses -H 'Content-Type: application/json' -d '{"name":"Main"}' | jget "['id']")
echo "ids: product=$PROD client=$CLIENT warehouse=$WH"

check "GET /api/products lists 1 row" \
  bash -c "curl -sf $BASE/api/products | python3 -c \"import sys,json; assert len(json.load(sys.stdin))==1\""
check "GET /api/Products is case-insensitive" \
  bash -c "curl -sf $BASE/api/Products | python3 -c \"import sys,json; assert len(json.load(sys.stdin))==1\""
check "POST unknown field is rejected (400)" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST $BASE/api/products -H 'Content-Type: application/json' -d '{\"nope\":1}')\" = 400"
check "POST to a register is rejected (400)" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST $BASE/api/stock -H 'Content-Type: application/json' -d '{\"quantity\":1}')\" = 400"
check "GET /ui/menu lists entities" \
  html_has "$BASE/ui/menu" 'Products'
check "GET /ui/products has the add form (localized)" \
  html_has_locale "$BASE/ui/products" uz-latn entity.add_new
check "GET /ui/products has table data" \
  html_has "$BASE/ui/products" 'Laptop'

echo "== step 3: posting =="
DOC=$(curl -sf -X POST $BASE/api/goods_receipt -H 'Content-Type: application/json' -d "{\"warehouse\":\"$WH\",\"supplier\":\"$CLIENT\",\"lines\":[{\"product\":\"$PROD\",\"quantity\":10,\"price\":1200}]}" | jget "['id']")
check "draft document has posted=0 and 1 line" \
  bash -c "curl -sf $BASE/api/goods_receipt/$DOC | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['posted']==0 and len(d['lines'])==1\""
check "POST goods_receipt succeeds with 1 movement" \
  bash -c "curl -sf -X POST $BASE/api/documents/goods_receipt/$DOC/post | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['posted'] is True and d['movements']==1\""
check "stock report shows 10 laptops" \
  bash -c "curl -sf $BASE/api/reports/stock | python3 -c \"import sys,json; rows=json.load(sys.stdin); assert len(rows)==1 and rows[0]['balance']==10, rows\""
check "double post is rejected (400)" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST $BASE/api/documents/goods_receipt/$DOC/post)\" = 400"

# Oversell: 15 laptops against 10 in stock -> must fail AND roll back.
BIG=$(curl -sf -X POST $BASE/api/sales_invoice -H 'Content-Type: application/json' -d "{\"warehouse\":\"$WH\",\"client\":\"$CLIENT\",\"lines\":[{\"product\":\"$PROD\",\"quantity\":15,\"price\":1500}]}" | jget "['id']")
check "oversell post fails with stock error (400)" \
  bash -c "curl -s -X POST $BASE/api/documents/sales_invoice/$BIG/post | grep -q 'yetarli emas'"
check "failed post leaves stock at 10 (rollback)" \
  bash -c "curl -sf $BASE/api/reports/stock | python3 -c \"import sys,json; assert json.load(sys.stdin)[0]['balance']==10\""
check "failed post leaves document as draft" \
  bash -c "curl -sf $BASE/api/sales_invoice/$BIG | python3 -c \"import sys,json; assert json.load(sys.stdin)['posted']==0\""

echo "== step 3.1: bad document lines are refused (BUG-01/02/14) =="
check "POST sales_invoice with empty lines is rejected (400)" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST $BASE/api/sales_invoice -H 'Content-Type: application/json' -d '{\"warehouse\":\"$WH\",\"client\":\"$CLIENT\",\"lines\":[]}')\" = 400"
check "POST sales_invoice with quantity 0 is rejected (400)" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST $BASE/api/sales_invoice -H 'Content-Type: application/json' -d '{\"warehouse\":\"$WH\",\"client\":\"$CLIENT\",\"lines\":[{\"product\":\"$PROD\",\"quantity\":0,\"price\":1500}]}')\" = 400"
check "POST sales_invoice with negative quantity is rejected (400)" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST $BASE/api/sales_invoice -H 'Content-Type: application/json' -d '{\"warehouse\":\"$WH\",\"client\":\"$CLIENT\",\"lines\":[{\"product\":\"$PROD\",\"quantity\":-5,\"price\":1500}]}')\" = 400"
check "POST sales_invoice with negative price is rejected (400)" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST $BASE/api/sales_invoice -H 'Content-Type: application/json' -d '{\"warehouse\":\"$WH\",\"client\":\"$CLIENT\",\"lines\":[{\"product\":\"$PROD\",\"quantity\":1,\"price\":-1500}]}')\" = 400"
check "propose with empty lines is rejected too (400)" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST $BASE/api/documents/sales_invoice/propose -H 'Content-Type: application/json' -d '{\"warehouse\":\"$WH\",\"client\":\"$CLIENT\",\"lines\":[]}')\" = 400"

# Valid sale: 4 laptops.
SALE=$(curl -sf -X POST $BASE/api/sales_invoice -H 'Content-Type: application/json' -d "{\"warehouse\":\"$WH\",\"client\":\"$CLIENT\",\"lines\":[{\"product\":\"$PROD\",\"quantity\":4,\"price\":1500}]}" | jget "['id']")
check "valid sale posts" \
  bash -c "curl -sf -X POST $BASE/api/documents/sales_invoice/$SALE/post | python3 -c \"import sys,json; assert json.load(sys.stdin)['movements']==1\""
check "stock report now shows 6 laptops" \
  bash -c "curl -sf $BASE/api/reports/stock | python3 -c \"import sys,json; assert json.load(sys.stdin)[0]['balance']==6\""
check "UI stock report shows the balance" \
  bash -c "curl -sf $BASE/ui/reports/stock | grep -q Laptop"

echo "== step 4.1: unposting =="
# Fresh receipt (5 laptops) to check document_type tracking, then unpost it.
DOC2=$(curl -sf -X POST $BASE/api/goods_receipt -H 'Content-Type: application/json' -d "{\"warehouse\":\"$WH\",\"supplier\":\"$CLIENT\",\"lines\":[{\"product\":\"$PROD\",\"quantity\":5,\"price\":1200}]}" | jget "['id']")
curl -sf -X POST $BASE/api/documents/goods_receipt/$DOC2/post > /dev/null
check "register rows carry document_type + document_id" \
  bash -c "python3 -c \"import sqlite3; rows=sqlite3.connect('data.db').execute(\\\"SELECT document_type FROM register_stock WHERE document_id='$DOC2'\\\").fetchall(); assert len(rows)==1 and rows[0][0]=='goods_receipt', rows\""
check "register table has document_type column" \
  bash -c "python3 -c \"import sqlite3; cols=[r[1] for r in sqlite3.connect('data.db').execute('PRAGMA table_info(register_stock)')]; assert 'document_type' in cols, cols\""
check "unposting the fresh receipt succeeds" \
  bash -c "curl -sf -X POST $BASE/api/documents/goods_receipt/$DOC2/unpost | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['posted'] is False and d['removed_movements']==1, d\""
check "unposting a draft is rejected (400)" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST $BASE/api/documents/goods_receipt/$DOC2/unpost)\" = 400"
check "unposting a missing document is 404" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST $BASE/api/documents/goods_receipt/00000000-0000-0000-0000-000000000000/unpost)\" = 404"

# Negative-stock protection: stock is 6 (receipt 10 - sale 4).
# Unposting the receipt would leave 6 - 10 = -4 -> must be refused.
check "unposting the receipt is refused (would go negative)" \
  bash -c "curl -s -X POST $BASE/api/documents/goods_receipt/$DOC/unpost | grep -q 'negative'"
check "balance still 6 after refused unpost" \
  bash -c "curl -sf $BASE/api/reports/stock | python3 -c \"import sys,json; assert json.load(sys.stdin)[0]['balance']==6\""
check "receipt still posted after refused unpost" \
  bash -c "curl -sf $BASE/api/goods_receipt/$DOC | python3 -c \"import sys,json; assert json.load(sys.stdin)['posted']==1\""
# Unpost the sale first (6 - (-4) = 10, safe), then the receipt (10 - 10 = 0).
check "unposting the sale succeeds" \
  bash -c "curl -sf -X POST $BASE/api/documents/sales_invoice/$SALE/unpost | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['posted'] is False and d['removed_movements']==1, d\""
check "balance back to 10 after unposting the sale" \
  bash -c "curl -sf $BASE/api/reports/stock | python3 -c \"import sys,json; assert json.load(sys.stdin)[0]['balance']==10\""
check "unposting the receipt now succeeds" \
  bash -c "curl -sf -X POST $BASE/api/documents/goods_receipt/$DOC/unpost | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['posted'] is False, d\""
check "stock report is empty after unposting everything" \
  bash -c "curl -sf $BASE/api/reports/stock | python3 -c \"import sys,json; assert json.load(sys.stdin)==[]\""
check "UI shows Unpost button on a posted document" \
  bash -c "curl -sf -X POST $BASE/api/documents/goods_receipt/$DOC2/post > /dev/null; curl -sf $BASE/ui/goods_receipt/$DOC2 | grep -qF \"\$(locale_text uz-latn common.unpost_document)\"; curl -sf -X POST $BASE/api/documents/goods_receipt/$DOC2/unpost > /dev/null"

echo "== step 4.2: tabular sections =="
MOUSE=$(curl -sf -X POST $BASE/api/products -H 'Content-Type: application/json' -d '{"code":"P-002","name":"Mouse","price":25}' | jget "['id']")
DOC3=$(curl -sf -X POST $BASE/api/goods_receipt -H 'Content-Type: application/json' -d "{\"warehouse\":\"$WH\",\"supplier\":\"$CLIENT\",\"lines\":[{\"product\":\"$PROD\",\"quantity\":3,\"price\":1200},{\"product\":\"$MOUSE\",\"quantity\":5,\"price\":25}]}" | jget "['id']")
check "receipt with 2 lines stores both lines" \
  bash -c "curl -sf $BASE/api/goods_receipt/$DOC3 | python3 -c \"import sys,json; assert len(json.load(sys.stdin)['lines'])==2\""
check "receipt with 2 lines posts with 2 movements" \
  bash -c "curl -sf -X POST $BASE/api/documents/goods_receipt/$DOC3/post | python3 -c \"import sys,json; assert json.load(sys.stdin)['movements']==2\""
SALE2=$(curl -sf -X POST $BASE/api/sales_invoice -H 'Content-Type: application/json' -d "{\"warehouse\":\"$WH\",\"client\":\"$CLIENT\",\"lines\":[{\"product\":\"$PROD\",\"quantity\":1,\"price\":1500},{\"product\":\"$MOUSE\",\"quantity\":2,\"price\":40}]}" | jget "['id']")
check "sale with 2 lines posts with 2 movements" \
  bash -c "curl -sf -X POST $BASE/api/documents/sales_invoice/$SALE2/post | python3 -c \"import sys,json; assert json.load(sys.stdin)['movements']==2\""
check "stock report has both products (Laptop 2, Mouse 3)" \
  bash -c "curl -sf $BASE/api/reports/stock | python3 -c \"import sys,json; rows={r['product_name']: r['balance'] for r in json.load(sys.stdin)}; assert rows=={'Laptop': 2.0, 'Mouse': 3.0}, rows\""
check "lines table uses parent_id with FK, not document_id" \
  bash -c "python3 -c \"import sqlite3; con=sqlite3.connect('data.db'); cols=[r[1] for r in con.execute('PRAGMA table_info(document_sales_invoice_lines)')]; fks=[r[3] for r in con.execute('PRAGMA foreign_key_list(document_sales_invoice_lines)')]; assert 'parent_id' in cols and 'document_id' not in cols and 'parent_id' in fks, (cols, fks)\""
check "UI creation form has + Add Row (localized)" \
  html_has_locale "$BASE/ui/sales_invoice" uz-latn common.add_row
check "UI line-row fragment returns indexed inputs" \
  bash -c "curl -sf '$BASE/ui/sales_invoice/line-row?index=3' | grep -q 'lines\[3\]\[product\]'"
UI_DOC=$(curl -sf -X POST $BASE/ui/sales_invoice \
  --data-urlencode "warehouse=$WH" --data-urlencode "client=$CLIENT" \
  --data-urlencode "lines[0][product]=$PROD" --data-urlencode "lines[0][quantity]=1" --data-urlencode "lines[0][price]=1500" \
  --data-urlencode "lines[1][product]=$MOUSE" --data-urlencode "lines[1][quantity]=1" --data-urlencode "lines[1][price]=40" \
  | python3 -c "import sys,re; m=re.search(r'Sales Invoice — ([0-9a-f-]{36})', sys.stdin.read()); print(m.group(1) if m else '')")
check "UI form create with 2 lines stores both" \
  bash -c "test -n '$UI_DOC' && curl -sf $BASE/api/sales_invoice/$UI_DOC | python3 -c \"import sys,json; assert len(json.load(sys.stdin)['lines'])==2\""

echo "== step 5.2: dashboard + toasts =="
check "index shell has dashboard title (localized)" \
  html_has_locale "$BASE/" uz-latn nav.dashboard
check "index shell has toast container" \
  html_has "$BASE/" 'id="toasts"'
check "dashboard shows stock cards (localized)" \
  html_has_locale "$BASE/ui/dashboard" uz-latn nav.stock
check "dashboard shows stock data" \
  html_has "$BASE/ui/dashboard" Laptop Mouse

echo "== step 5.1: MCP server =="
check "MCP initialize + tools + calls work" \
  bash -c "MOUSE='$MOUSE' WH='$WH' CLIENT='$CLIENT' python3 - <<'PYEOF'
import json, subprocess, sys
reqs = [
  {\"jsonrpc\": \"2.0\", \"id\": 1, \"method\": \"initialize\", \"params\": {\"protocolVersion\": \"2024-11-05\", \"capabilities\": {}, \"clientInfo\": {\"name\": \"smoke\", \"version\": \"1\"}}},
  {\"jsonrpc\": \"2.0\", \"method\": \"notifications/initialized\"},
  {\"jsonrpc\": \"2.0\", \"id\": 2, \"method\": \"tools/list\"},
  {\"jsonrpc\": \"2.0\", \"id\": 3, \"method\": \"tools/call\", \"params\": {\"name\": \"get_schema\", \"arguments\": {}}},
  {\"jsonrpc\": \"2.0\", \"id\": 4, \"method\": \"tools/call\", \"params\": {\"name\": \"list_records\", \"arguments\": {\"entity\": \"products\"}}},
  {\"jsonrpc\": \"2.0\", \"id\": 5, \"method\": \"tools/call\", \"params\": {\"name\": \"get_stock_balance\", \"arguments\": {}}},
  {\"jsonrpc\": \"2.0\", \"id\": 6, \"method\": \"tools/call\", \"params\": {\"name\": \"create_and_post_document\", \"arguments\": {\"doc\": \"sales_invoice\", \"fields\": {\"warehouse\": __import__('os').environ['WH'], \"client\": __import__('os').environ['CLIENT']}, \"lines\": [{\"product\": __import__('os').environ['MOUSE'], \"quantity\": 1, \"price\": 40}]}}},
  {\"jsonrpc\": \"2.0\", \"id\": 7, \"method\": \"tools/call\", \"params\": {\"name\": \"get_stock_balance\", \"arguments\": {}}},
  {\"jsonrpc\": \"2.0\", \"id\": 8, \"method\": \"tools/call\", \"params\": {\"name\": \"no_such_tool\", \"arguments\": {}}},
  {\"jsonrpc\": \"2.0\", \"id\": 9, \"method\": \"no_such_method\"},
  {\"jsonrpc\": \"2.0\", \"id\": 10, \"method\": \"ping\"},
  {\"jsonrpc\": \"2.0\", \"id\": 11, \"method\": \"tools/call\", \"params\": {\"name\": \"get_latest_record\", \"arguments\": {\"register\": \"price_history\", \"filter\": {\"product\": __import__('os').environ['MOUSE']}}}},
]
inp = \"\\n\".join(json.dumps(r) for r in reqs) + \"\\n\"
out = subprocess.run([\"./target/debug/meta-erp\", \"--mcp\"], input=inp, capture_output=True, text=True, timeout=30)
lines = [json.loads(l) for l in out.stdout.strip().split(\"\\n\")]
by_id = {r[\"id\"]: r for r in lines}
assert by_id[1][\"result\"][\"serverInfo\"][\"name\"] == \"meta-erp\", by_id[1]
assert [t[\"name\"] for t in by_id[2][\"result\"][\"tools\"]] == [\"get_schema\", \"list_records\", \"create_and_post_document\", \"get_stock_balance\", \"get_latest_record\"], by_id[2]
assert \"products\" in by_id[3][\"result\"][\"content\"][0][\"text\"]
assert \"Laptop\" in by_id[4][\"result\"][\"content\"][0][\"text\"]
bal5 = json.loads(by_id[5][\"result\"][\"content\"][0][\"text\"])
assert {r[\"product_name\"]: r[\"balance\"] for r in bal5} == {\"Laptop\": 2.0, \"Mouse\": 3.0}, bal5
posted = json.loads(by_id[6][\"result\"][\"content\"][0][\"text\"])
assert posted[\"posted\"] is True and posted[\"movements\"] == 1, posted
bal7 = json.loads(by_id[7][\"result\"][\"content\"][0][\"text\"])
assert {r[\"product_name\"]: r[\"balance\"] for r in bal7} == {\"Laptop\": 2.0, \"Mouse\": 2.0}, bal7
assert by_id[8][\"result\"].get(\"isError\") is True, by_id[8]
assert by_id[9][\"error\"][\"code\"] == -32601, by_id[9]
assert by_id[10][\"result\"] == {}, by_id[10]
assert \"payment_method\" in by_id[3][\"result\"][\"content\"][0][\"text\"] and \"transfer\" in by_id[3][\"result\"][\"content\"][0][\"text\"]
latest = json.loads(by_id[11][\"result\"][\"content\"][0][\"text\"])
assert latest[\"price\"] == 25 and latest[\"product\"] == __import__('os').environ['MOUSE'], latest
# No stray logs on stdout: every line must be a JSON-RPC message.
assert all(\"jsonrpc\" in r for r in lines), lines
print(\"mcp ok:\", len(lines), \"replies\")
PYEOF"

echo "== step 5.2: examples =="
# Retail shop on :3001 (fresh DB).
rm -f /tmp/meta-erp-retail.db /tmp/meta-erp-service.db
DATABASE_URL=sqlite:/tmp/meta-erp-retail.db PORT=3001 ./target/debug/meta-erp examples/retail-shop/schema.yaml > /tmp/retail.log 2>&1 &
RETAIL_PID=$!
sleep 2
RBASE=http://localhost:3001
RPROD=$(curl -sf -X POST $RBASE/api/products -H 'Content-Type: application/json' -d '{"code":"P-001","name":"Laptop","category":"Electronics","price":1200,"barcode":"123"}' | jget "['id']")
RCUST=$(curl -sf -X POST $RBASE/api/customers -H 'Content-Type: application/json' -d '{"name":"Alice","phone":"+9981","discount":0}' | jget "['id']")
RSUP=$(curl -sf -X POST $RBASE/api/suppliers -H 'Content-Type: application/json' -d '{"name":"TechSupply","phone":"+9982"}' | jget "['id']")
RWH=$(curl -sf -X POST $RBASE/api/warehouses -H 'Content-Type: application/json' -d '{"name":"Main"}' | jget "['id']")
RDOC=$(curl -sf -X POST $RBASE/api/goods_receipt -H 'Content-Type: application/json' -d "{\"warehouse\":\"$RWH\",\"supplier\":\"$RSUP\",\"lines\":[{\"product\":\"$RPROD\",\"quantity\":10,\"price\":1200}]}" | jget "['id']")
check "retail: receipt posts (scripts resolved next to schema)" \
  bash -c "curl -sf -X POST $RBASE/api/documents/goods_receipt/$RDOC/post | python3 -c \"import sys,json; assert json.load(sys.stdin)['movements']==1\""
RRET=$(curl -sf -X POST $RBASE/api/customer_return -H 'Content-Type: application/json' -d "{\"warehouse\":\"$RWH\",\"customer\":\"$RCUST\",\"lines\":[{\"product\":\"$RPROD\",\"quantity\":1,\"price\":1200}]}" | jget "['id']")
check "retail: return posts" \
  bash -c "curl -sf -X POST $RBASE/api/documents/customer_return/$RRET/post | python3 -c \"import sys,json; assert json.load(sys.stdin)['movements']==1\""
check "retail: balance is 11 (10 in + 1 returned)" \
  bash -c "curl -sf $RBASE/api/reports/stock | python3 -c \"import sys,json; assert json.load(sys.stdin)[0]['balance']==11\""
kill $RETAIL_PID 2>/dev/null || true

# Service center on :3002 (fresh DB) — item dimension is `part`.
DATABASE_URL=sqlite:/tmp/meta-erp-service.db PORT=3002 ./target/debug/meta-erp examples/service-center/schema.yaml > /tmp/service.log 2>&1 &
SVC_PID=$!
sleep 2
SBASE=http://localhost:3002
SPART=$(curl -sf -X POST $SBASE/api/spare_parts -H 'Content-Type: application/json' -d '{"sku":"BRK-001","name":"Brake Pad","price":45}' | jget "['id']")
SCLIENT=$(curl -sf -X POST $SBASE/api/clients -H 'Content-Type: application/json' -d '{"name":"Bob","phone":"+9983","car":"Nexia"}' | jget "['id']")
STECH=$(curl -sf -X POST $SBASE/api/technicians -H 'Content-Type: application/json' -d '{"name":"Otabek","phone":"+9984","specialty":"Brakes"}' | jget "['id']")
SWH=$(curl -sf -X POST $SBASE/api/warehouses -H 'Content-Type: application/json' -d '{"name":"Workshop"}' | jget "['id']")
SDOC=$(curl -sf -X POST $SBASE/api/parts_receipt -H 'Content-Type: application/json' -d "{\"warehouse\":\"$SWH\",\"supplier\":\"AutoParts Ltd\",\"lines\":[{\"part\":\"$SPART\",\"quantity\":20,\"price\":40}]}" | jget "['id']")
check "service: parts receipt posts" \
  bash -c "curl -sf -X POST $SBASE/api/documents/parts_receipt/$SDOC/post | python3 -c \"import sys,json; assert json.load(sys.stdin)['movements']==1\""
SORD=$(curl -sf -X POST $SBASE/api/service_order -H 'Content-Type: application/json' -d "{\"warehouse\":\"$SWH\",\"client\":\"$SCLIENT\",\"technician\":\"$STECH\",\"service_name\":\"Brake replacement\",\"labor_price\":50,\"lines\":[{\"part\":\"$SPART\",\"quantity\":2,\"price\":45}]}" | jget "['id']")
check "service: service order posts (2 parts used)" \
  bash -c "curl -sf -X POST $SBASE/api/documents/service_order/$SORD/post | python3 -c \"import sys,json; assert json.load(sys.stdin)['movements']==1\""
check "service: balance is 18 (20 in - 2 used)" \
  bash -c "curl -sf $SBASE/api/reports/stock | python3 -c \"import sys,json; rows=json.load(sys.stdin); assert len(rows)==1 and rows[0]['balance']==18 and rows[0]['product_name']=='Brake Pad', rows\""
kill $SVC_PID 2>/dev/null || true

echo "== step 6.1: --seed =="
rm -f /tmp/meta-erp-seed.db
DATABASE_URL=sqlite:/tmp/meta-erp-seed.db PORT=3003 ./target/debug/meta-erp --seed > /tmp/seed-test.log 2>&1 &
SEED_PID=$!
sleep 2
SEEDBASE=http://localhost:3003
check "seed creates 6 products" \
  bash -c "curl -sf $SEEDBASE/api/products | python3 -c \"import sys,json; assert len(json.load(sys.stdin))==6\""
check "seed balances are Laptop 8, Monitor 12, Keyboard 15, Mouse 25, Headphones 12, Webcam 8" \
  bash -c "curl -sf $SEEDBASE/api/reports/stock | python3 -c \"import sys,json; rows={r['product_name']: r['balance'] for r in json.load(sys.stdin)}; assert rows=={'Laptop': 8.0, 'Monitor 27\\\"': 12.0, 'Keyboard': 15.0, 'Mouse': 25.0, 'Headphones': 12.0, 'Webcam': 8.0}, rows\""
check "seed dashboard shows demo data" \
  bash -c "curl -sf $SEEDBASE/ui/dashboard | grep -q Laptop"
kill $SEED_PID 2>/dev/null || true
sleep 1
DATABASE_URL=sqlite:/tmp/meta-erp-seed.db PORT=3003 ./target/debug/meta-erp --seed > /tmp/seed-test2.log 2>&1 &
SEED_PID=$!
sleep 2
check "repeat --seed does not duplicate (still 6 products)" \
  bash -c "curl -sf $SEEDBASE/api/products | python3 -c \"import sys,json; assert len(json.load(sys.stdin))==6\" && grep -q 'not empty' /tmp/seed-test2.log"
kill $SEED_PID 2>/dev/null || true

echo "== step 7.1: enums =="
check "POST sales_invoice with payment_method card is accepted" \
  bash -c "curl -sf -X POST $BASE/api/sales_invoice -H 'Content-Type: application/json' -d '{\"warehouse\":\"$WH\",\"client\":\"$CLIENT\",\"payment_method\":\"card\",\"lines\":[{\"product\":\"$PROD\",\"quantity\":1,\"price\":1500}]}' | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['payment_method']=='card' and len(d['lines'])==1, d\""
check "POST sales_invoice with payment_method bitcoin is rejected (400)" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST $BASE/api/sales_invoice -H 'Content-Type: application/json' -d '{\"warehouse\":\"$WH\",\"client\":\"$CLIENT\",\"payment_method\":\"bitcoin\",\"lines\":[{\"product\":\"$PROD\",\"quantity\":1,\"price\":1500}]}')\" = 400"
check "GET /api/schema lists the payment_method enum" \
  bash -c "curl -sf $BASE/api/schema | python3 -c \"import sys,json; s=json.load(sys.stdin); e=[x for x in s['enums'] if x['name']=='payment_method']; assert len(e)==1 and e[0]['values']==['cash','card','transfer'], s['enums']\""
check "UI sales_invoice form has a payment_method dropdown" \
  bash -c "curl -sf $BASE/ui/sales_invoice | grep -q 'name=\"payment_method\"' && curl -sf $BASE/ui/sales_invoice | grep -q '<option value=\"transfer\">transfer</option>'"

echo "== step 7.2: information registers =="
check "latest Laptop price is 1200 (written by receipt posting)" \
  bash -c "curl -sf '$BASE/api/registers/price_history/latest?product=$PROD' | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['price']==1200, d\""
check "latest Mouse price is 25" \
  bash -c "curl -sf '$BASE/api/registers/price_history/latest?product=$MOUSE' | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['price']==25, d\""
KEYBOARD=$(curl -sf -X POST $BASE/api/products -H 'Content-Type: application/json' -d '{"code":"P-003","name":"Keyboard","price":45}' | jget "['id']")
check "latest price for a product with no price history is 404" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' '$BASE/api/registers/price_history/latest?product=$KEYBOARD')\" = 404"
check "direct POST to price_history is allowed (201)" \
  bash -c "curl -sf -X POST $BASE/api/price_history -H 'Content-Type: application/json' -d '{\"product\":\"$PROD\",\"price\":1300}' | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['price']==1300, d\""
check "latest Laptop price is now 1300" \
  bash -c "curl -sf '$BASE/api/registers/price_history/latest?product=$PROD' | python3 -c \"import sys,json; assert json.load(sys.stdin)['price']==1300\""
check "latest on the stock (accumulation) register is rejected (400)" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' '$BASE/api/registers/stock/latest?product=$PROD')\" = 400"
# get_latest dedup: a receipt at the same price writes no new row.
DOC7=$(curl -sf -X POST $BASE/api/goods_receipt -H 'Content-Type: application/json' -d "{\"warehouse\":\"$WH\",\"supplier\":\"$CLIENT\",\"lines\":[{\"product\":\"$PROD\",\"quantity\":1,\"price\":1300}]}" | jget "['id']")
check "receipt at the same price posts with 0 info records (get_latest dedup)" \
  bash -c "curl -sf -X POST $BASE/api/documents/goods_receipt/$DOC7/post | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['movements']==1 and d['info_records']==0, d\""
check "Laptop still has 2 price rows after the dedup receipt" \
  bash -c "curl -sf $BASE/api/price_history | python3 -c \"import sys,json; rows=[r for r in json.load(sys.stdin) if r['product']=='$PROD']; assert len(rows)==2, rows\""
# A receipt at a new price writes one new row.
DOC8=$(curl -sf -X POST $BASE/api/goods_receipt -H 'Content-Type: application/json' -d "{\"warehouse\":\"$WH\",\"supplier\":\"$CLIENT\",\"lines\":[{\"product\":\"$PROD\",\"quantity\":1,\"price\":1400}]}" | jget "['id']")
check "receipt at a new price posts with 1 info record" \
  bash -c "curl -sf -X POST $BASE/api/documents/goods_receipt/$DOC8/post | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['info_records']==1, d\""
check "latest Laptop price is now 1400" \
  bash -c "curl -sf '$BASE/api/registers/price_history/latest?product=$PROD' | python3 -c \"import sys,json; assert json.load(sys.stdin)['price']==1400\""
check "unposting the 1400 receipt removes its price row (removed_info=1)" \
  bash -c "curl -sf -X POST $BASE/api/documents/goods_receipt/$DOC8/unpost | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['removed_info']==1, d\" && curl -sf '$BASE/api/registers/price_history/latest?product=$PROD' | python3 -c \"import sys,json; assert json.load(sys.stdin)['price']==1300\""
check "unposting the dedup receipt removes 0 info rows" \
  bash -c "curl -sf -X POST $BASE/api/documents/goods_receipt/$DOC7/unpost | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['removed_info']==0, d\""
check "stock is back to Laptop 2, Mouse 2 after unposting both test receipts" \
  bash -c "curl -sf $BASE/api/reports/stock | python3 -c \"import sys,json; rows={r['product_name']: r['balance'] for r in json.load(sys.stdin)}; assert rows=={'Laptop': 2.0, 'Mouse': 2.0}, rows\""

echo "== step 8.1: SQLite tuning + auto-migration =="
check "PRAGMA journal_mode is WAL" \
  bash -c "python3 -c \"import sqlite3; assert sqlite3.connect('data.db').execute('PRAGMA journal_mode').fetchone()[0]=='wal'\""
# synchronous / foreign_keys / busy_timeout are per-connection settings
# (a fresh connection reads the defaults), so they cannot be read from
# the DB file. The busy_timeout lock test below proves the after_connect
# hook runs in the server; this check proves the pragma statements
# themselves are valid and read back as intended on a live connection.
check "the four PRAGMA statements are valid and read back correctly" \
  bash -c "python3 -c \"import sqlite3; c=sqlite3.connect(':memory:'); c.execute('PRAGMA busy_timeout = 5000'); c.execute('PRAGMA foreign_keys = ON'); c.execute('PRAGMA synchronous = NORMAL'); assert c.execute('PRAGMA busy_timeout').fetchone()[0]==5000 and c.execute('PRAGMA foreign_keys').fetchone()[0]==1 and c.execute('PRAGMA synchronous').fetchone()[0]==1\""
check "busy_timeout: a write waits out a 2s exclusive lock (201, not 'database is locked')" \
  bash -c "BASE=$BASE python3 - <<'PYEOF'
import json, os, sqlite3, threading, time, urllib.request
con = sqlite3.connect('data.db', timeout=5, check_same_thread=False)
con.execute('BEGIN EXCLUSIVE')
con.execute('UPDATE catalog_products SET price=price')
def release():
    time.sleep(2)
    con.commit()
    con.close()
threading.Thread(target=release).start()
req = urllib.request.Request(
    os.environ['BASE'] + '/api/products',
    data=json.dumps({'code': 'P-LOCK', 'name': 'LockTest', 'price': 1}).encode(),
    headers={'Content-Type': 'application/json'}, method='POST')
t0 = time.time()
with urllib.request.urlopen(req, timeout=10) as r:
    assert r.status == 201, r.status
    json.load(r)
elapsed = time.time() - t0
assert elapsed >= 1.5, 'write did not wait for the lock'
print('busy_timeout ok: waited', round(elapsed, 1), 's, then 201')
PYEOF"
# Schema-field migration: a DB created with a reduced schema gains the
# missing column when the server restarts with the full schema.
mkdir -p /tmp/mig-test && cp schema.yaml /tmp/mig-test/schema.yaml && cp -r scripts /tmp/mig-test/scripts
python3 -c "s=open('/tmp/mig-test/schema.yaml').read(); s=s.replace('      - { name: phone, type: string }\n',''); open('/tmp/mig-test/schema.yaml','w').write(s)"
rm -f /tmp/mig-test.db
DATABASE_URL=sqlite:/tmp/mig-test.db PORT=3005 ./target/debug/meta-erp /tmp/mig-test/schema.yaml > /tmp/mig-test.log 2>&1 &
MIG_PID=$!
sleep 2
MIG_CLIENT=$(curl -sf -X POST http://localhost:3005/api/clients -H 'Content-Type: application/json' -d '{"name":"MigCorp"}' | jget "['id']")
check "migration setup: client created in the reduced schema" \
  bash -c "test -n '$MIG_CLIENT'"
kill $MIG_PID 2>/dev/null || true
sleep 1
# Restart with the FULL schema on the same DB: the migration must add
# the missing phone column (the reduced schema is replaced, not reused).
cp schema.yaml /tmp/mig-test/schema.yaml
DATABASE_URL=sqlite:/tmp/mig-test.db PORT=3005 ./target/debug/meta-erp /tmp/mig-test/schema.yaml > /tmp/mig-test2.log 2>&1 &
MIG_PID=$!
sleep 2
check "migration adds the missing phone column" \
  bash -c "python3 -c \"import sqlite3; cols=[r[1] for r in sqlite3.connect('/tmp/mig-test.db').execute('PRAGMA table_info(catalog_clients)')]; assert 'phone' in cols, cols\""
check "old client survives the migration" \
  bash -c "curl -sf http://localhost:3005/api/clients | python3 -c \"import sys,json; rows=json.load(sys.stdin); assert any(r['name']=='MigCorp' for r in rows), rows\""
check "new client with a phone works after migration" \
  bash -c "curl -sf -X POST http://localhost:3005/api/clients -H 'Content-Type: application/json' -d '{\"name\":\"Mig2\",\"phone\":\"+123\"}' | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['phone']=='+123', d\""
kill $MIG_PID 2>/dev/null || true

echo "== step 8.2: double-entry accounting =="
check "main server trial balance: Cash -2105, Inventory 3725, Revenue -1620, sums to zero" \
  bash -c "curl -sf $BASE/api/reports/trial-balance | python3 -c \"import sys,json; d=json.load(sys.stdin); by={a['account']: a for a in d['accounts']}; assert by['1010']=={'account':'1010','name':'Cash','debit':1620.0,'credit':3725.0,'balance':-2105.0}, by['1010']; assert by['2910']['balance']==3725.0 and by['4010']['balance']==-1620.0 and d['total_debit']==5345.0 and d['total_credit']==5345.0 and d['total_balance']==0.0, d\""
rm -f /tmp/meta-erp-ledger.db
DATABASE_URL=sqlite:/tmp/meta-erp-ledger.db PORT=3006 ./target/debug/meta-erp --seed > /tmp/ledger-test.log 2>&1 &
LEDGER_PID=$!
sleep 2
LBASE=http://localhost:3006
check "trial balance after seed: Cash -15655, Inventory 20215, Revenue -4560, sums to zero" \
  bash -c "curl -sf $LBASE/api/reports/trial-balance | python3 -c \"import sys,json; d=json.load(sys.stdin); by={a['account']: a for a in d['accounts']}; assert by['1010']=={'account':'1010','name':'Cash','debit':4560.0,'credit':20215.0,'balance':-15655.0}, by['1010']; assert by['2910']['balance']==20215.0 and by['4010']['balance']==-4560.0 and d['total_debit']==24775.0 and d['total_credit']==24775.0 and d['total_balance']==0.0, d\""
LPROD=$(curl -sf $LBASE/api/products | jget "[0]['id']")
LWH=$(curl -sf $LBASE/api/warehouses | jget "[0]['id']")
LCLIENT=$(curl -sf $LBASE/api/clients | jget "[1]['id']")
LSALE=$(curl -sf -X POST $LBASE/api/sales_invoice -H 'Content-Type: application/json' -d "{\"warehouse\":\"$LWH\",\"client\":\"$LCLIENT\",\"lines\":[{\"product\":\"$LPROD\",\"quantity\":1,\"price\":1500}]}" | jget "['id']")
check "sale posts with 1 double entry" \
  bash -c "curl -sf -X POST $LBASE/api/documents/sales_invoice/$LSALE/post | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['entries']==1, d\""
check "trial balance after the sale: Cash debit 6060, Revenue credit 6060, still zero" \
  bash -c "curl -sf $LBASE/api/reports/trial-balance | python3 -c \"import sys,json; d=json.load(sys.stdin); by={a['account']: a for a in d['accounts']}; assert by['1010']['debit']==6060.0 and by['4010']['credit']==6060.0 and d['total_balance']==0.0, d\""
check "unposting the sale removes its 2 ledger rows (removed_ledger=2)" \
  bash -c "curl -sf -X POST $LBASE/api/documents/sales_invoice/$LSALE/unpost | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['removed_ledger']==2, d\""
check "trial balance is back to the seed values after unpost" \
  bash -c "curl -sf $LBASE/api/reports/trial-balance | python3 -c \"import sys,json; d=json.load(sys.stdin); by={a['account']: a for a in d['accounts']}; assert by['1010']['balance']==-15655.0 and d['total_balance']==0.0, d\""
check "UI trial balance page shows the accounts and totals" \
  bash -c "curl -sf $LBASE/ui/reports/trial-balance | grep -q '1010' && curl -sf $LBASE/ui/reports/trial-balance | grep -q 'Cash' && curl -sf $LBASE/ui/reports/trial-balance | grep -qF \"\$(locale_text uz-latn common.total)\""
check "UI menu has a Trial balance link" \
  bash -c "curl -sf $LBASE/ui/menu | grep -q 'ui/reports/trial-balance'"
kill $LEDGER_PID 2>/dev/null || true
# post_entry validation: a temp config whose sales script uses a bad
# account, then a bad amount. The server re-reads the script on every
# post, so editing the file between posts exercises each failure.
mkdir -p /tmp/acct-test && cp schema.yaml /tmp/acct-test/schema.yaml && cp -r scripts /tmp/acct-test/scripts
rm -f /tmp/acct-test.db
DATABASE_URL=sqlite:/tmp/acct-test.db PORT=3007 ./target/debug/meta-erp /tmp/acct-test/schema.yaml > /tmp/acct-test.log 2>&1 &
ACCT_PID=$!
sleep 2
ABASE=http://localhost:3007
APROD=$(curl -sf -X POST $ABASE/api/products -H 'Content-Type: application/json' -d '{"code":"P-001","name":"Laptop","price":1200}' | jget "['id']")
ACLIENT=$(curl -sf -X POST $ABASE/api/clients -H 'Content-Type: application/json' -d '{"name":"ACME","phone":"+1"}' | jget "['id']")
AWH=$(curl -sf -X POST $ABASE/api/warehouses -H 'Content-Type: application/json' -d '{"name":"Main"}' | jget "['id']")
AREC=$(curl -sf -X POST $ABASE/api/goods_receipt -H 'Content-Type: application/json' -d "{\"warehouse\":\"$AWH\",\"supplier\":\"$ACLIENT\",\"lines\":[{\"product\":\"$APROD\",\"quantity\":10,\"price\":1200}]}" | jget "['id']")
curl -sf -X POST $ABASE/api/documents/goods_receipt/$AREC/post > /dev/null
ASALE=$(curl -sf -X POST $ABASE/api/sales_invoice -H 'Content-Type: application/json' -d "{\"warehouse\":\"$AWH\",\"client\":\"$ACLIENT\",\"lines\":[{\"product\":\"$APROD\",\"quantity\":1,\"price\":1500}]}" | jget "['id']")
python3 -c "s=open('/tmp/acct-test/scripts/sales_invoice.rhai').read(); s=s.replace('post_entry(\"1010\", \"4010\", total_base,', 'post_entry(\"9999\", \"4010\", total_base,'); open('/tmp/acct-test/scripts/sales_invoice.rhai','w').write(s)"
check "post_entry with an unknown account fails (400), sale stays a draft, stock stays 10" \
  bash -c "curl -s -X POST $ABASE/api/documents/sales_invoice/$ASALE/post | grep -q 'unknown debit account' && curl -sf $ABASE/api/sales_invoice/$ASALE | python3 -c \"import sys,json; assert json.load(sys.stdin)['posted']==0\" && curl -sf $ABASE/api/reports/stock | python3 -c \"import sys,json; assert json.load(sys.stdin)[0]['balance']==10\""
python3 -c "s=open('/tmp/acct-test/scripts/sales_invoice.rhai').read(); s=s.replace('post_entry(\"9999\", \"4010\", total_base,', 'post_entry(\"1010\", \"4010\", 0,'); open('/tmp/acct-test/scripts/sales_invoice.rhai','w').write(s)"
check "post_entry with amount 0 fails (400)" \
  bash -c "curl -s -X POST $ABASE/api/documents/sales_invoice/$ASALE/post | grep -q 'positive number'"
cp scripts/sales_invoice.rhai /tmp/acct-test/scripts/sales_invoice.rhai
check "restored script posts the sale with 1 double entry" \
  bash -c "curl -sf -X POST $ABASE/api/documents/sales_invoice/$ASALE/post | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['posted'] is True and d['entries']==1, d\""
check "acct-test trial balance: Cash -10500, Inventory 12000, Revenue -1500" \
  bash -c "curl -sf $ABASE/api/reports/trial-balance | python3 -c \"import sys,json; d=json.load(sys.stdin); by={a['account']: a for a in d['accounts']}; assert by['1010']['balance']==-10500.0 and by['2910']['balance']==12000.0 and by['4010']['balance']==-1500.0 and d['total_balance']==0.0, d\""
kill $ACCT_PID 2>/dev/null || true

echo "== step 8.3: optimistic concurrency + audit trail =="
check "_version column exists on catalog and document tables" \
  bash -c "python3 -c \"import sqlite3; c=sqlite3.connect('data.db'); assert '_version' in [r[1] for r in c.execute('PRAGMA table_info(catalog_products)')]; assert '_version' in [r[1] for r in c.execute('PRAGMA table_info(document_goods_receipt)')]\""
VPROD=$(curl -sf -X POST $BASE/api/products -H 'Content-Type: application/json' -d '{"code":"P-VER","name":"Laptop","price":1200}' | jget "['id']")
check "a fresh row reads back with _version 1" \
  bash -c "curl -sf $BASE/api/products/$VPROD | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['_version']==1, d\""
check "PUT with the right _version updates the row and bumps _version to 2 (partial: price kept)" \
  bash -c "curl -sf -X PUT $BASE/api/products/$VPROD -H 'Content-Type: application/json' -d '{\"_version\":1,\"name\":\"Laptop Pro\"}' | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['name']=='Laptop Pro' and d['price']==1200 and d['_version']==2, d\""
check "PUT with a stale _version is 409 Conflict" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X PUT $BASE/api/products/$VPROD -H 'Content-Type: application/json' -d '{\"_version\":1,\"name\":\"Stale\"}')\" = 409"
check "PUT without _version is 400" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X PUT $BASE/api/products/$VPROD -H 'Content-Type: application/json' -d '{\"name\":\"NoVer\"}')\" = 400"
check "PUT on a posted document is 400" \
  bash -c "curl -sf $BASE/api/goods_receipt/$DOC3 | python3 -c \"import sys,json; v=json.load(sys.stdin)['_version']; print(v)\" > /tmp/doc3ver.txt; test \"\$(curl -s -o /dev/null -w '%{http_code}' -X PUT $BASE/api/goods_receipt/$DOC3 -H 'Content-Type: application/json' -d \"{\\\"_version\\\":\$(cat /tmp/doc3ver.txt),\\\"warehouse\\\":\\\"$WH\\\"}\")\" = 400"
VSALE=$(curl -sf -X POST $BASE/api/sales_invoice -H 'Content-Type: application/json' -d "{\"warehouse\":\"$WH\",\"client\":\"$CLIENT\",\"lines\":[{\"product\":\"$PROD\",\"quantity\":1,\"price\":1500}]}" | jget "['id']")
check "PUT replaces a draft document's lines (1 -> 2 lines, _version 2)" \
  bash -c "curl -sf -X PUT $BASE/api/sales_invoice/$VSALE -H 'Content-Type: application/json' -d '{\"_version\":1,\"lines\":[{\"product\":\"$PROD\",\"quantity\":1,\"price\":1500},{\"product\":\"$MOUSE\",\"quantity\":2,\"price\":40}]}' | python3 -c \"import sys,json; d=json.load(sys.stdin); assert len(d['lines'])==2 and d['_version']==2, d\""
check "DELETE a draft document works and it is gone after" \
  bash -c "curl -sf -X DELETE $BASE/api/sales_invoice/$VSALE | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['deleted'] is True, d\" && test \"\$(curl -s -o /dev/null -w '%{http_code}' $BASE/api/sales_invoice/$VSALE)\" = 404"
check "DELETE a posted document is 400" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X DELETE $BASE/api/goods_receipt/$DOC3)\" = 400"
check "DELETE a catalog row works" \
  bash -c "curl -sf -X DELETE $BASE/api/products/$VPROD | python3 -c \"import sys,json; assert json.load(sys.stdin)['deleted'] is True\" && test \"\$(curl -s -o /dev/null -w '%{http_code}' $BASE/api/products/$VPROD)\" = 404"
check "audit log: the product has create + update entries with the right diff" \
  bash -c "curl -sf $BASE/api/audit/products/$VPROD | python3 -c \"import sys,json; es=json.load(sys.stdin); assert len(es)==3, es; u=[e for e in es if e['action']=='update'][0]; c=[e for e in es if e['action']=='create'][0]; d=[e for e in es if e['action']=='delete'][0]; assert u['old_value']['name']=='Laptop' and u['new_value']['name']=='Laptop Pro' and u['new_value']['_version']==2, u; assert c['old_value'] is None and c['new_value']['name']=='Laptop' and c['username'] is None, c; assert d['new_value'] is None and d['old_value']['name']=='Laptop Pro', d\""
check "audit log: the deleted sale has one delete entry with its lines" \
  bash -c "curl -sf $BASE/api/audit/sales_invoice/$VSALE | python3 -c \"import sys,json; es=json.load(sys.stdin); ds=[e for e in es if e['action']=='delete']; assert len(ds)==1 and len(ds[0]['old_value']['lines'])==2 and ds[0]['new_value'] is None, es\""
check "PUT on a register is 400" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X PUT $BASE/api/stock/whatever -H 'Content-Type: application/json' -d '{\"_version\":1}')\" = 400"
check "PUT on a missing row is 404" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X PUT $BASE/api/products/00000000-0000-0000-0000-000000000000 -H 'Content-Type: application/json' -d '{\"_version\":1,\"name\":\"Ghost\"}')\" = 404"
# _version migrates onto a table created by v0.2.0 (no _version column).
rm -f /tmp/meta-erp-old.db
python3 -c "import sqlite3; c=sqlite3.connect('/tmp/meta-erp-old.db'); c.execute('CREATE TABLE catalog_products (id TEXT PRIMARY KEY, code TEXT, name TEXT, price REAL)'); c.execute(\"INSERT INTO catalog_products VALUES ('old-1', 'P-OLD', 'Old Product', 99)\"); c.commit()"
DATABASE_URL=sqlite:/tmp/meta-erp-old.db PORT=3008 ./target/debug/meta-erp > /tmp/old-test.log 2>&1 &
OLD_PID=$!
sleep 2
check "_version is added to a v0.2.0 table (auto-migration)" \
  bash -c "python3 -c \"import sqlite3; cols=[r[1] for r in sqlite3.connect('/tmp/meta-erp-old.db').execute('PRAGMA table_info(catalog_products)')]; assert '_version' in cols, cols\""
check "the old row reads back with _version 1" \
  bash -c "curl -sf http://localhost:3008/api/products/old-1 | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['_version']==1 and d['name']=='Old Product', d\""
kill $OLD_PID 2>/dev/null || true

echo "== step 8.4: transactional outbox + webhook worker =="
# A temp copy of the webhook-shop example: sales go to a local
# receiver (good URL), receipts go to a closed port (bad URL).
rm -f /tmp/webhook-received.jsonl
mkdir -p /tmp/hook-test && cp -r examples/webhook-shop/* /tmp/hook-test/
python3 -c "s=open('/tmp/hook-test/schema.yaml').read(); s=s.replace('https://example.com/hooks/sales','http://127.0.0.1:18080/hooks/sales'); s=s.replace('https://example.com/hooks/receipts','http://127.0.0.1:9/hooks/receipts'); open('/tmp/hook-test/schema.yaml','w').write(s)"
cat > /tmp/webhook-receiver.py <<'PYEOF'
from http.server import BaseHTTPRequestHandler, HTTPServer
class H(BaseHTTPRequestHandler):
    def do_POST(self):
        n = int(self.headers.get('Content-Length', 0))
        body = self.rfile.read(n).decode()
        with open('/tmp/webhook-received.jsonl', 'a') as f:
            f.write(body + '\n')
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b'ok')
    def log_message(self, *a):
        pass
HTTPServer(('127.0.0.1', 18080), H).serve_forever()
PYEOF
python3 /tmp/webhook-receiver.py > /tmp/receiver.log 2>&1 &
RECV_PID=$!
rm -f /tmp/hook-test.db
DATABASE_URL=sqlite:/tmp/hook-test.db PORT=3009 ./target/debug/meta-erp /tmp/hook-test/schema.yaml > /tmp/hook-test.log 2>&1 &
HOOK_PID=$!
sleep 2
HBASE=http://localhost:3009
HPROD=$(curl -sf -X POST $HBASE/api/products -H 'Content-Type: application/json' -d '{"code":"P-001","name":"Laptop","price":1200}' | jget "['id']")
HCLIENT=$(curl -sf -X POST $HBASE/api/clients -H 'Content-Type: application/json' -d '{"name":"ACME","phone":"+1"}' | jget "['id']")
HWH=$(curl -sf -X POST $HBASE/api/warehouses -H 'Content-Type: application/json' -d '{"name":"Main"}' | jget "['id']")
HREC=$(curl -sf -X POST $HBASE/api/goods_receipt -H 'Content-Type: application/json' -d "{\"warehouse\":\"$HWH\",\"supplier\":\"$HCLIENT\",\"lines\":[{\"product\":\"$HPROD\",\"quantity\":10,\"price\":1200}]}" | jget "['id']")
check "receipt post queues 1 outbox event (events=1)" \
  bash -c "curl -sf -X POST $HBASE/api/documents/goods_receipt/$HREC/post | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['events']==1, d\""
HSALE=$(curl -sf -X POST $HBASE/api/sales_invoice -H 'Content-Type: application/json' -d "{\"warehouse\":\"$HWH\",\"client\":\"$HCLIENT\",\"lines\":[{\"product\":\"$HPROD\",\"quantity\":1,\"price\":1500}]}" | jget "['id']")
check "sale post queues 1 outbox event (events=1)" \
  bash -c "curl -sf -X POST $HBASE/api/documents/sales_invoice/$HSALE/post | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['events']==1, d\""
check "GET /api/outbox lists 2 pending rows with the right topics" \
  bash -c "curl -sf $HBASE/api/outbox | python3 -c \"import sys,json; rows=json.load(sys.stdin); assert len(rows)==2 and {r['topic'] for r in rows}=={'goods_receipt.posted','sales_invoice.posted'} and all(r['status']=='pending' and r['attempts']==0 for r in rows), rows\""
sleep 7
check "worker delivers the sale event to the receiver (payload intact)" \
  bash -c "python3 -c \"import json; lines=[json.loads(l) for l in open('/tmp/webhook-received.jsonl')]; assert len(lines)==1 and lines[0]['document']=='sales_invoice' and lines[0]['total']==1500, lines\""
check "receipt event failed and is scheduled for retry (attempts=1, pending, last_error set)" \
  bash -c "curl -sf $HBASE/api/outbox | python3 -c \"import sys,json; rows={r['topic']: r for r in json.load(sys.stdin)}; s=rows['sales_invoice.posted']; f=rows['goods_receipt.posted']; assert s['status']=='sent' and f['status']=='pending' and f['attempts']==1 and f['next_attempt_at'] and f['last_error'], rows\""
HSALE2=$(curl -sf -X POST $HBASE/api/sales_invoice -H 'Content-Type: application/json' -d "{\"warehouse\":\"$HWH\",\"client\":\"$HCLIENT\",\"lines\":[{\"product\":\"$HPROD\",\"quantity\":1,\"price\":1500}]}" | jget "['id']")
curl -sf -X POST $HBASE/api/documents/sales_invoice/$HSALE2/post > /dev/null
check "manual POST /api/outbox/deliver sends the new event right away (failed row is not due yet)" \
  bash -c "curl -sf -X POST $HBASE/api/outbox/deliver | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d=={'delivered':1,'failed':0,'pending':1}, d\" && python3 -c \"import json; lines=[json.loads(l) for l in open('/tmp/webhook-received.jsonl')]; assert len(lines)==2, lines\""
kill $HOOK_PID $RECV_PID 2>/dev/null || true
# A schema without webhooks: emit_event is a no-op (events=0, empty outbox).
NOSALE=$(curl -sf -X POST $BASE/api/sales_invoice -H 'Content-Type: application/json' -d "{\"warehouse\":\"$WH\",\"client\":\"$CLIENT\",\"lines\":[{\"product\":\"$MOUSE\",\"quantity\":1,\"price\":40}]}" | jget "['id']")
check "main server (no webhooks): post queues 0 events" \
  bash -c "curl -sf -X POST $BASE/api/documents/sales_invoice/$NOSALE/post | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['events']==0, d\""
check "main server outbox is empty" \
  bash -c "curl -sf $BASE/api/outbox | python3 -c \"import sys,json; assert json.load(sys.stdin)==[]\""

echo "== step 9.1: exact decimal arithmetic + FIFO costing =="
PENNY=$(curl -sf -X POST $BASE/api/products -H 'Content-Type: application/json' -d '{"code":"P-0.1","name":"Penny","price":0.1}' | jget "['id']")
check "decimal: price 0.1 is stored and read back as a JSON number 0.1" \
  bash -c "curl -sf $BASE/api/products/$PENNY | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['price']==0.1 and isinstance(d['price'], float), d\""
PREC=$(curl -sf -X POST $BASE/api/goods_receipt -H 'Content-Type: application/json' -d "{\"warehouse\":\"$WH\",\"supplier\":\"$CLIENT\",\"lines\":[{\"product\":\"$PENNY\",\"quantity\":10,\"price\":0.1}]}" | jget "['id']")
check "decimal: receipt 10 x 0.1 posts with cogs=0, profit=0" \
  bash -c "curl -sf -X POST $BASE/api/documents/goods_receipt/$PREC/post | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['cogs']==0 and d['profit']==0, d\""
curl -sf $BASE/api/reports/trial-balance > /tmp/tb-before.json
PSALE=$(curl -sf -X POST $BASE/api/sales_invoice -H 'Content-Type: application/json' -d "{\"warehouse\":\"$WH\",\"client\":\"$CLIENT\",\"lines\":[{\"product\":\"$PENNY\",\"quantity\":3,\"price\":0.1}]}" | jget "['id']")
check "decimal exactness: sale 3 x 0.1 posts a ledger total of exactly 0.30 (not 0.30000000000000004)" \
  bash -c "curl -sf -X POST $BASE/api/documents/sales_invoice/$PSALE/post > /dev/null && curl -sf $BASE/api/reports/trial-balance > /tmp/tb-after.json && python3 -c \"import json; from decimal import Decimal; b={a['account']: a for a in json.load(open('/tmp/tb-before.json'))['accounts']}; a={a['account']: a for a in json.load(open('/tmp/tb-after.json'))['accounts']}; assert Decimal(str(a['1010']['debit']))-Decimal(str(b['1010']['debit']))==Decimal('0.3'), (a['1010'], b['1010']); assert Decimal(str(a['4010']['credit']))-Decimal(str(b['4010']['credit']))==Decimal('0.3'), (a['4010'], b['4010'])\""
check "FIFO: the 0.1 sale cost exactly 0.3 and made exactly 0 profit" \
  bash -c "curl -sf $BASE/api/reports/cogs | python3 -c \"import sys,json; d=json.load(sys.stdin); r=[x for x in d['rows'] if x['document_id']=='$PSALE']; assert len(r)==1 and r[0]['revenue']==0.3 and r[0]['cogs']==0.3 and r[0]['profit']==0, d\""
WIDGET=$(curl -sf -X POST $BASE/api/products -H 'Content-Type: application/json' -d '{"code":"P-W","name":"Widget","price":300}' | jget "['id']")
RECA=$(curl -sf -X POST $BASE/api/goods_receipt -H 'Content-Type: application/json' -d "{\"warehouse\":\"$WH\",\"supplier\":\"$CLIENT\",\"lines\":[{\"product\":\"$WIDGET\",\"quantity\":10,\"price\":100}]}" | jget "['id']")
RECB=$(curl -sf -X POST $BASE/api/goods_receipt -H 'Content-Type: application/json' -d "{\"warehouse\":\"$WH\",\"supplier\":\"$CLIENT\",\"lines\":[{\"product\":\"$WIDGET\",\"quantity\":10,\"price\":200}]}" | jget "['id']")
curl -sf -X POST $BASE/api/documents/goods_receipt/$RECA/post > /dev/null
curl -sf -X POST $BASE/api/documents/goods_receipt/$RECB/post > /dev/null
WSALE=$(curl -sf -X POST $BASE/api/sales_invoice -H 'Content-Type: application/json' -d "{\"warehouse\":\"$WH\",\"client\":\"$CLIENT\",\"lines\":[{\"product\":\"$WIDGET\",\"quantity\":15,\"price\":300}]}" | jget "['id']")
check "FIFO: sale of 15 (10 @ 100 + 5 @ 200) costs 2000, revenue 4500, profit 2500" \
  bash -c "curl -sf -X POST $BASE/api/documents/sales_invoice/$WSALE/post | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['cogs']==2000 and d['profit']==2500, d\""
check "FIFO: COGS report shows the sale with revenue/cogs/profit" \
  bash -c "curl -sf $BASE/api/reports/cogs | python3 -c \"import sys,json; d=json.load(sys.stdin); r=[x for x in d['rows'] if x['document_id']=='$WSALE']; assert len(r)==1 and r[0]['revenue']==4500 and r[0]['cogs']==2000 and r[0]['profit']==2500 and d['total_profit']>=2500, d\""
check "FIFO: unposting the sale restores 2 batches and removes its COGS row" \
  bash -c "curl -sf -X POST $BASE/api/documents/sales_invoice/$WSALE/unpost | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['restored_batches']==2 and d['removed_cogs']==1, d\" && curl -sf $BASE/api/reports/cogs | python3 -c \"import sys,json; d=json.load(sys.stdin); assert all(x['document_id']!='$WSALE' for x in d['rows']), d\""
check "FIFO: re-posting the sale computes the same COGS again (2000)" \
  bash -c "curl -sf -X POST $BASE/api/documents/sales_invoice/$WSALE/post | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['cogs']==2000 and d['profit']==2500, d\""
check "FIFO: unposting a receipt whose batches were consumed is refused (400)" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST $BASE/api/documents/goods_receipt/$RECB/unpost)\" = 400"
check "FIFO: after unposting the sale, the receipt unposts cleanly (1 batch removed)" \
  bash -c "curl -sf -X POST $BASE/api/documents/sales_invoice/$WSALE/unpost > /dev/null && curl -sf -X POST $BASE/api/documents/goods_receipt/$RECB/unpost | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['removed_batches']==1, d\""
check "FIFO: Widget stock is back to 10 (only the first batch remains)" \
  bash -c "curl -sf $BASE/api/reports/stock | python3 -c \"import sys,json; rows=json.load(sys.stdin); r=[x for x in rows if x['product_name']=='Widget']; assert len(r)==1 and r[0]['balance']==10, rows\""

echo "== step 9.2: time-travel (?as_of=) + chronological re-posting =="
rm -rf /tmp/repost-test /tmp/repost-test.db
mkdir -p /tmp/repost-test && cp schema.yaml /tmp/repost-test/schema.yaml && cp -r scripts /tmp/repost-test/scripts
DATABASE_URL=sqlite:/tmp/repost-test.db PORT=3010 ./target/debug/meta-erp /tmp/repost-test/schema.yaml > /tmp/repost-test.log 2>&1 &
RPID=$!
sleep 2
RB=http://localhost:3010
RPROD=$(curl -sf -X POST $RB/api/products -H 'Content-Type: application/json' -d '{"code":"P-R","name":"RepostWidget","price":300}' | jget "['id']")
RCLIENT=$(curl -sf -X POST $RB/api/clients -H 'Content-Type: application/json' -d '{"name":"Repost Corp"}' | jget "['id']")
RWH=$(curl -sf -X POST $RB/api/warehouses -H 'Content-Type: application/json' -d '{"name":"Main"}' | jget "['id']")
R1=$(curl -sf -X POST $RB/api/goods_receipt -H 'Content-Type: application/json' -d "{\"warehouse\":\"$RWH\",\"supplier\":\"$RCLIENT\",\"date\":\"2026-01-10T10:00:00Z\",\"lines\":[{\"product\":\"$RPROD\",\"quantity\":10,\"price\":100}]}" | jget "['id']")
curl -sf -X POST $RB/api/documents/goods_receipt/$R1/post > /dev/null
S1=$(curl -sf -X POST $RB/api/sales_invoice -H 'Content-Type: application/json' -d "{\"warehouse\":\"$RWH\",\"client\":\"$RCLIENT\",\"date\":\"2026-01-15T10:00:00Z\",\"lines\":[{\"product\":\"$RPROD\",\"quantity\":5,\"price\":300}]}" | jget "['id']")
curl -sf -X POST $RB/api/documents/sales_invoice/$S1/post > /dev/null
RDRAFT=$(curl -sf -X POST $RB/api/sales_invoice -H 'Content-Type: application/json' -d "{\"warehouse\":\"$RWH\",\"client\":\"$RCLIENT\",\"date\":\"2026-01-16T10:00:00Z\",\"lines\":[{\"product\":\"$RPROD\",\"quantity\":1,\"price\":300}]}" | jget "['id']")
check "repost-from: skipped drafts are reported with id and type" \
  bash -c "curl -sf -X POST '$RB/api/system/repost-from?date=2026-01-01' | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['reposted']==2 and d['skipped_drafts_count']==1, d; assert any(x['document']=='sales_invoice' and x['id']=='$RDRAFT' for x in d['skipped_drafts']), d\""
check "as_of: stock on 2026-01-12 shows only the first receipt (10)" \
  bash -c "curl -sf '$RB/api/reports/stock?as_of=2026-01-12' | python3 -c \"import sys,json; rows=json.load(sys.stdin); assert len(rows)==1 and rows[0]['balance']==10, rows\""
check "as_of: stock on 2026-01-20 shows 5 (after the sale)" \
  bash -c "curl -sf '$RB/api/reports/stock?as_of=2026-01-20' | python3 -c \"import sys,json; rows=json.load(sys.stdin); assert len(rows)==1 and rows[0]['balance']==5, rows\""
check "as_of: trial balance on 2026-01-12 shows Inventory 1000 and no revenue yet" \
  bash -c "curl -sf '$RB/api/reports/trial-balance?as_of=2026-01-12' | python3 -c \"import sys,json; d=json.load(sys.stdin); a={x['account']: x for x in d['accounts']}; assert a['2910']['debit']==1000 and a['4010']['credit']==0, d\""
check "as_of: a bad timestamp is rejected (400)" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' '$RB/api/reports/stock?as_of=not-a-date')\" = 400"
# The business rule changes: a 10% trade discount on every sale's revenue.
sed -i 's|post_entry("1010", "4010", total_base,|post_entry("1010", "4010", total_base * dec(0.9),|' /tmp/repost-test/scripts/sales_invoice.rhai
check "repost-from: 2 documents recomputed with the new rule" \
  bash -c "curl -sf -X POST '$RB/api/system/repost-from?date=2026-01-01' | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['reposted']==2, d\""
check "repost-from: revenue is now 1350 (10% discount applied on re-post)" \
  bash -c "curl -sf $RB/api/reports/trial-balance | python3 -c \"import sys,json; d=json.load(sys.stdin); a={x['account']: x for x in d['accounts']}; assert a['4010']['credit']==1350 and a['1010']['debit']==1350, d\""
check "repost-from: COGS is unchanged at 500 (FIFO unaffected by the rule change)" \
  bash -c "curl -sf $RB/api/reports/cogs | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['total_cogs']==500 and d['total_revenue']==1500, d\""
check "repost-from: a future date recomputes nothing" \
  bash -c "curl -sf -X POST '$RB/api/system/repost-from?date=2027-01-01' | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['reposted']==0, d\""
check "repost-from: missing ?date= is rejected (400)" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST $RB/api/system/repost-from)\" = 400"
kill $RPID 2>/dev/null || true

echo "== step 9.3: hash-chained ledger (tamper-proof audit) =="
cat > /tmp/tamper.py <<'PYEOF'
import sqlite3, sys
db = sqlite3.connect('data.db')
mode = sys.argv[1]
if mode == 'ledger-tamper':
    row = db.execute("SELECT id, debit FROM register_general_ledger ORDER BY rowid ASC LIMIT 1").fetchone()
    open('/tmp/ledger-orig.txt', 'w').write(f"{row[0]}\n{row[1]}")
    db.execute("UPDATE register_general_ledger SET debit = 999999 WHERE id = ?", (row[0],))
    db.commit()
    print(row[0])
elif mode == 'ledger-restore':
    rid, orig = open('/tmp/ledger-orig.txt').read().split("\n", 1)
    db.execute("UPDATE register_general_ledger SET debit = ? WHERE id = ?", (float(orig), rid))
    db.commit()
elif mode == 'audit-tamper':
    row = db.execute("SELECT id, new_value FROM _audit_log WHERE new_value IS NOT NULL ORDER BY rowid ASC LIMIT 1").fetchone()
    open('/tmp/audit-orig.txt', 'w').write(f"{row[0]}\n{row[1]}")
    db.execute("UPDATE _audit_log SET new_value = '{\"tampered\":true}' WHERE id = ?", (row[0],))
    db.commit()
    print(row[0])
elif mode == 'audit-restore':
    rid, orig = open('/tmp/audit-orig.txt').read().split("\n", 1)
    db.execute("UPDATE _audit_log SET new_value = ? WHERE id = ?", (orig, rid))
    db.commit()
PYEOF
check "integrity: the hash chain verifies (ok, rows checked, nothing broken, no legacy rows)" \
  bash -c "curl -sf $BASE/api/system/verify-integrity | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['ok'] is True and d['checked']>0 and d['broken']==[] and d['legacy']==0, d\""
LEDGER_ID=$(python3 /tmp/tamper.py ledger-tamper)
check "integrity: a tampered ledger row is detected and named (row_hash mismatch)" \
  bash -c "curl -sf $BASE/api/system/verify-integrity | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['ok'] is False and any(b['table']=='register_general_ledger' and b['id']=='$LEDGER_ID' and b['reason']=='row_hash mismatch' for b in d['broken']), d\""
python3 /tmp/tamper.py ledger-restore
check "integrity: restoring the ledger row makes the chain verify again" \
  bash -c "curl -sf $BASE/api/system/verify-integrity | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['ok'] is True and d['broken']==[], d\""
AUDIT_ID=$(python3 /tmp/tamper.py audit-tamper)
check "integrity: a tampered audit row is detected and named" \
  bash -c "curl -sf $BASE/api/system/verify-integrity | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['ok'] is False and any(b['table']=='_audit_log' and b['id']=='$AUDIT_ID' for b in d['broken']), d\""
python3 /tmp/tamper.py audit-restore
check "integrity: restoring the audit row makes the chain verify again" \
  bash -c "curl -sf $BASE/api/system/verify-integrity | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['ok'] is True and d['broken']==[], d\""

echo "== step 9.4: declarative report engine =="
check "reports: sales_by_product groups the Penny sale (3 units @ 0.1 avg)" \
  bash -c "curl -sf $BASE/api/reports/custom/sales_by_product | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['columns']==['product','m_0','m_1'], d; r=[x for x in d['rows'] if x['product']=='$PENNY']; assert len(r)==1 and r[0]['m_0']==3 and r[0]['m_1']==0.1, d\""
check "reports: stock_by_warehouse total matches the stock report for Main" \
  bash -c "python3 - <<'PYEOF'
import json, urllib.request
stock = json.load(urllib.request.urlopen('$BASE/api/reports/stock'))
rep = json.load(urllib.request.urlopen('$BASE/api/reports/custom/stock_by_warehouse'))
total = sum(x['balance'] for x in stock if x['warehouse'] == '$WH')
row = [x for x in rep['rows'] if x['warehouse'] == '$WH']
assert len(row) == 1 and row[0]['m_0'] == total, (rep, total)
PYEOF"
check "reports: an unknown report is 404" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' $BASE/api/reports/custom/no_such_report)\" = 404"
check "reports: the UI page renders the report table" \
  bash -c "curl -sf $BASE/ui/reports/custom/sales_by_product | grep -q 'Sales by Product' && curl -sf $BASE/ui/reports/custom/sales_by_product | grep -q '<table'"
check "reports: the menu lists the custom reports" \
  bash -c "curl -sf $BASE/ui/menu | grep -q 'Sales by Product'"

echo "== step 9.5: WASM plugin runtime (wasmi) =="
rm -rf /tmp/plugin-test /tmp/plugin-test.db
mkdir -p /tmp/plugin-test/plugins && cp schema.yaml /tmp/plugin-test/schema.yaml && cp -r scripts /tmp/plugin-test/scripts
cp examples/wasm-plugin/allow-all.wasm examples/wasm-plugin/reject-expensive.wasm /tmp/plugin-test/plugins/
DATABASE_URL=sqlite:/tmp/plugin-test.db PORT=3011 ./target/debug/meta-erp /tmp/plugin-test/schema.yaml > /tmp/plugin-test.log 2>&1 &
PLUGIN_PID=$!
sleep 2
PB=http://localhost:3011
PPROD=$(curl -sf -X POST $PB/api/products -H 'Content-Type: application/json' -d '{"code":"P-PL","name":"PluginWidget","price":300}' | jget "['id']")
PCLIENT=$(curl -sf -X POST $PB/api/clients -H 'Content-Type: application/json' -d '{"name":"Plugin Corp"}' | jget "['id']")
PWH=$(curl -sf -X POST $PB/api/warehouses -H 'Content-Type: application/json' -d '{"name":"Main"}' | jget "['id']")
PREC=$(curl -sf -X POST $PB/api/goods_receipt -H 'Content-Type: application/json' -d "{\"warehouse\":\"$PWH\",\"supplier\":\"$PCLIENT\",\"lines\":[{\"product\":\"$PPROD\",\"quantity\":10,\"price\":50}]}" | jget "['id']")
check "plugins: a 500-total receipt posts (both plugins ran, note collected)" \
  bash -c "curl -sf -X POST $PB/api/documents/goods_receipt/$PREC/post | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['plugins']==2 and any('reject-expensive: total within limit' in n for n in d['plugin_notes']), d\""
PBIG=$(curl -sf -X POST $PB/api/sales_invoice -H 'Content-Type: application/json' -d "{\"warehouse\":\"$PWH\",\"client\":\"$PCLIENT\",\"lines\":[{\"product\":\"$PPROD\",\"quantity\":5,\"price\":300}]}" | jget "['id']")
check "plugins: a 1500-total sale is rejected by reject-expensive (400)" \
  bash -c "curl -s -X POST $PB/api/documents/sales_invoice/$PBIG/post | grep -q 'total exceeds 1000'"
check "plugins: the rejected sale stayed a draft and stock is untouched (10)" \
  bash -c "curl -sf $PB/api/sales_invoice/$PBIG | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['posted']==0, d\" && curl -sf $PB/api/reports/stock | python3 -c \"import sys,json; rows=json.load(sys.stdin); assert len(rows)==1 and rows[0]['balance']==10, rows\""
PSMALL=$(curl -sf -X POST $PB/api/sales_invoice -H 'Content-Type: application/json' -d "{\"warehouse\":\"$PWH\",\"client\":\"$PCLIENT\",\"lines\":[{\"product\":\"$PPROD\",\"quantity\":5,\"price\":100}]}" | jget "['id']")
check "plugins: a 500-total sale posts fine" \
  bash -c "curl -sf -X POST $PB/api/documents/sales_invoice/$PSMALL/post | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['posted'] is True and d['plugins']==2, d\""
kill $PLUGIN_PID 2>/dev/null || true
# A broken plugin must fail startup loudly, not silently not run.
rm -rf /tmp/plugin-bad && mkdir -p /tmp/plugin-bad/plugins && cp schema.yaml /tmp/plugin-bad/schema.yaml && cp -r scripts /tmp/plugin-bad/scripts
echo "this is not wasm" > /tmp/plugin-bad/plugins/bad.wasm
check "plugins: a corrupt .wasm fails startup (exit 1, 'failed to compile' in the log)" \
  bash -c "DATABASE_URL=sqlite:/tmp/plugin-bad.db PORT=3012 timeout 5 ./target/debug/meta-erp /tmp/plugin-bad/schema.yaml > /tmp/plugin-bad.log 2>&1; test \$? = 1 && grep -q 'failed to compile' /tmp/plugin-bad.log"

echo "== step 7.3: auth + RBAC (rbac-shop example) =="
rm -f /tmp/meta-erp-rbac.db
DATABASE_URL=sqlite:/tmp/meta-erp-rbac.db PORT=3004 ./target/debug/meta-erp --seed examples/rbac-shop/schema.yaml > /tmp/rbac-test.log 2>&1 &
RBAC_PID=$!
sleep 3
RBASE=http://localhost:3004
check "unauthenticated GET /api/products is 401" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' $RBASE/api/products)\" = 401"
check "unauthenticated GET / redirects to /login" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' $RBASE/)\" = 303"
check "wrong password is 401" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST $RBASE/api/login -H 'Content-Type: application/json' -d '{\"username\":\"admin\",\"password\":\"nope\"}')\" = 401"
# v1.0, block 2 (security): the freshly created admin must change the
# password at first login — login returns a LIMITED token, which can
# only change the password; the old password then stops working.
check "fresh admin login returns must_change_password + limited token" \
  bash -c "curl -s -X POST $RBASE/api/login -H 'Content-Type: application/json' -d '{\"username\":\"admin\",\"password\":\"admin\"}' | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d.get('must_change_password') is True and len(d['token'])==36, d\""
ADMIN_LIM_TOK=$(curl -s -X POST $RBASE/api/login -H 'Content-Type: application/json' -d '{"username":"admin","password":"admin"}' | jget "['token']")
check "limited token cannot list products (401 password change required)" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -H \"Authorization: Bearer $ADMIN_LIM_TOK\" $RBASE/api/products)\" = 401"
check "limited token cannot open the dashboard page (401)" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -H \"Authorization: Bearer $ADMIN_LIM_TOK\" $RBASE/ui/menu)\" = 401"
check "limited token changes the admin password" \
  bash -c "curl -sf -X POST -H \"Authorization: Bearer $ADMIN_LIM_TOK\" -H 'Content-Type: application/json' -d '{\"old_password\":\"admin\",\"new_password\":\"admin-2026!\"}' $RBASE/api/change-password | python3 -c \"import sys,json; assert json.load(sys.stdin)=={'ok': True}\""
check "limited token is dead after the password change (401)" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -H \"Authorization: Bearer $ADMIN_LIM_TOK\" $RBASE/api/products)\" = 401"
check "old admin password no longer works" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST $RBASE/api/login -H 'Content-Type: application/json' -d '{\"username\":\"admin\",\"password\":\"admin\"}')\" = 401"
ADMIN_TOK=$(curl -sf -X POST $RBASE/api/login -H 'Content-Type: application/json' -d '{"username":"admin","password":"admin-2026!"}' | jget "['token']")
CASH_TOK=$(curl -sf -X POST $RBASE/api/login -H 'Content-Type: application/json' -d '{"username":"cashier","password":"cashier"}' | jget "['token']")
check "admin login returns a token with role admin" \
  bash -c "curl -sf -X POST $RBASE/api/login -H 'Content-Type: application/json' -d '{\"username\":\"admin\",\"password\":\"admin-2026!\"}' | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['role']=='admin' and len(d['token'])==36, d\""
check "admin reads 6 products (seeded)" \
  bash -c "curl -sf -H \"Authorization: Bearer $ADMIN_TOK\" $RBASE/api/products | python3 -c \"import sys,json; assert len(json.load(sys.stdin))==6\""
check "cashier product list has no cost_price (FLS)" \
  bash -c "curl -sf -H \"Authorization: Bearer $CASH_TOK\" $RBASE/api/products | python3 -c \"import sys,json; rows=json.load(sys.stdin); assert rows and all('cost_price' not in r for r in rows), rows\""
check "admin product list has cost_price (FLS)" \
  bash -c "curl -sf -H \"Authorization: Bearer $ADMIN_TOK\" $RBASE/api/products | python3 -c \"import sys,json; rows=json.load(sys.stdin); assert rows and all('cost_price' in r for r in rows), rows\""
check "cashier reads products (200)" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -H \"Authorization: Bearer $CASH_TOK\" $RBASE/api/products)\" = 200"
check "cashier GET goods_receipt is 403" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -H \"Authorization: Bearer $CASH_TOK\" $RBASE/api/goods_receipt)\" = 403"
check "cashier POST goods_receipt is 403" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST -H \"Authorization: Bearer $CASH_TOK\" -H 'Content-Type: application/json' -d '{}' $RBASE/api/goods_receipt)\" = 403"
check "cashier GET stock report is 403" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -H \"Authorization: Bearer $CASH_TOK\" $RBASE/api/reports/stock)\" = 403"
check "cashier GET /api/jobs is 403" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -H \"Authorization: Bearer $CASH_TOK\" $RBASE/api/jobs)\" = 403"
RPROD=$(curl -sf -H "Authorization: Bearer $ADMIN_TOK" $RBASE/api/products | jget "[0]['id']")
RWH=$(curl -sf -H "Authorization: Bearer $ADMIN_TOK" $RBASE/api/warehouses | jget "[0]['id']")
RCLIENT=$(curl -sf -H "Authorization: Bearer $ADMIN_TOK" $RBASE/api/clients | jget "[1]['id']")
check "admin reads one product with cost_price by id (FLS)" \
  bash -c "curl -sf -H \"Authorization: Bearer $ADMIN_TOK\" $RBASE/api/products/$RPROD | python3 -c \"import sys,json; assert 'cost_price' in json.load(sys.stdin)\""
check "cashier reads one product by id without cost_price (FLS)" \
  bash -c "curl -sf -H \"Authorization: Bearer $CASH_TOK\" $RBASE/api/products/$RPROD | python3 -c \"import sys,json; assert 'cost_price' not in json.load(sys.stdin)\""
RINV=$(curl -sf -H "Authorization: Bearer $CASH_TOK" -H 'Content-Type: application/json' -d "{\"warehouse\":\"$RWH\",\"client\":\"$RCLIENT\",\"lines\":[{\"product\":\"$RPROD\",\"quantity\":1,\"price\":1500}]}" $RBASE/api/sales_invoice | jget "['id']")
check "cashier creates a sales invoice (201)" \
  bash -c "test -n '$RINV'"
check "cashier posts the sales invoice" \
  bash -c "curl -sf -X POST -H \"Authorization: Bearer $CASH_TOK\" $RBASE/api/documents/sales_invoice/$RINV/post | python3 -c \"import sys,json; assert json.load(sys.stdin)['posted'] is True\""
# v1.0, block 2 (RLS): admin creates one HQ invoice and one Branch-1
# invoice; the cashier (organization Branch-1) lists only Branch-1.
# The cashier's own invoice (RINV, created above with no organization
# -> NULL) is correctly invisible to the cashier too: NULL != 'Branch-1'.
HQ_INV=$(curl -sf -H "Authorization: Bearer $ADMIN_TOK" -H 'Content-Type: application/json' -d "{\"warehouse\":\"$RWH\",\"client\":\"$RCLIENT\",\"organization\":\"HQ\",\"lines\":[{\"product\":\"$RPROD\",\"quantity\":1,\"price\":1500}]}" $RBASE/api/sales_invoice | jget "['id']")
B1_INV=$(curl -sf -H "Authorization: Bearer $ADMIN_TOK" -H 'Content-Type: application/json' -d "{\"warehouse\":\"$RWH\",\"client\":\"$RCLIENT\",\"organization\":\"Branch-1\",\"lines\":[{\"product\":\"$RPROD\",\"quantity\":1,\"price\":1500}]}" $RBASE/api/sales_invoice | jget "['id']")
check "cashier sales_invoice list excludes HQ invoice, includes Branch-1" \
  bash -c "curl -sf -H \"Authorization: Bearer $CASH_TOK\" $RBASE/api/sales_invoice | python3 -c \"import sys,json; ids={r['id'] for r in json.load(sys.stdin)}; assert '$B1_INV' in ids and '$HQ_INV' not in ids and '$RINV' not in ids, ids\""
check "admin sales_invoice list sees both invoices" \
  bash -c "curl -sf -H \"Authorization: Bearer $ADMIN_TOK\" $RBASE/api/sales_invoice | python3 -c \"import sys,json; ids={r['id'] for r in json.load(sys.stdin)}; assert '$B1_INV' in ids and '$HQ_INV' in ids, ids\""
check "cashier get-by-id of the HQ invoice is 404 (RLS)" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -H \"Authorization: Bearer $CASH_TOK\" $RBASE/api/sales_invoice/$HQ_INV)\" = 404"
check "cashier get-by-id of the Branch-1 invoice works (RLS)" \
  bash -c "curl -sf -H \"Authorization: Bearer $CASH_TOK\" $RBASE/api/sales_invoice/$B1_INV | python3 -c \"import sys,json; assert json.load(sys.stdin)['id']=='$B1_INV'\""
check "cashier cannot create a document for Branch-2 (write RLS, 403)" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST -H \"Authorization: Bearer $CASH_TOK\" -H 'Content-Type: application/json' -d '{\"warehouse\":\"$RWH\",\"client\":\"$RCLIENT\",\"organization\":\"Branch-2\",\"lines\":[{\"product\":\"$RPROD\",\"quantity\":1,\"price\":1500}]}' $RBASE/api/sales_invoice)\" = 403"
check "cashier cannot run system/audit/outbox/bank-client/reports (403, not 500)" \
  bash -c "for url in '$RBASE/api/system/anomalies' '$RBASE/api/audit/sales_invoice/$B1_INV' '$RBASE/api/outbox' '$RBASE/api/payments/bank-client' '$RBASE/api/reports/trial-balance'; do code=\$(curl -s -o /dev/null -w '%{http_code}' -H \"Authorization: Bearer $CASH_TOK\" \"\$url\"); test \"\$code\" = 403 || { echo \"\$url -> \$code\"; exit 1; }; done; test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST -H \"Authorization: Bearer $CASH_TOK\" '$RBASE/api/system/repost-from?date=2026-01-01')\" = 403"
ADMIN_COOKIE=$(curl -s -i -X POST $RBASE/login --data-urlencode "username=admin" --data-urlencode "password=admin-2026!" | grep -i '^set-cookie:' | sed 's/^[^:]*: //i; s/;.*//' | tr -d '\r')
CASH_COOKIE=$(curl -s -i -X POST $RBASE/login --data-urlencode "username=cashier" --data-urlencode "password=cashier" | grep -i '^set-cookie:' | sed 's/^[^:]*: //i; s/;.*//' | tr -d '\r')
check "cashier UI product table hides the cost_price column (FLS)" \
  bash -c "! curl -sf -H \"Cookie: $CASH_COOKIE\" $RBASE/ui/products | grep -q '<th>cost_price</th>'"
check "admin UI product table shows the cost_price column (FLS)" \
  bash -c "curl -sf -H \"Cookie: $ADMIN_COOKIE\" $RBASE/ui/products | grep -q '<th>cost_price</th>'"
check "GET /ui/change-password renders the form (localized)" \
  bash -c "curl -sf -H \"Authorization: Bearer $ADMIN_TOK\" $RBASE/ui/change-password | grep -qF \"\$(locale_text uz-latn auth.change_password_heading)\""
check "cashier products CSV export has no cost_price column (FLS)" \
  bash -c "curl -sf -H \"Authorization: Bearer $CASH_TOK\" $RBASE/api/products/export.csv | head -1 | grep -qv cost_price"
check "admin products CSV export has the cost_price column (FLS)" \
  bash -c "curl -sf -H \"Authorization: Bearer $ADMIN_TOK\" $RBASE/api/products/export.csv | head -1 | grep -q cost_price"
check "cookie login works: admin opens /ui/jobs" \
  bash -c "curl -sf -H \"Cookie: $ADMIN_COOKIE\" $RBASE/ui/jobs | grep -q 'low_stock_check'"
check "cashier menu shows Products but hides Goods Receipt" \
  bash -c "curl -sf -H \"Cookie: $CASH_COOKIE\" $RBASE/ui/menu | grep -q Products && ! curl -sf -H \"Cookie: $CASH_COOKIE\" $RBASE/ui/menu | grep -q 'Goods Receipt'"
check "cashier GET /ui/goods_receipt is 403" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -H \"Cookie: $CASH_COOKIE\" $RBASE/ui/goods_receipt)\" = 403"
check "unauthenticated GET /ui/menu is 401" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' $RBASE/ui/menu)\" = 401"
check "v1.0: cashier cannot use the configurator (403, admin-only)" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST -H \"Authorization: Bearer $CASH_TOK\" -H 'Content-Type: application/json' -d '{\"name\":\"nope\",\"label\":\"Nope\",\"fields\":[]}' $RBASE/api/configurator/catalog)\" = 403"
check "v1.0: admin reads the configurator schema" \
  bash -c "curl -sf -H \"Authorization: Bearer $ADMIN_TOK\" $RBASE/api/configurator/schema | python3 -c \"import sys,json; d=json.load(sys.stdin); assert 'yaml' in d and d['schema']['catalogs'], d\""
check "GET /login shows the login page" \
  bash -c "curl -sf $RBASE/login | grep -q 'action=\"/login\"' && curl -sf $RBASE/login | grep -q 'name=\"password\"'"

echo "== step 7.4: scheduled jobs =="
check "admin GET /api/jobs lists backup + low_stock_check" \
  bash -c "curl -sf -H \"Authorization: Bearer $ADMIN_TOK\" $RBASE/api/jobs | python3 -c \"import sys,json; jobs={j['name']: j for j in json.load(sys.stdin)}; assert set(jobs)=={'backup','low_stock_check'} and jobs['low_stock_check']['interval_seconds']==5, jobs\""
sleep 4
check "scheduled low_stock_check ran on its own (5s interval)" \
  bash -c "curl -sf -H \"Authorization: Bearer $ADMIN_TOK\" $RBASE/api/jobs | python3 -c \"import sys,json; jobs={j['name']: j for j in json.load(sys.stdin)}; r=jobs['low_stock_check']['last_run']; assert r and r['status']=='ok' and 'checked 6 items' in r['output'], r\""
check "manual backup trigger writes a backup file" \
  bash -c "curl -sf -X POST -H \"Authorization: Bearer $ADMIN_TOK\" $RBASE/api/jobs/backup/run | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['status']=='ok' and 'backup written to' in d['output'], d\" && ls backups/meta-erp-rbac-*.db > /dev/null"
check "backup file is a valid SQLite DB with the demo data" \
  bash -c "python3 -c \"import sqlite3,glob; f=sorted(glob.glob('backups/meta-erp-rbac-*.db'))[-1]; con=sqlite3.connect(f); assert con.execute('SELECT COUNT(*) FROM catalog_products').fetchone()[0]==6; assert con.execute(\\\"SELECT COUNT(*) FROM _users\\\").fetchone()[0]==2\""
check "cashier cannot trigger a backup (403)" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST -H \"Authorization: Bearer $CASH_TOK\" $RBASE/api/jobs/backup/run)\" = 403"
# Sell 3 more laptops (8 - 1 - 3 = 4, below the threshold of 5).
RINV2=$(curl -sf -H "Authorization: Bearer $ADMIN_TOK" -H 'Content-Type: application/json' -d "{\"warehouse\":\"$RWH\",\"client\":\"$RCLIENT\",\"lines\":[{\"product\":\"$RPROD\",\"quantity\":3,\"price\":1500}]}" $RBASE/api/sales_invoice | jget "['id']")
curl -sf -X POST -H "Authorization: Bearer $ADMIN_TOK" $RBASE/api/documents/sales_invoice/$RINV2/post > /dev/null
check "manual low_stock_check reports LOW Laptop (4 left)" \
  bash -c "curl -sf -X POST -H \"Authorization: Bearer $ADMIN_TOK\" $RBASE/api/jobs/low_stock_check/run | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['status']=='ok' and 'LOW: Laptop' in d['output'] and '1 low' in d['output'], d\""
check "UI Jobs page shows the run history" \
  bash -c "curl -sf -H \"Cookie: $ADMIN_COOKIE\" $RBASE/ui/jobs | grep -qF \"\$(locale_text uz-latn jobs.run_history)\" && curl -sf -H \"Cookie: $ADMIN_COOKIE\" $RBASE/ui/jobs | grep -q 'LOW: Laptop'"
check "main server Jobs page lists backup + low_stock_check (open mode)" \
  bash -c "curl -sf $BASE/ui/jobs | grep -q backup && curl -sf $BASE/ui/jobs | grep -q low_stock_check"
# v1.0, block 2 (security): change-password guards + admin reset.
check "change with wrong current password is 401" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST -H \"Authorization: Bearer $ADMIN_TOK\" -H 'Content-Type: application/json' -d '{\"old_password\":\"nope\",\"new_password\":\"admin-2026!\"}' $RBASE/api/change-password)\" = 401"
check "too-short new password is rejected (400)" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST -H \"Authorization: Bearer $ADMIN_TOK\" -H 'Content-Type: application/json' -d '{\"old_password\":\"admin-2026!\",\"new_password\":\"short\"}' $RBASE/api/change-password)\" = 400"
check "cashier cannot reset a password (403)" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST -H \"Authorization: Bearer $CASH_TOK\" -H 'Content-Type: application/json' -d '{\"new_password\":\"cashier-2026!\"}' $RBASE/api/users/admin/reset-password)\" = 403"
check "admin resets the cashier password" \
  bash -c "curl -sf -X POST -H \"Authorization: Bearer $ADMIN_TOK\" -H 'Content-Type: application/json' -d '{\"new_password\":\"cashier-2026!\"}' $RBASE/api/users/cashier/reset-password | python3 -c \"import sys,json; assert json.load(sys.stdin)=={'ok': True}\""
check "reset cashier login returns must_change_password" \
  bash -c "curl -s -X POST $RBASE/api/login -H 'Content-Type: application/json' -d '{\"username\":\"cashier\",\"password\":\"cashier-2026!\"}' | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d.get('must_change_password') is True, d\""
# The cashier changes the reset password to a fresh one of their own
# (min 8 chars — the original "cashier" is 7 chars and cannot be
# restored through the change endpoint, which enforces the minimum).
# Nothing after this block needs the literal "cashier" password: the
# RBAC server is killed right after, so leaving the cashier on a
# fresh password is fine.
CASH_LIM_TOK=$(curl -s -X POST $RBASE/api/login -H 'Content-Type: application/json' -d '{"username":"cashier","password":"cashier-2026!"}' | jget "['token']")
curl -sf -X POST -H "Authorization: Bearer $CASH_LIM_TOK" -H 'Content-Type: application/json' -d '{"old_password":"cashier-2026!","new_password":"cashier-2027!"}' $RBASE/api/change-password > /dev/null
CASH_TOK=$(curl -sf -X POST $RBASE/api/login -H 'Content-Type: application/json' -d '{"username":"cashier","password":"cashier-2027!"}' | jget "['token']")
check "cashier is back to a working login" \
  bash -c "test -n '$CASH_TOK'"
# v1.0, block 2 (TOTP): setup -> verify -> login without code (401
# totp_required) -> login with code (200) -> disable -> plain login
# works again. Computed with hashlib/hmac in Python (RFC 6238,
# 30 s steps, 6 digits, ±1 step window, like the server).
cat > /tmp/totp_check.py <<'PYEOF'
#!/usr/bin/env python3
import base64
import hashlib
import hmac
import json
import struct
import sys
import time
import urllib.request

BASE, TOKEN, PASSWORD = sys.argv[1], sys.argv[2], sys.argv[3]


def call(method, path, token=None, body=None):
    req = urllib.request.Request(
        BASE + path,
        method=method,
        data=json.dumps(body).encode() if body is not None else None,
        headers={"Content-Type": "application/json", **(
            {"Authorization": f"Bearer {token}"} if token else {})},
    )
    try:
        with urllib.request.urlopen(req) as r:
            return r.status, json.loads(r.read() or b"{}")
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read() or b"{}")


def totp_codes(secret_b32):
    key = base64.b32decode(secret_b32)
    now = int(time.time())
    codes = []
    for offset in (-30, 0, 30):
        counter = (now + offset) // 30
        digest = hmac.new(key, struct.pack(">Q", counter), hashlib.sha1).digest()
        off = digest[-1] & 0x0F
        code = (struct.unpack(">I", digest[off:off + 4])[0] & 0x7FFFFFFF) % 1_000_000
        codes.append(f"{code:06d}")
    return codes


status, setup = call("POST", "/api/2fa/setup", TOKEN)
assert status == 200 and setup["secret"], (status, setup)
assert setup["otpauth_url"].startswith("otpauth://totp/meta-erp:admin?secret="), setup
code = totp_codes(setup["secret"])[1]
status, verify = call("POST", "/api/2fa/verify", TOKEN, {"code": "000000"})
assert status == 401, (status, verify)
status, verify = call("POST", "/api/2fa/verify", TOKEN, {"code": code})
assert status == 200 and verify == {"ok": True}, (status, verify)
status, no_code = call("POST", "/api/login", None,
                       {"username": "admin", "password": PASSWORD})
assert status == 401 and no_code.get("totp_required") is True, (status, no_code)
status, with_code = call("POST", "/api/login", None,
                         {"username": "admin", "password": PASSWORD, "totp_code": code})
assert status == 200 and with_code["role"] == "admin", (status, with_code)
status, disable = call("POST", "/api/2fa/disable", TOKEN, {"password": PASSWORD})
assert status == 200 and disable == {"ok": True}, (status, disable)
status, plain = call("POST", "/api/login", None,
                     {"username": "admin", "password": PASSWORD})
assert status == 200 and "token" in plain, (status, plain)
print("TOTP flow OK")
PYEOF
check "TOTP setup -> verify -> login gate -> disable (Python snippet)" \
  bash -c "python3 /tmp/totp_check.py $RBASE $ADMIN_TOK 'admin-2026!'"
kill $RBAC_PID 2>/dev/null || true
rm -rf backups


echo "== step 10: modern UI (sidebar, charts, print, CSV) =="
check "shell loads local CSS + vendored htmx, no CDN" \
  bash -c "curl -sf $BASE/ | grep -q '/static/app.css' && curl -sf $BASE/ | grep -q '/static/vendor/htmx.min.js' && ! curl -sf $BASE/ | grep -q 'cdn.tailwindcss.com' && ! curl -sf $BASE/ | grep -q 'unpkg.com'"
check "app.css serves the strict palette (white + #2563EB accent)" \
  bash -c "curl -sf $BASE/static/app.css | grep -q -- '--accent: #2563eb' && curl -sf $BASE/static/app.css | grep -q -- '--bg: #ffffff'"
check "vendored uPlot JS + CSS serve offline" \
  bash -c "curl -sf $BASE/static/vendor/uplot.min.js | grep -q 'uPlot' && curl -sf $BASE/static/vendor/uplot.min.css | grep -q '.uplot'"
check "sidebar groups + SVG icons, zero emoji" \
  bash -c "curl -sf $BASE/ui/menu | grep -q 'ui/system/verify' && curl -sf $BASE/ui/menu | grep -q 'stroke-width=\"1.5\"' && ! curl -sf $BASE/ui/menu | grep -q '📊' && ! curl -sf $BASE/ui/menu | grep -q '🚀'"
check "command palette: overlay + Ctrl+K + command list" \
  bash -c "curl -sf $BASE/ | grep -q 'palette-overlay' && curl -sf $BASE/ | grep -qF \"\$(locale_text uz-latn shell.search_title)\" && curl -sf $BASE/ui/menu | grep -q 'META_COMMANDS' && curl -sf $BASE/ui/menu | grep -qF \"\$(locale_text uz-latn palette.cmd.verify)\""
check "dashboard has charts + integrity badge" \
  bash -c "curl -sf $BASE/ui/dashboard | grep -q 'chart-stock' && curl -sf $BASE/ui/dashboard | grep -q 'chart-cogs' && curl -sf $BASE/ui/dashboard | grep -q 'api/system/verify-integrity' && curl -sf $BASE/ui/dashboard | grep -q '__metaInitDashboard'"
check "integrity page shows the SHA-256 verdict (localized)" \
  html_has_locale "$BASE/ui/system/verify" uz-latn verify.verified_badge
check "COGS report page renders FIFO rows (localized)" \
  bash -c "curl -sf $BASE/ui/reports/cogs | grep -qF \"\$(locale_text uz-latn nav.cogs)\" && curl -sf $BASE/ui/reports/cogs | grep -qF \"\$(locale_text uz-latn common.total)\""
check "entity tables have live search + Export CSV" \
  bash -c "curl -sf $BASE/ui/products | grep -q 'live-search' && curl -sf $BASE/ui/products | grep -qF \"\$(locale_text uz-latn common.export_csv)\" && curl -sf $BASE/ui/products | grep -q '/api/products/export.csv'"
# A posted invoice for the print + document CSV checks.
PRINT_DOC=$(curl -sf -H 'Content-Type: application/json' -d "{\"warehouse\":\"$WH\",\"client\":\"$CLIENT\",\"lines\":[{\"product\":\"$PROD\",\"quantity\":2,\"price\":1500}]}" $BASE/api/sales_invoice | jget "['id']")
curl -sf -X POST $BASE/api/documents/sales_invoice/$PRINT_DOC/post > /dev/null
check "print invoice page: template title, lines, exact total" \
  bash -c "curl -sf $BASE/ui/documents/sales_invoice/$PRINT_DOC/print | grep -q 'Sales Invoice' && curl -sf $BASE/ui/documents/sales_invoice/$PRINT_DOC/print | grep -q Laptop && curl -sf $BASE/ui/documents/sales_invoice/$PRINT_DOC/print | grep -qF \"\$(locale_text uz-latn common.total)\" && curl -sf $BASE/ui/documents/sales_invoice/$PRINT_DOC/print | grep -q '3000'"
check "document detail page has a Print button (localized)" \
  bash -c "curl -sf $BASE/ui/sales_invoice/$PRINT_DOC | grep -qF \"\$(locale_text uz-latn common.print_invoice)\" && curl -sf $BASE/ui/sales_invoice/$PRINT_DOC | grep -q '/print'"
check "CSV export: products" \
  bash -c "curl -sf -D - $BASE/api/products/export.csv -o /tmp/products.csv | grep -qi 'content-type: text/csv' && head -1 /tmp/products.csv | grep -q 'id,code,name,price' && grep -q Laptop /tmp/products.csv"
check "CSV export: stock report" \
  bash -c "curl -sf $BASE/api/reports/stock/export.csv | head -1 | grep -q 'product,warehouse,balance' && curl -sf $BASE/api/reports/stock/export.csv | grep -q Mouse"
check "CSV export: sales_invoice flattened to lines" \
  bash -c "curl -sf $BASE/api/sales_invoice/export.csv | head -1 | grep -q 'line_no' && curl -sf $BASE/api/sales_invoice/export.csv | grep -q $PRINT_DOC"
check "CSV export: trial balance + COGS" \
  bash -c "curl -sf $BASE/api/reports/trial-balance/export.csv | head -1 | grep -q 'account,name,debit,credit,balance' && curl -sf $BASE/api/reports/cogs/export.csv | head -1 | grep -q 'revenue,cogs,profit'"


echo "== v1.0, block 1: configurator + based-on + currency + WMS + designer =="

# --- the new block-1 declarations are live on the main server ---
check "schema: base_currency UZS + print template + based_on + orgs/currencies" \
  bash -c "curl -sf $BASE/api/schema | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['base_currency']=='UZS', d; assert any(t['name']=='sales_invoice_std' for t in d['print_templates']), d; inv=[x for x in d['documents'] if x['name']=='sales_invoice'][0]; assert inv['based_on'][0]['from']=='purchase_order' and inv['based_on'][0]['field_map']=={'client':'supplier'}, inv; assert {'organizations','currencies'} <= {c['name'] for c in d['catalogs']}, d\""

# --- Visual Configurator: its own temp server (it rewrites schema.yaml) ---
rm -rf /tmp/cfg-smoke /tmp/cfg-smoke.db
mkdir -p /tmp/cfg-smoke && cp schema.yaml /tmp/cfg-smoke/schema.yaml && cp -r scripts /tmp/cfg-smoke/scripts
DATABASE_URL=sqlite:/tmp/cfg-smoke.db PORT=3013 ./target/debug/meta-erp /tmp/cfg-smoke/schema.yaml > /tmp/cfg-smoke.log 2>&1 &
CFG_PID=$!
sleep 2
CBASE=http://localhost:3013
check "configurator: GET /api/configurator/schema returns yaml + parsed schema" \
  bash -c "curl -sf $CBASE/api/configurator/schema | python3 -c \"import sys,json; d=json.load(sys.stdin); assert 'sales_invoice' in d['yaml'] and d['schema']['base_currency']=='UZS', d\""
check "configurator: add a catalog (JSON API)" \
  bash -c "curl -sf -X POST $CBASE/api/configurator/catalog -H 'Content-Type: application/json' -d '{\"name\":\"test_cats\",\"label\":\"Test Cats\",\"fields\":[{\"name\":\"name\",\"type\":\"string\"}]}' | python3 -c \"import sys,json; assert json.load(sys.stdin)['ok'] is True\""
check "configurator: OpenAPI documents {kind, entity, field} exactly (BUG-16)" \
  bash -c "python3 - <<'PYEOF'
import json, urllib.request
with urllib.request.urlopen('$CBASE/api/openapi.json') as r:
    s = json.load(r)
paths = s['paths']
field = paths['/api/configurator/field']['post']['requestBody']['content']['application/json']['schema']
entity = paths['/api/configurator/entity']['post']['requestBody']['content']['application/json']['schema']
assert field['\$ref'].endswith('/ConfiguratorFieldRequest'), field
assert entity['\$ref'].endswith('/ConfiguratorFieldRequest'), entity
spec = s['components']['schemas']['ConfiguratorFieldRequest']
assert spec['required'] == ['kind', 'entity', 'field'], spec
assert set(spec['properties']) == {'kind', 'entity', 'field'}, spec
assert spec['properties']['kind']['enum'] == ['catalog', 'document', 'lines'], spec
print('configurator openapi ok')
PYEOF"
check "configurator: bad field payloads get actionable 400s (BUG-16)" \
  bash -c "for body in '{}' '{\"kind\":\"catalog\"}' '{\"kind\":\"catalog\",\"entity\":\"test_cats\"}' '{\"kind\":\"nope\",\"entity\":\"test_cats\",\"field\":{}}'; do code=\$(curl -s -o /tmp/cfg400.json -w '%{http_code}' -X POST $CBASE/api/configurator/field -H 'Content-Type: application/json' -d \"\$body\"); test \"\$code\" = 400 || exit 1; grep -q 'Example body' /tmp/cfg400.json || exit 1; done"
check "configurator: /api/configurator/entity alias adds a field" \
  bash -c "curl -sf -X POST $CBASE/api/configurator/entity -H 'Content-Type: application/json' -d '{\"kind\":\"catalog\",\"entity\":\"test_cats\",\"field\":{\"name\":\"warranty\",\"type\":\"integer\"}}' | python3 -c \"import sys,json; assert json.load(sys.stdin)['ok'] is True\" && curl -sf $CBASE/api/schema | python3 -c \"import sys,json; c=[x for x in json.load(sys.stdin)['catalogs'] if x['name']=='test_cats'][0]; assert any(f['name']=='warranty' for f in c['fields']), c\""
check "configurator: the new catalog is live immediately (hot-reload, no restart)" \
  bash -c "curl -sf $CBASE/api/schema | grep -q test_cats && curl -sf -X POST $CBASE/api/test_cats -H 'Content-Type: application/json' -d '{\"name\":\"Whiskers\"}' | python3 -c \"import sys,json; assert json.load(sys.stdin)['name']=='Whiskers'\""
check "configurator: duplicate catalog is rejected (400)" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST $CBASE/api/configurator/catalog -H 'Content-Type: application/json' -d '{\"name\":\"test_cats\",\"label\":\"Again\",\"fields\":[]}')\" = 400"
check "configurator: enum validation — purple rejected, red accepted" \
  bash -c "curl -sf -X POST $CBASE/api/configurator/enum -H 'Content-Type: application/json' -d '{\"name\":\"color\",\"values\":[\"red\",\"green\"]}' > /dev/null && curl -sf -X POST $CBASE/api/configurator/field -H 'Content-Type: application/json' -d '{\"entity\":\"test_cats\",\"kind\":\"catalog\",\"field\":{\"name\":\"color\",\"type\":\"enum\",\"enum\":\"color\"}}' > /dev/null && test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST $CBASE/api/test_cats -H 'Content-Type: application/json' -d '{\"name\":\"Bad\",\"color\":\"purple\"}')\" = 400 && curl -sf -X POST $CBASE/api/test_cats -H 'Content-Type: application/json' -d '{\"name\":\"Good\",\"color\":\"red\"}' | grep -q Good"
check "configurator: whole-schema YAML round trip saves and reloads" \
  bash -c "python3 - <<'PYEOF'
import json, urllib.request
base = '$CBASE'
with urllib.request.urlopen(base + '/api/configurator/schema') as r:
    yaml_text = json.load(r)['yaml']
req = urllib.request.Request(base + '/api/configurator/schema', data=json.dumps({'yaml': yaml_text}).encode(), headers={'Content-Type': 'application/json'}, method='POST')
with urllib.request.urlopen(req) as r:
    d = json.load(r)
assert d['ok'] is True, d
PYEOF"
check "configurator: add a print template" \
  bash -c "curl -sf -X POST $CBASE/api/configurator/template -H 'Content-Type: application/json' -d '{\"name\":\"test_tpl\",\"label\":\"Test\",\"document\":\"sales_invoice\",\"title\":\"Test Invoice\",\"header_fields\":[\"client\"],\"line_fields\":[\"product\",\"quantity\",\"price\"],\"footer\":\"Test footer\"}' | python3 -c \"import sys,json; assert json.load(sys.stdin)['ok'] is True\" && curl -sf $CBASE/api/schema | python3 -c \"import sys,json; d=json.load(sys.stdin); assert any(t['name']=='test_tpl' for t in d['print_templates']), d\""
check "configurator: delete the catalog (table stays, API goes 404)" \
  bash -c "curl -sf -X DELETE $CBASE/api/configurator/catalog/test_cats | python3 -c \"import sys,json; assert json.load(sys.stdin)['ok'] is True\" && test \"\$(curl -s -o /dev/null -w '%{http_code}' $CBASE/api/test_cats)\" = 404"
check "configurator: UI page loads with the YAML editor" \
  bash -c "curl -sf $CBASE/ui/configurator | grep -q 'configurator-root' && curl -sf $CBASE/ui/configurator | grep -q 'yaml'"
kill $CFG_PID 2>/dev/null || true

# --- Create Based On (main server) ---
PO=$(curl -sf -X POST $BASE/api/purchase_order -H 'Content-Type: application/json' -d "{\"warehouse\":\"$WH\",\"supplier\":\"$CLIENT\",\"lines\":[{\"product\":\"$PROD\",\"quantity\":2,\"price\":1500}]}" | jget "['id']")
check "based-on: purchase order created" \
  bash -c "test -n '$PO'"
INV2=$(curl -sf -X POST $BASE/api/documents/purchase_order/$PO/create-based-on/sales_invoice | jget "['id']")
check "based-on: order -> invoice copies header (client=supplier) + lines, stays draft" \
  bash -c "curl -sf $BASE/api/sales_invoice/$INV2 | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['client']=='$CLIENT' and d['posted']==0, d; assert len(d['lines'])==1 and d['lines'][0]['product']=='$PROD' and d['lines'][0]['quantity']==2 and d['lines'][0]['price']==1500, d\""
check "based-on: unknown target is 404" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST $BASE/api/documents/purchase_order/$PO/create-based-on/goods_receipt)\" = 404"
check "based-on: UI form creates another invoice and redirects to it" \
  bash -c "curl -s -i -X POST $BASE/ui/documents/purchase_order/$PO/create-based-on/sales_invoice | grep -qi 'hx-redirect: /ui/sales_invoice/'"
check "based-on: order detail page has a Create Sales Invoice button" \
  bash -c "curl -sf $BASE/ui/purchase_order/$PO | grep -q 'Create Sales Invoice'"
# Top up Laptop stock so the copied invoice can post regardless of
# the earlier sections' balance.
BOTOP=$(curl -sf -X POST $BASE/api/goods_receipt -H 'Content-Type: application/json' -d "{\"warehouse\":\"$WH\",\"supplier\":\"$CLIENT\",\"lines\":[{\"product\":\"$PROD\",\"quantity\":10,\"price\":1200}]}" | jget "['id']")
curl -sf -X POST $BASE/api/documents/goods_receipt/$BOTOP/post > /dev/null
check "based-on: the created invoice posts and moves stock" \
  bash -c "curl -sf -X POST $BASE/api/documents/sales_invoice/$INV2/post | python3 -c \"import sys,json; assert json.load(sys.stdin)['posted'] is True\""

# --- Multi-currency (temp server, clean ledger) ---
rm -rf /tmp/b1-curr /tmp/b1-curr.db
mkdir -p /tmp/b1-curr && cp schema.yaml /tmp/b1-curr/schema.yaml && cp -r scripts /tmp/b1-curr/scripts
DATABASE_URL=sqlite:/tmp/b1-curr.db PORT=3014 ./target/debug/meta-erp /tmp/b1-curr/schema.yaml > /tmp/b1-curr.log 2>&1 &
CUR_PID=$!
sleep 2
UBASE=http://localhost:3014
CWIDGET=$(curl -sf -X POST $UBASE/api/products -H 'Content-Type: application/json' -d '{"code":"W-001","name":"Widget","price":100}' | jget "['id']")
CWH=$(curl -sf -X POST $UBASE/api/warehouses -H 'Content-Type: application/json' -d '{"name":"Main"}' | jget "['id']")
CCLIENT=$(curl -sf -X POST $UBASE/api/clients -H 'Content-Type: application/json' -d '{"name":"ACME Corp"}' | jget "['id']")
CUSD=$(curl -sf -X POST $UBASE/api/currencies -H 'Content-Type: application/json' -d '{"code":"USD","name":"US Dollar"}' | jget "['id']")
CEUR=$(curl -sf -X POST $UBASE/api/currencies -H 'Content-Type: application/json' -d '{"code":"EUR","name":"Euro"}' | jget "['id']")
check "currency: latest exchange rate is readable" \
  bash -c "curl -sf -X POST $UBASE/api/exchange_rates -H 'Content-Type: application/json' -d \"{\\\"currency\\\":\\\"$CUSD\\\",\\\"rate\\\":12500,\\\"date\\\":\\\"2026-12-06\\\"}\" > /dev/null && curl -sf \"$UBASE/api/registers/exchange_rates/latest?currency=$CUSD\" | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['rate']==12500, d\""
CREC=$(curl -sf -X POST $UBASE/api/goods_receipt -H 'Content-Type: application/json' -d "{\"warehouse\":\"$CWH\",\"supplier\":\"$CCLIENT\",\"currency\":\"$CUSD\",\"lines\":[{\"product\":\"$CWIDGET\",\"quantity\":10,\"price\":100}]}" | jget "['id']")
curl -sf -X POST $UBASE/api/documents/goods_receipt/$CREC/post > /dev/null
check "currency: USD receipt books Inventory in UZS (10x100x12500)" \
  bash -c "curl -sf $UBASE/api/reports/trial-balance | python3 -c \"import sys,json; d=json.load(sys.stdin); r=[x for x in d['accounts'] if x['account']=='2910'][0]; assert r['debit']==12500000, d\""
CSALE=$(curl -sf -X POST $UBASE/api/sales_invoice -H 'Content-Type: application/json' -d "{\"warehouse\":\"$CWH\",\"client\":\"$CCLIENT\",\"currency\":\"$CUSD\",\"lines\":[{\"product\":\"$CWIDGET\",\"quantity\":2,\"price\":1000}]}" | jget "['id']")
curl -sf -X POST $UBASE/api/documents/sales_invoice/$CSALE/post > /dev/null
check "currency: USD sale books Revenue in UZS (2x1000x12500)" \
  bash -c "curl -sf $UBASE/api/reports/trial-balance | python3 -c \"import sys,json; d=json.load(sys.stdin); r=[x for x in d['accounts'] if x['account']=='4010'][0]; assert r['credit']==25000000, d\""
CESALE=$(curl -sf -X POST $UBASE/api/sales_invoice -H 'Content-Type: application/json' -d "{\"warehouse\":\"$CWH\",\"client\":\"$CCLIENT\",\"currency\":\"$CEUR\",\"lines\":[{\"product\":\"$CWIDGET\",\"quantity\":1,\"price\":100}]}" | jget "['id']")
curl -sf -X POST $UBASE/api/documents/sales_invoice/$CESALE/post > /dev/null
check "currency: missing rate means 1 (EUR sale adds exactly 100)" \
  bash -c "curl -sf $UBASE/api/reports/trial-balance | python3 -c \"import sys,json; d=json.load(sys.stdin); r=[x for x in d['accounts'] if x['account']=='4010'][0]; assert r['credit']==25000100, d\""
kill $CUR_PID 2>/dev/null || true

# --- WMS: FEFO batches, expiry filter, package units (temp server) ---
rm -rf /tmp/b1-wms /tmp/b1-wms.db
mkdir -p /tmp/b1-wms && cp schema.yaml /tmp/b1-wms/schema.yaml && cp -r scripts /tmp/b1-wms/scripts
DATABASE_URL=sqlite:/tmp/b1-wms.db PORT=3015 ./target/debug/meta-erp /tmp/b1-wms/schema.yaml > /tmp/b1-wms.log 2>&1 &
WMS_PID=$!
sleep 2
WBASE=http://localhost:3015
WGADGET=$(curl -sf -X POST $WBASE/api/products -H 'Content-Type: application/json' -d '{"code":"G-001","name":"Gadget","price":100}' | jget "['id']")
WWH=$(curl -sf -X POST $WBASE/api/warehouses -H 'Content-Type: application/json' -d '{"name":"Main"}' | jget "['id']")
WCLIENT=$(curl -sf -X POST $WBASE/api/clients -H 'Content-Type: application/json' -d '{"name":"ACME Corp"}' | jget "['id']")
EARLY=$(date -d '+20 days' +%F)
LATE=$(date -d '+200 days' +%F)
WREC1=$(curl -sf -X POST $WBASE/api/goods_receipt -H 'Content-Type: application/json' -d "{\"warehouse\":\"$WWH\",\"supplier\":\"$WCLIENT\",\"lines\":[{\"product\":\"$WGADGET\",\"quantity\":10,\"price\":100,\"batch_no\":\"B-LATE\",\"expiry_date\":\"$LATE\"}]}" | jget "['id']")
curl -sf -X POST $WBASE/api/documents/goods_receipt/$WREC1/post > /dev/null
WREC2=$(curl -sf -X POST $WBASE/api/goods_receipt -H 'Content-Type: application/json' -d "{\"warehouse\":\"$WWH\",\"supplier\":\"$WCLIENT\",\"lines\":[{\"product\":\"$WGADGET\",\"quantity\":10,\"price\":200,\"batch_no\":\"B-EARLY\",\"expiry_date\":\"$EARLY\"}]}" | jget "['id']")
curl -sf -X POST $WBASE/api/documents/goods_receipt/$WREC2/post > /dev/null
WSALE=$(curl -sf -X POST $WBASE/api/sales_invoice -H 'Content-Type: application/json' -d "{\"warehouse\":\"$WWH\",\"client\":\"$WCLIENT\",\"lines\":[{\"product\":\"$WGADGET\",\"quantity\":15,\"price\":300}]}" | jget "['id']")
curl -sf -X POST $WBASE/api/documents/sales_invoice/$WSALE/post > /dev/null
check "wms: FEFO consumes the early-expiry batch first (COGS 10x200+5x100=2500)" \
  bash -c "curl -sf $WBASE/api/reports/cogs | python3 -c \"import sys,json; d=json.load(sys.stdin); r=[x for x in d['rows'] if x['document_id']=='$WSALE'][0]; assert r['revenue']==4500 and r['cogs']==2500 and r['profit']==2000, r\""
check "wms: batches report is FEFO-ordered (B-EARLY 0, B-LATE 5)" \
  bash -c "curl -sf \"$WBASE/api/reports/batches?product=$WGADGET\" | python3 -c \"import sys,json; rows=json.load(sys.stdin); assert [r['batch_no'] for r in rows]==['B-EARLY','B-LATE'] and rows[0]['quantity']==0 and rows[1]['quantity']==5, rows\""
check "wms: ?days=30 lists only the batch expiring within 30 days" \
  bash -c "curl -sf \"$WBASE/api/reports/batches?product=$WGADGET&days=30\" | python3 -c \"import sys,json; rows=json.load(sys.stdin); assert len(rows)==1 and rows[0]['batch_no']=='B-EARLY', rows\""
check "wms: bad ?days= is 400" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' \"$WBASE/api/reports/batches?days=abc\")\" = 400"
WPACK=$(curl -sf -X POST $WBASE/api/products -H 'Content-Type: application/json' -d '{"code":"PK-001","name":"Pack","price":500,"units_in_package":10}' | jget "['id']")
WPREC=$(curl -sf -X POST $WBASE/api/goods_receipt -H 'Content-Type: application/json' -d "{\"warehouse\":\"$WWH\",\"supplier\":\"$WCLIENT\",\"lines\":[{\"product\":\"$WPACK\",\"quantity\":2,\"price\":500}]}" | jget "['id']")
curl -sf -X POST $WBASE/api/documents/goods_receipt/$WPREC/post > /dev/null
check "wms: 2 packs x 10 pcs = 20 base units at unit cost 50" \
  bash -c "curl -sf \"$WBASE/api/reports/batches?product=$WPACK\" | python3 -c \"import sys,json; rows=json.load(sys.stdin); assert len(rows)==1 and rows[0]['quantity']==20 and rows[0]['unit_cost']==50, rows\""
check "wms: unposting the sale restores both batches (10 + 10)" \
  bash -c "curl -sf -X POST $WBASE/api/documents/sales_invoice/$WSALE/unpost > /dev/null && curl -sf \"$WBASE/api/reports/batches?product=$WGADGET\" | python3 -c \"import sys,json; rows=json.load(sys.stdin); assert [r['quantity'] for r in rows]==[10,10], rows\""
kill $WMS_PID 2>/dev/null || true

# --- Report Designer (main server) ---
check "designer: sales_by_product has pivot + bar chart + drill-down" \
  bash -c "curl -sf $BASE/api/reports/designer/sales_by_product | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['pivot']['grand_total']>0 and d['chart']['kind']=='bar' and d['drill_down']=='products' and d['drill_column']=='product', d\""
check "designer: filter_product narrows to the same Laptop row" \
  bash -c "python3 - <<'PYEOF'
import json, urllib.request
base = '$BASE'
with urllib.request.urlopen(base + '/api/reports/designer/sales_by_product') as r:
    all_rows = json.load(r)['rows']
want = [x for x in all_rows if x['product'] == '$PROD']
assert len(want) == 1, all_rows
with urllib.request.urlopen(base + '/api/reports/designer/sales_by_product?filter_product=$PROD') as r:
    d = json.load(r)
assert d['rows'] == want and d['pivot']['grand_total'] == want[0]['m_0'], d
PYEOF"
check "designer: unknown filter column is 400, unknown report is 404" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' \"$BASE/api/reports/designer/sales_by_product?filter_nope=x\")\" = 400 && test \"\$(curl -s -o /dev/null -w '%{http_code}' $BASE/api/reports/designer/no_such_report)\" = 404"
VAR_ID=$(curl -sf -X POST $BASE/api/reports/designer/sales_by_product/variants -H 'Content-Type: application/json' -d "{\"name\":\"Laptop only\",\"filters\":{\"product\":\"$PROD\"}}" | jget "['id']")
check "designer: variant saved and listed" \
  bash -c "curl -sf $BASE/api/reports/designer/sales_by_product/variants | python3 -c \"import sys,json; rows=json.load(sys.stdin); assert any(r['id']=='$VAR_ID' and r['name']=='Laptop only' for r in rows), rows\""
check "designer: variant deleted, second delete is 404" \
  bash -c "curl -sf -X DELETE $BASE/api/reports/designer/sales_by_product/variants/$VAR_ID | python3 -c \"import sys,json; assert json.load(sys.stdin)['deleted'] is True\" && test \"\$(curl -s -o /dev/null -w '%{http_code}' -X DELETE $BASE/api/reports/designer/sales_by_product/variants/$VAR_ID)\" = 404"
check "designer: UI page has pivot, chart and drill-down links" \
  bash -c "curl -sf $BASE/ui/reports/designer/sales_by_product | grep -qF \"\$(locale_text uz-latn designer.pivot)\" && curl -sf $BASE/ui/reports/designer/sales_by_product | grep -q 'chart-designer-sales_by_product' && curl -sf $BASE/ui/reports/designer/sales_by_product | grep -q '/ui/products/'"
check "designer: custom report page links to the designer (localized)" \
  bash -c "curl -sf $BASE/ui/reports/custom/sales_by_product | grep -qF \"\$(locale_text uz-latn report.open_designer)\""

# --- Print templates (main server) ---
check "print: template shapes the invoice (title, footer, client)" \
  bash -c "curl -sf $BASE/ui/documents/sales_invoice/$PRINT_DOC/print | grep -q 'Sales Invoice' && curl -sf $BASE/ui/documents/sales_invoice/$PRINT_DOC/print | grep -q 'Thank you for your business.' && curl -sf $BASE/ui/documents/sales_invoice/$PRINT_DOC/print | grep -q 'ACME Corp'"
check "print: unknown template is an error page (localized)" \
  bash -c "curl -sf \"$BASE/ui/documents/sales_invoice/$PRINT_DOC/print?template=nope\" | grep -qF \"\$(locale_text uz-latn err.print_template_not_found | sed 's/{name}/nope/')\""
PREC2=$(curl -sf -X POST $BASE/api/goods_receipt -H 'Content-Type: application/json' -d "{\"warehouse\":\"$WH\",\"supplier\":\"$CLIENT\",\"lines\":[{\"product\":\"$PROD\",\"quantity\":1,\"price\":1200}]}" | jget "['id']")
check "print: a document with no template keeps the plain layout" \
  bash -c "curl -sf $BASE/ui/documents/goods_receipt/$PREC2/print | grep -qF \"\$(locale_text uz-latn print.default_title)\" && curl -sf $BASE/ui/documents/goods_receipt/$PREC2/print | grep -qF \"\$(locale_text uz-latn print.footer)\""

echo "== v1.0, block 2: health + metrics + MCP flags (main server) =="
check "GET /health returns status ok + sqlite backend + version" \
  bash -c "curl -sf $BASE/health | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['status']=='ok' and d['db']=='sqlite' and d['version'], d\""
check "GET /metrics returns Prometheus text with uptime + backend" \
  bash -c "curl -sf $BASE/metrics | grep -q 'meta_erp_uptime_seconds' && curl -sf $BASE/metrics | grep -q 'meta_erp_db_backend{backend=\"sqlite\"}' && curl -sf $BASE/metrics | grep -q 'meta_erp_info{version='"
check "unreachable Postgres fails startup fast with a clear error" \
  bash -c "timeout 20 ./target/debug/meta-erp --db postgres://meta_erp:meta_erp@localhost:59999/meta_erp > /tmp/pg-unreachable.log 2>&1; test \$? != 0 && grep -qi 'unreachable\|failed to connect' /tmp/pg-unreachable.log"
# v1.0, block 2 (MCP flags): token auth (-32001) + read-only (-32002).
# The mutating call carries VALID arguments on purpose: if read-only
# mode were broken it would write — the -32002 assertion is the proof.
cat > /tmp/mcp_flags_check.py <<'PYEOF'
import json, os, subprocess
reqs = [
  {"jsonrpc": "2.0", "id": 1, "method": "tools/list"},
  {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {"_token": "wrong"}},
  {"jsonrpc": "2.0", "id": 3, "method": "tools/list", "params": {"_token": "smoke-secret"}},
  {"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"_token": "smoke-secret", "name": "create_and_post_document", "arguments": {"doc": "sales_invoice", "fields": {"warehouse": os.environ["WH"], "client": os.environ["CLIENT"]}, "lines": [{"product": os.environ["MOUSE"], "quantity": 1, "price": 40}]}}},
  {"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"_token": "smoke-secret", "name": "get_stock_balance", "arguments": {}}},
]
inp = "\n".join(json.dumps(r) for r in reqs) + "\n"
out = subprocess.run(["./target/debug/meta-erp", "--mcp", "--mcp-token", "smoke-secret", "--mcp-readonly"], input=inp, capture_output=True, text=True, timeout=30)
lines = [json.loads(l) for l in out.stdout.strip().split("\n")]
by_id = {r["id"]: r for r in lines}
assert by_id[1]["error"]["code"] == -32001, by_id[1]
assert by_id[2]["error"]["code"] == -32001, by_id[2]
assert "tools" in by_id[3]["result"], by_id[3]
assert by_id[4]["error"]["code"] == -32002, by_id[4]
assert "result" in by_id[5], by_id[5]
print("mcp flags ok:", len(lines), "replies")
PYEOF
check "MCP --mcp-token + --mcp-readonly: auth + write rejection" \
  bash -c "MOUSE='$MOUSE' WH='$WH' CLIENT='$CLIENT' python3 /tmp/mcp_flags_check.py"

echo "== v1.0, block 2: 1C import (XML/CSV) =="
rm -rf /tmp/import-test /tmp/import-test.db
mkdir -p /tmp/import-test/scripts
cp schema.yaml /tmp/import-test/schema.yaml
cp scripts/*.rhai /tmp/import-test/scripts/
DATABASE_URL=sqlite:/tmp/import-test.db PORT=3024 ./target/debug/meta-erp /tmp/import-test/schema.yaml > /tmp/import-test.log 2>&1 &
IMPORT_PID=$!
sleep 3
IBASE=http://localhost:3024
IWH=$(curl -sf -X POST $IBASE/api/warehouses -H 'Content-Type: application/json' -d '{"name":"Main"}' | jget "['id']")
cat > /tmp/import-1c.xml <<'XEOF'
<exchange>
  <supplier name="ACME Corp"/>
  <products>
    <product code="P-001" name="Laptop" price="1200" unit="pcs"/>
    <product><code>P-002</code><name>Mouse</name><price>25</price><unit>pcs</unit></product>
  </products>
  <clients>
    <client name="ACME Corp" phone="+998901234567"/>
    <client name="Globex Ltd" phone="+998902222222"/>
  </clients>
  <balances>
    <balance product="P-001" warehouse="Main" quantity="10" price="100"/>
    <balance product="P-002" warehouse="Main" quantity="50" price="20"/>
  </balances>
</exchange>
XEOF
check "1C XML import: 2 products, 2 clients, 2 balances" \
  bash -c "curl -sf -X POST -H 'Content-Type: application/xml' --data-binary @/tmp/import-1c.xml $IBASE/api/import/1c | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['imported']=={'products':2,'clients':2,'balances':2} and not d['errors'], d\""
check "1C XML import: stock Laptop 10, Mouse 50" \
  bash -c "curl -sf $IBASE/api/reports/stock | python3 -c \"import sys,json; by={r['product_name']: r['balance'] for r in json.load(sys.stdin)}; assert by=={'Laptop':10.0,'Mouse':50.0}, by\""
cat > /tmp/import-1c.csv <<'XEOF'
products
code,name,price,unit
P-003,Keyboard,45,pcs
clients
name,phone
Initech LLC,+998903333333
balances
product,warehouse,quantity,price
P-003,Main,30,40
XEOF
check "1C CSV import: 1 product, 1 client, 1 balance" \
  bash -c "curl -sf -X POST -H 'Content-Type: text/csv' --data-binary @/tmp/import-1c.csv $IBASE/api/import/1c | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['imported']=={'products':1,'clients':1,'balances':1} and not d['errors'], d\""
check "1C CSV import: stock Keyboard 30" \
  bash -c "curl -sf $IBASE/api/reports/stock | python3 -c \"import sys,json; by={r['product_name']: r['balance'] for r in json.load(sys.stdin)}; assert by['Keyboard']==30.0, by\""
check "1C duplicate XML re-import is skipped, balances re-post (stock doubles)" \
  bash -c "curl -sf -X POST -H 'Content-Type: application/xml' --data-binary @/tmp/import-1c.xml $IBASE/api/import/1c | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['imported']['products']==0 and d['skipped']['products']==2 and d['skipped']['clients']==2, d\" && curl -sf $IBASE/api/reports/stock | python3 -c \"import sys,json; by={r['product_name']: r['balance'] for r in json.load(sys.stdin)}; assert by['Laptop']==20.0 and by['Mouse']==100.0, by\""
check "1C malformed XML is 400" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST -H 'Content-Type: application/xml' --data-binary '<exchange><products>' $IBASE/api/import/1c)\" = 400"
check "1C unknown product balance is an errors entry, import still 200" \
  bash -c "printf 'balances\nproduct,warehouse,quantity,price\nP-999,Main,5,10\n' > /tmp/import-1c-bad.csv && curl -sf -X POST -H 'Content-Type: text/csv' --data-binary @/tmp/import-1c-bad.csv $IBASE/api/import/1c | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['imported']['balances']==0 and len(d['errors'])==1 and 'P-999' in d['errors'][0]['error'], d\""
check "1C ?section=products CSV imports one section only" \
  bash -c "printf 'code,name,price,unit\nP-004,Webcam,60,pcs\n' > /tmp/import-1c-sec.csv && curl -sf -X POST -H 'Content-Type: text/csv' --data-binary @/tmp/import-1c-sec.csv '$IBASE/api/import/1c?section=products' | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['imported']=={'products':1,'clients':0,'balances':0}, d\""
check "1C unknown format is 400" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST -H 'Content-Type: application/json' --data-binary '{}' '$IBASE/api/import/1c?format=json')\" = 400"
kill $IMPORT_PID 2>/dev/null || true

echo "== v1.0, block 2: PostgreSQL dual database =="
# The live-Postgres checks run only when PG_URL points at a running
# server (e.g. PG_URL=postgres://meta_erp:meta_erp@localhost:5432/meta_erp);
# CI has no Postgres, so the section is skipped there — the
# unreachable-server check above still runs everywhere.
if [ -n "${PG_URL:-}" ] && command -v psql > /dev/null 2>&1; then
  echo "PostgreSQL smoke run against $PG_URL"
  PG_SMOKE_URL="${PG_URL%/*}/meta_erp_smoke"
  psql -w "$PG_URL" -v ON_ERROR_STOP=1 -c "DROP DATABASE IF EXISTS meta_erp_smoke" -c "CREATE DATABASE meta_erp_smoke" > /dev/null
  PORT=3025 ./target/debug/meta-erp --db "$PG_SMOKE_URL" --seed schema.yaml > /tmp/pg-test.log 2>&1 &
  PG_PID=$!
  sleep 3
  PGBASE=http://localhost:3025
  check "PG /health reports the postgres backend" \
    bash -c "curl -sf $PGBASE/health | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['status']=='ok' and d['db']=='postgres', d\""
  check "PG seed balances: Laptop 8" \
    bash -c "curl -sf $PGBASE/api/reports/stock | python3 -c \"import sys,json; by={r['product_name']: r['balance'] for r in json.load(sys.stdin)}; assert by['Laptop']==8.0, by\""
  PGPROD=$(curl -sf -X POST $PGBASE/api/products -H 'Content-Type: application/json' -d '{"code":"P-PG","name":"PG Widget","price":10}' | jget "['id']")
  PGVER=$(curl -sf $PGBASE/api/products/$PGPROD | jget "['_version']")
  check "PG CRUD: create, read, OCC update, delete" \
    bash -c "curl -sf $PGBASE/api/products/$PGPROD | grep -q 'PG Widget' && curl -sf -X PUT $PGBASE/api/products/$PGPROD -H 'Content-Type: application/json' -d '{\"price\":11,\"_version\":$PGVER}' | python3 -c \"import sys,json; assert json.load(sys.stdin)['price']==11\" && curl -sf -X DELETE $PGBASE/api/products/$PGPROD | python3 -c \"import sys,json; assert json.load(sys.stdin)['deleted'] is True\" && test \"\$(curl -s -o /dev/null -w '%{http_code}' $PGBASE/api/products/$PGPROD)\" = 404"
  PGLAP=$(curl -sf $PGBASE/api/products | python3 -c "import sys,json; print([r for r in json.load(sys.stdin) if r['code']=='P-001'][0]['id'])")
  PGWH=$(curl -sf $PGBASE/api/warehouses | python3 -c "import sys,json; print([r for r in json.load(sys.stdin) if r['name']=='Main'][0]['id'])")
  PGACME=$(curl -sf $PGBASE/api/clients | python3 -c "import sys,json; print([r for r in json.load(sys.stdin) if r['name']=='ACME Corp'][0]['id'])")
  PGGLOBEX=$(curl -sf $PGBASE/api/clients | python3 -c "import sys,json; print([r for r in json.load(sys.stdin) if r['name']=='Globex Ltd'][0]['id'])")
  PGREC=$(curl -sf -X POST $PGBASE/api/goods_receipt -H 'Content-Type: application/json' -d "{\"warehouse\":\"$PGWH\",\"supplier\":\"$PGACME\",\"date\":\"2026-01-10T00:00:00Z\",\"lines\":[{\"product\":\"$PGLAP\",\"quantity\":10,\"price\":100}]}" | jget "['id']")
  PGSALE=$(curl -sf -X POST $PGBASE/api/sales_invoice -H 'Content-Type: application/json' -d "{\"warehouse\":\"$PGWH\",\"client\":\"$PGGLOBEX\",\"date\":\"2026-01-15T00:00:00Z\",\"lines\":[{\"product\":\"$PGLAP\",\"quantity\":4,\"price\":1500}]}" | jget "['id']")
  check "PG receipt posts (dated 2026-01-10)" \
    bash -c "curl -sf -X POST $PGBASE/api/documents/goods_receipt/$PGREC/post | python3 -c \"import sys,json; assert json.load(sys.stdin)['posted'] is True\""
  check "PG sale posts (dated 2026-01-15)" \
    bash -c "curl -sf -X POST $PGBASE/api/documents/sales_invoice/$PGSALE/post | python3 -c \"import sys,json; assert json.load(sys.stdin)['posted'] is True\""
  check "PG stock after receipt + sale is 14 (8 seed + 10 - 4)" \
    bash -c "curl -sf $PGBASE/api/reports/stock | python3 -c \"import sys,json; by={r['product_name']: r['balance'] for r in json.load(sys.stdin)}; assert by['Laptop']==14.0, by\""
  check "PG stock?as_of=2026-01-12 is 10 (receipt only; seed is dated today)" \
    bash -c "curl -sf '$PGBASE/api/reports/stock?as_of=2026-01-12' | python3 -c \"import sys,json; by={r['product_name']: r['balance'] for r in json.load(sys.stdin)}; assert by=={'Laptop':10.0}, by\""
  check "PG trial balance sums to zero" \
    bash -c "curl -sf $PGBASE/api/reports/trial-balance | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['total_debit']==d['total_credit'] and d['total_balance']==0.0 and d['total_debit']>0, d\""
  check "PG COGS has the sale at revenue 6000" \
    bash -c "curl -sf $PGBASE/api/reports/cogs | python3 -c \"import sys,json; d=json.load(sys.stdin); rows=[r for r in d['rows'] if r['document_id']=='$PGSALE']; assert len(rows)==1 and rows[0]['revenue']==6000.0, d\""
  check "PG repost-from reposts all 4 documents, stock stays 14" \
    bash -c "curl -sf -X POST '$PGBASE/api/system/repost-from?date=2026-01-01' | python3 -c \"import sys,json; assert json.load(sys.stdin)['reposted']==4\" && curl -sf $PGBASE/api/reports/stock | python3 -c \"import sys,json; by={r['product_name']: r['balance'] for r in json.load(sys.stdin)}; assert by['Laptop']==14.0, by\""
  check "PG verify-integrity is ok" \
    bash -c "curl -sf $PGBASE/api/system/verify-integrity | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['ok'] is True and d['checked']>0 and d['broken']==[], d\""
  check "PG backup job reports the SQLite-only error" \
    bash -c "curl -sf -X POST $PGBASE/api/jobs/backup/run | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['status']=='error' and 'VACUUM INTO is SQLite-only' in d['output'], d\""
  check "PG static assets carry immutable cache headers" \
    bash -c "curl -sI $PGBASE/static/app.css | grep -qi 'cache-control:.*immutable'"
  kill $PG_PID 2>/dev/null || true
  psql -w "$PG_URL" -v ON_ERROR_STOP=1 -c "DROP DATABASE IF EXISTS meta_erp_smoke" > /dev/null
else
  echo "PostgreSQL live checks skipped (set PG_URL to a running server to enable them)"
fi

echo "== v1.0, block 3: AI approval queue + anomaly detector (main server) =="
APP_SALE_COUNT_BEFORE=$(curl -sf $BASE/api/sales_invoice | python3 -c "import sys,json; print(len(json.load(sys.stdin)))")
check "approval: propose a valid invoice -> 201 pending, nothing written" \
  bash -c "curl -sf -X POST $BASE/api/documents/sales_invoice/propose -H 'Content-Type: application/json' -d '{\"warehouse\":\"$WH\",\"client\":\"$CLIENT\",\"lines\":[{\"product\":\"$MOUSE\",\"quantity\":1,\"price\":40}]}' | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['status']=='pending' and d['queue_id'], d\" && test \"\$(curl -sf $BASE/api/sales_invoice | python3 -c 'import sys,json; print(len(json.load(sys.stdin)))')\" = \"$APP_SALE_COUNT_BEFORE\""
APP_QID=$(curl -sf $BASE/api/approval/queue | python3 -c "import sys,json; print([r for r in json.load(sys.stdin) if r['status']=='pending'][0]['id'])")
check "approval: propose with a bad enum is 400" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST $BASE/api/documents/sales_invoice/propose -H 'Content-Type: application/json' -d '{\"warehouse\":\"$WH\",\"client\":\"$CLIENT\",\"payment_method\":\"gold\",\"lines\":[{\"product\":\"$MOUSE\",\"quantity\":1,\"price\":40}]}')\" = 400"
check "approval: approve creates the document as a draft" \
  bash -c "curl -sf -X POST $BASE/api/approval/$APP_QID/approve | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['posted'] == 0, d\""
check "approval: re-approve is 409" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST $BASE/api/approval/$APP_QID/approve)\" = 409"
check "approval: propose a second invoice, reject it, nothing written" \
  bash -c "curl -sf -X POST $BASE/api/documents/sales_invoice/propose -H 'Content-Type: application/json' -d '{\"warehouse\":\"$WH\",\"client\":\"$CLIENT\",\"lines\":[{\"product\":\"$MOUSE\",\"quantity\":1,\"price\":40}]}' > /dev/null && test \"\$(curl -sf $BASE/api/sales_invoice | python3 -c 'import sys,json; print(len(json.load(sys.stdin)))')\" = \"$((APP_SALE_COUNT_BEFORE + 1))\""
APP_QID2=$(curl -sf $BASE/api/approval/queue | python3 -c "import sys,json; print([r for r in json.load(sys.stdin) if r['status']=='pending'][0]['id'])")
check "approval: reject marks rejected, re-reject is 409" \
  bash -c "curl -sf -X POST $BASE/api/approval/$APP_QID2/reject -H 'Content-Type: application/json' -d '{\"reason\":\"price looks wrong\"}' | python3 -c \"import sys,json; assert json.load(sys.stdin)['status']=='rejected'\" && test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST $BASE/api/approval/$APP_QID2/reject -H 'Content-Type: application/json' -d '{}')\" = 409"
check "approval: queue lists both decided rows" \
  bash -c "curl -sf $BASE/api/approval/queue | python3 -c \"import sys,json; rows=json.load(sys.stdin); by={r['id']: r['status'] for r in rows}; assert by['$APP_QID']=='approved' and by['$APP_QID2']=='rejected', by\""
check "approval: UI page loads with the queue (localized)" \
  html_has_locale "$BASE/ui/approval" uz-latn approval.title
APP_ZERO=$(curl -sf -X POST $BASE/api/sales_invoice -H 'Content-Type: application/json' -d "{\"warehouse\":\"$WH\",\"client\":\"$CLIENT\",\"lines\":[{\"product\":\"$MOUSE\",\"quantity\":1,\"price\":0}]}" | jget "['id']")
curl -sf -X POST $BASE/api/documents/sales_invoice/$APP_ZERO/post > /dev/null
check "anomalies: a posted zero-total invoice is flagged" \
  bash -c "curl -sf $BASE/api/system/anomalies | python3 -c \"import sys,json; d=json.load(sys.stdin); assert any(a['kind']=='zero_total' and a.get('document')=='sales_invoice:$APP_ZERO' for a in d['anomalies']), d\""
check "anomalies: endpoint returns checked + anomalies array" \
  bash -c "curl -sf $BASE/api/system/anomalies | python3 -c \"import sys,json; d=json.load(sys.stdin); assert isinstance(d['checked'], int) and isinstance(d['anomalies'], list), d\""

echo "== v1.0, block 3: Uzbekistan localization (uz-enterprise, temp server) =="
rm -rf /tmp/uz-smoke /tmp/uz-smoke.db
mkdir -p /tmp/uz-smoke && cp examples/uz-enterprise/schema.yaml /tmp/uz-smoke/schema.yaml && cp -r examples/uz-enterprise/scripts /tmp/uz-smoke/scripts
CLICK_SECRET=test-click-secret CLICK_SERVICE_ID=2002 PAYME_KEY=testkey UZUM_SECRET=uzum-secret UZUM_MERCHANT_ID=M1 ESF_SELLER_NAME='Test Seller' ESF_SELLER_TIN=987654321 DATABASE_URL=sqlite:/tmp/uz-smoke.db PORT=3035 ./target/debug/meta-erp /tmp/uz-smoke/schema.yaml --seed > /tmp/uz-smoke.log 2>&1 &
UZ_PID=$!
sleep 3
UZBASE=http://localhost:3035
# Seeded demo sale: net 4560, so QQS 12% = 547.20 must sit on 6410.
check "uz: seed books QQS 12% — 6410 credit 547.20" \
  bash -c "curl -sf $UZBASE/api/reports/trial-balance | python3 -c \"import sys,json; d=json.load(sys.stdin); a={x['account']: x for x in d['accounts']}; assert a['6410']['credit']==547.2 and a['4010']['credit']==4560, a\""
UZ_PROD=$(curl -sf -X POST $UZBASE/api/products -H 'Content-Type: application/json' -d '{"code":"KB-1","name":"Keyboard","price":100,"mxik":"01701001001021001"}' | jget "['id']")
UZ_CLIENT=$(curl -sf -X POST $UZBASE/api/clients -H 'Content-Type: application/json' -d '{"name":"ACME Corp","tin":"123456789"}' | jget "['id']")
UZ_WH=$(curl -sf -X POST $UZBASE/api/warehouses -H 'Content-Type: application/json' -d '{"name":"Main"}' | jget "['id']")
UZ_REC=$(curl -sf -X POST $UZBASE/api/goods_receipt -H 'Content-Type: application/json' -d "{\"warehouse\":\"$UZ_WH\",\"supplier\":\"$UZ_CLIENT\",\"lines\":[{\"product\":\"$UZ_PROD\",\"quantity\":10,\"price\":100}]}" | jget "['id']")
curl -sf -X POST $UZBASE/api/documents/goods_receipt/$UZ_REC/post > /dev/null
check "uz: receipt books input QQS 12% — 4410 debit grows by 120, 2910 by 1000" \
  bash -c "curl -sf $UZBASE/api/reports/trial-balance | python3 -c \"import sys,json; d=json.load(sys.stdin); a={x['account']: x for x in d['accounts']}; assert a['4410']['debit']==2545.8 and a['2910']['debit']==21215.0, a\""
UZ_SALE=$(curl -sf -X POST $UZBASE/api/sales_invoice -H 'Content-Type: application/json' -d "{\"warehouse\":\"$UZ_WH\",\"client\":\"$UZ_CLIENT\",\"lines\":[{\"product\":\"$UZ_PROD\",\"quantity\":2,\"price\":120}]}" | jget "['id']")
curl -sf -X POST $UZBASE/api/documents/sales_invoice/$UZ_SALE/post > /dev/null
check "uz: sale books QQS 12% — 6410 credit grows by 28.80, 4010 by 240" \
  bash -c "curl -sf $UZBASE/api/reports/trial-balance | python3 -c \"import sys,json; d=json.load(sys.stdin); a={x['account']: x for x in d['accounts']}; assert a['6410']['credit']==576.0 and a['4010']['credit']==4800.0 and a['1010']['debit']==5376.0, a\""
check "uz: ESF JSON export carries STIR, MXIK and QQS 12%" \
  bash -c "python3 - <<'PYEOF'
import json, urllib.request
with urllib.request.urlopen('$UZBASE/api/sales_invoice/$UZ_SALE/esf.json') as r:
    d = json.load(r)
f = d['Factura']
assert f['SellerTin'] == '987654321' and f['BuyerTin'] == '123456789', f
p = f['ProductList']['Product'][0]
assert p['CatalogCode'] == '01701001001021001', p
assert p['VatRate'] == 12 and float(p['VatSum']) == 28.8, p
print('esf json ok')
PYEOF"
check "uz: ESF XML export carries STIR, MXIK and VatRate 12" \
  bash -c "curl -sf $UZBASE/api/sales_invoice/$UZ_SALE/esf.xml | python3 -c \"import sys; t=sys.stdin.read(); assert '<SellerTin>987654321</SellerTin>' in t and '<BuyerTin>123456789</BuyerTin>' in t, t[:400]; assert '<CatalogCode>01701001001021001</CatalogCode>' in t and '<VatRate>12</VatRate>' in t, t[:800]\""
check "uz i18n: menu in Russian with lang=ru cookie" \
  bash -c "curl -sf -H 'Cookie: lang=ru' $UZBASE/ui/menu | grep -q 'Панель управления'"
check "uz i18n: menu defaults to Uzbek Latin" \
  bash -c "curl -sf $UZBASE/ui/menu | grep -q 'Boshqaruv paneli'"
check "uz i18n: shell has the language selector, login in Russian says Войти" \
  bash -c "curl -sf $UZBASE/ | grep -q 'lang-select' && curl -sf -H 'Cookie: lang=ru' $UZBASE/login | grep -q 'Войти'"
cat > /tmp/uz-smoke-webhooks.py <<'PYEOF'
import base64, hashlib, hmac, json, os, sys, urllib.error, urllib.parse, urllib.request
base = os.environ["UZBASE"]; sale = os.environ["UZ_SALE"]
mode = sys.argv[1]
def post(path, data, headers):
    req = urllib.request.Request(base + path, data=data, headers=headers)
    try:
        with urllib.request.urlopen(req) as r: return r.status, json.loads(r.read())
    except urllib.error.HTTPError as e: return e.code, json.loads(e.read())
if mode == "click":
    secret, svc = "test-click-secret", "2002"
    md5 = lambda s: hashlib.md5(s.encode()).hexdigest()
    st = "20261207000000"
    sign = md5("1001" + svc + secret + sale + "268.8" + "0" + st)
    fields = {"click_trans_id": "1001", "service_id": svc, "merchant_trans_id": sale,
              "amount": "268.8", "action": "0", "sign_time": st, "sign_string": sign}
    code, d = post("/api/payments/click", urllib.parse.urlencode(fields).encode(),
                   {"Content-Type": "application/x-www-form-urlencoded"})
    assert code == 200 and d.get("error") == 0 and d.get("merchant_prepare_id"), (code, d)
    prep = d["merchant_prepare_id"]
    bad = dict(fields, sign_string="0" * 32)
    code, d = post("/api/payments/click", urllib.parse.urlencode(bad).encode(),
                   {"Content-Type": "application/x-www-form-urlencoded"})
    assert code == 403, (code, d)
    sign2 = md5("1001" + svc + secret + sale + prep + "268.8" + "1" + st)
    fields2 = dict(fields, action="1", merchant_prepare_id=prep, sign_string=sign2)
    code, d = post("/api/payments/click", urllib.parse.urlencode(fields2).encode(),
                   {"Content-Type": "application/x-www-form-urlencoded"})
    assert code == 200 and d.get("error") == 0, (code, d)
    print("click ok")
elif mode == "payme":
    import time
    now_ms = int(time.time() * 1000)
    def call(body, auth=True):
        h = {"Content-Type": "application/json"}
        if auth: h["Authorization"] = "Basic " + base64.b64encode(b"Paycom:testkey").decode()
        return post("/api/payments/payme", json.dumps(body).encode(), h)
    code, d = call({"jsonrpc": "2.0", "id": 1, "method": "CheckPerformTransaction",
                    "params": {"account": {"order_id": sale}, "amount": 26880}})
    assert code == 200 and d.get("result", {}).get("allow") is True, (code, d)
    code, d = call({"jsonrpc": "2.0", "id": 2, "method": "CheckPerformTransaction",
                    "params": {"account": {"order_id": sale}, "amount": 26881}})
    assert code == 200 and d.get("error", {}).get("code") == -31007, (code, d)
    code, d = call({"jsonrpc": "2.0", "id": 3, "method": "CheckPerformTransaction",
                    "params": {"account": {"order_id": sale}, "amount": 26880}}, auth=False)
    assert code == 401, (code, d)
    code, d = call({"jsonrpc": "2.0", "id": 4, "method": "CreateTransaction",
                    "params": {"id": "payme-tx-1", "time": now_ms,
                               "account": {"order_id": sale}, "amount": 26880}})
    assert code == 200 and d.get("result", {}).get("state") == 1, (code, d)
    code, d = call({"jsonrpc": "2.0", "id": 5, "method": "PerformTransaction",
                    "params": {"id": "payme-tx-1", "time": now_ms + 1000}})
    assert code == 200 and d.get("result", {}).get("state") == 2, (code, d)
    print("payme ok")
elif mode == "uzum":
    body = {"merchant_id": "M1", "transaction_id": "UZ-1", "order_id": sale,
            "amount": 268.8, "currency": "UZS", "status": "paid"}
    raw = json.dumps(body).encode()
    sig = hmac.new(b"uzum-secret", raw, hashlib.sha256).hexdigest()
    code, d = post("/api/payments/uzum", raw,
                   {"Content-Type": "application/json", "X-Signature": sig})
    assert code == 200 and d.get("status") == "ok", (code, d)
    code, d = post("/api/payments/uzum", raw,
                   {"Content-Type": "application/json", "X-Signature": "0" * 64})
    assert code == 403, (code, d)
    print("uzum ok")
else:
    raise SystemExit("unknown mode " + mode)
PYEOF
check "uz: Click webhook — prepare, bad signature 403, complete" \
  bash -c "UZBASE=$UZBASE UZ_SALE=$UZ_SALE python3 /tmp/uz-smoke-webhooks.py click"
check "uz: Payme webhook — check allow, wrong amount -31007, bad auth 401, create + perform" \
  bash -c "UZBASE=$UZBASE UZ_SALE=$UZ_SALE python3 /tmp/uz-smoke-webhooks.py payme"
check "uz: Uzum webhook — valid HMAC ok, bad HMAC 403" \
  bash -c "UZBASE=$UZBASE UZ_SALE=$UZ_SALE python3 /tmp/uz-smoke-webhooks.py uzum"
check "uz: Bank-Client export lists the completed payments" \
  bash -c "curl -sf '$UZBASE/api/payments/bank-client?from=2026-01-01&to=2026-12-31' | grep -q '1CClientBankExchange' && curl -sf '$UZBASE/api/payments/bank-client?from=2026-01-01&to=2026-12-31' | grep -q '1001'"
kill $UZ_PID 2>/dev/null || true

echo "== v1.0, block 3: ready config packs (configs/, temp servers) =="
# trade-warehouse (seeded): receipt + sale on top of the seed data.
rm -f /tmp/pack-trade.db
DATABASE_URL=sqlite:/tmp/pack-trade.db PORT=3036 ./target/debug/meta-erp configs/trade-warehouse/schema.yaml --seed > /tmp/pack-trade.log 2>&1 &
PK_PID=$!
sleep 3
TBASE=http://localhost:3036
check "pack trade-warehouse: seed balances Laptop 8 in Main" \
  bash -c "curl -sf $TBASE/api/reports/stock | python3 -c \"import sys,json; rows={r['product_name']: r['balance'] for r in json.load(sys.stdin)}; assert rows['Laptop']==8.0, rows\""
T_MOUSE=$(curl -sf $TBASE/api/products | python3 -c "import sys,json; print([p['id'] for p in json.load(sys.stdin) if p['name']=='Mouse'][0])")
T_WH=$(curl -sf $TBASE/api/warehouses | python3 -c "import sys,json; print([w['id'] for w in json.load(sys.stdin) if w['name']=='Main'][0])")
T_CL=$(curl -sf $TBASE/api/clients | python3 -c "import sys,json; print(json.load(sys.stdin)[0]['id'])")
T_REC=$(curl -sf -X POST $TBASE/api/goods_receipt -H 'Content-Type: application/json' -d "{\"warehouse\":\"$T_WH\",\"supplier\":\"$T_CL\",\"lines\":[{\"product\":\"$T_MOUSE\",\"quantity\":10,\"price\":25}]}" | jget "['id']")
curl -sf -X POST $TBASE/api/documents/goods_receipt/$T_REC/post > /dev/null
check "pack trade-warehouse: receipt posts, Mouse stock 25 -> 35" \
  bash -c "curl -sf $TBASE/api/reports/stock | python3 -c \"import sys,json; rows={r['product_name']: r['balance'] for r in json.load(sys.stdin)}; assert rows['Mouse']==35.0, rows\""
kill $PK_PID 2>/dev/null || true
# accounting: QQS-aware sale, 1,120,000 VAT-inclusive (120,000 QQS inside).
rm -f /tmp/pack-acct.db
DATABASE_URL=sqlite:/tmp/pack-acct.db PORT=3037 ./target/debug/meta-erp configs/accounting/schema.yaml > /tmp/pack-acct.log 2>&1 &
PK_PID=$!
sleep 2
ABASE=http://localhost:3037
A_CL=$(curl -sf -X POST $ABASE/api/counterparties -H 'Content-Type: application/json' -d '{"name":"ACME Corp","phone":"+998 90 111 11 11","tin":"123456789"}' | jget "['id']")
A_INV=$(curl -sf -X POST $ABASE/api/sales_invoice -H 'Content-Type: application/json' -d "{\"client\":\"$A_CL\",\"lines\":[{\"description\":\"Consulting\",\"amount\":1120000,\"vat_amount\":120000}]}" | jget "['id']")
curl -sf -X POST $ABASE/api/documents/sales_invoice/$A_INV/post > /dev/null
check "pack accounting: sale splits QQS — 4010 Dr 1120000, 9010 Cr 1000000, 6410 Cr 120000" \
  bash -c "curl -sf $ABASE/api/reports/trial-balance | python3 -c \"import sys,json; d=json.load(sys.stdin); a={x['account']: x for x in d['accounts']}; assert a['4010']['debit']==1120000.0 and a['9010']['credit']==1000000.0 and a['6410']['credit']==120000.0 and d['total_balance']==0, a\""
kill $PK_PID 2>/dev/null || true
# payroll: timesheet (record-only) + salary 5,000,000 -> PIT 600,000, INPS 5,000, net 4,395,000.
rm -f /tmp/pack-pay.db
DATABASE_URL=sqlite:/tmp/pack-pay.db PORT=3038 ./target/debug/meta-erp configs/payroll/schema.yaml > /tmp/pack-pay.log 2>&1 &
PK_PID=$!
sleep 2
PBASE=http://localhost:3038
P_DEPT=$(curl -sf -X POST $PBASE/api/departments -H 'Content-Type: application/json' -d '{"name":"Sales"}' | jget "['id']")
P_EMP=$(curl -sf -X POST $PBASE/api/employees -H 'Content-Type: application/json' -d "{\"name\":\"Ali Valiyev\",\"department\":\"$P_DEPT\",\"position\":\"Manager\",\"salary_type\":\"monthly\",\"base_rate\":5000000,\"hire_date\":\"2025-01-15\"}" | jget "['id']")
P_TS=$(curl -sf -X POST $PBASE/api/timesheet -H 'Content-Type: application/json' -d "{\"employee\":\"$P_EMP\",\"month\":\"2026-12\",\"lines\":[{\"work_date\":\"2026-12-01\",\"hours\":8,\"day_type\":\"worked\"}]}" | jget "['id']")
curl -sf -X POST $PBASE/api/documents/timesheet/$P_TS/post > /dev/null
check "pack payroll: timesheet posts as record-only" \
  bash -c "curl -sf $PBASE/api/timesheet/$P_TS | python3 -c \"import sys,json; assert json.load(sys.stdin)['posted']==1\""
P_SAL=$(curl -sf -X POST $PBASE/api/salary -H 'Content-Type: application/json' -d "{\"employee\":\"$P_EMP\",\"month\":\"2026-12\",\"lines\":[{\"earning_type\":\"base\",\"amount\":5000000}]}" | jget "['id']")
curl -sf -X POST $PBASE/api/documents/salary/$P_SAL/post > /dev/null
check "pack payroll: salary 5,000,000 -> 6710 Cr 5,000,000 / Dr 605,000, 6410 Cr 600,000" \
  bash -c "curl -sf $PBASE/api/reports/trial-balance | python3 -c \"import sys,json; d=json.load(sys.stdin); a={x['account']: x for x in d['accounts']}; assert a['6710']['credit']==5000000.0 and a['6710']['debit']==605000.0 and a['6410']['credit']==600000.0 and d['total_balance']==0, a\""
kill $PK_PID 2>/dev/null || true
# crm: won deal 5,000,000 -> sales funnel report.
rm -f /tmp/pack-crm.db
DATABASE_URL=sqlite:/tmp/pack-crm.db PORT=3039 ./target/debug/meta-erp configs/crm/schema.yaml > /tmp/pack-crm.log 2>&1 &
PK_PID=$!
sleep 2
CBASE=http://localhost:3039
C_LEAD=$(curl -sf -X POST $CBASE/api/leads -H 'Content-Type: application/json' -d '{"name":"Dilnoza Karimova","phone":"+998 90 444 44 44","email":"d@example.com","source":"website","status":"new"}' | jget "['id']")
C_CL=$(curl -sf -X POST $CBASE/api/clients -H 'Content-Type: application/json' -d '{"name":"ACME Corp","phone":"+998 90 111 11 11","email":"info@acme.example"}' | jget "['id']")
C_DEAL=$(curl -sf -X POST $CBASE/api/deal -H 'Content-Type: application/json' -d "{\"client\":\"$C_CL\",\"lead\":\"$C_LEAD\",\"stage\":\"won\",\"amount\":5000000,\"close_date\":\"2026-12-07\"}" | jget "['id']")
curl -sf -X POST $CBASE/api/documents/deal/$C_DEAL/post > /dev/null
check "pack crm: won deal posts (record-only) and the funnel shows 5,000,000 won" \
  bash -c "curl -sf $CBASE/api/deal/$C_DEAL | python3 -c \"import sys,json; assert json.load(sys.stdin)['posted']==1\" && curl -sf $CBASE/api/reports/custom/sales_funnel | python3 -c \"import sys,json; rows=json.load(sys.stdin)['rows']; assert any(r.get('stage')=='won' and r.get('m_0')==5000000 for r in rows), rows\""
kill $PK_PID 2>/dev/null || true
# production: 100 planks in, 5 chairs out (50 planks consumed).
rm -f /tmp/pack-prod.db
DATABASE_URL=sqlite:/tmp/pack-prod.db PORT=3040 ./target/debug/meta-erp configs/production/schema.yaml > /tmp/pack-prod.log 2>&1 &
PK_PID=$!
sleep 2
DBASE=http://localhost:3040
D_WH=$(curl -sf -X POST $DBASE/api/warehouses -H 'Content-Type: application/json' -d '{"name":"Main"}' | jget "['id']")
D_PLANK=$(curl -sf -X POST $DBASE/api/items -H 'Content-Type: application/json' -d '{"code":"M-PLANK","name":"Wood plank","kind":"material","unit":"pcs","price":50000}' | jget "['id']")
D_CHAIR=$(curl -sf -X POST $DBASE/api/items -H 'Content-Type: application/json' -d '{"code":"F-CHAIR","name":"Wooden chair","kind":"finished_good","unit":"pcs","price":400000}' | jget "['id']")
D_REC=$(curl -sf -X POST $DBASE/api/goods_receipt -H 'Content-Type: application/json' -d "{\"warehouse\":\"$D_WH\",\"supplier\":\"Timber LLC\",\"lines\":[{\"item\":\"$D_PLANK\",\"quantity\":100,\"price\":50000}]}" | jget "['id']")
curl -sf -X POST $DBASE/api/documents/goods_receipt/$D_REC/post > /dev/null
D_BOM=$(curl -sf -X POST $DBASE/api/bill_of_materials -H 'Content-Type: application/json' -d "{\"product\":\"$D_CHAIR\",\"lines\":[{\"material\":\"$D_PLANK\",\"quantity\":10}]}" | jget "['id']")
curl -sf -X POST $DBASE/api/documents/bill_of_materials/$D_BOM/post > /dev/null
D_PO=$(curl -sf -X POST $DBASE/api/production_order -H 'Content-Type: application/json' -d "{\"warehouse\":\"$D_WH\",\"product\":\"$D_CHAIR\",\"output_quantity\":5,\"lines\":[{\"material\":\"$D_PLANK\",\"quantity\":50}]}" | jget "['id']")
curl -sf -X POST $DBASE/api/documents/production_order/$D_PO/post > /dev/null
check "pack production: 5 chairs produced — 50 planks left, 5 chairs in stock" \
  bash -c "curl -sf $DBASE/api/reports/stock | python3 -c \"import sys,json; rows={r['product_name']: r['balance'] for r in json.load(sys.stdin)}; assert rows['Wood plank']==50.0 and rows['Wooden chair']==5.0, rows\""
kill $PK_PID 2>/dev/null || true
# pos-offline: barcode product, receipt 10 in, cash sale 1 out.
rm -f /tmp/pack-pos.db
DATABASE_URL=sqlite:/tmp/pack-pos.db PORT=3041 ./target/debug/meta-erp configs/pos-offline/schema.yaml > /tmp/pack-pos.log 2>&1 &
PK_PID=$!
sleep 2
OBASE=http://localhost:3041
O_WH=$(curl -sf -X POST $OBASE/api/warehouses -H 'Content-Type: application/json' -d '{"name":"Shop"}' | jget "['id']")
O_CASH=$(curl -sf -X POST $OBASE/api/cashiers -H 'Content-Type: application/json' -d '{"name":"Nodira"}' | jget "['id']")
O_PROD=$(curl -sf -X POST $OBASE/api/products -H 'Content-Type: application/json' -d '{"code":"P-001","name":"Laptop","price":1200,"barcode":"4780001234567"}' | jget "['id']")
check "pack pos-offline: barcode lookup finds the product" \
  bash -c "curl -sf $OBASE/api/products | python3 -c \"import sys,json; rows=json.load(sys.stdin); assert any(r.get('barcode')=='4780001234567' for r in rows), rows\""
O_REC=$(curl -sf -X POST $OBASE/api/goods_receipt -H 'Content-Type: application/json' -d "{\"warehouse\":\"$O_WH\",\"supplier\":\"Supplier LLC\",\"lines\":[{\"product\":\"$O_PROD\",\"quantity\":10,\"price\":1200}]}" | jget "['id']")
curl -sf -X POST $OBASE/api/documents/goods_receipt/$O_REC/post > /dev/null
O_SALE=$(curl -sf -X POST $OBASE/api/cash_sale -H 'Content-Type: application/json' -d "{\"warehouse\":\"$O_WH\",\"cashier\":\"$O_CASH\",\"payment_method\":\"cash\",\"lines\":[{\"product\":\"$O_PROD\",\"quantity\":1,\"price\":1200}]}" | jget "['id']")
curl -sf -X POST $OBASE/api/documents/cash_sale/$O_SALE/post > /dev/null
check "pack pos-offline: cash sale posts, stock 10 -> 9" \
  bash -c "curl -sf $OBASE/api/reports/stock | python3 -c \"import sys,json; rows=json.load(sys.stdin); assert len(rows)==1 and rows[0]['balance']==9.0, rows\""
kill $PK_PID 2>/dev/null || true

echo "== v1.0, block 4: OpenAPI + docs + plugin CLI (main server) =="
check "openapi: GET /api/openapi.json is OpenAPI 3.0.3 with the schema entities" \
  bash -c "curl -sf $BASE/api/openapi.json | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['openapi']=='3.0.3' and 'products' in d['components']['schemas'] and 'sales_invoice' in d['components']['schemas'] and '/api/products' in d['paths'] and '/api/documents/sales_invoice/{id}/post' in d['paths'], d\""
check "openapi: docs page is interactive and offline (try-it, no CDN)" \
  bash -c "curl -sf $BASE/api/docs | grep -q 'data-try-it' && curl -sf $BASE/api/docs | grep -q 'Try it' && ! curl -sf $BASE/api/docs | grep -qi 'unpkg\|jsdelivr\|cdnjs'"
rm -rf /tmp/plugin-smoke
mkdir -p /tmp/plugin-smoke && cp schema.yaml /tmp/plugin-smoke/schema.yaml && cp -r scripts /tmp/plugin-smoke/scripts
check "plugin: list on an empty dir reports no plugins" \
  bash -c "./target/debug/meta-erp plugin list /tmp/plugin-smoke/schema.yaml | grep -qi 'no plugins installed'"
check "plugin: install examples/plugin-hello, list shows it" \
  bash -c "./target/debug/meta-erp plugin install examples/plugin-hello/ /tmp/plugin-smoke/schema.yaml | grep -qi 'hello' && ./target/debug/meta-erp plugin list /tmp/plugin-smoke/schema.yaml | grep -q 'hello'"
check "plugin: uninstall removes it" \
  bash -c "./target/debug/meta-erp plugin uninstall hello /tmp/plugin-smoke/schema.yaml && ./target/debug/meta-erp plugin list /tmp/plugin-smoke/schema.yaml | grep -qi 'no plugins installed'"
check "flutter: mobile app exists (pubspec com.metaerp.app + Director/Warehouse/Sales/Settings screens)" \
  bash -c "grep -q 'com.metaerp.app' mobile_flutter/android/app/build.gradle.kts && test -f mobile_flutter/lib/screens/dashboard_screen.dart && test -f mobile_flutter/lib/screens/warehouse_screen.dart && test -f mobile_flutter/lib/screens/sales_screen.dart && test -f mobile_flutter/lib/screens/settings_screen.dart"
check "flutter: offline cache + barcode lookup modules present" \
  bash -c "test -f mobile_flutter/lib/offline_cache.dart && test -f mobile_flutter/lib/barcode.dart && test -f mobile_flutter/README.md"
check "flutter: SDK clients exist (python, typescript, dart)" \
  bash -c "test -f sdk/python/meta_erp/client.py && test -f sdk/typescript/src/index.ts && test -f sdk/dart/lib/meta_erp.dart && test -f docs/sdk.md"

echo
echo "PASS=$PASS FAIL=$FAIL"
test "$FAIL" = 0
