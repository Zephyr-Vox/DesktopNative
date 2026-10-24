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

    /// Parses a locale code string into an [`AppLocale`], defaulting to [`AppLocale::En`].
    pub fn from_code(code: &str) -> Self {
        match code {
            "zh-CN" | "zh" | "zh_CN" => Self::ZhCn,
            _ => Self::En,
        }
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

/// Returns the currently active application locale.
pub fn current_app_locale() -> AppLocale {
    let active = rust_i18n::locale();
    AppLocale::from_code(&active)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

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
    fn locale_yaml_has_complete_en_and_zh_cn_parity() {
        let raw = include_str!("../locales/ui.yml");
        let mut stack: Vec<(usize, String)> = Vec::new();
        let mut en_keys = BTreeSet::new();
        let mut zh_keys = BTreeSet::new();

        // Parse indentation-scoped YAML keys and collect leaf locale entries.
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("_version:") {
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

            let full_prefix = stack
                .iter()
                .map(|(_, segment)| segment.as_str())
                .collect::<Vec<_>>()
                .join(".");
            assert!(
                !val.trim_matches('"').is_empty(),
                "empty translation value for {full_prefix}.{key}"
            );
            match key {
                "en" => {
                    en_keys.insert(full_prefix);
                }
                "zh-CN" => {
                    zh_keys.insert(full_prefix);
                }
                other => panic!("unexpected locale key `{other}` under `{full_prefix}`"),
            }
        }

        assert!(
            !en_keys.is_empty(),
            "expected non-empty translation catalog"
        );
        assert_eq!(
            en_keys, zh_keys,
            "en and zh-CN translation keys must match exactly"
        );
    }
}
