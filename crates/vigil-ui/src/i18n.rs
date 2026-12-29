//! Embedded catalogs from `locales/<locale>/vigil.tsv` and language resolution.

use std::sync::LazyLock;

use craft::i18n::{I18n, Lang as CatalogLang};

include!(concat!(env!("OUT_DIR"), "/craft_i18n.rs"));

/// Interface language.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    /// English source strings.
    En,
    /// European Portuguese catalog.
    PtPt,
}

fn catalogs() -> &'static I18n {
    static I18N: LazyLock<I18n> = LazyLock::new(|| {
        let (i18n, problems) = I18n::new(CRAFT_I18N, CRAFT_I18N_OFFERED);
        for problem in &problems {
            eprintln!("vigil i18n: {problem}");
        }
        i18n
    });
    &I18N
}

/// Resolve `auto`/`en`/`pt-pt` against the system locale (`LANG`, `LC_ALL`, `LC_MESSAGES`).
pub fn resolve_language_setting(setting: &str) -> Lang {
    match setting {
        "pt-pt" => Lang::PtPt,
        "en" => Lang::En,
        _ => resolve_system_language(|key| std::env::var(key).ok()),
    }
}

/// Pure system-locale detection for tests.
pub fn resolve_system_language(env: impl Fn(&str) -> Option<String>) -> Lang {
    let value = env("LC_ALL")
        .filter(|v| !v.is_empty())
        .or_else(|| env("LC_MESSAGES").filter(|v| !v.is_empty()))
        .or_else(|| env("LANG").filter(|v| !v.is_empty()));
    match value {
        Some(locale) if locale.to_ascii_lowercase().starts_with("pt") => Lang::PtPt,
        _ => Lang::En,
    }
}

/// Translate an English source string.
pub fn tr(lang: Lang, source: &str) -> &str {
    match lang {
        Lang::En => source,
        Lang::PtPt => match catalogs().from_code("pt-pt") {
            Some(code) => catalogs().t(code, source),
            None => source,
        },
    }
}

/// Catalog problems found while parsing embedded tables (used by tests and xtask).
pub fn catalog_problems() -> Vec<String> {
    catalogs().check_all()
}

/// Ensure the catalog knows the expected European Portuguese language.
pub fn pt_lang() -> Option<CatalogLang> {
    catalogs().from_code("pt-pt")
}

/// Check that the PT-PT catalog exists and translates a probe string.
pub fn catalog_ready() -> bool {
    pt_lang().is_some() && tr(Lang::PtPt, "Dashboard") == "Painel"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_catalogs_are_clean() {
        assert!(catalog_problems().is_empty(), "{:?}", catalog_problems());
        assert!(pt_lang().is_some());
    }

    #[test]
    fn translations_fall_back_to_english_source() {
        assert_eq!(tr(Lang::En, "Dashboard"), "Dashboard");
        assert_eq!(tr(Lang::PtPt, "Dashboard"), "Painel");
        assert_eq!(
            tr(Lang::PtPt, "A string that does not exist in the catalog"),
            "A string that does not exist in the catalog"
        );
    }

    #[test]
    fn language_setting_resolution() {
        assert_eq!(resolve_language_setting("pt-pt"), Lang::PtPt);
        assert_eq!(resolve_language_setting("en"), Lang::En);
        assert_eq!(
            resolve_system_language(|k| (k == "LANG").then(|| "pt_PT.UTF-8".to_owned())),
            Lang::PtPt
        );
        assert_eq!(
            resolve_system_language(|k| (k == "LC_ALL")
                .then(|| "pt_BR.UTF-8".to_owned())
                .or_else(|| (k == "LANG").then(|| "en_US.UTF-8".to_owned()))),
            Lang::PtPt
        );
        assert_eq!(
            resolve_system_language(|k| (k == "LANG").then(|| "en_US.UTF-8".to_owned())),
            Lang::En
        );
        assert_eq!(resolve_system_language(|_| None), Lang::En);
    }
}
