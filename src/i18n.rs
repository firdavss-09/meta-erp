//! i18n (v1.0, block 3): UI strings in Uzbek (Latin + Cyrillic),
//! Russian and English.
//!
//! Locales live in `locales/{uz-latn,uz-cyrl,ru,en}.json` (flat
//! `key -> string` maps, embedded with `include_str!` — no files are
//! read at runtime, the single binary stays self-contained). `t(lang,
//! key)` falls back to `uz-latn` and then to the key itself, so a
//! missing translation never breaks the page.
//!
//! The language is chosen by the `lang` cookie (set by the `<select>`
//! in the topbar, `static/index.html`); default `uz-latn`.
//!
//! Coverage: every server-rendered page (sidebar + command palette,
//! dashboard, entity list/detail/create forms, stock / trial-balance /
//! COGS / custom reports, report designer, jobs, integrity, outbox,
//! approval queue, configurator, print invoice, login / change-password
//! pages), the HTML shell in `static/index.html` (rendered through
//! [`render_shell`], which replaces `{{key}}` tokens and embeds
//! `window.__I18N` for client-side strings), and the UI-layer error
//! messages. Schema labels, field names of custom schemas, enum values
//! and document data stay as the schema / database defines them; the
//! bundled schema's field names have `field.<name>` entries so they
//! translate too.
//!
//! Adding a string: add the key to all four JSON files (the test
//! `all_locales_have_the_same_keys` fails otherwise) and call
//! `t(lang, "key")` — or `{{key}}` in the HTML shell.

use std::collections::HashMap;
use std::sync::OnceLock;

use axum::http::HeaderMap;

/// Default language: Uzbek (Latin script).
pub const DEFAULT_LANG: &str = "uz-latn";

/// Languages the UI offers, in the order the switcher shows them.
pub const SUPPORTED_LANGS: [&str; 4] = ["uz-latn", "uz-cyrl", "ru", "en"];

fn all_locales() -> &'static HashMap<&'static str, HashMap<String, String>> {
    static LOCALES: OnceLock<HashMap<&'static str, HashMap<String, String>>> =
        OnceLock::new();
    LOCALES.get_or_init(|| {
        let mut map = HashMap::new();
        for (lang, text) in [
            ("uz-latn", include_str!("../locales/uz-latn.json")),
            ("uz-cyrl", include_str!("../locales/uz-cyrl.json")),
            ("ru", include_str!("../locales/ru.json")),
            ("en", include_str!("../locales/en.json")),
        ] {
            let parsed: HashMap<String, String> =
                serde_json::from_str(text).unwrap_or_default();
            map.insert(lang, parsed);
        }
        map
    })
}

/// Translate `key` for `lang`. Unknown language -> default language;
/// missing key -> the default language's string; still missing -> the
/// key itself (never an empty string, never a panic).
pub fn t(lang: &str, key: &str) -> String {
    let locales = all_locales();
    if let Some(table) = locales.get(lang) {
        if let Some(value) = table.get(key) {
            return value.clone();
        }
    }
    if lang != DEFAULT_LANG {
        if let Some(table) = locales.get(DEFAULT_LANG) {
            if let Some(value) = table.get(key) {
                return value.clone();
            }
        }
    }
    key.to_string()
}

/// Is this a language the UI knows? Used to validate the cookie.
pub fn is_supported(lang: &str) -> bool {
    SUPPORTED_LANGS.contains(&lang)
}

/// The `<html lang="...">` value for a supported language code.
pub fn lang_attr(lang: &str) -> &'static str {
    match lang {
        "uz-cyrl" => "uz-Cyrl",
        "ru" => "ru",
        "en" => "en",
        _ => "uz-Latn",
    }
}

/// Does `lang` (or the default locale) define this key? Used for
/// optional dictionaries such as `field.<name>`: a missing key means
/// "not a known field name, show it as the schema spells it".
pub fn has(lang: &str, key: &str) -> bool {
    let locales = all_locales();
    if let Some(table) = locales.get(lang) {
        if table.contains_key(key) {
            return true;
        }
    }
    locales
        .get(DEFAULT_LANG)
        .map(|table| table.contains_key(key))
        .unwrap_or(false)
}

/// Every key of `lang`, with entries missing from it filled from the
/// default locale. Embedded in the HTML shell as `window.__I18N` for
/// the client-side strings (palette hints, toasts, confirmations).
pub fn merged_table(lang: &str) -> HashMap<String, String> {
    let locales = all_locales();
    let mut out = locales.get(DEFAULT_LANG).cloned().unwrap_or_default();
    if let Some(table) = locales.get(lang) {
        for (key, value) in table {
            out.insert(key.clone(), value.clone());
        }
    }
    out
}

/// Minimal HTML escaping — values from the DB or the locale files must
/// never break the page. Lives here (not in `ui`) so this module
/// compiles on its own: integration tests include `src/i18n.rs` via
/// `#[path]` without pulling in the whole `ui` module.
pub(crate) fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// Render the HTML shell (`static/index.html`) in `lang`:
/// - `{{key}}` tokens become the translated, HTML-escaped string;
/// - `__LANG__` becomes the `<html lang>` attribute value;
/// - `__I18N_SCRIPT__` becomes a `<script>` defining `window.__I18N`
///   (every key of the locale, JSON-safe inside a script tag).
pub fn render_shell(template: &str, lang: &str) -> String {
    let mut out = String::with_capacity(template.len() + 8192);
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        let Some(end_rel) = rest[start + 2..].find("}}") else {
            break;
        };
        let end = start + 2 + end_rel;
        out.push_str(&rest[..start]);
        let key = rest[start + 2..end].trim();
        out.push_str(&esc(&t(lang, key)));
        rest = &rest[end + 2..];
    }
    out.push_str(rest);
    let table = merged_table(lang);
    let json = serde_json::to_string(&table)
        .unwrap_or_else(|_| "{}".to_string())
        // A literal "</script>" (or "<!--") inside the JSON would end
        // the script block early; escaping '<' keeps the JSON valid JS.
        .replace('<', "\\u003c");
    let out = out.replace("__LANG__", lang_attr(lang));
    out.replace(
        "__I18N_SCRIPT__",
        &format!("<script>window.__I18N = {};</script>", json),
    )
}

/// Read the language from a raw `Cookie:` header value
/// (`lang=ru; session=…`). Unknown or absent -> default.
pub fn lang_from_cookie(cookie_header: Option<&str>) -> &'static str {
    let Some(header) = cookie_header else {
        return DEFAULT_LANG;
    };
    for part in header.split(';') {
        let part = part.trim();
        if let Some(value) = part.strip_prefix("lang=") {
            let value = value.trim();
            if is_supported(value) {
                return SUPPORTED_LANGS
                    .iter()
                    .find(|l| **l == value)
                    .copied()
                    .unwrap_or(DEFAULT_LANG);
            }
            return DEFAULT_LANG;
        }
    }
    DEFAULT_LANG
}

/// Read the language from the request headers (the `lang` cookie).
pub fn lang_from_headers(headers: &HeaderMap) -> &'static str {
    let cookie = headers
        .get(axum::http::header::COOKIE)
        .and_then(|v| v.to_str().ok());
    lang_from_cookie(cookie)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_locales_have_the_same_keys() {
        let locales = all_locales();
        let base = locales.get(DEFAULT_LANG).unwrap();
        // 40+ keys each (the contract for this step).
        assert!(base.len() >= 40, "uz-latn has only {} keys", base.len());
        for lang in SUPPORTED_LANGS {
            let table = locales.get(lang).unwrap();
            assert!(
                table.len() >= 40,
                "{} has only {} keys",
                lang,
                table.len()
            );
            for key in base.keys() {
                assert!(
                    table.contains_key(key),
                    "{} is missing key '{}'",
                    lang,
                    key
                );
            }
        }
    }

    #[test]
    fn translations_look_right() {
        assert_eq!(t("uz-latn", "nav.dashboard"), "Boshqaruv paneli");
        assert_eq!(t("uz-cyrl", "nav.dashboard"), "Бошқарув панели");
        assert_eq!(t("ru", "nav.dashboard"), "Панель управления");
        assert_eq!(t("en", "nav.dashboard"), "Dashboard");
        assert_eq!(t("ru", "login.submit"), "Войти");
        assert_eq!(t("en", "dashboard.title"), "Dashboard");
    }

    #[test]
    fn fallback_chain() {
        // Unknown language -> default (uz-latn).
        assert_eq!(t("de", "nav.dashboard"), "Boshqaruv paneli");
        // Unknown key -> the key itself, never empty.
        assert_eq!(t("en", "no.such.key"), "no.such.key");
        assert_eq!(t("uz-latn", "no.such.key"), "no.such.key");
    }

    #[test]
    fn cookie_parsing() {
        assert_eq!(lang_from_cookie(None), "uz-latn");
        assert_eq!(lang_from_cookie(Some("lang=ru")), "ru");
        assert_eq!(
            lang_from_cookie(Some("session=abc; lang=en; other=1")),
            "en"
        );
        assert_eq!(lang_from_cookie(Some("lang=de")), "uz-latn");
        assert_eq!(lang_from_cookie(Some("lang=uz-cyrl")), "uz-cyrl");
        assert_eq!(lang_from_cookie(Some("")), "uz-latn");
    }

    #[test]
    fn has_and_lang_attr() {
        assert!(has("en", "nav.dashboard"));
        assert!(has("ru", "field.price"));
        assert!(!has("en", "no.such.key"));
        assert_eq!(lang_attr("en"), "en");
        assert_eq!(lang_attr("uz-cyrl"), "uz-Cyrl");
        assert_eq!(lang_attr("uz-latn"), "uz-Latn");
        assert_eq!(lang_attr("ru"), "ru");
    }

    #[test]
    fn render_shell_translates_tokens() {
        let template = "<html lang=\"__LANG__\"><title>{{shell.title}}</title>\
                        <p>{{no.such.key}}</p>__I18N_SCRIPT__</html>";
        let html = render_shell(template, "en");
        assert!(html.contains("<html lang=\"en\">"));
        assert!(html.contains("<title>Meta-ERP — Dashboard</title>"));
        // An unknown key stays as the key itself (never empty).
        assert!(html.contains("<p>no.such.key</p>"));
        assert!(html.contains("window.__I18N = {"));
        let html_ru = render_shell(template, "ru");
        assert!(html_ru.contains("<title>Meta-ERP — Панель управления</title>"));
    }

    #[test]
    fn shell_tokens_all_exist() {
        // Every `{{key}}` token in static/index.html must be a real key,
        // otherwise the shell would show the raw key name.
        let shell = include_str!("../static/index.html");
        let mut rest = shell;
        while let Some(start) = rest.find("{{") {
            let end = start + 2 + rest[start + 2..].find("}}").expect("unclosed token");
            let key = rest[start + 2..end].trim();
            assert!(has("uz-latn", key), "shell token '{}' has no locale entry", key);
            rest = &rest[end + 2..];
        }
    }
}
