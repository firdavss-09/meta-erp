//! Payment webhooks for Uzbekistan (v1.0, block 3): Click, Payme and
//! Uzum.
//!
//! Each provider calls OUR server when a customer pays. The handlers
//! verify the provider's signature FIRST (a forged callback must never
//! mark an order paid), then record the payment in the `_payments`
//! table (created lazily with `CREATE TABLE IF NOT EXISTS` —
//! deliberately not in `db::init_from_schema`, like `_report_variants`).
//!
//! Secrets come from the environment — never from code or the schema:
//! `CLICK_SECRET` + `CLICK_SERVICE_ID`, `PAYME_KEY` (+ `PAYME_LOGIN`,
//! default `Paycom`), `UZUM_SECRET` (+ `UZUM_MERCHANT_ID`). A handler
//! with its secret unset answers 500 "provider not configured" and
//! records nothing.
//!
//! Signature schemes (per the providers' public documentation):
//! * Click SHOP API — MD5 `sign_string` over the request fields and
//!   the secret key. Prepare (action=0):
//!   `md5(click_trans_id + service_id + SECRET + merchant_trans_id
//!   + amount + action + sign_time)`; Complete (action=1) inserts
//!   `merchant_prepare_id` between `merchant_trans_id` and `amount`.
//!   Amounts are compared as exact strings in the signature and as
//!   Decimals against the order total.
//! * Payme Merchant API — JSON-RPC 2.0 with HTTP Basic auth
//!   `Paycom:<cashbox key>` (base64). Methods: CheckPerformTransaction,
//!   CreateTransaction, PerformTransaction, CancelTransaction,
//!   CheckTransaction, GetStatement. Amounts are in TIYIN
//!   (1 UZS = 100 tiyin). A transaction created by Payme expires 12 h
//!   after its `time`.
//! * Uzum — HMAC-SHA256 (hex, lowercase) of the RAW request body with
//!   the merchant secret, in the `X-Signature` header. The signed
//!   payload shape differs between Uzum products (Checkout vs Pay
//!   acquiring), so this handler documents its expected JSON fields
//!   below and the merchant must confirm them against their Uzum
//!   contract before going live — the HMAC construction itself is
//!   the standard one.
//!
//! HTTP STATUS NOTE: the providers' own docs usually ask for HTTP 200
//! with the error carried in the body (Payme: always 200; Click: the
//! `error` field). This engine instead answers 403 (Click/Uzum) or
//! 401 (Payme) for a failed signature — the provider's error code is
//! still in the body either way, and a forged callback must be loud,
//! not a quiet 200. Keep this in mind when reading provider logs.
//!
//! The handlers are NOT wired in main.rs — the coordinator adds the
//! routes (see the route lines at the bottom of this file). They need
//! no auth middleware entry in open mode (the uz-enterprise schema has
//! no `roles:`); in RBAC mode the coordinator must add the three paths
//! to the public list in `auth::auth_middleware`, because the
//! providers cannot log in.
//!
//! Route lines for the coordinator (main.rs):
//! ```rust
//! .route("/api/payments/click", post(uz_payments::click_webhook))
//! .route("/api/payments/payme", post(uz_payments::payme_webhook))
//! .route("/api/payments/uzum", post(uz_payments::uzum_webhook))
//! .route("/api/payments/bank-client", get(uz_payments::bank_client_export))
//! ```
//! Auth mapping: public (no session) — the signature IS the auth.
//! The `_payments` rows are readable by any logged-in user via the
//! generic list endpoint only if a schema exposes them; they are a
//! system table and are not in any schema.

use std::collections::HashMap;

use axum::{
    extract::State,
    http::{HeaderMap, Request, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use rust_decimal::Decimal;
use serde_json::{json, Value as JsonValue};
use sha2::{Digest, Sha256};
use std::str::FromStr;

use crate::api::ApiState;
use crate::db::{self, AnyPool};
use crate::error::ApiError;
use crate::uz_tax;

// ---------------------------------------------------------------------------
// Small crypto helpers — hand-rolled so this module adds no dependency.
// MD5 (RFC 1321), HMAC-SHA256 (RFC 2104, via the sha2 crate already in
// the tree), hex, constant-time compare, base64 decode.
// ---------------------------------------------------------------------------

/// MD5 hex digest (lowercase), RFC 1321. Click signs with MD5, and no
/// md5 crate is in the tree — this is the standard algorithm, verified
/// against the RFC test vectors in the unit tests below.
pub fn md5_hex(data: &[u8]) -> String {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20,
        5, 9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
        6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
        0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
        0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
        0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
        0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
        0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
        0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];
    let mut a0: u32 = 0x67452301;
    let mut b0: u32 = 0xefcdab89;
    let mut c0: u32 = 0x98badcfe;
    let mut d0: u32 = 0x10325476;

    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut m = [0u32; 16];
        for (i, word) in m.iter_mut().enumerate() {
            *word = u32::from_le_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (mut f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            f = f
                .wrapping_add(a)
                .wrapping_add(K[i])
                .wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = String::with_capacity(32);
    for word in [a0, b0, c0, d0] {
        for byte in word.to_le_bytes() {
            out.push_str(&format!("{:02x}", byte));
        }
    }
    out
}

/// HMAC-SHA256 (RFC 2104) over `msg` with `key`, lowercase hex.
pub fn hmac_sha256_hex(key: &[u8], msg: &[u8]) -> String {
    let mut k = key.to_vec();
    if k.len() > 64 {
        k = Sha256::digest(&k).to_vec();
    }
    k.resize(64, 0);
    let ipad: Vec<u8> = k.iter().map(|b| b ^ 0x36).collect();
    let opad: Vec<u8> = k.iter().map(|b| b ^ 0x5c).collect();
    let mut inner = Sha256::new();
    inner.update(&ipad);
    inner.update(msg);
    let inner_hash = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(&opad);
    outer.update(inner_hash);
    let hash = outer.finalize();
    hash.iter().map(|b| format!("{:02x}", b)).collect()
}

/// Constant-time equality: no early exit on the first differing byte,
/// so a timing probe cannot guess a signature character by character.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Base64 decode (standard alphabet, padding required at the end).
/// Needed for Payme's Basic auth header; hand-rolled, no new dep.
pub fn base64_decode(input: &str) -> Result<Vec<u8>, &'static str> {
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.len() % 4 != 0 {
        return Err("base64 length must be a multiple of 4");
    }
    let val = |b: u8| -> Result<u8, &'static str> {
        match b {
            b'A'..=b'Z' => Ok(b - b'A'),
            b'a'..=b'z' => Ok(b - b'a' + 26),
            b'0'..=b'9' => Ok(b - b'0' + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err("invalid base64 character"),
        }
    };
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    for chunk in clean.chunks_exact(4) {
        let pad = chunk.iter().filter(|&&b| b == b'=').count();
        if pad > 2 || (pad > 0 && chunk[..4 - pad].iter().any(|&b| b == b'=')) {
            return Err("misplaced base64 padding");
        }
        let mut n: u32 = 0;
        for (i, &b) in chunk.iter().enumerate() {
            if b == b'=' {
                if i < 2 {
                    return Err("misplaced base64 padding");
                }
            } else {
                n |= (val(b)? as u32) << (18 - 6 * i);
            }
        }
        out.push((n >> 16) as u8);
        if pad < 2 {
            out.push((n >> 8) as u8);
        }
        if pad < 1 {
            out.push(n as u8);
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Request body parsing — Click sends form-urlencoded, Payme/Uzum JSON.
// ---------------------------------------------------------------------------

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(b) => {
                        out.push(b);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_form(body: &[u8]) -> HashMap<String, String> {
    let text = String::from_utf8_lossy(body);
    let mut map = HashMap::new();
    for pair in text.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        map.insert(percent_decode(k), percent_decode(v));
    }
    map
}

/// Parse a provider callback body into string fields: JSON object
/// (numbers/bools rendered as their JSON text) or form-urlencoded.
pub fn parse_body_fields(body: &[u8]) -> HashMap<String, String> {
    let trimmed = body.trim_ascii();
    if trimmed.starts_with(b"{") {
        if let Ok(value) = serde_json::from_slice::<JsonValue>(trimmed) {
            if let Some(obj) = value.as_object() {
                return obj
                    .iter()
                    .map(|(k, v)| {
                        let s = match v {
                            JsonValue::String(s) => s.clone(),
                            JsonValue::Number(n) => n.to_string(),
                            JsonValue::Bool(b) => b.to_string(),
                            JsonValue::Null => String::new(),
                            other => other.to_string(),
                        };
                        (k.clone(), s)
                    })
                    .collect();
            }
        }
    }
    parse_form(body)
}

// ---------------------------------------------------------------------------
// _payments table
// ---------------------------------------------------------------------------

/// One recorded payment. `amount` is an exact Decimal kept as text;
/// `status` is one of `prepared | completed | cancelled | failed`.
//
// The whole row shape is the _payments table's contract (a future
// GET /api/payments list endpoint reads every field); allow(dead_code)
// on the struct until then.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct PaymentRow {
    pub id: String,
    pub provider: String,
    pub provider_tx_id: String,
    pub order_id: Option<String>,
    pub amount: Decimal,
    pub currency: String,
    pub status: String,
    pub raw_json: String,
    pub created_at: String,
    pub updated_at: String,
}

pub async fn ensure_payments_table(pool: &AnyPool) -> Result<(), ApiError> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS _payments (\
         id TEXT PRIMARY KEY, provider TEXT NOT NULL, \
         provider_tx_id TEXT NOT NULL, order_id TEXT, \
         amount TEXT NOT NULL, currency TEXT NOT NULL DEFAULT 'UZS', \
         status TEXT NOT NULL, raw_json TEXT NOT NULL, \
         created_at TEXT NOT NULL, updated_at TEXT NOT NULL, \
         UNIQUE(provider, provider_tx_id))",
    )
    .execute(pool)
    .await?;
    Ok(())
}

fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339()
}

fn now_millis() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub async fn find_payment(
    pool: &AnyPool,
    provider: &str,
    provider_tx_id: &str,
) -> Result<Option<PaymentRow>, ApiError> {
    ensure_payments_table(pool).await?;
    let row = sqlx::query(
        "SELECT id, provider, provider_tx_id, order_id, amount, currency, \
         status, raw_json, created_at, updated_at FROM _payments \
         WHERE provider = $1 AND provider_tx_id = $2",
    )
    .bind(provider)
    .bind(provider_tx_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else { return Ok(None) };
    let j = db::row_to_json(&row);
    Ok(Some(PaymentRow {
        id: j["id"].as_str().unwrap_or("").to_string(),
        provider: j["provider"].as_str().unwrap_or("").to_string(),
        provider_tx_id: j["provider_tx_id"].as_str().unwrap_or("").to_string(),
        order_id: j["order_id"].as_str().map(|s| s.to_string()),
        amount: j["amount"]
            .as_str()
            .and_then(|s| Decimal::from_str(s).ok())
            .or_else(|| db::json_to_decimal(&j["amount"]))
            .unwrap_or(Decimal::ZERO),
        currency: j["currency"].as_str().unwrap_or("UZS").to_string(),
        status: j["status"].as_str().unwrap_or("").to_string(),
        raw_json: j["raw_json"].as_str().unwrap_or("").to_string(),
        created_at: j["created_at"].as_str().unwrap_or("").to_string(),
        updated_at: j["updated_at"].as_str().unwrap_or("").to_string(),
    }))
}

#[allow(clippy::too_many_arguments)]
pub async fn insert_payment(
    pool: &AnyPool,
    provider: &str,
    provider_tx_id: &str,
    order_id: Option<&str>,
    amount: Decimal,
    currency: &str,
    status: &str,
    raw_json: &str,
) -> Result<PaymentRow, ApiError> {
    ensure_payments_table(pool).await?;
    let id = uuid::Uuid::new_v4().to_string();
    let now = now_iso();
    sqlx::query(
        "INSERT INTO _payments (id, provider, provider_tx_id, order_id, \
         amount, currency, status, raw_json, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
    )
    .bind(&id)
    .bind(provider)
    .bind(provider_tx_id)
    .bind(order_id)
    .bind(amount.to_string())
    .bind(currency)
    .bind(status)
    .bind(raw_json)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await?;
    Ok(PaymentRow {
        id,
        provider: provider.to_string(),
        provider_tx_id: provider_tx_id.to_string(),
        order_id: order_id.map(|s| s.to_string()),
        amount,
        currency: currency.to_string(),
        status: status.to_string(),
        raw_json: raw_json.to_string(),
        created_at: now.clone(),
        updated_at: now,
    })
}

pub async fn update_payment_status(
    pool: &AnyPool,
    provider: &str,
    provider_tx_id: &str,
    status: &str,
) -> Result<(), ApiError> {
    sqlx::query(
        "UPDATE _payments SET status = $1, updated_at = $2 \
         WHERE provider = $3 AND provider_tx_id = $4",
    )
    .bind(status)
    .bind(now_iso())
    .bind(provider)
    .bind(provider_tx_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// The amount a customer must pay for a sales invoice: net lines total
/// + 12% QQS, exact Decimal. Returns `None` when the order does not
/// exist. (Reads `document_sales_invoice_lines` — the table the
/// engine creates for the sales_invoice document.)
pub async fn order_payable_total(
    pool: &AnyPool,
    order_id: &str,
) -> Result<Option<Decimal>, ApiError> {
    let exists: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM document_sales_invoice WHERE id = $1",
    )
    .bind(order_id)
    .fetch_one(pool)
    .await?;
    if exists == 0 {
        return Ok(None);
    }
    let rows = sqlx::query(
        "SELECT quantity, price FROM document_sales_invoice_lines \
         WHERE parent_id = $1",
    )
    .bind(order_id)
    .fetch_all(pool)
    .await?;
    let mut net = Decimal::ZERO;
    for row in rows {
        let j = db::row_to_json(&row);
        let qty = j
            .get("quantity")
            .and_then(db::json_to_decimal)
            .unwrap_or(Decimal::ZERO);
        let price = j
            .get("price")
            .and_then(db::json_to_decimal)
            .unwrap_or(Decimal::ZERO);
        net += qty * price;
    }
    Ok(Some(uz_tax::gross_from_net(net)))
}

// ---------------------------------------------------------------------------
// Click
// ---------------------------------------------------------------------------

/// Expected Click `sign_string` for a Prepare (action=0) request.
pub fn click_sign_prepare(
    click_trans_id: &str,
    service_id: &str,
    secret: &str,
    merchant_trans_id: &str,
    amount: &str,
    action: &str,
    sign_time: &str,
) -> String {
    md5_hex(
        format!(
            "{}{}{}{}{}{}{}",
            click_trans_id, service_id, secret, merchant_trans_id, amount, action, sign_time
        )
        .as_bytes(),
    )
}

/// Expected Click `sign_string` for a Complete (action=1) request —
/// the same fields plus `merchant_prepare_id` after `merchant_trans_id`.
pub fn click_sign_complete(
    click_trans_id: &str,
    service_id: &str,
    secret: &str,
    merchant_trans_id: &str,
    merchant_prepare_id: &str,
    amount: &str,
    action: &str,
    sign_time: &str,
) -> String {
    md5_hex(
        format!(
            "{}{}{}{}{}{}{}{}",
            click_trans_id,
            service_id,
            secret,
            merchant_trans_id,
            merchant_prepare_id,
            amount,
            action,
            sign_time
        )
        .as_bytes(),
    )
}

/// Verify a Click callback's `sign_string` (constant-time compare).
/// `params` holds the request fields as strings; `amount` is used
/// exactly as received — converting it to a number and back changes
/// its format and breaks the signature.
pub fn click_verify_sign(params: &HashMap<String, String>, secret: &str) -> bool {
    let get = |k: &str| params.get(k).map(|s| s.as_str()).unwrap_or("");
    let Some(received) = params.get("sign_string") else {
        return false;
    };
    let expected = if get("action") == "1" {
        click_sign_complete(
            get("click_trans_id"),
            get("service_id"),
            secret,
            get("merchant_trans_id"),
            get("merchant_prepare_id"),
            get("amount"),
            get("action"),
            get("sign_time"),
        )
    } else {
        click_sign_prepare(
            get("click_trans_id"),
            get("service_id"),
            secret,
            get("merchant_trans_id"),
            get("amount"),
            get("action"),
            get("sign_time"),
        )
    };
    ct_eq(expected.as_bytes(), received.as_bytes())
}

fn click_error_response(
    status: StatusCode,
    code: i64,
    note: &str,
    params: &HashMap<String, String>,
) -> Response {
    (
        status,
        Json(json!({
            "click_trans_id": params.get("click_trans_id").cloned().unwrap_or_default(),
            "merchant_trans_id": params.get("merchant_trans_id").cloned().unwrap_or_default(),
            "merchant_prepare_id": params.get("merchant_prepare_id").cloned().unwrap_or_default(),
            "merchant_confirm_id": 0,
            "error": code,
            "error_note": note,
        })),
    )
        .into_response()
}

fn click_ok_response(
    params: &HashMap<String, String>,
    prepare_id: &str,
    confirm_id: &str,
) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "click_trans_id": params.get("click_trans_id").cloned().unwrap_or_default(),
            "merchant_trans_id": params.get("merchant_trans_id").cloned().unwrap_or_default(),
            "merchant_prepare_id": prepare_id,
            "merchant_confirm_id": confirm_id,
            "error": 0,
            "error_note": "Success",
        })),
    )
        .into_response()
}

/// POST /api/payments/click — Click SHOP API Prepare (action=0) and
/// Complete (action=1). Form-urlencoded (or JSON) body.
///
/// NOTE: dead_code is allowed until the coordinator wires the route
/// in main.rs (see the route lines in this file's header docs) — the
/// handler is the module's public entry point, not dead code.
#[allow(dead_code)]
pub async fn click_webhook(
    State(state): State<ApiState>,
    req: Request<axum::body::Body>,
) -> Response {
    let secret = match std::env::var("CLICK_SECRET") {
        Ok(s) if !s.trim().is_empty() => s,
        _ => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "click_not_configured",
                    "error_note": "CLICK_SECRET is not set" })),
            )
                .into_response();
        }
    };
    let service_id = std::env::var("CLICK_SERVICE_ID").unwrap_or_default();
    let body = match axum::body::to_bytes(req.into_body(), 1024 * 1024).await {
        Ok(b) => b,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": format!("cannot read body: {}", e) })),
            )
                .into_response();
        }
    };
    let params = parse_body_fields(&body);
    // The signature is checked BEFORE anything touches the database.
    if !click_verify_sign(&params, &secret) {
        return click_error_response(StatusCode::FORBIDDEN, -1, "SIGN CHECK FAILED", &params);
    }
    if !service_id.is_empty() && params.get("service_id").map(|s| s.as_str()) != Some(service_id.as_str()) {
        return click_error_response(StatusCode::FORBIDDEN, -3, "SERVICE NOT FOUND", &params);
    }
    let click_trans_id = params.get("click_trans_id").cloned().unwrap_or_default();
    let merchant_trans_id = params.get("merchant_trans_id").cloned().unwrap_or_default();
    let amount_str = params.get("amount").cloned().unwrap_or_default();
    let action = params.get("action").cloned().unwrap_or_default();
    let raw_json = String::from_utf8_lossy(&body).into_owned();

    let result = click_handle(&state.pool, &params, &click_trans_id, &merchant_trans_id, &amount_str, &action, &raw_json).await;
    match result {
        Ok(resp) => resp,
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.message })),
        )
            .into_response(),
    }
}

async fn click_handle(
    pool: &AnyPool,
    params: &HashMap<String, String>,
    click_trans_id: &str,
    merchant_trans_id: &str,
    amount_str: &str,
    action: &str,
    raw_json: &str,
) -> Result<Response, ApiError> {
    let amount = Decimal::from_str(amount_str).unwrap_or(Decimal::ZERO);
    // The order total is the check that the amount is right.
    let Some(payable) = order_payable_total(pool, merchant_trans_id).await? else {
        return Ok(click_error_response(
            StatusCode::OK,
            -5,
            "USER DOES NOT EXIST",
            params,
        ));
    };
    if amount != payable {
        return Ok(click_error_response(
            StatusCode::OK,
            -2,
            "INCORRECT PARAMETER AMOUNT",
            params,
        ));
    }
    match action {
        "0" => {
            // Prepare: idempotent — a repeat returns the same prepare id.
            if let Some(existing) = find_payment(pool, "click", click_trans_id).await? {
                if existing.status == "completed" {
                    return Ok(click_error_response(
                        StatusCode::OK,
                        -4,
                        "ALREADY PAID",
                        params,
                    ));
                }
                return Ok(click_ok_response(params, &existing.id, "0"));
            }
            let row = insert_payment(
                pool,
                "click",
                click_trans_id,
                Some(merchant_trans_id),
                amount,
                "UZS",
                "prepared",
                raw_json,
            )
            .await?;
            Ok(click_ok_response(params, &row.id, "0"))
        }
        "1" => {
            // Complete: Click reports its own failure with error != 0 —
            // cancel the order instead of completing it.
            let click_error = params
                .get("error")
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0);
            if click_error != 0 {
                if find_payment(pool, "click", click_trans_id).await?.is_some() {
                    update_payment_status(pool, "click", click_trans_id, "cancelled").await?;
                }
                return Ok(click_error_response(
                    StatusCode::OK,
                    -9,
                    "TRANSACTION CANCELLED",
                    params,
                ));
            }
            let Some(existing) = find_payment(pool, "click", click_trans_id).await? else {
                return Ok(click_error_response(
                    StatusCode::OK,
                    -6,
                    "TRANSACTION DOES NOT EXIST",
                    params,
                ));
            };
            if existing.status == "completed" {
                return Ok(click_error_response(
                    StatusCode::OK,
                    -4,
                    "ALREADY PAID",
                    params,
                ));
            }
            update_payment_status(pool, "click", click_trans_id, "completed").await?;
            let confirm_id = uuid::Uuid::new_v4().to_string();
            Ok(click_ok_response(
                params,
                params.get("merchant_prepare_id").map(|s| s.as_str()).unwrap_or(""),
                &confirm_id,
            ))
        }
        _ => Ok(click_error_response(
            StatusCode::OK,
            -3,
            "ACTION NOT FOUND",
            params,
        )),
    }
}

// ---------------------------------------------------------------------------
// Payme
// ---------------------------------------------------------------------------

/// Check Payme's HTTP Basic auth: `Authorization: Basic
/// base64("<login>:<key>")`, login `Paycom` by default. Constant-time
/// compare of the decoded credentials.
pub fn payme_check_basic_auth(
    header: Option<&str>,
    expected_login: &str,
    expected_key: &str,
) -> bool {
    let Some(header) = header else { return false };
    let Some(encoded) = header.strip_prefix("Basic ") else {
        return false;
    };
    let Ok(decoded) = base64_decode(encoded.trim()) else {
        return false;
    };
    let expected = format!("{}:{}", expected_login, expected_key);
    ct_eq(&decoded, expected.as_bytes())
}

/// Payme JSON-RPC error object (message in ru/uz/en, as the docs show).
fn payme_error(id: &JsonValue, code: i64, ru: &str, uz: &str, en: &str) -> JsonValue {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": {"ru": ru, "uz": uz, "en": en},
            "data": null,
        }
    })
}

fn payme_result(id: &JsonValue, result: JsonValue) -> JsonValue {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn payme_tx_json(row: &PaymentRow) -> JsonValue {
    let raw: JsonValue = serde_json::from_str(&row.raw_json).unwrap_or(json!({}));
    json!({
        "id": row.provider_tx_id,
        "time": raw.get("time").cloned().unwrap_or(json!(0)),
        "amount": (row.amount * Decimal::from(100)).to_string(),
        "account": {"order_id": row.order_id.clone().unwrap_or_default()},
        "create_time": raw.get("create_time").cloned().unwrap_or(json!(0)),
        "perform_time": raw.get("perform_time").cloned().unwrap_or(json!(0)),
        "cancel_time": raw.get("cancel_time").cloned().unwrap_or(json!(0)),
        "transaction": row.id,
        "state": payme_state_code(&row.status),
        "reason": raw.get("reason").cloned().unwrap_or(json!(null)),
    })
}

fn payme_state_code(status: &str) -> i64 {
    match status {
        "prepared" => 1,
        "completed" => 2,
        "cancelled" => -1,
        _ => 0,
    }
}

/// POST /api/payments/payme — Payme Merchant API (JSON-RPC 2.0).
/// Always HTTP 200 except auth failure (401) and an unreadable body.
///
/// NOTE: dead_code is allowed until the coordinator wires the route
/// in main.rs (see the route lines in this file's header docs).
#[allow(dead_code)]
pub async fn payme_webhook(
    State(state): State<ApiState>,
    headers: HeaderMap,
    req: Request<axum::body::Body>,
) -> Response {
    let key = match std::env::var("PAYME_KEY") {
        Ok(s) if !s.trim().is_empty() => s,
        _ => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "payme_not_configured",
                    "error_note": "PAYME_KEY is not set" })),
            )
                .into_response();
        }
    };
    let login = std::env::var("PAYME_LOGIN").unwrap_or_else(|_| "Paycom".to_string());
    let auth_header = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok());
    if !payme_check_basic_auth(auth_header, &login, &key) {
        // Payme's docs ask for HTTP 200 + error -32504; this engine
        // answers 401 so a forged call is loud (see module docs).
        return (
            StatusCode::UNAUTHORIZED,
            Json(payme_error(
                &json!(0),
                -32504,
                "Недостаточно привилегий для выполнения метода",
                "Metodni bajarish uchun yetarli huquq yo'q",
                "Insufficient privileges to perform the method",
            )),
        )
            .into_response();
    }
    let body = match axum::body::to_bytes(req.into_body(), 1024 * 1024).await {
        Ok(b) => b,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": format!("cannot read body: {}", e) })),
            )
                .into_response();
        }
    };
    let request: JsonValue = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => {
            return (
                StatusCode::OK,
                Json(payme_error(
                    &json!(0),
                    -32700,
                    "Ошибка парсинга",
                    "Tahlil xatosi",
                    "Parse error",
                )),
            )
                .into_response();
        }
    };
    let id = request.get("id").cloned().unwrap_or(json!(0));
    let method = request.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let params = request.get("params").cloned().unwrap_or(json!({}));
    let response = payme_dispatch(&state.pool, &id, method, &params).await;
    (StatusCode::OK, Json(response)).into_response()
}

async fn payme_dispatch(
    pool: &AnyPool,
    id: &JsonValue,
    method: &str,
    params: &JsonValue,
) -> JsonValue {
    let err = |code: i64, ru: &str, uz: &str, en: &str| payme_error(id, code, ru, uz, en);
    let account_order = params
        .get("account")
        .and_then(|a| a.get("order_id"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    // Amounts arrive in tiyin; the order total is in soums.
    let amount_tiyin = params.get("amount").and_then(|v| v.as_i64());
    let amount_soums = amount_tiyin.map(|t| Decimal::from(t) / Decimal::from(100));

    match method {
        "CheckPerformTransaction" => {
            let Some(order_id) = account_order else {
                return err(-31001, "Заказ не найден", "Buyurtma topilmadi", "Order not found");
            };
            let Some(payable) = (match order_payable_total(pool, &order_id).await {
                Ok(v) => v,
                Err(_) => {
                    return err(-32400, "Системная ошибка", "Tizim xatosi", "System error");
                }
            }) else {
                return err(-31001, "Заказ не найден", "Buyurtma topilmadi", "Order not found");
            };
            match amount_soums {
                Some(a) if a == payable => payme_result(id, json!({ "allow": true })),
                _ => err(
                    -31007,
                    "Невозможно выполнить операцию",
                    "Operatsiyani bajarib bo'lmaydi",
                    "Cannot perform transaction",
                ),
            }
        }
        "CreateTransaction" => {
            let Some(tx_id) = params.get("id").and_then(|v| v.as_str()) else {
                return err(-32600, "Неверный запрос", "Noto'g'ri so'rov", "Invalid request");
            };
            // Idempotent: a repeat returns the stored answer unchanged.
            if let Ok(Some(row)) = find_payment(pool, "payme", tx_id).await {
                return payme_result(
                    id,
                    json!({
                        "create_time": serde_json::from_str::<JsonValue>(&row.raw_json)
                            .ok().and_then(|r| r.get("create_time").cloned()).unwrap_or(json!(0)),
                        "transaction": row.id,
                        "state": payme_state_code(&row.status),
                    }),
                );
            }
            let Some(order_id) = account_order else {
                return err(-31001, "Заказ не найден", "Buyurtma topilmadi", "Order not found");
            };
            let Some(payable) = (match order_payable_total(pool, &order_id).await {
                Ok(v) => v,
                Err(_) => {
                    return err(-32400, "Системная ошибка", "Tizim xatosi", "System error");
                }
            }) else {
                return err(-31001, "Заказ не найден", "Buyurtma topilmadi", "Order not found");
            };
            if amount_soums != Some(payable) {
                return err(
                    -31007,
                    "Невозможно выполнить операцию",
                    "Operatsiyani bajarib bo'lmaydi",
                    "Cannot perform transaction",
                );
            }
            let time = params.get("time").and_then(|v| v.as_i64()).unwrap_or(0);
            let raw = json!({
                "id": tx_id, "time": time, "amount": amount_tiyin,
                "account": {"order_id": order_id},
                "create_time": now_millis(), "perform_time": 0,
                "cancel_time": 0, "reason": null,
            });
            match insert_payment(
                pool,
                "payme",
                tx_id,
                Some(&order_id),
                payable,
                "UZS",
                "prepared",
                &raw.to_string(),
            )
            .await
            {
                Ok(row) => payme_result(
                    id,
                    json!({
                        "create_time": now_millis(),
                        "transaction": row.id,
                        "state": 1,
                    }),
                ),
                Err(_) => err(-32400, "Системная ошибка", "Tizim xatosi", "System error"),
            }
        }
        "PerformTransaction" => {
            let Some(tx_id) = params.get("id").and_then(|v| v.as_str()) else {
                return err(-32600, "Неверный запрос", "Noto'g'ri so'rov", "Invalid request");
            };
            let Ok(Some(row)) = find_payment(pool, "payme", tx_id).await else {
                return err(
                    -31003,
                    "Транзакция не найдена",
                    "Tranzaksiya topilmadi",
                    "Transaction not found",
                );
            };
            if row.status == "completed" {
                // Idempotent repeat.
                let raw: JsonValue =
                    serde_json::from_str(&row.raw_json).unwrap_or(json!({}));
                return payme_result(
                    id,
                    json!({
                        "perform_time": raw.get("perform_time").cloned().unwrap_or(json!(0)),
                        "transaction": row.id,
                        "state": 2,
                    }),
                );
            }
            if row.status == "cancelled" {
                return err(
                    -31008,
                    "Невозможно отменить транзакцию",
                    "Tranzaksiyani bekor qilib bo'lmaydi",
                    "Cannot cancel transaction",
                );
            }
            // 12-hour timeout from Payme's `time`.
            let raw: JsonValue = serde_json::from_str(&row.raw_json).unwrap_or(json!({}));
            let tx_time = raw.get("time").and_then(|v| v.as_i64()).unwrap_or(0);
            if tx_time > 0 && now_millis() - tx_time > 12 * 60 * 60 * 1000 {
                let _ = update_payment_status(pool, "payme", tx_id, "cancelled").await;
                return err(
                    -31008,
                    "Невозможно выполнить операцию",
                    "Operatsiyani bajarib bo'lmaydi",
                    "Cannot perform transaction",
                );
            }
            let perform_time = now_millis();
            let mut raw2 = raw.clone();
            if let Some(obj) = raw2.as_object_mut() {
                obj.insert("perform_time".to_string(), json!(perform_time));
            }
            // Store the perform_time back into the row's raw JSON.
            let _ = sqlx::query(
                "UPDATE _payments SET status = $1, raw_json = $2, updated_at = $3 \
                 WHERE provider = $4 AND provider_tx_id = $5",
            )
            .bind("completed")
            .bind(raw2.to_string())
            .bind(now_iso())
            .bind("payme")
            .bind(tx_id)
            .execute(pool)
            .await;
            payme_result(
                id,
                json!({ "perform_time": perform_time, "transaction": row.id, "state": 2 }),
            )
        }
        "CancelTransaction" => {
            let Some(tx_id) = params.get("id").and_then(|v| v.as_str()) else {
                return err(-32600, "Неверный запрос", "Noto'g'ri so'rov", "Invalid request");
            };
            let Ok(Some(row)) = find_payment(pool, "payme", tx_id).await else {
                return err(
                    -31003,
                    "Транзакция не найдена",
                    "Tranzaksiya topilmadi",
                    "Transaction not found",
                );
            };
            if row.status == "cancelled" {
                let raw: JsonValue =
                    serde_json::from_str(&row.raw_json).unwrap_or(json!({}));
                return payme_result(
                    id,
                    json!({
                        "cancel_time": raw.get("cancel_time").cloned().unwrap_or(json!(0)),
                        "transaction": row.id,
                        "state": payme_state_code(&row.status),
                    }),
                );
            }
            let reason = params.get("reason").and_then(|v| v.as_i64()).unwrap_or(0);
            let cancel_time = now_millis();
            let mut raw: JsonValue =
                serde_json::from_str(&row.raw_json).unwrap_or(json!({}));
            if let Some(obj) = raw.as_object_mut() {
                obj.insert("cancel_time".to_string(), json!(cancel_time));
                obj.insert("reason".to_string(), json!(reason));
            }
            // -1 = cancelled after perform, -2 = cancelled before perform.
            let state = if row.status == "completed" { -1 } else { -2 };
            let _ = sqlx::query(
                "UPDATE _payments SET status = $1, raw_json = $2, updated_at = $3 \
                 WHERE provider = $4 AND provider_tx_id = $5",
            )
            .bind("cancelled")
            .bind(raw.to_string())
            .bind(now_iso())
            .bind("payme")
            .bind(tx_id)
            .execute(pool)
            .await;
            payme_result(
                id,
                json!({ "cancel_time": cancel_time, "transaction": row.id, "state": state }),
            )
        }
        "CheckTransaction" => {
            let Some(tx_id) = params.get("id").and_then(|v| v.as_str()) else {
                return err(-32600, "Неверный запрос", "Noto'g'ri so'rov", "Invalid request");
            };
            match find_payment(pool, "payme", tx_id).await {
                Ok(Some(row)) => payme_result(id, payme_tx_json(&row)),
                _ => err(
                    -31003,
                    "Транзакция не найдена",
                    "Tranzaksiya topilmadi",
                    "Transaction not found",
                ),
            }
        }
        "GetStatement" => {
            let from = params.get("from").and_then(|v| v.as_i64()).unwrap_or(0);
            let to = params.get("to").and_then(|v| v.as_i64()).unwrap_or(i64::MAX);
            let rows = sqlx::query(
                "SELECT id, provider, provider_tx_id, order_id, amount, currency, \
                 status, raw_json, created_at, updated_at FROM _payments \
                 WHERE provider = $1",
            )
            .bind("payme")
            .fetch_all(pool)
            .await;
            let mut txs = Vec::new();
            if let Ok(rows) = rows {
                for row in rows {
                    let j = db::row_to_json(&row);
                    let raw: JsonValue = j["raw_json"]
                        .as_str()
                        .and_then(|s| serde_json::from_str(s).ok())
                        .unwrap_or(json!({}));
                    let time = raw.get("time").and_then(|v| v.as_i64()).unwrap_or(0);
                    if time < from || time > to {
                        continue;
                    }
                    txs.push(json!({
                        "id": j["provider_tx_id"],
                        "time": time,
                        "amount": raw.get("amount").cloned().unwrap_or(json!(0)),
                        "account": {"order_id": j["order_id"]},
                        "create_time": raw.get("create_time").cloned().unwrap_or(json!(0)),
                        "perform_time": raw.get("perform_time").cloned().unwrap_or(json!(0)),
                        "cancel_time": raw.get("cancel_time").cloned().unwrap_or(json!(0)),
                        "transaction": j["id"],
                        "state": payme_state_code(j["status"].as_str().unwrap_or("")),
                        "reason": raw.get("reason").cloned().unwrap_or(json!(null)),
                    }));
                }
            }
            payme_result(id, json!({ "transactions": txs }))
        }
        _ => err(
            -32601,
            "Метод не найден",
            "Metod topilmadi",
            "Method not found",
        ),
    }
}

// ---------------------------------------------------------------------------
// Uzum
// ---------------------------------------------------------------------------

/// Verify an Uzum webhook: HMAC-SHA256 (lowercase hex) of the RAW
/// request body with the merchant secret, from the `X-Signature`
/// header. Constant-time compare, and the HMAC runs over the exact
/// bytes received — never a re-serialized body.
pub fn uzum_verify_hmac(raw_body: &[u8], secret: &str, signature: &str) -> bool {
    let expected = hmac_sha256_hex(secret.as_bytes(), raw_body);
    ct_eq(
        expected.as_bytes(),
        signature.trim().to_ascii_lowercase().as_bytes(),
    )
}

/// POST /api/payments/uzum — Uzum webhook. Expected JSON body:
/// `{"merchant_id", "transaction_id", "order_id", "amount",
/// "currency": "UZS", "status": "paid" | "failed" | "cancelled",
/// "paid_at"}`. Amount is in soums (a JSON number). When `order_id`
/// names a sales invoice, the amount must equal its payable total.
///
/// NOTE: dead_code is allowed until the coordinator wires the route
/// in main.rs (see the route lines in this file's header docs).
#[allow(dead_code)]
pub async fn uzum_webhook(
    State(state): State<ApiState>,
    headers: HeaderMap,
    req: Request<axum::body::Body>,
) -> Response {
    let secret = match std::env::var("UZUM_SECRET") {
        Ok(s) if !s.trim().is_empty() => s,
        _ => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "uzum_not_configured",
                    "error_note": "UZUM_SECRET is not set" })),
            )
                .into_response();
        }
    };
    let body = match axum::body::to_bytes(req.into_body(), 1024 * 1024).await {
        Ok(b) => b,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": format!("cannot read body: {}", e) })),
            )
                .into_response();
        }
    };
    let signature = headers
        .get("x-signature")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !uzum_verify_hmac(&body, &secret, signature) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "invalid signature",
                "error_note": "X-Signature does not match the request body" })),
        )
            .into_response();
    }
    let payload: JsonValue = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "invalid JSON body" })),
            )
                .into_response();
        }
    };
    if let Ok(merchant) = std::env::var("UZUM_MERCHANT_ID") {
        if !merchant.trim().is_empty()
            && payload.get("merchant_id").and_then(|v| v.as_str()) != Some(merchant.as_str())
        {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({ "error": "merchant mismatch" })),
            )
                .into_response();
        }
    }
    let tx_id = payload
        .get("transaction_id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if tx_id.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "missing transaction_id" })),
        )
            .into_response();
    }
    let order_id = payload
        .get("order_id")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let amount = payload
        .get("amount")
        .and_then(db::json_to_decimal)
        .unwrap_or(Decimal::ZERO);
    let status = payload
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let mapped = match status.as_str() {
        "paid" => "completed",
        "failed" => "failed",
        "cancelled" => "cancelled",
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": format!("unknown status '{}'", status) })),
            )
                .into_response();
        }
    };
    // When the order is known, the amount must match its payable total.
    if let Some(order) = &order_id {
        match order_payable_total(&state.pool, order).await {
            Ok(Some(payable)) if mapped == "completed" && amount != payable => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": "amount mismatch",
                        "expected": db::decimal_json(payable),
                        "received": db::decimal_json(amount) })),
                )
                    .into_response();
            }
            Ok(None) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": "order not found" })),
                )
                    .into_response();
            }
            Err(e) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "error": e.message })),
                )
                    .into_response();
            }
            _ => {}
        }
    }
    // Idempotent: a repeat delivery returns the stored outcome.
    match find_payment(&state.pool, "uzum", &tx_id).await {
        Ok(Some(existing)) => {
            return (
                StatusCode::OK,
                Json(json!({ "status": "ok", "transaction_id": tx_id,
                    "payment_status": existing.status, "duplicate": true })),
            )
                .into_response();
        }
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": e.message })),
            )
                .into_response();
        }
        Ok(None) => {}
    }
    let raw = String::from_utf8_lossy(&body).into_owned();
    match insert_payment(
        &state.pool,
        "uzum",
        &tx_id,
        order_id.as_deref(),
        amount,
        payload
            .get("currency")
            .and_then(|v| v.as_str())
            .unwrap_or("UZS"),
        mapped,
        &raw,
    )
    .await
    {
        Ok(_) => (
            StatusCode::OK,
            Json(json!({ "status": "ok", "transaction_id": tx_id,
                "payment_status": mapped })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.message })),
        )
            .into_response(),
    }
}

// ---------------------------------------------------------------------------
// Bank-Client export over _payments (see src/bank_client.rs)
// ---------------------------------------------------------------------------

/// GET /api/payments/bank-client?from=YYYY-MM-DD&to=YYYY-MM-DD —
/// the 1C Client-Bank exchange text for recorded payments in the
/// range (see `crate::bank_client`). The `_payments` ledger holds
/// provider references, not full bank requisites, so payer/receiver
/// details come from the webhook payload's raw JSON when present and
/// fall back to the provider + order id.
///
/// NOTE: dead_code is allowed until the coordinator wires the route
/// in main.rs (see the route lines in this file's header docs).
#[allow(dead_code)]
pub async fn bank_client_export(
    State(state): State<ApiState>,
    axum::extract::Query(params): axum::extract::Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let from = params.get("from").cloned().unwrap_or_default();
    let to = params.get("to").cloned().unwrap_or_default();
    ensure_payments_table(&state.pool).await?;
    let mut sql =
        "SELECT provider, provider_tx_id, order_id, amount, status, raw_json, created_at \
         FROM _payments WHERE 1 = 1"
            .to_string();
    if !from.is_empty() {
        sql.push_str(" AND date(created_at) >= date($1)");
    }
    if !to.is_empty() {
        sql.push_str(&format!(" AND date(created_at) <= date(${})", if from.is_empty() { 1 } else { 2 }));
    }
    let mut query = sqlx::query(&sql);
    if !from.is_empty() {
        query = query.bind(&from);
    }
    if !to.is_empty() {
        query = query.bind(&to);
    }
    let rows = query.fetch_all(&state.pool).await?;
    let mut payments = Vec::new();
    for row in rows {
        let j = db::row_to_json(&row);
        let raw: JsonValue = j["raw_json"]
            .as_str()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or(json!({}));
        let amount = j["amount"]
            .as_str()
            .and_then(|s| Decimal::from_str(s).ok())
            .or_else(|| db::json_to_decimal(&j["amount"]))
            .unwrap_or(Decimal::ZERO);
        let date = j["created_at"]
            .as_str()
            .unwrap_or("")
            .get(..10)
            .unwrap_or("")
            .to_string();
        payments.push(crate::bank_client::BankPayment {
            number: j["provider_tx_id"].as_str().unwrap_or("").to_string(),
            date: crate::bank_client::iso_to_1c_date(&date),
            amount,
            payer_account: raw
                .get("payer_account")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            payer_name: raw
                .get("payer_name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            payer_inn: raw
                .get("payer_inn")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            payer_bank: raw
                .get("payer_bank")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            payer_bik: raw
                .get("payer_bik")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            receiver_account: raw
                .get("receiver_account")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            receiver_name: raw
                .get("receiver_name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            receiver_inn: raw
                .get("receiver_inn")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            receiver_bank: raw
                .get("receiver_bank")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            receiver_bik: raw
                .get("receiver_bik")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            purpose: format!(
                "Payment {} for order {}",
                j["provider"].as_str().unwrap_or(""),
                j["order_id"].as_str().unwrap_or("")
            ),
        });
    }
    let text = crate::bank_client::export_bank_client(&payments, "meta-erp", "", &from, &to);
    Ok((
        StatusCode::OK,
        [(axum::http::header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        text,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn md5_rfc1321_vectors() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            md5_hex(b"message digest"),
            "f96b697d7cb7938d525a2f31aaf161d0"
        );
        assert_eq!(
            md5_hex(b"The quick brown fox jumps over the lazy dog"),
            "9e107d9d372bb6826bd81d3542a419d6"
        );
        // 62-byte input crosses the padding boundary (two blocks).
        assert_eq!(
            md5_hex(b"12345678901234567890123456789012345678901234567890123456789012"),
            "a29fba1f76305e4754853afb94525918"
        );
    }

    #[test]
    fn hmac_sha256_rfc4231_vectors() {
        // RFC 4231 test case 1.
        let key = vec![0x0bu8; 20];
        assert_eq!(
            hmac_sha256_hex(&key, b"Hi There"),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
        // RFC 4231 test case 2.
        assert_eq!(
            hmac_sha256_hex(b"Jefe", b"what do ya want for nothing?"),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        assert_eq!(
            hmac_sha256_hex(b"key", b"The quick brown fox jumps over the lazy dog"),
            "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8"
        );
    }

    #[test]
    fn constant_time_compare() {
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd"));
        assert!(!ct_eq(b"abc", b"ab"));
        assert!(ct_eq(b"", b""));
    }

    #[test]
    fn base64_decode_vectors() {
        assert_eq!(base64_decode("UGF5Y29tOnRlc3RrZXk=").unwrap(), b"Paycom:testkey");
        assert_eq!(base64_decode("Zm9v").unwrap(), b"foo");
        assert_eq!(base64_decode("Zg==").unwrap(), b"f");
        assert_eq!(base64_decode("").unwrap(), b"");
        assert!(base64_decode("!!!").is_err());
        assert!(base64_decode("Zg").is_err());
    }

    #[test]
    fn click_signatures_match_the_documented_formula() {
        // Prepare: md5(click_trans_id + service_id + SECRET +
        // merchant_trans_id + amount + action + sign_time).
        let secret = "SECRET";
        let prepare = click_sign_prepare("1001", "2002", secret, "ORD-1", "5107.20", "0", "2026-12-07 01:00:00");
        assert_eq!(prepare.len(), 32);
        assert_eq!(
            prepare,
            md5_hex(b"10012002SECRETORD-15107.2002026-12-07 01:00:00")
        );
        // Complete inserts merchant_prepare_id after merchant_trans_id.
        let complete = click_sign_complete(
            "1001", "2002", secret, "ORD-1", "PREP-9", "5107.20", "1", "2026-12-07 01:05:00",
        );
        assert_eq!(
            complete,
            md5_hex(b"10012002SECRETORD-1PREP-95107.2012026-12-07 01:05:00")
        );
        assert_ne!(prepare, complete);
        // click_verify_sign picks the formula by action.
        let mut p = params(&[
            ("click_trans_id", "1001"),
            ("service_id", "2002"),
            ("merchant_trans_id", "ORD-1"),
            ("amount", "5107.20"),
            ("action", "0"),
            ("sign_time", "2026-12-07 01:00:00"),
            ("sign_string", &prepare),
        ]);
        assert!(click_verify_sign(&p, secret));
        p.insert("sign_string".to_string(), "0".repeat(32));
        assert!(!click_verify_sign(&p, secret));
        // A changed amount breaks the signature (amount is text).
        let mut p2 = params(&[
            ("click_trans_id", "1001"),
            ("service_id", "2002"),
            ("merchant_trans_id", "ORD-1"),
            ("amount", "5107.2"),
            ("action", "0"),
            ("sign_time", "2026-12-07 01:00:00"),
            ("sign_string", &prepare),
        ]);
        assert!(!click_verify_sign(&p2, secret));
        let _ = &mut p2;
    }

    #[test]
    fn payme_basic_auth() {
        // "Paycom:testkey" in base64.
        let header = "Basic UGF5Y29tOnRlc3RrZXk=";
        assert!(payme_check_basic_auth(Some(header), "Paycom", "testkey"));
        assert!(!payme_check_basic_auth(Some(header), "Paycom", "wrongkey"));
        assert!(!payme_check_basic_auth(Some(header), "Other", "testkey"));
        assert!(!payme_check_basic_auth(None, "Paycom", "testkey"));
        assert!(!payme_check_basic_auth(Some("Bearer xyz"), "Paycom", "testkey"));
        assert!(!payme_check_basic_auth(Some("Basic !!!"), "Paycom", "testkey"));
    }

    #[test]
    fn uzum_hmac_verifies_raw_bytes() {
        let body = br#"{"merchant_id":"M1","transaction_id":"TX-1","amount":5107.20}"#;
        let sig = hmac_sha256_hex(b"uzum-secret", body);
        assert!(uzum_verify_hmac(body, "uzum-secret", &sig));
        assert!(uzum_verify_hmac(body, "uzum-secret", &sig.to_uppercase()));
        assert!(!uzum_verify_hmac(body, "uzum-secret", &hmac_sha256_hex(b"other", body)));
        // Re-serializing with different spacing breaks the signature:
        // verification is over the raw bytes, as documented.
        let reserialized = br#"{"merchant_id": "M1", "transaction_id": "TX-1", "amount": 5107.20}"#;
        assert!(!uzum_verify_hmac(reserialized, "uzum-secret", &sig));
    }

    #[test]
    fn body_field_parsing() {
        let form = parse_body_fields(b"click_trans_id=1001&amount=5107.20&action=0");
        assert_eq!(form.get("click_trans_id").map(|s| s.as_str()), Some("1001"));
        assert_eq!(form.get("amount").map(|s| s.as_str()), Some("5107.20"));
        let form2 = parse_body_fields(b"a=hello+world&b=%26%3D");
        assert_eq!(form2.get("a").map(|s| s.as_str()), Some("hello world"));
        assert_eq!(form2.get("b").map(|s| s.as_str()), Some("&="));
        let json = parse_body_fields(br#"{"id": 42, "method": "CheckPerformTransaction", "ok": true}"#);
        assert_eq!(json.get("id").map(|s| s.as_str()), Some("42"));
        assert_eq!(json.get("ok").map(|s| s.as_str()), Some("true"));
    }

    #[test]
    fn payme_state_codes() {
        assert_eq!(payme_state_code("prepared"), 1);
        assert_eq!(payme_state_code("completed"), 2);
        assert_eq!(payme_state_code("cancelled"), -1);
    }
}
