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

/// Localized sentence for one alert event, built from its structured fields.
///
/// Unknown future kinds do not exist in v1: every [`vigil_core::alerts::AlertRule`]
/// has a catalog row. The stored English `message` stays the history fallback.
pub fn alert_line(lang: Lang, event: &vigil_core::alerts::AlertEvent) -> String {
    use vigil_core::alerts::AlertRule;
    let template = match event.rule {
        AlertRule::PriceAbove => "{asset} price {value} rose above {threshold}",
        AlertRule::PriceBelow => "{asset} price {value} fell below {threshold}",
        AlertRule::PercentChangeAbs => "{asset} 24h change {value}% reached {threshold}%",
        AlertRule::RsiHigh => "{asset} RSI {value} reached {threshold}",
        AlertRule::RsiLow => "{asset} RSI {value} dropped to {threshold}",
    };
    let number = |value: f64| match event.rule {
        AlertRule::RsiHigh | AlertRule::RsiLow => format!("{value:.1}"),
        _ => format!("{value:.2}"),
    };
    tr(lang, template)
        .replace("{asset}", &event.asset)
        .replace("{threshold}", &number(event.threshold))
        .replace(
            "{value}",
            &event.value.map(number).unwrap_or_else(|| "—".to_owned()),
        )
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

    #[test]
    fn alert_line_localizes_known_kinds() {
        let event = vigil_core::alerts::AlertEvent {
            asset: "BTC".to_owned(),
            rule: vigil_core::alerts::AlertRule::PriceAbove,
            value: Some(101.0),
            threshold: 100.0,
            fired_at: 1_000,
            message: "BTC price 101.00 rose above 100.00".to_owned(),
        };
        assert_eq!(
            alert_line(Lang::En, &event),
            "BTC price 101.00 rose above 100.00"
        );
        assert_eq!(
            alert_line(Lang::PtPt, &event),
            "BTC preço 101.00 subiu acima de 100.00"
        );
    }
}
