// SPDX-License-Identifier: Apache-2.0
//! Translations for the wizard's own pages (guided setup). The chat app has
//! its own catalogs (web/chat). Messages are flat JSON per language in
//! `crates/ce-wizard/i18n/<code>.json`, embedded at build time; English is
//! the fallback for anything missing.
//!
//! The language comes from `?lang=`, then
//! the `deputyos-lang` cookie that remembers it, then `Accept-Language`.

use std::collections::HashMap;
use std::sync::OnceLock;

use axum::http::{header, HeaderMap};

/// Every language offered, with its catalog.
const CATALOGS: &[(&str, &str)] = &[
    ("en", include_str!("../i18n/en.json")),
    ("es", include_str!("../i18n/es.json")),
    ("fr", include_str!("../i18n/fr.json")),
    ("de", include_str!("../i18n/de.json")),
    ("pt-BR", include_str!("../i18n/pt-BR.json")),
    ("it", include_str!("../i18n/it.json")),
    ("zh-CN", include_str!("../i18n/zh-CN.json")),
    ("ja", include_str!("../i18n/ja.json")),
    ("ko", include_str!("../i18n/ko.json")),
    ("hi", include_str!("../i18n/hi.json")),
    ("ar", include_str!("../i18n/ar.json")),
    ("ru", include_str!("../i18n/ru.json")),
    ("tr", include_str!("../i18n/tr.json")),
    ("id", include_str!("../i18n/id.json")),
];

pub const COOKIE_LANG: &str = "deputyos-lang";
pub const COOKIE_THEME: &str = "deputyos-theme";

fn catalogs() -> &'static HashMap<&'static str, HashMap<String, String>> {
    static ALL: OnceLock<HashMap<&'static str, HashMap<String, String>>> = OnceLock::new();
    ALL.get_or_init(|| {
        CATALOGS
            .iter()
            .map(|(code, raw)| (*code, serde_json::from_str(raw).unwrap_or_default()))
            .collect()
    })
}

/// The supported language closest to `tag` (`pt` → `pt-BR`, `zh-Hans` → `zh-CN`).
pub fn supported(tag: &str) -> Option<&'static str> {
    let tag = tag.trim();
    if tag.is_empty() || tag.len() > 35 {
        return None;
    }
    if let Some((code, _)) = CATALOGS
        .iter()
        .find(|(code, _)| code.eq_ignore_ascii_case(tag))
    {
        return Some(code);
    }
    let base = tag
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    CATALOGS
        .iter()
        .find(|(code, _)| code.split('-').next() == Some(base.as_str()))
        .map(|(code, _)| *code)
}

fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v)
}

/// The page's language and theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Display {
    pub lang: &'static str,
    /// `light` | `dark`; `None` follows the system.
    pub theme: Option<&'static str>,
}

impl Display {
    pub fn from_request(
        query_lang: Option<&str>,
        query_theme: Option<&str>,
        headers: &HeaderMap,
    ) -> Self {
        let lang = query_lang
            .and_then(supported)
            .or_else(|| cookie(headers, COOKIE_LANG).and_then(supported))
            .or_else(|| {
                headers
                    .get(header::ACCEPT_LANGUAGE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| {
                        v.split(',')
                            .find_map(|part| supported(part.split(';').next().unwrap_or("")))
                    })
            })
            .unwrap_or("en");
        let theme = query_theme
            .or_else(|| cookie(headers, COOKIE_THEME))
            .and_then(|t| match t {
                "light" => Some("light"),
                "dark" => Some("dark"),
                _ => None,
            });
        Self { lang, theme }
    }

    pub fn rtl(&self) -> bool {
        self.lang == "ar"
    }

    /// The message for `key`, with `{placeholders}` filled in (values are
    /// inserted as given: escape them for HTML first).
    pub fn t(&self, key: &str, args: &[(&str, &str)]) -> String {
        let all = catalogs();
        let mut text = all
            .get(self.lang)
            .and_then(|c| c.get(key))
            .or_else(|| all.get("en").and_then(|c| c.get(key)))
            .cloned()
            .unwrap_or_else(|| key.to_string());
        for (name, value) in args {
            text = text.replace(&format!("{{{name}}}"), value);
        }
        text
    }

    /// `Set-Cookie` values that remember the choice for the next pages.
    pub fn cookies(&self) -> Vec<String> {
        let mut out = vec![format!(
            "{COOKIE_LANG}={}; Path=/; SameSite=Strict; Max-Age=31536000",
            self.lang
        )];
        if let Some(theme) = self.theme {
            out.push(format!(
                "{COOKIE_THEME}={theme}; Path=/; SameSite=Strict; Max-Age=31536000"
            ));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn every_catalog_parses_and_has_the_english_keys() {
        let all = catalogs();
        let english = &all["en"];
        for (code, _) in CATALOGS {
            let catalog = &all[code];
            assert!(!catalog.is_empty(), "{code} catalog is empty or invalid");
            for key in english.keys() {
                assert!(catalog.contains_key(key), "{code} is missing {key}");
                for placeholder in ["{name}", "{app}", "{model}"] {
                    assert_eq!(
                        english[key].contains(placeholder),
                        catalog[key].contains(placeholder),
                        "{code}.{key}: placeholder {placeholder}"
                    );
                }
            }
        }
    }

    #[test]
    fn language_comes_from_the_query_then_cookie_then_browser() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::ACCEPT_LANGUAGE,
            HeaderValue::from_static("pt-PT,pt;q=0.9,en;q=0.5"),
        );
        assert_eq!(Display::from_request(None, None, &headers).lang, "pt-BR");
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("a=b; deputyos-lang=ja; deputyos-theme=dark"),
        );
        let d = Display::from_request(None, None, &headers);
        assert_eq!((d.lang, d.theme), ("ja", Some("dark")));
        assert_eq!(
            Display::from_request(Some("ar"), Some("light"), &headers).theme,
            Some("light")
        );
        assert!(Display::from_request(Some("ar"), None, &headers).rtl());
        assert_eq!(
            Display::from_request(Some("xx"), None, &HeaderMap::new()).lang,
            "en"
        );
        let en = Display {
            lang: "en",
            theme: None,
        };
        assert_eq!(en.t("local.use", &[("app", "Ollama")]), "Use Ollama");
    }
}
