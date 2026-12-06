//! Step 7.3 — authentication + role-based access control (RBAC).
//!
//! Roles live in `schema.yaml` (`roles:`). When the schema declares no
//! roles, the system runs in open mode — exactly like v0.1.0 (no login,
//! no checks). When roles exist, every `/api/*` and `/ui/*` route goes
//! through the middleware in this module:
//!   - no/invalid session  -> 401 (JSON for /api, a login link for /ui)
//!   - valid session, wrong role -> 403
//!   - the top-level page `/` redirects a logged-out browser to /login.
//!
//! Sessions are server-side (a random token -> user map in memory) and
//! reach the client as an HttpOnly `session` cookie (browser) or as an
//! `Authorization: Bearer <token>` header (API clients). Passwords are
//! Argon2 hashes in the `_users` system table. Default users (admin /
//! admin, cashier / cashier) are created at startup when their roles
//! exist in the schema — change the passwords after the first login.
//!
//! The MCP server (stdio, local) does not use auth: it is a trusted
//! local channel, like the `sqlite3` CLI on the same machine.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use axum::{
    extract::{Form, State},
    http::{header, HeaderMap, Method, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
    Json,
};
use serde_json::json;
use crate::db::AnyPool;

use crate::api::ApiState;
use crate::error::ApiError;
use crate::metadata::Schema;

/// One logged-in user.
#[derive(Debug, Clone)]
pub struct Session {
    pub username: String,
    pub role: String,
}

/// What the middleware established for this request.
/// `Open` = the schema has no roles (v0.1.0 behavior, everything allowed).
#[derive(Debug, Clone)]
pub enum Auth {
    Open,
    User(Session),
}

impl Auth {
    /// May this request do (entity, action)? Open mode allows everything.
    pub fn can(&self, schema: &Schema, entity: &str, action: &str) -> bool {
        match self {
            Auth::Open => true,
            Auth::User(s) => schema.role_allows(&s.role, entity, action),
        }
    }

    /// The logged-in username, for the audit trail (step 8.3).
    /// None in open mode — the entry is still written, without a user.
    pub fn username(&self) -> Option<&str> {
        match self {
            Auth::Open => None,
            Auth::User(s) => Some(&s.username),
        }
    }
}

/// Server-side sessions: token -> user. In-memory only (a restart logs
/// everyone out); the token itself is a random UUID.
pub type Sessions = Arc<Mutex<HashMap<String, Session>>>;

pub fn new_sessions() -> Sessions {
    Arc::new(Mutex::new(HashMap::new()))
}

fn new_token() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Argon2 hash for a password (stored in `_users.password_hash`).
/// The salt is 16 random bytes from a v4 UUID (the `rand_core`
/// `getrandom` feature is not enabled, so no OsRng is available).
pub fn hash_password(password: &str) -> Result<String, ApiError> {
    let salt = SaltString::encode_b64(uuid::Uuid::new_v4().as_bytes())
        .map_err(|e| ApiError::internal(format!("salt failed: {}", e)))?;
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| ApiError::internal(format!("password hashing failed: {}", e)))
}

fn verify_password(hash: &str, password: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// Create a user if the username does not exist yet (idempotent).
pub async fn ensure_user(
    pool: &AnyPool,
    username: &str,
    password: &str,
    role: &str,
) -> Result<(), ApiError> {
    let hash = hash_password(password)?;
    // Block 2: INSERT OR IGNORE is SQLite-only; PostgreSQL needs
    // ON CONFLICT DO NOTHING (username is UNIQUE in both).
    let sql = match crate::db::backend() {
        crate::db::DbKind::Sqlite => {
            "INSERT OR IGNORE INTO _users (id, username, password_hash, role) VALUES ($1, $2, $3, $4)"
        }
        crate::db::DbKind::Postgres => {
            "INSERT INTO _users (id, username, password_hash, role) VALUES ($1, $2, $3, $4) ON CONFLICT (username) DO NOTHING"
        }
    };
    sqlx::query(sql)
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(username)
    .bind(hash)
    .bind(role)
    .execute(pool)
    .await?;
    Ok(())
}

/// Default users for the roles the schema defines: admin/admin and
/// cashier/cashier. Called at startup (and therefore on `--seed` runs
/// too). A role that the schema does not define gets no user.
pub async fn ensure_default_users(pool: &AnyPool, schema: &Schema) -> Result<(), ApiError> {
    for (username, role) in [("admin", "admin"), ("cashier", "cashier")] {
        if schema.find_role(role).is_some() {
            ensure_user(pool, username, username, role).await?;
        }
    }
    Ok(())
}

/// Check a username + password against `_users`. Some(Session) on success.
pub async fn verify_login(
    pool: &AnyPool,
    username: &str,
    password: &str,
) -> Result<Option<Session>, ApiError> {
    let row = sqlx::query(
        "SELECT username, password_hash, role FROM _users WHERE username = $1",
    )
    .bind(username)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    use sqlx::Row;
    let db_user: String = row.try_get("username").unwrap_or_default();
    let hash: String = row.try_get("password_hash").unwrap_or_default();
    let role: String = row.try_get("role").unwrap_or_default();
    if verify_password(&hash, password) {
        Ok(Some(Session {
            username: db_user,
            role,
        }))
    } else {
        Ok(None)
    }
}

/// The session token of this request: `Authorization: Bearer <token>`
/// or the `session` cookie. (Bearer wins when both are present.)
pub fn extract_token(headers: &HeaderMap) -> Option<String> {
    if let Some(auth) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        if let Some(token) = auth.strip_prefix("Bearer ") {
            let token = token.trim();
            if !token.is_empty() {
                return Some(token.to_string());
            }
        }
    }
    let cookies = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in cookies.split(';') {
        let part = part.trim();
        if let Some(token) = part.strip_prefix("session=") {
            let token = token.trim();
            if !token.is_empty() {
                return Some(token.to_string());
            }
        }
    }
    None
}

fn session_cookie(token: &str) -> String {
    format!(
        "session={}; HttpOnly; Path=/; SameSite=Lax",
        token
    )
}

// ---------------------------------------------------------------------------
// Login / logout handlers.
// ---------------------------------------------------------------------------

fn login_html(error: Option<&str>) -> String {
    let err = error.map(|e| {
        format!(
            "<p class=\"alert alert-error\">{}</p>",
            crate::ui::esc(e)
        )
    }).unwrap_or_default();
    format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>Login — meta-erp</title>\
         <link rel=\"stylesheet\" href=\"/static/app.css\"></head>\
         <body style=\"display: flex; align-items: center; justify-content: center; min-height: 100vh;\">\
         <div class=\"card\" style=\"width: 100%; max-width: 360px;\">\
         <h1 style=\"font-size: 20px; font-weight: 700; margin: 0 0 4px;\">meta-erp</h1>\
         <p class=\"small muted\" style=\"margin: 0 0 20px;\">Sign in to continue</p>\
         {err}\
         <form method=\"post\" action=\"/login\">\
         <label class=\"field\"><span>Username</span>\
         <input type=\"text\" name=\"username\" autofocus required></label>\
         <label class=\"field\" style=\"margin-top: 12px;\"><span>Password</span>\
         <input type=\"password\" name=\"password\" required></label>\
         <div class=\"form-actions\"><button class=\"btn btn-primary\" style=\"width: 100%; justify-content: center;\">Log in</button></div>\
         </form></div></body></html>"
    )
}

/// GET /login — the login page.
pub async fn login_page() -> Html<String> {
    Html(login_html(None))
}

/// POST /login (form) — verify, set the session cookie, go to `/`.
pub async fn login_form(
    State(state): State<ApiState>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let username = form.get("username").map(|s| s.as_str()).unwrap_or("");
    let password = form.get("password").map(|s| s.as_str()).unwrap_or("");
    match verify_login(&state.pool, username, password).await {
        Ok(Some(session)) => {
            let token = new_token();
            if let Ok(mut sessions) = state.sessions.lock() {
                sessions.insert(token.clone(), session);
            }
            let mut response = Redirect::to("/").into_response();
            response.headers_mut().insert(
                header::SET_COOKIE,
                session_cookie(&token)
                    .parse()
                    .unwrap_or_else(|_| header::HeaderValue::from_static("")),
            );
            response
        }
        Ok(None) => (
            StatusCode::UNAUTHORIZED,
            Html(login_html(Some("Invalid username or password."))),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Html(login_html(Some(&e.message))),
        )
            .into_response(),
    }
}

/// POST /api/login — JSON {username, password} -> {token, username, role}.
pub async fn login_api(
    State(state): State<ApiState>,
    Json(body): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let username = body
        .get("username")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let password = body
        .get("password")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    match verify_login(&state.pool, username, password).await? {
        Some(session) => {
            let token = new_token();
            if let Ok(mut sessions) = state.sessions.lock() {
                sessions.insert(token.clone(), session.clone());
            }
            Ok(Json(json!({
                "token": token,
                "username": session.username,
                "role": session.role,
            })))
        }
        None => Err(ApiError {
            status: StatusCode::UNAUTHORIZED,
            message: "invalid username or password".to_string(),
        }),
    }
}

/// POST /logout — drop the session, clear the cookie, go to /login.
pub async fn logout(State(state): State<ApiState>, headers: HeaderMap) -> Response {
    if let Some(token) = extract_token(&headers) {
        if let Ok(mut sessions) = state.sessions.lock() {
            sessions.remove(&token);
        }
    }
    let mut response = Redirect::to("/login").into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        "session=; HttpOnly; Path=/; Max-Age=0; SameSite=Lax"
            .parse()
            .unwrap_or_else(|_| header::HeaderValue::from_static("")),
    );
    response
}

// ---------------------------------------------------------------------------
// The middleware: one place where every /api/* and /ui/* request is
// authenticated and authorized.
// ---------------------------------------------------------------------------

/// Which (entity, action) does this route need? None = "any logged-in
/// user" (e.g. /api/schema, the dashboard). The caller also handles
/// the public paths (/health, /login, /api/login, /logout) and `/`.
fn required_permission(
    schema: &Schema,
    path: &str,
    method: &Method,
) -> Option<(String, String)> {
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["api", "schema"] => None,
        // Visual Configurator (v1.0, block 1): editing the business
        // model is admin-only — entity "configurator", read/update.
        // (In open mode — no roles: — everything is allowed anyway.)
        ["api", "configurator", ..] => Some((
            "configurator".to_string(),
            if *method == Method::GET {
                "read".to_string()
            } else {
                "update".to_string()
            },
        )),
        ["ui", "configurator", ..] => Some((
            "configurator".to_string(),
            if *method == Method::GET {
                "read".to_string()
            } else {
                "update".to_string()
            },
        )),
        ["api", "reports", "stock"] => {
            crate::metadata::stock_register(schema).map(|r| (r.name, "read".to_string()))
        }
        ["api", "reports", "trial-balance"] => {
            crate::metadata::accounting_register(schema)
                .map(|r| (r.name.clone(), "read".to_string()))
        }
        ["api", "reports", "cogs"] => {
            crate::metadata::stock_register(schema).map(|r| (r.name, "read".to_string()))
        }
        // Step 10.3: CSV exports — same permission as reading the
        // report or entity they export.
        ["api", "reports", "stock", "export.csv"] => {
            crate::metadata::stock_register(schema).map(|r| (r.name, "read".to_string()))
        }
        ["api", "reports", "trial-balance", "export.csv"] => {
            crate::metadata::accounting_register(schema)
                .map(|r| (r.name.clone(), "read".to_string()))
        }
        ["api", "reports", "cogs", "export.csv"] => {
            crate::metadata::stock_register(schema).map(|r| (r.name, "read".to_string()))
        }
        ["api", "reports", "custom", _, "export.csv"] => None,
        ["api", entity, "export.csv"] if *method == Method::GET => {
            Some((entity.to_string(), "read".to_string()))
        }
        ["api", "reports", "custom", _] => None,
        ["ui", "reports", "custom", _] => None,
        // Step 9.2 + 9.3: system endpoints — any logged-in user may
        // re-post from a date or verify the hash chain (they change
        // nothing without the underlying post/unpost permissions).
        ["api", "system", "repost-from"] if *method == Method::POST => None,
        ["api", "system", "verify-integrity"] if *method == Method::GET => None,
        ["api", "registers", name, "latest"] => Some((name.to_string(), "read".to_string())),
        ["api", "audit", entity, _] if *method == Method::GET => {
            Some((entity.to_string(), "read".to_string()))
        }
        ["api", "jobs"] if *method == Method::GET => {
            Some(("jobs".to_string(), "read".to_string()))
        }
        ["api", "jobs", _, "run"] if *method == Method::POST => {
            Some(("jobs".to_string(), "run".to_string()))
        }
        // Step 8.4: the outbox — any logged-in user may inspect it
        // and trigger a delivery pass.
        ["api", "outbox"] if *method == Method::GET => None,
        ["api", "outbox", "deliver"] if *method == Method::POST => None,
        ["api", "documents", doc, _, "post"] if *method == Method::POST => {
            Some((doc.to_string(), "post".to_string()))
        }
        ["api", "documents", doc, _, "unpost"] if *method == Method::POST => {
            Some((doc.to_string(), "unpost".to_string()))
        }
        // v1.0, block 1: create-based-on creates a document of the
        // TARGET type, so it needs the target's create permission;
        // the batches report reads the stock register.
        ["api", "documents", _, _, "create-based-on", target]
            if *method == Method::POST =>
        {
            Some((target.to_string(), "create".to_string()))
        }
        ["api", "reports", "batches"] => {
            crate::metadata::stock_register(schema).map(|r| (r.name, "read".to_string()))
        }
        ["api", entity] => Some((
            entity.to_string(),
            if *method == Method::GET {
                "read".to_string()
            } else {
                "create".to_string()
            },
        )),
        ["api", entity, _] if *method == Method::GET => {
            Some((entity.to_string(), "read".to_string()))
        }
        ["api", entity, _] if *method == Method::PUT => {
            Some((entity.to_string(), "update".to_string()))
        }
        ["api", entity, _] if *method == Method::DELETE => {
            Some((entity.to_string(), "delete".to_string()))
        }
        ["ui", "menu"] | ["ui", "dashboard"] => None,
        ["ui", "reports", "stock"] => {
            crate::metadata::stock_register(schema).map(|r| (r.name, "read".to_string()))
        }
        ["ui", "reports", "cogs"] => {
            crate::metadata::stock_register(schema).map(|r| (r.name, "read".to_string()))
        }
        // Step 10.2 + 10.3: integrity page, outbox, print invoice.
        ["ui", "system", "verify"] => None,
        ["ui", "outbox"] => None,
        ["ui", "documents", doc, _, "print"] if *method == Method::GET => {
            Some((doc.to_string(), "read".to_string()))
        }
        ["ui", "reports", "trial-balance"] => {
            crate::metadata::accounting_register(schema)
                .map(|r| (r.name.clone(), "read".to_string()))
        }
        ["ui", "jobs"] if *method == Method::GET => {
            Some(("jobs".to_string(), "read".to_string()))
        }
        ["ui", "jobs", _, "run"] if *method == Method::POST => {
            Some(("jobs".to_string(), "run".to_string()))
        }
        ["ui", entity, "line-row"] if *method == Method::GET => {
            Some((entity.to_string(), "read".to_string()))
        }
        ["ui", entity] => Some((
            entity.to_string(),
            if *method == Method::GET {
                "read".to_string()
            } else {
                "create".to_string()
            },
        )),
        ["ui", entity, _] if *method == Method::GET => {
            Some((entity.to_string(), "read".to_string()))
        }
        ["ui", entity, _, "lines"] if *method == Method::POST => {
            Some((entity.to_string(), "create".to_string()))
        }
        ["ui", entity, _, "post"] if *method == Method::POST => {
            Some((entity.to_string(), "post".to_string()))
        }
        ["ui", entity, _, "unpost"] if *method == Method::POST => {
            Some((entity.to_string(), "unpost".to_string()))
        }
        // v1.0, block 1: create-based-on from the UI creates a
        // document of the target type.
        ["ui", "documents", _, _, "create-based-on", target] if *method == Method::POST => {
            Some((target.to_string(), "create".to_string()))
        }
        _ => None,
    }
}

fn auth_required(path: &str) -> Response {
    if path.starts_with("/api/") {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "authentication required" })),
        )
            .into_response()
    } else {
        (
            StatusCode::UNAUTHORIZED,
            Html(
                "<p class=\"p-4 text-sm\">Session expired. Please <a class=\"text-blue-600 underline\" href=\"/login\">log in</a>.</p>"
                    .to_string(),
            ),
        )
            .into_response()
    }
}

fn forbidden(path: &str) -> Response {
    if path.starts_with("/api/") {
        (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "forbidden: this role cannot do that" })),
        )
            .into_response()
    } else {
        (
            StatusCode::FORBIDDEN,
            Html(
                "<div class=\"bg-red-100 border border-red-400 text-red-800 px-4 py-3 rounded\">Forbidden: your role cannot do that.</div>"
                    .to_string(),
            ),
        )
            .into_response()
    }
}

pub async fn auth_middleware(
    State(state): State<ApiState>,
    mut req: axum::http::Request<axum::body::Body>,
    next: axum::middleware::Next,
) -> Response {
    let path = req.uri().path().to_string();
    let method = req.method().clone();

    // Public paths: health, the login form + its submit, the API login,
    // and logout. They need no session. /static/* is public too: the
    // login page itself loads app.css from there (step 10.0).
    if path == "/health"
        || path == "/login"
        || path == "/api/login"
        || path == "/logout"
        || path.starts_with("/static/")
    {
        return next.run(req).await;
    }

    // Open mode (no roles in the schema): everything is allowed, and
    // handlers see Auth::Open.
    if !state.schema_snapshot().auth_enabled() {
        req.extensions_mut().insert(Auth::Open);
        return next.run(req).await;
    }

    // Auth mode: resolve the session from the Bearer token or cookie.
    let session = extract_token(req.headers()).and_then(|token| {
        state
            .sessions
            .lock()
            .ok()?
            .get(&token)
            .cloned()
    });

    // The top-level page sends a logged-out browser to the login page.
    if path == "/" {
        return match session {
            Some(s) => {
                req.extensions_mut().insert(Auth::User(s));
                next.run(req).await
            }
            None => Redirect::to("/login").into_response(),
        };
    }

    let Some(session) = session else {
        return auth_required(&path);
    };
    let auth = Auth::User(session);
    if let Some((entity, action)) = required_permission(&state.schema_snapshot(), &path, &method) {
        if !auth.can(&state.schema_snapshot(), &entity, &action) {
            return forbidden(&path);
        }
    }
    req.extensions_mut().insert(auth);
    next.run(req).await
}
