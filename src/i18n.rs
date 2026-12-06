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
//! in the topbar, `static/index.html`); default `uz-latn`. Only the
//! sidebar menu labels, the dashboard title/subtitle and the login
//! page are translated — the rest of the UI keeps its English
//! engineering strings for now (a deliberate small scope; extending
//! it is a matter of adding keys and `t()` calls).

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
}
