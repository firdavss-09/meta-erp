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
  bash -c "curl -sf $BASE/ui/menu | grep -q Products"
check "GET /ui/products has table + add form" \
  bash -c "curl -sf $BASE/ui/products | grep -q 'Add new' && curl -sf $BASE/ui/products | grep -q Laptop"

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
  bash -c "curl -sf -X POST $BASE/api/documents/goods_receipt/$DOC2/post > /dev/null; curl -sf $BASE/ui/goods_receipt/$DOC2 | grep -q 'Unpost document'; curl -sf -X POST $BASE/api/documents/goods_receipt/$DOC2/unpost > /dev/null"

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
check "UI creation form has + Add Row" \
  bash -c "curl -sf $BASE/ui/sales_invoice | grep -q 'Add Row'"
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
check "index shell has dashboard + toast container" \
  bash -c "curl -sf $BASE/ | grep -q 'Dashboard' && curl -sf $BASE/ | grep -q 'id=\"toasts\"'"
check "dashboard shows stock cards" \
  bash -c "curl -sf $BASE/ui/dashboard | grep -q 'Stock balances' && curl -sf $BASE/ui/dashboard | grep -q Laptop && curl -sf $BASE/ui/dashboard | grep -q Mouse"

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
  bash -c "curl -sf -X POST $BASE/api/sales_invoice -H 'Content-Type: application/json' -d '{\"warehouse\":\"$WH\",\"client\":\"$CLIENT\",\"payment_method\":\"card\",\"lines\":[]}' | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['payment_method']=='card', d\""
check "POST sales_invoice with payment_method bitcoin is rejected (400)" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST $BASE/api/sales_invoice -H 'Content-Type: application/json' -d '{\"warehouse\":\"$WH\",\"client\":\"$CLIENT\",\"payment_method\":\"bitcoin\"}')\" = 400"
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
ADMIN_TOK=$(curl -sf -X POST $RBASE/api/login -H 'Content-Type: application/json' -d '{"username":"admin","password":"admin"}' | jget "['token']")
CASH_TOK=$(curl -sf -X POST $RBASE/api/login -H 'Content-Type: application/json' -d '{"username":"cashier","password":"cashier"}' | jget "['token']")
check "admin login returns a token with role admin" \
  bash -c "curl -sf -X POST $RBASE/api/login -H 'Content-Type: application/json' -d '{\"username\":\"admin\",\"password\":\"admin\"}' | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['role']=='admin' and len(d['token'])==36, d\""
check "admin reads 6 products (seeded)" \
  bash -c "curl -sf -H \"Authorization: Bearer $ADMIN_TOK\" $RBASE/api/products | python3 -c \"import sys,json; assert len(json.load(sys.stdin))==6\""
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
RINV=$(curl -sf -H "Authorization: Bearer $CASH_TOK" -H 'Content-Type: application/json' -d "{\"warehouse\":\"$RWH\",\"client\":\"$RCLIENT\",\"lines\":[{\"product\":\"$RPROD\",\"quantity\":1,\"price\":1500}]}" $RBASE/api/sales_invoice | jget "['id']")
check "cashier creates a sales invoice (201)" \
  bash -c "test -n '$RINV'"
check "cashier posts the sales invoice" \
  bash -c "curl -sf -X POST -H \"Authorization: Bearer $CASH_TOK\" $RBASE/api/documents/sales_invoice/$RINV/post | python3 -c \"import sys,json; assert json.load(sys.stdin)['posted'] is True\""
ADMIN_COOKIE=$(curl -s -i -X POST $RBASE/login --data-urlencode "username=admin" --data-urlencode "password=admin" | grep -i '^set-cookie:' | sed 's/^[^:]*: //i; s/;.*//' | tr -d '\r')
CASH_COOKIE=$(curl -s -i -X POST $RBASE/login --data-urlencode "username=cashier" --data-urlencode "password=cashier" | grep -i '^set-cookie:' | sed 's/^[^:]*: //i; s/;.*//' | tr -d '\r')
check "cookie login works: admin opens /ui/jobs" \
  bash -c "curl -sf -H \"Cookie: $ADMIN_COOKIE\" $RBASE/ui/jobs | grep -q 'low_stock_check'"
check "cashier menu shows Products but hides Goods Receipt" \
  bash -c "curl -sf -H \"Cookie: $CASH_COOKIE\" $RBASE/ui/menu | grep -q Products && ! curl -sf -H \"Cookie: $CASH_COOKIE\" $RBASE/ui/menu | grep -q 'Goods Receipt'"
check "cashier GET /ui/goods_receipt is 403" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' -H \"Cookie: $CASH_COOKIE\" $RBASE/ui/goods_receipt)\" = 403"
check "unauthenticated GET /ui/menu is 401" \
  bash -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' $RBASE/ui/menu)\" = 401"
check "GET /login shows the login page" \
  bash -c "curl -sf $RBASE/login | grep -q 'Sign in to continue'"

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
  bash -c "curl -sf -H \"Cookie: $ADMIN_COOKIE\" $RBASE/ui/jobs | grep -q 'Run history' && curl -sf -H \"Cookie: $ADMIN_COOKIE\" $RBASE/ui/jobs | grep -q 'LOW: Laptop'"
check "main server Jobs page lists backup + low_stock_check (open mode)" \
  bash -c "curl -sf $BASE/ui/jobs | grep -q backup && curl -sf $BASE/ui/jobs | grep -q low_stock_check"
kill $RBAC_PID 2>/dev/null || true
rm -rf backups

echo
echo "PASS=$PASS FAIL=$FAIL"
test "$FAIL" = 0
