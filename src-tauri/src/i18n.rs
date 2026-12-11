//! Language resolution and the Rust-side string catalogs (tray, notifications, native dialogs).

use serde::Serialize;
use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

pub const LANGS: [&str; 9] = ["en", "zh-CN", "zh-TW", "ja", "ko", "es", "pt-BR", "de", "fr"];

type Catalog = HashMap<String, String>;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct I18nState {
    /// The stored choice: "system" or a language code.
    pub setting: String,
    /// The language in effect.
    pub lang: String,
}

fn catalogs() -> &'static HashMap<&'static str, Catalog> {
    static C: OnceLock<HashMap<&'static str, Catalog>> = OnceLock::new();
    C.get_or_init(|| {
        let raw: [(&str, &str); 9] = [
            ("en", include_str!("../../locales/en.json")),
            ("zh-CN", include_str!("../../locales/zh-CN.json")),
            ("zh-TW", include_str!("../../locales/zh-TW.json")),
            ("ja", include_str!("../../locales/ja.json")),
            ("ko", include_str!("../../locales/ko.json")),
            ("es", include_str!("../../locales/es.json")),
            ("pt-BR", include_str!("../../locales/pt-BR.json")),
            ("de", include_str!("../../locales/de.json")),
            ("fr", include_str!("../../locales/fr.json")),
        ];
        raw.into_iter().filter_map(|(l, s)| serde_json::from_str::<Catalog>(s).ok().map(|c| (l, c))).collect()
    })
}

pub(crate) fn catalog(lang: &str) -> Option<&'static Catalog> {
    catalogs().get(lang)
}

fn lang_cell() -> &'static RwLock<&'static str> {
    static L: OnceLock<RwLock<&'static str>> = OnceLock::new();
    L.get_or_init(|| RwLock::new("en"))
}

pub fn set_lang(code: &'static str) {
    *lang_cell().write().unwrap() = code;
}

pub fn lang() -> &'static str {
    *lang_cell().read().unwrap()
}

pub fn system_locale() -> Option<String> {
    sys_locale::get_locale()
}

fn match_locale(tag: &str) -> Option<&'static str> {
    let t = tag.trim().replace('_', "-").to_lowercase();
    let mut parts = t.split('-');
    let base = parts.next().unwrap_or("");
    let rest: Vec<&str> = parts.collect();
    Some(match base {
        "zh" => {
            let hant = rest.contains(&"hant") || rest.iter().any(|p| ["tw", "hk", "mo"].contains(p));
            if hant && !rest.contains(&"hans") { "zh-TW" } else { "zh-CN" }
        }
        "ja" => "ja",
        "ko" => "ko",
        "es" => "es",
        "pt" => "pt-BR",
        "de" => "de",
        "fr" => "fr",
        "en" => "en",
        _ => return None,
    })
}

/// The language to use for a stored setting ("system" or a code) and the system locale.
/// An unknown setting counts as "system"; an unsupported system language falls back to English.
pub fn resolve(setting: &str, system: Option<&str>) -> &'static str {
    if let Some(l) = LANGS.iter().find(|l| **l == setting) {
        return l;
    }
    system.and_then(match_locale).unwrap_or("en")
}

fn substitute(template: &str, vars: &[(&str, &str)]) -> String {
    // single pass, so a substituted value is never scanned for placeholders again
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match after.find('}').and_then(|j| vars.iter().find(|(k, _)| *k == &after[..j]).map(|(_, v)| (j, *v))) {
            Some((j, v)) => {
                out.push_str(v);
                rest = &after[j + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn lookup(lang: &str, key: &str) -> Option<&'static str> {
    catalog(lang)
        .and_then(|c| c.get(key))
        .or_else(|| catalog("en").and_then(|c| c.get(key)))
        .map(|s| s.as_str())
}

pub fn tr_in(lang: &str, key: &str, vars: &[(&str, &str)]) -> String {
    match lookup(lang, key) {
        Some(t) => substitute(t, vars),
        None => {
            debug_assert!(false, "missing i18n key {key}");
            log::warn!("missing i18n key {key}");
            String::new()
        }
    }
}

pub fn tr(key: &str, vars: &[(&str, &str)]) -> String {
    tr_in(lang(), key, vars)
}

fn plural_form(lang: &str, n: i64) -> &'static str {
    let one = match lang {
        "zh-CN" | "zh-TW" | "ja" | "ko" => false,
        "fr" | "pt-BR" => n == 0 || n == 1,
        _ => n == 1,
    };
    if one { "one" } else { "other" }
}

pub(crate) fn tr_n_in(lang: &str, key: &str, n: i64, vars: &[(&str, &str)]) -> String {
    let full = format!("{key}.{}", plural_form(lang, n));
    let ns = n.to_string();
    let mut all: Vec<(&str, &str)> = vec![("n", ns.as_str())];
    all.extend_from_slice(vars);
    tr_in(lang, &full, &all)
}

pub fn tr_n(key: &str, n: i64, vars: &[(&str, &str)]) -> String {
    tr_n_in(lang(), key, n, vars)
}

pub fn language_name_en(code: &str) -> &'static str {
    match code {
        "zh-CN" => "Simplified Chinese",
        "zh-TW" => "Traditional Chinese",
        "ja" => "Japanese",
        "ko" => "Korean",
        "es" => "Spanish",
        "pt-BR" => "Brazilian Portuguese",
        "de" => "German",
        "fr" => "French",
        _ => "English",
    }
}

pub fn state_for(setting: &str) -> I18nState {
    I18nState { setting: setting.to_string(), lang: lang().to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_system_locales() {
        let r = |s: Option<&str>| resolve("system", s);
        assert_eq!(r(Some("zh-Hans-CN")), "zh-CN");
        assert_eq!(r(Some("zh_CN")), "zh-CN");
        assert_eq!(r(Some("zh-Hant-HK")), "zh-TW");
        assert_eq!(r(Some("zh-HK")), "zh-TW");
        assert_eq!(r(Some("pt-PT")), "pt-BR");
        assert_eq!(r(Some("es-419")), "es");
        assert_eq!(r(Some("de-AT")), "de");
        assert_eq!(r(Some("ja-JP")), "ja");
        assert_eq!(r(Some("ru-RU")), "en");
        assert_eq!(r(Some("")), "en");
        assert_eq!(r(None), "en");
        assert_eq!(resolve("fr", Some("de-DE")), "fr");
        assert_eq!(resolve("xx", Some("ko-KR")), "ko");
    }

    #[test]
    fn substitutes_once_and_falls_back_to_english() {
        assert_eq!(tr_in("en", "test.hello", &[("name", "{name}")]), "Hello {name}");
        assert_eq!(tr_in("zh-CN", "test.hello", &[("name", "Ann")]), "Hello Ann");
    }

    #[test]
    fn picks_plural_forms() {
        assert_eq!(tr_n_in("en", "test.tasks", 1, &[]), "1 task");
        assert_eq!(tr_n_in("en", "test.tasks", 0, &[]), "0 tasks");
        assert_eq!(plural_form("fr", 0), "one");
        assert_eq!(plural_form("ja", 1), "other");
    }

    #[test]
    fn every_catalog_parses() {
        for l in LANGS {
            assert!(catalog(l).is_some(), "{l}");
        }
    }

    #[test]
    fn names_languages_in_english() {
        assert_eq!(language_name_en("de"), "German");
    }
}
