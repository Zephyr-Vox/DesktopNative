//! Bidirectional localization adapter for known game titles shown in presence activities.
//!
//! Delegates to the unified [`game_catalog`] crate so executable detection, Steam AppID lookup,
//! and UI display-name localization share a single source of truth.

use std::borrow::Cow;

/// Resolves a game title into the localized display string for `locale`, returning `raw` verbatim
/// when no catalog entry matches.
pub fn localized_game_name_for_locale<'a>(raw: &'a str, locale: &str) -> Cow<'a, str> {
    game_catalog::global_catalog().localize_name(raw, locale)
}

/// Resolves a game title into the localized display string for the active UI locale.
pub fn localized_game_name(raw: &str) -> Cow<'_, str> {
    let locale = rust_i18n::locale();
    localized_game_name_for_locale(raw, &locale)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_localization_handles_bidirectional_aliases_and_unknown_titles() {
        assert_eq!(
            localized_game_name_for_locale("Grand Theft Auto V Enhanced", "zh-CN"),
            "侠盗猎车手 V 增强版"
        );
        assert_eq!(
            localized_game_name_for_locale("侠盗猎车手 V 增强版", "en"),
            "Grand Theft Auto V Enhanced"
        );
        assert_eq!(
            localized_game_name_for_locale("ELDEN RING™", "zh-CN"),
            "艾尔登法环"
        );
        assert_eq!(
            localized_game_name_for_locale("原神", "en"),
            "Genshin Impact"
        );
        assert_eq!(
            localized_game_name_for_locale("Tom Clancy's Rainbow Six® Siege", "zh-CN"),
            "彩虹六号：围攻"
        );
        assert_eq!(
            localized_game_name_for_locale("鸣潮", "en"),
            "Wuthering Waves"
        );
        assert_eq!(
            localized_game_name_for_locale("Unknown Indie Gem", "zh-CN"),
            "Unknown Indie Gem"
        );
    }
}
