//! Application localization state and helpers.

use serde::{Deserialize, Serialize};

/// Supported UI locales for the client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AppLocale {
    /// English (fallback locale).
    #[default]
    En,
    /// Simplified Chinese.
    ZhCn,
}

impl AppLocale {
    /// Returns the BCP 47 locale tag accepted by `rust-i18n` and `gpui-component`.
    pub const fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::ZhCn => "zh-CN",
        }
    }

    /// Attempts to map a BCP 47 or POSIX locale tag onto a supported [`AppLocale`].
    ///
    /// Returns `None` for unrecognized tags or neutral POSIX placeholders (`C`, `POSIX`) so an
    /// ordered OS preference list can continue checking lower-priority tags before falling back to
    /// [`AppLocale::En`].
    pub fn try_from_tag(tag: &str) -> Option<Self> {
        let base = tag.split(['.', '@']).next().unwrap_or("").trim();
        let primary = base.split(['-', '_']).next().unwrap_or("").trim();
        if primary.eq_ignore_ascii_case("en") {
            Some(Self::En)
        } else if primary.eq_ignore_ascii_case("zh") {
            Some(Self::ZhCn)
        } else {
            None
        }
    }

    /// Selects the first supported locale from an ordered preference list, falling back to
    /// [`AppLocale::En`] when no candidate matches.
    pub fn from_preferred_tags<'a>(tags: impl IntoIterator<Item = &'a str>) -> Self {
        tags.into_iter()
            .find_map(Self::try_from_tag)
            .unwrap_or(Self::En)
    }

    /// Parses a locale code string into an [`AppLocale`], defaulting to [`AppLocale::En`].
    pub fn from_code(code: &str) -> Self {
        Self::try_from_tag(code).unwrap_or(Self::En)
    }

    /// Returns all locales supported in the current build.
    pub const fn all() -> [Self; 2] {
        [Self::En, Self::ZhCn]
    }
}

/// Activates `locale` across both the application dictionary and `gpui-component`.
pub fn set_app_locale(locale: AppLocale) {
    let code = locale.code();
    rust_i18n::set_locale(code);
    gpui_kit::component::set_locale(code);
}

/// Detects the operating system's preferred UI locale, falling back to [`AppLocale::En`] when the
/// OS language cannot be resolved or is unsupported.
pub fn detect_system_locale() -> AppLocale {
    let preferred: Vec<String> = sys_locale::get_locales().collect();
    AppLocale::from_preferred_tags(preferred.iter().map(String::as_str))
}

/// Returns the currently active application locale.
pub fn current_app_locale() -> AppLocale {
    let active = rust_i18n::locale();
    AppLocale::from_code(&active)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::Path;

    // Parses an indentation-scoped single-locale YAML catalog into dotted leaf key paths.
    fn collect_single_locale_yaml_keys(raw: &str, file_label: &str) -> BTreeSet<String> {
        let mut stack: Vec<(usize, String)> = Vec::new();
        let mut keys = BTreeSet::new();

        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let indent = line.len() - line.trim_start_matches(' ').len();
            let Some((raw_key, raw_val)) = trimmed.split_once(':') else {
                continue;
            };
            let key = raw_key.trim();
            let val = raw_val.trim();

            while stack.last().is_some_and(|(i, _)| *i >= indent) {
                stack.pop();
            }

            if val.is_empty() {
                stack.push((indent, key.to_string()));
                continue;
            }

            let mut parts: Vec<&str> = stack.iter().map(|(_, seg)| seg.as_str()).collect();
            parts.push(key);
            let full_key = parts.join(".");
            assert!(
                !val.trim_matches('"').is_empty(),
                "empty translation value for `{full_key}` in {file_label}"
            );
            assert!(
                keys.insert(full_key.clone()),
                "duplicate translation key `{full_key}` in {file_label}"
            );
        }

        keys
    }

    // Loads every `<domain>.<locale>.yml` file under `locales/<locale>/` and returns domain -> keys.
    fn load_locale_dir(locale_code: &str) -> BTreeMap<String, BTreeSet<String>> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("locales")
            .join(locale_code);
        let suffix = format!(".{locale_code}.yml");
        let mut domains = BTreeMap::new();
        let mut seen_global = BTreeSet::new();

        for entry in std::fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", dir.display()))
        {
            let path = entry.expect("dir entry").path();
            if !path.is_file() {
                continue;
            }
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .expect("utf-8 locale filename");
            let domain = name
                .strip_suffix(&suffix)
                .unwrap_or_else(|| panic!("unexpected locale filename `{name}` in {locale_code}/"))
                .to_string();
            let raw = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
            let keys = collect_single_locale_yaml_keys(&raw, name);
            assert!(!keys.is_empty(), "locale file `{name}` must not be empty");
            for k in &keys {
                assert!(
                    seen_global.insert(k.clone()),
                    "key `{k}` duplicated across domain files in {locale_code}/"
                );
            }
            domains.insert(domain, keys);
        }

        domains
    }

    #[test]
    fn locale_code_round_trip() {
        assert_eq!(AppLocale::from_code(AppLocale::En.code()), AppLocale::En);
        assert_eq!(
            AppLocale::from_code(AppLocale::ZhCn.code()),
            AppLocale::ZhCn
        );
        assert_eq!(AppLocale::from_code("unknown"), AppLocale::En);
    }

    #[test]
    fn try_from_tag_and_preferred_tags_handle_os_formats_and_english_fallback() {
        for tag in [
            "zh",
            "zh-CN",
            "zh_CN.UTF-8",
            "zh-Hans-CN",
            "zh-SG",
            "ZH-hans",
        ] {
            assert_eq!(AppLocale::try_from_tag(tag), Some(AppLocale::ZhCn), "{tag}");
        }
        for tag in ["en", "en-US", "en_GB.UTF-8", "EN-AU"] {
            assert_eq!(AppLocale::try_from_tag(tag), Some(AppLocale::En), "{tag}");
        }
        for tag in ["", "C", "POSIX", "ja-JP", "fr-FR", "zha-CN"] {
            assert_eq!(AppLocale::try_from_tag(tag), None, "{tag}");
        }

        assert_eq!(
            AppLocale::from_preferred_tags(["zh-Hans-CN", "en-US"]),
            AppLocale::ZhCn
        );
        assert_eq!(
            AppLocale::from_preferred_tags(["en-US", "zh-CN"]),
            AppLocale::En
        );
        assert_eq!(
            AppLocale::from_preferred_tags(["ja-JP", "zh_CN.UTF-8"]),
            AppLocale::ZhCn
        );
        assert_eq!(
            AppLocale::from_preferred_tags(["C", "fr-FR", "de-DE"]),
            AppLocale::En
        );
        assert_eq!(AppLocale::from_preferred_tags([]), AppLocale::En);

        let detected = detect_system_locale();
        assert!(matches!(detected, AppLocale::En | AppLocale::ZhCn));
    }

    #[test]
    fn multi_file_locales_have_complete_en_and_zh_cn_parity() {
        let en_domains = load_locale_dir("en");
        let zh_domains = load_locale_dir("zh-CN");

        assert!(
            en_domains.len() >= 2,
            "expected multi-file locale layout under locales/<locale>/"
        );

        let en_files: BTreeSet<&String> = en_domains.keys().collect();
        let zh_files: BTreeSet<&String> = zh_domains.keys().collect();
        assert_eq!(
            en_files, zh_files,
            "en and zh-CN must have identical domain YAML files"
        );

        for (domain, en_keys) in &en_domains {
            let zh_keys = &zh_domains[domain];
            assert_eq!(
                en_keys, zh_keys,
                "en and zh-CN translation keys diverged in domain `{domain}`"
            );
        }

        // Verify compile-time rust-i18n macro loaded and merged both locales across domains.
        let locales = rust_i18n::available_locales!();
        assert!(locales.iter().any(|l| l == "en"));
        assert!(locales.iter().any(|l| l == "zh-CN"));
        assert_eq!(rust_i18n::t!("app.common.save", locale = "en"), "Save");
        assert_eq!(rust_i18n::t!("app.common.save", locale = "zh-CN"), "保存");
        assert_eq!(
            rust_i18n::t!("app.server_settings.title", locale = "zh-CN"),
            "服务器管理"
        );
    }
}
