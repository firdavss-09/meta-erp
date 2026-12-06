# Security smoke-test patch (v1.0, block 2)

`smoke-test.sh` is owned by the coordinator — this file is the exact
patch to apply to it. All anchors are line numbers in the current
`smoke-test.sh` (branch `b2-security`, HEAD `dec12d9` + this
workstream's changes). Apply the blocks in order; each block says
what it replaces or where it goes.

**Why a patch is needed at all:** on a fresh RBAC database the admin
user is created with `must_change_password = 1`, so the very first
`POST /api/login` with `admin` / `admin` no longer returns a normal
token — it returns `{"must_change_password": true, "token":
<limited>}`. Every later use of `ADMIN_TOK` breaks unless the
password is changed first (block A) and the new password is used
everywhere after (blocks B, C). The cashier is unaffected
(`must_change_password` is set for admin only).

**Schema changes this patch relies on** (already in
`examples/rbac-shop/schema.yaml`): `cost_price` on products,
`organization` on `sales_invoice` + `goods_receipt`, cashier
`row_filters` (sales_invoice + goods_receipt on `organization`) and
`hidden_fields` (products: `[cost_price]`), and cashier gains `read`
on `sales_invoice` (without it the RLS list checks would 403 —
create + post alone never list anything). No existing RBAC check
breaks: cashier GET/POST `goods_receipt` is still 403, stock report
still 403, jobs still 403.

## Block A — forced admin password change (INSERT after line 672, before line 674)

Anchor: line 672-673 is the `wrong password is 401` check; line 674
is `ADMIN_TOK=$(curl -sf ... '{"username":"admin","password":"admin"}' ...)`.
Insert this block between them:

```bash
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
```

## Block B — new admin password everywhere (REPLACE lines 674-677)

Replace:

```bash
ADMIN_TOK=$(curl -sf -X POST $RBASE/api/login -H 'Content-Type: application/json' -d '{"username":"admin","password":"admin"}' | jget "['token']")
CASH_TOK=$(curl -sf -X POST $RBASE/api/login -H 'Content-Type: application/json' -d '{"username":"cashier","password":"cashier"}' | jget "['token']")
check "admin login returns a token with role admin" \
  bash -c "curl -sf -X POST $RBASE/api/login -H 'Content-Type: application/json' -d '{\"username\":\"admin\",\"password\":\"admin\"}' | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['role']=='admin' and len(d['token'])==36, d\""
```

with:

```bash
ADMIN_TOK=$(curl -sf -X POST $RBASE/api/login -H 'Content-Type: application/json' -d '{"username":"admin","password":"admin-2026!"}' | jget "['token']")
CASH_TOK=$(curl -sf -X POST $RBASE/api/login -H 'Content-Type: application/json' -d '{"username":"cashier","password":"cashier"}' | jget "['token']")
check "admin login returns a token with role admin" \
  bash -c "curl -sf -X POST $RBASE/api/login -H 'Content-Type: application/json' -d '{\"username\":\"admin\",\"password\":\"admin-2026!\"}' | python3 -c \"import sys,json; d=json.load(sys.stdin); assert d['role']=='admin' and len(d['token'])==36, d\""
```

(`CASH_TOK` is unchanged — the cashier has no forced change.)

## Block C — FLS on the product list (INSERT after lines 678-679)

Anchor: lines 678-679 are the `admin reads 6 products (seeded)`
check. Insert after it:

```bash
check "cashier product list has no cost_price (FLS)" \
  bash -c "curl -sf -H \"Authorization: Bearer $CASH_TOK\" $RBASE/api/products | python3 -c \"import sys,json; rows=json.load(sys.stdin); assert rows and all('cost_price' not in r for r in rows), rows\""
check "admin product list has cost_price (FLS)" \
  bash -c "curl -sf -H \"Authorization: Bearer $ADMIN_TOK\" $RBASE/api/products | python3 -c \"import sys,json; rows=json.load(sys.stdin); assert rows and all('cost_price' in r for r in rows), rows\""
check "admin reads one product with cost_price by id (FLS)" \
  bash -c "curl -sf -H \"Authorization: Bearer $ADMIN_TOK\" $RBASE/api/products/$RPROD | python3 -c \"import sys,json; assert 'cost_price' in json.load(sys.stdin)\""
check "cashier reads one product by id without cost_price (FLS)" \
  bash -c "curl -sf -H \"Authorization: Bearer $CASH_TOK\" $RBASE/api/products/$RPROD | python3 -c \"import sys,json; assert 'cost_price' not in json.load(sys.stdin)\""
```

Note: `$RPROD` is assigned a few lines below (line ~690 in the
current file: `RPROD=$(curl -sf ... $RBASE/api/products | jget
"[0]['id']")`). The two by-id checks must therefore go AFTER that
assignment, not here — put the first two checks here and the by-id
pair right after the `RPROD`/`RWH`/`RCLIENT` assignments.

## Block D — RLS on the sales-invoice list (INSERT after the "cashier posts the sales invoice" check, before line 698)

Anchor: the `RINV` creation + `cashier posts the sales invoice`
check (lines ~693-697); line 698 is the `ADMIN_COOKIE=` assignment.
Insert between them:

```bash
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
```

## Block E — cookie login with the new password (REPLACE line 698)

Replace:

```bash
ADMIN_COOKIE=$(curl -s -i -X POST $RBASE/login --data-urlencode "username=admin" --data-urlencode "password=<redacted>" | grep -i '^set-cookie:' | sed 's/^[^:]*: //i; s/;.*//' | tr -d '\r')
```

with:

```bash
ADMIN_COOKIE=$(curl -s -i -X POST $RBASE/login --data-urlencode "username=admin" --data-urlencode "password=<redacted>" | grep -i '^set-cookie:' | sed 's/^[^:]*: //i; s/;.*//' | tr -d '\r')
```

(`CASH_COOKIE` on line 699 is unchanged.)

## Block F — UI FLS + change-password page (INSERT after line 699)

Anchor: lines 698-699 are the cookie assignments. Insert after
line 699, before the `cookie login works: admin opens /ui/jobs`
check:

```bash
check "cashier UI product table hides the cost_price column (FLS)" \
  bash -c "! curl -sf -H \"Cookie: $CASH_COOKIE\" $RBASE/ui/products | grep -q '<th>cost_price</th>'"
check "admin UI product table shows the cost_price column (FLS)" \
  bash -c "curl -sf -H \"Cookie: $ADMIN_COOKIE\" $RBASE/ui/products | grep -q '<th>cost_price</th>'"
check "GET /ui/change-password renders the form" \
  bash -c "curl -sf -H \"Authorization: Bearer $ADMIN_TOK\" $RBASE/ui/change-password | grep -q 'Change your password'"
```

NOTE: the FLS checks grep for the `<th>` header, not the bare
string `cost_price` — the "Add new" form still renders an input
named `cost_price` for every role (the form is out of the block-2
FLS scope, which covers only the table/detail rendering helpers).
A cashier cannot submit it anyway (no `create` on products → 403);
only the field *name* is visible, never a value.

## Block G — change-password guards, admin reset, TOTP (INSERT before line 736)

Anchor: line 736 is `kill $RBAC_PID 2>/dev/null || true` at the end
of the RBAC section (after the jobs checks). Insert before it:

```bash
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
```

### TOTP snippet (Python — hashlib/hmac, 30 s steps, 6 digits, ±1 window)

The smoke test computes codes with this script (saved to
`/tmp/totp_check.py` by the block below and run once). It exercises
the whole 2FA flow against the live server: setup → verify → login
without a code (401 `totp_required`) → login with a code (200) →
disable → login without a code again (200). It runs last, on the
admin user, and leaves 2FA disabled so nothing after it is affected.

```python
#!/usr/bin/env python3
"""TOTP check for the meta-erp smoke test (v1.0, block 2).
Usage: python3 /tmp/totp_check.py <base_url> <admin_token> <admin_password>
Computes RFC 6238 codes with hashlib/hmac: 30 s steps, 6 digits,
+/-1 step window (tries t-30, t, t+30, like the server).
"""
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
    """All codes valid right now: steps t-30, t, t+30 (6 digits)."""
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
code = totp_codes(setup["secret"])[1]  # the current step

status, verify = call("POST", "/api/2fa/verify", TOKEN, {"code": "000000"})
assert status == 401, (status, verify)  # a wrong code must not enable 2FA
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
```

Smoke-test block (insert before line 736, after the reset checks
above):

```bash
# v1.0, block 2 (TOTP): the Python snippet above does setup -> verify
# -> login without code (401 totp_required) -> login with code (200)
# -> disable -> plain login works again.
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
```

## New routes this patch assumes (coordinator wires them in main.rs)

```rust
.route("/ui/change-password", get(auth::change_password_page))
.route("/api/change-password", post(auth::change_password_api))
.route("/api/users/{username}/reset-password", post(auth::reset_password_api))
.route("/api/2fa/setup", post(auth::twofa_setup))
.route("/api/2fa/verify", post(auth::twofa_verify))
.route("/api/2fa/disable", post(auth::twofa_disable))
```
