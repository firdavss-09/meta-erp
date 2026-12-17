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
//! v1.0, block 2 (security):
//! - Forced admin password change: a freshly created admin row gets
//!   `must_change_password = 1`. Such a login returns 200
//!   `{"must_change_password": true, "token": <limited>}` instead of
//!   a normal token; the limited session may only call
//!   `POST /api/change-password`, open `GET /ui/change-password` or
//!   `POST /logout` — everything else is 401 "password change
//!   required". Existing databases keep `must_change_password = 0`
//!   (the migration default), so already-running installs are not
//!   locked out by the upgrade.
//! - TOTP 2FA (`totp-lite`, RFC 6238, 6 digits, 30 s steps, ±1 step
//!   window): `POST /api/2fa/setup` returns a base32 secret +
//!   otpauth:// URL, `POST /api/2fa/verify` enables it, `POST
//!   /api/2fa/disable` removes it. A login for a 2FA user without a
//!   valid `totp_code` is 401 `{"error": "totp required",
//!   "totp_required": true}`.
//! - `Session` also carries the user's `organization` (for
//!   row-level security — see `security::apply_row_filter`) and the
//!   `must_change` flag itself.
//!
//! The MCP server (stdio, local) does not use auth: it is a trusted
//! local channel, like the `sqlite3` CLI on the same machine.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use axum::{
    extract::{Form, Path, State},
    http::{header, HeaderMap, Method, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
    Json,
};
use serde_json::json;
use crate::db::AnyPool;

use crate::api::ApiState;
use crate::error::ApiError;
use crate::metadata::Schema;
use crate::security;

/// One logged-in user.
#[derive(Debug, Clone)]
pub struct Session {
    pub username: String,
    pub role: String,
    /// A limited session: the user must change their password before
    /// doing anything else (see the middleware below).
    pub must_change: bool,
    /// The user's organization, for row-level security. None when the
    /// column is NULL (pre-existing users, open mode).
    pub organization: Option<String>,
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

    /// The logged-in user's role (None in open mode).
    pub fn role(&self) -> Option<&str> {
        match self {
            Auth::Open => None,
            Auth::User(s) => Some(&s.role),
        }
    }

    /// The logged-in user's organization (None in open mode, or when
    /// the `_users.organization` column is NULL).
    pub fn organization(&self) -> Option<&str> {
        match self {
            Auth::Open => None,
            Auth::User(s) => s.organization.as_deref(),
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
/// Returns true when the row was freshly created, false when the
/// username already existed (nothing was changed — an upgrade must
/// never reset an existing user's password, flag or organization).
pub async fn ensure_user(
    pool: &AnyPool,
    username: &str,
    password: &str,
    role: &str,
    organization: Option<&str>,
) -> Result<bool, ApiError> {
    let hash = hash_password(password)?;
    // Block 2: INSERT OR IGNORE is SQLite-only; PostgreSQL needs
    // ON CONFLICT DO NOTHING (username is UNIQUE in both).
    let sql = match crate::db::backend() {
        crate::db::DbKind::Sqlite => {
            "INSERT OR IGNORE INTO _users (id, username, password_hash, role, organization) VALUES ($1, $2, $3, $4, $5)"
        }
        crate::db::DbKind::Postgres => {
            "INSERT INTO _users (id, username, password_hash, role, organization) VALUES ($1, $2, $3, $4, $5) ON CONFLICT (username) DO NOTHING"
        }
    };
    let result = sqlx::query(sql)
        .bind(uuid::Uuid::new_v4().to_string())
        .bind(username)
        .bind(hash)
        .bind(role)
        .bind(organization)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() == 1)
}

/// Default users for the roles the schema defines: admin/admin and
/// cashier/cashier. Called at startup (and therefore on `--seed` runs
/// too). A role that the schema does not define gets no user.
///
/// v1.0, block 2: a freshly created admin gets
/// `must_change_password = 1` (an existing admin row is untouched —
/// the flag is only set on creation, never on upgrade), and the two
/// users are seeded with organizations (admin "HQ", cashier
/// "Branch-1") so row-level security has something to filter on.
/// The organizations are harmless on schemas without row_filters:
/// the column is only consulted when a role defines one.
pub async fn ensure_default_users(pool: &AnyPool, schema: &Schema) -> Result<(), ApiError> {
    for (username, role, organization) in [
        ("admin", "admin", "HQ"),
        ("cashier", "cashier", "Branch-1"),
    ] {
        if schema.find_role(role).is_some() {
            let created = ensure_user(pool, username, username, role, Some(organization)).await?;
            if created && username == "admin" {
                sqlx::query(
                    "UPDATE _users SET must_change_password = 1 WHERE username = $1",
                )
                .bind(username)
                .execute(pool)
                .await?;
            }
        }
    }
    Ok(())
}

/// What a successful password check yields: the session to store,
/// plus whether TOTP is enabled for this user (the caller then
/// decides whether a `totp_code` is still required).
pub struct VerifiedUser {
    pub session: Session,
    pub totp_enabled: bool,
    pub totp_secret: Option<String>,
}

/// Check a username + password against `_users`.
/// Some(VerifiedUser) on a password match (TOTP is checked by the
/// caller, not here — a password match alone is not a login).
pub async fn verify_login(
    pool: &AnyPool,
    username: &str,
    password: &str,
) -> Result<Option<VerifiedUser>, ApiError> {
    let row = sqlx::query(
        "SELECT username, password_hash, role, must_change_password, totp_enabled, totp_secret, organization FROM _users WHERE username = $1",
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
    let must_change: i64 = row.try_get("must_change_password").unwrap_or(0);
    let totp_enabled: i64 = row.try_get("totp_enabled").unwrap_or(0);
    let totp_secret: Option<String> = row.try_get("totp_secret").ok().flatten();
    let organization: Option<String> = row.try_get("organization").ok().flatten();
    if verify_password(&hash, password) {
        Ok(Some(VerifiedUser {
            session: Session {
                username: db_user,
                role,
                must_change: must_change != 0,
                organization,
            },
            totp_enabled: totp_enabled != 0,
            totp_secret,
        }))
    } else {
        Ok(None)
    }
}

/// Drop every session belonging to a user (used after a password
/// change / reset: the old tokens must stop working at once, and a
/// limited session must not survive the change that resolves it).
fn drop_user_sessions(state: &ApiState, username: &str) {
    if let Ok(mut sessions) = state.sessions.lock() {
        sessions.retain(|_, s| s.username != username);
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

fn login_html(lang: &str, error: Option<&str>) -> String {
    let err = error.map(|e| {
        format!(
            "<p class=\"alert alert-error\">{}</p>",
            crate::ui::esc(e)
        )
    }).unwrap_or_default();
    // v1.0, block 3 (i18n): the login strings follow the `lang` cookie.
    let t = |key: &str| crate::i18n::t(lang, key);
    format!(
        "<!DOCTYPE html><html lang=\"{}\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>{}</title>\
         <link rel=\"stylesheet\" href=\"/static/app.css\"></head>\
         <body style=\"display: flex; align-items: center; justify-content: center; min-height: 100vh;\">\
         {}\
         <div class=\"card\" style=\"width: 100%; max-width: 360px;\">\
         <h1 style=\"font-size: 20px; font-weight: 700; margin: 0 0 4px;\">meta-erp</h1>\
         <p class=\"small muted\" style=\"margin: 0 0 20px;\">{}</p>\
         {err}\
         <form method=\"post\" action=\"/login\">\
         <label class=\"field\"><span>{}</span>\
         <input type=\"text\" name=\"username\" autofocus required></label>\
         <label class=\"field\" style=\"margin-top: 12px;\"><span>{}</span>\
         <input type=\"password\" name=\"password\" required></label>\
         <label class=\"field\" style=\"margin-top: 12px;\"><span>{}</span>\
         <input type=\"text\" name=\"totp_code\" inputmode=\"numeric\" autocomplete=\"one-time-code\" placeholder=\"123456\"></label>\
         <div class=\"form-actions\"><button class=\"btn btn-primary\" style=\"width: 100%; justify-content: center;\">{}</button></div>\
         </form></div></body></html>",
        crate::i18n::lang_attr(lang),
        crate::ui::esc(&t("auth.login_title")),
        lang_switcher_html(lang),
        crate::ui::esc(&t("login.subtitle")),
        crate::ui::esc(&t("login.username")),
        crate::ui::esc(&t("login.password")),
        crate::ui::esc(&t("login.totp")),
        crate::ui::esc(&t("login.submit")),
    )
}

/// A compact language switcher for the standalone auth pages (login,
/// change-password): sets the `lang` cookie and reloads the page, so
/// the language can be chosen before signing in too.
fn lang_switcher_html(lang: &str) -> String {
    let label = crate::ui::esc(&crate::i18n::t(lang, "common.language"));
    let mut opts = String::new();
    for code in crate::i18n::SUPPORTED_LANGS {
        let name = match code {
            "uz-latn" => "O'zbekcha",
            "uz-cyrl" => "Ўзбекча",
            "ru" => "Русский",
            _ => "English",
        };
        let sel = if code == lang { " selected" } else { "" };
        opts.push_str(&format!(
            "<option value=\"{}\"{}>{}</option>",
            code, sel, name
        ));
    }
    format!(
        "<div style=\"position: fixed; top: 12px; right: 12px;\"><select id=\"lang-select\" class=\"lang-select\" title=\"{label}\" onchange=\"document.cookie='lang='+encodeURIComponent(this.value)+'; Path=/; Max-Age=31536000; SameSite=Lax'; window.location.reload();\">{opts}</select></div>",
        label = label,
        opts = opts,
    )
}

/// GET /login — the login page.
pub async fn login_page(headers: HeaderMap) -> Html<String> {
    let lang = crate::i18n::lang_from_headers(&headers);
    Html(login_html(lang, None))
}

/// Store a session and build the 302 response that carries it as a
/// cookie. Used by the form login (both the normal and the
/// must-change redirect).
fn login_redirect_response(token: &str, target: &str) -> Response {
    let mut response = Redirect::to(target).into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        session_cookie(token)
            .parse()
            .unwrap_or_else(|_| header::HeaderValue::from_static("")),
    );
    response
}

/// POST /login (form) — verify, set the session cookie, go to `/`.
/// A user who must change their password gets a LIMITED session and
/// is sent to `/ui/change-password` instead; a 2FA user must also
/// supply a valid `totp_code` in the form.
pub async fn login_form(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    // v1.0, block 3 (i18n): a failed login re-renders the form in the
    // language the browser asked for.
    let lang = crate::i18n::lang_from_headers(&headers);
    let username = form.get("username").map(|s| s.as_str()).unwrap_or("");
    let password = form.get("password").map(|s| s.as_str()).unwrap_or("");
    let totp_code = form.get("totp_code").map(|s| s.as_str()).unwrap_or("");
    match verify_login(&state.pool, username, password).await {
        Ok(Some(verified)) => {
            // Forced password change comes first: the limited session
            // may only open the change-password page (TOTP is set up
            // after the password, so it is not gated here).
            if verified.session.must_change {
                let token = new_token();
                if let Ok(mut sessions) = state.sessions.lock() {
                    sessions.insert(token.clone(), verified.session);
                }
                return login_redirect_response(&token, "/ui/change-password");
            }
            if verified.totp_enabled {
                let ok = verified
                    .totp_secret
                    .as_deref()
                    .map(|s| security::totp_code_valid(s, totp_code))
                    .unwrap_or(false);
                if !ok {
                    return (
                        StatusCode::UNAUTHORIZED,
                        Html(login_html(
                            lang,
                            Some(&crate::i18n::t(lang, "auth.totp_required")),
                        )),
                    )
                        .into_response();
                }
            }
            let token = new_token();
            if let Ok(mut sessions) = state.sessions.lock() {
                sessions.insert(token.clone(), verified.session);
            }
            login_redirect_response(&token, "/")
        }
        Ok(None) => (
            StatusCode::UNAUTHORIZED,
            Html(login_html(
                lang,
                Some(&crate::i18n::t(lang, "auth.invalid_credentials")),
            )),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Html(login_html(lang, Some(&e.message))),
        )
            .into_response(),
    }
}

/// POST /api/login — JSON {username, password[, totp_code]}.
/// Normal login -> {token, username, role}. A user who must change
/// their password gets 200 {"must_change_password": true, "token":
/// <limited>} instead — no normal token is issued. A 2FA user
/// without a valid totp_code gets 401 {"error": "totp required",
/// "totp_required": true}. (Returns a plain Response rather than
/// Result<Json, ApiError> because the TOTP 401 carries the extra
/// `totp_required` flag, which ApiError cannot express.)
pub async fn login_api(
    State(state): State<ApiState>,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let username = body
        .get("username")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let password = body
        .get("password")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let totp_code = body
        .get("totp_code")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let verified = match verify_login(&state.pool, username, password).await {
        Ok(v) => v,
        Err(e) => return e.into_response(),
    };
    match verified {
        Some(verified) => {
            if verified.session.must_change {
                let token = new_token();
                if let Ok(mut sessions) = state.sessions.lock() {
                    sessions.insert(token.clone(), verified.session);
                }
                return (
                    StatusCode::OK,
                    Json(json!({
                        "must_change_password": true,
                        "token": token,
                    })),
                )
                    .into_response();
            }
            if verified.totp_enabled {
                let ok = verified
                    .totp_secret
                    .as_deref()
                    .map(|s| security::totp_code_valid(s, totp_code))
                    .unwrap_or(false);
                if !ok {
                    return (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({
                            "error": "totp required",
                            "totp_required": true,
                        })),
                    )
                        .into_response();
                }
            }
            let token = new_token();
            if let Ok(mut sessions) = state.sessions.lock() {
                sessions.insert(token.clone(), verified.session.clone());
            }
            (
                StatusCode::OK,
                Json(json!({
                    "token": token,
                    "username": verified.session.username,
                    "role": verified.session.role,
                })),
            )
                .into_response()
        }
        None => (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "invalid username or password" })),
        )
            .into_response(),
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
// v1.0, block 2 — forced password change + TOTP 2FA + admin reset.
// Route lines for the coordinator (main.rs, auth routes block):
//   .route("/ui/change-password", get(auth::change_password_page))
//   .route("/api/change-password", post(auth::change_password_api))
//   .route("/api/users/{username}/reset-password", post(auth::reset_password_api))
//   .route("/api/2fa/setup", post(auth::twofa_setup))
//   .route("/api/2fa/verify", post(auth::twofa_verify))
//   .route("/api/2fa/disable", post(auth::twofa_disable))
// ---------------------------------------------------------------------------

/// Minimum new-password length for change + reset (an 8-character
/// floor; Argon2 does the rest).
const MIN_PASSWORD_LEN: usize = 8;

/// GET /ui/change-password — the forced-change form. The middleware
/// lets a LIMITED session open this page (and nothing else); the
/// form POSTs JSON to /api/change-password and sends the user back
/// to /login on success, where they sign in with the new password.
pub async fn change_password_page(headers: HeaderMap) -> Html<String> {
    let lang = crate::i18n::lang_from_headers(&headers);
    let t = |key: &str| crate::i18n::t(lang, key);
    let change_failed =
        serde_json::to_string(&t("auth.change_failed")).unwrap_or_else(|_| "\"\"".to_string());
    Html(
        "<!DOCTYPE html><html lang=\"__LANG__\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>__TITLE__</title>\
         <link rel=\"stylesheet\" href=\"/static/app.css\"></head>\
         <body style=\"display: flex; align-items: center; justify-content: center; min-height: 100vh;\">\
         __LANGSW__\
         <div class=\"card\" style=\"width: 100%; max-width: 360px;\">\
         <h1 style=\"font-size: 20px; font-weight: 700; margin: 0 0 4px;\">__HEADING__</h1>\
         <p class=\"small muted\" style=\"margin: 0 0 20px;\">__SUB__</p>\
         <p class=\"alert alert-error\" id=\"err\" style=\"display: none;\"></p>\
         <form id=\"pw-form\">\
         <label class=\"field\"><span>__CURRENT__</span>\
         <input type=\"password\" name=\"old_password\" autofocus required></label>\
         <label class=\"field\" style=\"margin-top: 12px;\"><span>__NEW__</span>\
         <input type=\"password\" name=\"new_password\" required></label>\
         <div class=\"form-actions\"><button class=\"btn btn-primary\" style=\"width: 100%; justify-content: center;\">__BTN__</button></div>\
         </form>\
         <script>\
         var CHANGE_FAILED = __CHANGE_FAILED__;\
         document.getElementById('pw-form').addEventListener('submit', async (e) => {\
           e.preventDefault();\
           const f = new FormData(e.target);\
           const r = await fetch('/api/change-password', { method: 'POST', headers: {'Content-Type': 'application/json'},\
             body: JSON.stringify({ old_password: f.get('old_password'), new_password: f.get('new_password') }) });\
           if (r.ok) { window.location = '/login'; }\
           else { const d = await r.json().catch(() => ({})); const el = document.getElementById('err');\
             el.textContent = d.error || CHANGE_FAILED; el.style.display = 'block'; }\
         });\
         </script></div></body></html>"
            .replace("__LANG__", crate::i18n::lang_attr(lang))
            .replace("__LANGSW__", &lang_switcher_html(lang))
            .replace("__TITLE__", &crate::ui::esc(&t("auth.change_password_title")))
            .replace("__HEADING__", &crate::ui::esc(&t("auth.change_password_heading")))
            .replace("__SUB__", &crate::ui::esc(&t("auth.change_password_sub")))
            .replace("__CURRENT__", &crate::ui::esc(&t("auth.current_password")))
            .replace("__NEW__", &crate::ui::esc(&t("auth.new_password")))
            .replace("__BTN__", &crate::ui::esc(&t("auth.change_password_btn")))
            .replace("__CHANGE_FAILED__", &change_failed),
    )
}

/// POST /api/change-password {old_password, new_password} — works
/// with a LIMITED or a normal session. Verifies the current
/// password, requires >= 8 characters for the new one, Argon2-hashes
/// it, clears `must_change_password`, and drops every session of
/// the user (the caller signs in again with the new password).
pub async fn change_password_api(
    State(state): State<ApiState>,
    axum::extract::Extension(auth): axum::extract::Extension<Auth>,
    Json(body): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let Some(username) = auth.username().map(|s| s.to_string()) else {
        return Err(ApiError::bad_request(
            "password change is unavailable in open mode (no users exist)",
        ));
    };
    let old_password = body
        .get("old_password")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let new_password = body
        .get("new_password")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if new_password.chars().count() < MIN_PASSWORD_LEN {
        return Err(ApiError::bad_request(
            "new password must be at least 8 characters",
        ));
    }
    let row = sqlx::query("SELECT password_hash FROM _users WHERE username = $1")
        .bind(&username)
        .fetch_optional(&state.pool)
        .await?;
    let Some(row) = row else {
        return Err(ApiError::not_found(format!("user '{}' not found", username)));
    };
    use sqlx::Row;
    let hash: String = row.try_get("password_hash").unwrap_or_default();
    if !verify_password(&hash, old_password) {
        return Err(ApiError {
            status: StatusCode::UNAUTHORIZED,
            message: "current password is incorrect".to_string(),
        });
    }
    let new_hash = hash_password(new_password)?;
    sqlx::query(
        "UPDATE _users SET password_hash = $1, must_change_password = 0 WHERE username = $2",
    )
    .bind(new_hash)
    .bind(&username)
    .execute(&state.pool)
    .await?;
    drop_user_sessions(&state, &username);
    Ok(Json(json!({ "ok": true })))
}

/// POST /api/users/{username}/reset-password {new_password} — admin
/// only (the middleware maps it to ("users", "reset"), which only
/// admin `*`/`*` has; the check below is belt and braces). Sets the
/// hash and forces a change at next login
/// (`must_change_password = 1`), and drops the user's sessions.
pub async fn reset_password_api(
    State(state): State<ApiState>,
    axum::extract::Extension(auth): axum::extract::Extension<Auth>,
    Path(username): Path<String>,
    Json(body): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if !auth.can(&state.schema_snapshot(), "users", "reset") {
        return Err(ApiError {
            status: StatusCode::FORBIDDEN,
            message: "forbidden: this role cannot do that".to_string(),
        });
    }
    let new_password = body
        .get("new_password")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if new_password.chars().count() < MIN_PASSWORD_LEN {
        return Err(ApiError::bad_request(
            "new password must be at least 8 characters",
        ));
    }
    let exists: Option<String> =
        sqlx::query_scalar("SELECT username FROM _users WHERE username = $1")
            .bind(&username)
            .fetch_optional(&state.pool)
            .await?;
    if exists.is_none() {
        return Err(ApiError::not_found(format!("user '{}' not found", username)));
    }
    let new_hash = hash_password(new_password)?;
    sqlx::query(
        "UPDATE _users SET password_hash = $1, must_change_password = 1 WHERE username = $2",
    )
    .bind(new_hash)
    .bind(&username)
    .execute(&state.pool)
    .await?;
    drop_user_sessions(&state, &username);
    Ok(Json(json!({ "ok": true })))
}

/// 20 random bytes for a TOTP secret. Choice of entropy source:
/// `/dev/urandom` first (always present on the Linux hosts this
/// binary runs on); if it cannot be read, fall back to two v4 UUIDs
/// (32 random bytes, first 20 used) — the same source the Argon2
/// salt code uses, because `OsRng` is unavailable in this codebase
/// (rand_core `getrandom` feature not enabled, see AGENTS.md).
fn generate_totp_secret() -> String {
    let mut bytes = [0u8; 20];
    let read = (|| -> std::io::Result<()> {
        use std::io::Read;
        std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)
    })();
    if read.is_err() {
        let a = uuid::Uuid::new_v4();
        let b = uuid::Uuid::new_v4();
        bytes[..16].copy_from_slice(a.as_bytes());
        bytes[16..].copy_from_slice(&b.as_bytes()[..4]);
    }
    security::base32_encode(&bytes)
}

/// POST /api/2fa/setup (authenticated) — generate a fresh secret,
/// store it, return it with the otpauth:// URL for the authenticator
/// app. Does NOT enable 2FA yet: `POST /api/2fa/verify` with a code
/// from the new secret does that. Re-running setup replaces the
/// secret (verify again before relying on it).
pub async fn twofa_setup(
    State(state): State<ApiState>,
    axum::extract::Extension(auth): axum::extract::Extension<Auth>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let Some(username) = auth.username().map(|s| s.to_string()) else {
        return Err(ApiError::bad_request(
            "two-factor setup is unavailable in open mode (no users exist)",
        ));
    };
    let secret = generate_totp_secret();
    let result = sqlx::query("UPDATE _users SET totp_secret = $1 WHERE username = $2")
        .bind(&secret)
        .bind(&username)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(ApiError::not_found(format!("user '{}' not found", username)));
    }
    Ok(Json(json!({
        "secret": secret,
        "otpauth_url": format!(
            "otpauth://totp/meta-erp:{}?secret={}&issuer=meta-erp",
            username, secret
        ),
    })))
}

/// POST /api/2fa/verify {code} — verify a code against the stored
/// secret (±1 step window); on success set `totp_enabled = 1`.
pub async fn twofa_verify(
    State(state): State<ApiState>,
    axum::extract::Extension(auth): axum::extract::Extension<Auth>,
    Json(body): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let Some(username) = auth.username().map(|s| s.to_string()) else {
        return Err(ApiError::bad_request(
            "two-factor verify is unavailable in open mode (no users exist)",
        ));
    };
    let code = body.get("code").and_then(|v| v.as_str()).unwrap_or("");
    let secret: Option<Option<String>> =
        sqlx::query_scalar("SELECT totp_secret FROM _users WHERE username = $1")
            .bind(&username)
            .fetch_optional(&state.pool)
            .await?;
    let Some(Some(secret)) = secret else {
        return Err(ApiError::bad_request(
            "two-factor authentication is not set up — call /api/2fa/setup first",
        ));
    };
    if !security::totp_code_valid(&secret, code) {
        return Err(ApiError {
            status: StatusCode::UNAUTHORIZED,
            message: "invalid totp code".to_string(),
        });
    }
    sqlx::query("UPDATE _users SET totp_enabled = 1 WHERE username = $1")
        .bind(&username)
        .execute(&state.pool)
        .await?;
    Ok(Json(json!({ "ok": true })))
}

/// POST /api/2fa/disable {password} — verify the password, then
/// clear the secret and the flag. A wrong password is 401.
pub async fn twofa_disable(
    State(state): State<ApiState>,
    axum::extract::Extension(auth): axum::extract::Extension<Auth>,
    Json(body): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let Some(username) = auth.username().map(|s| s.to_string()) else {
        return Err(ApiError::bad_request(
            "two-factor disable is unavailable in open mode (no users exist)",
        ));
    };
    let password = body
        .get("password")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let row = sqlx::query("SELECT password_hash FROM _users WHERE username = $1")
        .bind(&username)
        .fetch_optional(&state.pool)
        .await?;
    let Some(row) = row else {
        return Err(ApiError::not_found(format!("user '{}' not found", username)));
    };
    use sqlx::Row;
    let hash: String = row.try_get("password_hash").unwrap_or_default();
    if !verify_password(&hash, password) {
        return Err(ApiError {
            status: StatusCode::UNAUTHORIZED,
            message: "invalid username or password".to_string(),
        });
    }
    sqlx::query("UPDATE _users SET totp_secret = NULL, totp_enabled = 0 WHERE username = $1")
        .bind(&username)
        .execute(&state.pool)
        .await?;
    Ok(Json(json!({ "ok": true })))
}

// ---------------------------------------------------------------------------
// The middleware: one place where every /api/* and /ui/* request is
// authenticated and authorized.
// ---------------------------------------------------------------------------

/// The permission a declarative report needs: `read` / `update` on the
/// entity the report reads from. A `<document>.lines` source maps to
/// the parent document (roles grant permissions on the document, not
/// on its tabular section). Unknown report -> None (the handler 404s).
fn report_permission(
    schema: &Schema,
    name: &str,
    action: &str,
) -> Option<(String, String)> {
    // BUG-06: never return `None` for a report route. A missing report
    // definition must become a permission denial (403), not an
    // "any logged-in user" pass that only fails later with 500.
    let Some(report) = crate::metadata::find_report(schema, name) else {
        return Some(("reports".to_string(), action.to_string()));
    };
    let entity = report
        .source
        .strip_suffix(".lines")
        .unwrap_or(report.source.as_str());
    Some((entity.to_string(), action.to_string()))
}

/// BUG-06: same rule for built-in reports whose backing register may
/// be absent from a custom schema (e.g. trial-balance in rbac-shop).
fn register_report_permission(
    register: Option<&crate::metadata::RegisterDef>,
) -> (String, String) {
    match register {
        Some(r) => (r.name.clone(), "read".to_string()),
        None => ("reports".to_string(), "read".to_string()),
    }
}

fn stock_report_permission(schema: &Schema) -> (String, String) {
    match crate::metadata::stock_register(schema) {
        Some(r) => (r.name, "read".to_string()),
        None => ("reports".to_string(), "read".to_string()),
    }
}

/// Sentinel returned by the fallback arm of `required_permission`.
/// It is checked explicitly by the middleware: even a `*`/`*` admin
/// must not gain access to an unmapped route by accident.
const DENIED_ENTITY: &str = "__route_denied__";
const DENIED_ACTION: &str = "__route_denied__";

/// Which (entity, action) does this route need? None = "any logged-in
/// user" (e.g. /api/schema, the dashboard). The caller also handles
/// the public paths (/health, /login, /api/login, /logout) and `/`.
/// The fallback arm denies everything else (BUG-03 default-deny).
fn required_permission(
    schema: &Schema,
    path: &str,
    method: &Method,
) -> Option<(String, String)> {
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["api", "schema"] => None,
        // v1.0, block 2 (security): password change + 2FA are "any
        // logged-in user" (the handlers enforce ownership via the
        // session); the reset endpoint is admin-only ("users",
        // "reset" — only admin `*`/`*` has it). The change-password
        // page is open to any logged-in user — the middleware's
        // limited-session gate (below) is what keeps a must-change
        // user from wandering elsewhere.
        ["api", "change-password"] if *method == Method::POST => None,
        ["api", "2fa", _] => None,
        ["api", "users", _, "reset-password"] if *method == Method::POST => {
            Some(("users".to_string(), "reset".to_string()))
        }
        ["ui", "change-password"] => None,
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
        // v1.0 bugfix: the 1C import creates products, clients and
        // goods_receipt documents. It used to fall through to
        // `_ => None` ("any logged-in user"); it now needs the same
        // create permission the import performs (products:create).
        ["api", "import", "1c"] if *method == Method::POST => {
            Some(("products".to_string(), "create".to_string()))
        }
        ["api", "reports", "stock"] => {
            Some(stock_report_permission(schema))
        }
        ["api", "reports", "trial-balance"] => {
            Some(register_report_permission(
                crate::metadata::accounting_register(schema),
            ))
        }
        ["api", "reports", "cogs"] => {
            Some(stock_report_permission(schema))
        }
        // Step 10.3: CSV exports — same permission as reading the
        // report or entity they export.
        ["api", "reports", "stock", "export.csv"] => {
            Some(stock_report_permission(schema))
        }
        ["api", "reports", "trial-balance", "export.csv"] => {
            Some(register_report_permission(
                crate::metadata::accounting_register(schema),
            ))
        }
        ["api", "reports", "cogs", "export.csv"] => {
            Some(stock_report_permission(schema))
        }
        ["api", "reports", "custom", name, "export.csv"] => {
            report_permission(schema, name, "read")
        }
        ["api", entity, "export.csv"] if *method == Method::GET => {
            Some((entity.to_string(), "read".to_string()))
        }
        // v1.0 bugfix: a declarative report reads its `source` entity, so
        // it needs the same `read` permission on that entity — these
        // arms used to return None ("any logged-in user").
        ["api", "reports", "custom", name] => {
            report_permission(schema, name, "read")
        }
        ["ui", "reports", "custom", name] => {
            report_permission(schema, name, "read")
        }
        // v1.0 bugfix: the report designer had no arms at all and fell
        // through to `_ => None` ("any logged-in user"). Reading a
        // designer report needs `read` on its source entity; saving or
        // deleting a variant needs `update` on it.
        ["api", "reports", "designer", name] if *method == Method::GET => {
            report_permission(schema, name, "read")
        }
        ["api", "reports", "designer", name, "variants"] if *method == Method::GET => {
            report_permission(schema, name, "read")
        }
        ["api", "reports", "designer", name, "variants"] => {
            report_permission(schema, name, "update")
        }
        ["api", "reports", "designer", name, "variants", _]
            if *method == Method::DELETE =>
        {
            report_permission(schema, name, "update")
        }
        ["ui", "reports", "designer", name] => {
            report_permission(schema, name, "read")
        }
        // BUG-03/04/06: system endpoints are administrative for EVERY
        // method. No method-specific holes (the old POST repost-from
        // arm used to fall through to "any logged-in user").
        ["api", "system", ..] => Some(("system".to_string(), "admin".to_string())),
        // v1.0, block 4: the OpenAPI spec + docs page are readable by
        // any logged-in user (they describe the API, they change
        // nothing). Without these arms the generic ["api", entity]
        // arm below would map them to synthetic entities
        // "openapi.json" / "docs" readable only by admin.
        ["api", "openapi.json"] if *method == Method::GET => None,
        ["api", "docs"] if *method == Method::GET => None,
        ["api", "registers", name, "latest"] => Some((name.to_string(), "read".to_string())),
        // BUG-05: ESF export is a read of the sales invoice itself.
        ["api", "sales_invoice", _, "esf.json"]
        | ["api", "sales_invoice", _, "esf.xml"]
            if *method == Method::GET =>
        {
            Some(("sales_invoice".to_string(), "read".to_string()))
        }
        // BUG-04: the audit trail is its own permission. It used to
        // borrow `read` on the audited entity, which let a cashier
        // read another branch's full payload even with RLS enabled.
        ["api", "audit", ..] => Some(("audit".to_string(), "read".to_string())),
        ["api", "jobs"] if *method == Method::GET => {
            Some(("jobs".to_string(), "read".to_string()))
        }
        ["api", "jobs", _, "run"] if *method == Method::POST => {
            Some(("jobs".to_string(), "run".to_string()))
        }
        // BUG-06: the outbox exposes webhook payloads and can trigger
        // deliveries — admin/outbox permission, whatever the method.
        ["api", "outbox", ..] => Some((
            "outbox".to_string(),
            if *method == Method::GET {
                "read".to_string()
            } else {
                "deliver".to_string()
            },
        )),
        // BUG-06: the 1C Client-Bank export is a financial report,
        // not a provider webhook. It must not be publicly reachable.
        ["api", "payments", "bank-client"] => {
            Some(("payments".to_string(), "export".to_string()))
        }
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
        // v1.0, block 3: proposing needs the document's create
        // permission (the payload is validated like a create, just
        // not written until approval).
        ["api", "documents", doc, "propose"] if *method == Method::POST => {
            Some((doc.to_string(), "create".to_string()))
        }
        // v1.0, block 3: AI approval queue — reviewing needs the
        // synthetic "approval" read; deciding needs "approval"
        // decide (admin-only unless a role grants it).
        ["api", "approval", "queue"] if *method == Method::GET => {
            Some(("approval".to_string(), "read".to_string()))
        }
        ["api", "approval", _, "approve"] if *method == Method::POST => {
            Some(("approval".to_string(), "decide".to_string()))
        }
        ["api", "approval", _, "reject"] if *method == Method::POST => {
            Some(("approval".to_string(), "decide".to_string()))
        }
        ["api", "reports", "batches"] => {
            Some(stock_report_permission(schema))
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
            Some(stock_report_permission(schema))
        }
        ["ui", "reports", "cogs"] => {
            Some(stock_report_permission(schema))
        }
        // BUG-06: the matching UI pages must not bypass the API
        // permission map — both render the same sensitive data.
        ["ui", "system", "verify"] => Some(("system".to_string(), "admin".to_string())),
        ["ui", "outbox"] => Some(("outbox".to_string(), "read".to_string())),
        // v1.0, block 3: approval queue page (covered by the generic
        // ["ui", entity] arm below too, but listed for clarity).
        ["ui", "approval"] if *method == Method::GET => {
            Some(("approval".to_string(), "read".to_string()))
        }
        ["ui", "documents", doc, _, "print"] if *method == Method::GET => {
            Some((doc.to_string(), "read".to_string()))
        }
        ["ui", "reports", "trial-balance"] => {
            Some(register_report_permission(
                crate::metadata::accounting_register(schema),
            ))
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
        // BUG-03 default-deny: an unmapped protected route is not a
        // free pass. The middleware rejects this sentinel outright,
        // including for a `*`/`*` admin role.
        _ => Some((DENIED_ENTITY.to_string(), DENIED_ACTION.to_string())),
    }
}

fn auth_required(path: &str, lang: &str) -> Response {
    if path.starts_with("/api/") {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "authentication required" })),
        )
            .into_response()
    } else {
        (
            StatusCode::UNAUTHORIZED,
            Html(crate::i18n::t(lang, "auth.session_expired")),
        )
            .into_response()
    }
}

fn forbidden(path: &str, lang: &str) -> Response {
    if path.starts_with("/api/") {
        (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "forbidden: this role cannot do that" })),
        )
            .into_response()
    } else {
        (
            StatusCode::FORBIDDEN,
            Html(format!(
                "<div class=\"bg-red-100 border border-red-400 text-red-800 px-4 py-3 rounded\">{}</div>",
                crate::ui::esc(&crate::i18n::t(lang, "auth.forbidden"))
            )),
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
    let lang = crate::i18n::lang_from_headers(req.headers());

    // Public paths: health, the login form + its submit, the API login,
    // and logout. They need no session. /static/* is public too: the
    // login page itself loads app.css from there (step 10.0).
    // /metrics is public as well (v1.0, block 2 — Prometheus scrapes
    // it without credentials, like /health).
    // Uzbekistan payment webhooks are public too — the providers
    // cannot log in; the signature is the auth. The Bank-Client
    // export is NOT a webhook: it is admin-only (BUG-06).
    if path == "/health"
        || path == "/metrics"
        || path == "/login"
        || path == "/api/login"
        || path == "/logout"
        || path == "/api/payments/click"
        || path == "/api/payments/payme"
        || path == "/api/payments/uzum"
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
                // A limited session never sees the app shell — it goes
                // straight to the change-password page.
                if s.must_change {
                    return Redirect::to("/ui/change-password").into_response();
                }
                req.extensions_mut().insert(Auth::User(s));
                next.run(req).await
            }
            None => Redirect::to("/login").into_response(),
        };
    }

    let Some(session) = session else {
        return auth_required(&path, lang);
    };
    // v1.0, block 2: a LIMITED session (must_change_password) may
    // only change its password, open the change-password page, or
    // log out. Everything else is 401 "password change required"
    // (JSON for /api, an HTML page with a link for /ui) until the
    // password is changed — the change handler drops the session, so
    // the user signs in again with the new password afterwards.
    if session.must_change {
        let allowed = (method == Method::POST && path == "/api/change-password")
            || (method == Method::GET && path == "/ui/change-password")
            || (method == Method::POST && path == "/logout");
        if !allowed {
            if path.starts_with("/api/") {
                return (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({ "error": "password change required" })),
                )
                    .into_response();
            }
            return (
                StatusCode::UNAUTHORIZED,
                Html(format!(
                    "<p class=\"p-4 text-sm\">{}</p>",
                    crate::i18n::t(lang, "auth.must_change")
                )),
            )
                .into_response();
        }
    }
    let auth = Auth::User(session);
    if let Some((entity, action)) = required_permission(&state.schema_snapshot(), &path, &method) {
        // An unmapped route is denied even for an admin with `*`/`*`:
        // wildcard permissions must not silently widen the route map.
        if entity == DENIED_ENTITY
            || action == DENIED_ACTION
            || !auth.can(&state.schema_snapshot(), &entity, &action)
        {
            return forbidden(&path, lang);
        }
    }
    req.extensions_mut().insert(auth);
    next.run(req).await
}
