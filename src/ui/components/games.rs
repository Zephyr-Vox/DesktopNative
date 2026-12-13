//! Bidirectional localization lookup for known game titles shown in presence activities.

use std::borrow::Cow;

fn is_cjk_punctuation(ch: char) -> bool {
    matches!(
        ch,
        '：' | '·'
            | '—'
            | '－'
            | '（'
            | '）'
            | '《'
            | '》'
            | '「'
            | '」'
            | '【'
            | '】'
            | '、'
            | '。'
            | '，'
            | '！'
            | '？'
    )
}

/// Strips spaces, punctuation, and trademark symbols and folds ASCII letters to lowercase so
/// storefront display titles, EXE/PE titles, and localized names match uniformly.
fn normalize_game_lookup_key(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if matches!(ch, '™' | '®' | '©') {
            continue;
        }
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !ch.is_ascii() && !ch.is_whitespace() && !is_cjk_punctuation(ch) {
            out.push(ch);
        }
    }
    out
}

macro_rules! game_i18n_catalog {
    ($( $key:literal => [ $($alias:literal),+ $(,)? ] ),+ $(,)?) => {
        fn translate_normalized_game(normalized: &str, locale: &str) -> Option<Cow<'static, str>> {
            match normalized {
                $(
                    $($alias)|+ => {
                        let translated = rust_i18n::t!($key, locale = locale);
                        (translated.as_ref() != $key).then_some(translated)
                    }
                )+
                _ => None,
            }
        }

        #[cfg(test)]
        const ALL_GAME_LOCALE_KEYS: &[&str] = &[$($key),+];
    };
}

game_i18n_catalog! {
    "app.games.alan_wake_2" => ["alanwake2", "alanwakeii", "心灵杀手2"],
    "app.games.apex_legends" => ["apexlegends", "apex英雄"],
    "app.games.arena_breakout_infinite" => ["arenabreakoutinfinite", "暗区突围无限"],
    "app.games.baldurs_gate_3" => ["baldursgate3", "baldursgateiii", "博德之门3"],
    "app.games.battlefield_2042" => ["battlefield2042", "战地2042", "战地风云2042"],
    "app.games.black_myth_wukong" => ["blackmythwukong", "黑神话悟空"],
    "app.games.call_of_duty" => ["callofduty", "使命召唤"],
    "app.games.cities_skylines_2" => ["citiesskylinesii", "citiesskylines2", "都市天际线2", "城市天际线2"],
    "app.games.civilization_6" => ["sidmeierscivilizationvi", "civilizationvi", "civilization6", "文明6", "文明vi"],
    "app.games.civilization_7" => ["sidmeierscivilizationvii", "civilizationvii", "civilization7", "文明7", "文明vii"],
    "app.games.counter_strike_2" => ["counterstrike2", "cs2", "反恐精英2"],
    "app.games.cyberpunk_2077" => ["cyberpunk2077", "赛博朋克2077"],
    "app.games.dark_souls_3" => ["darksoulsiii", "darksouls3", "黑暗之魂3"],
    "app.games.dead_by_daylight" => ["deadbydaylight", "黎明杀机"],
    "app.games.delta_force" => ["deltaforce", "deltaforcehawkops", "三角洲行动"],
    "app.games.destiny_2" => ["destiny2", "命运2"],
    "app.games.diablo_4" => ["diabloiv", "diablo4", "暗黑破坏神4", "暗黑破坏神iv"],
    "app.games.dont_starve_together" => ["dontstarvetogether", "饥荒联机版"],
    "app.games.dota_2" => ["dota2", "刀塔2"],
    "app.games.ea_sports_fc_25" => ["easportsfc25", "fc25"],
    "app.games.elden_ring" => ["eldenring", "艾尔登法环"],
    "app.games.escape_from_tarkov" => ["escapefromtarkov", "逃离塔科夫"],
    "app.games.euro_truck_simulator_2" => ["eurotrucksimulator2", "ets2", "欧洲卡车模拟2"],
    "app.games.factorio" => ["factorio", "异星工厂"],
    "app.games.ffxiv" => ["finalfantasyxiv", "finalfantasyxivonline", "finalfantasy14", "ffxiv", "ff14", "最终幻想14", "最终幻想xiv"],
    "app.games.fortnite" => ["fortnite", "堡垒之夜"],
    "app.games.forza_horizon_5" => ["forzahorizon5", "极限竞速地平线5"],
    "app.games.genshin_impact" => ["genshinimpact", "yuanshen", "原神"],
    "app.games.gta_v" => ["grandtheftautov", "grandtheftauto5", "gtav", "gta5", "侠盗猎车手v", "侠盗猎车手5"],
    "app.games.gta_v_enhanced" => ["grandtheftautovenhanced", "grandtheftauto5enhanced", "gtavenhanced", "gta5enhanced", "侠盗猎车手v增强版", "侠盗猎车手5增强版", "gta5增强版", "gtav增强版"],
    "app.games.hades" => ["hades", "黑帝斯", "哈迪斯"],
    "app.games.hades_2" => ["hadesii", "hades2", "黑帝斯2", "哈迪斯2"],
    "app.games.hearthstone" => ["hearthstone", "炉石传说"],
    "app.games.helldivers_2" => ["helldivers2", "helldiversii", "绝地潜兵2", "地狱潜兵2"],
    "app.games.hollow_knight" => ["hollowknight", "空洞骑士"],
    "app.games.honkai_impact_3rd" => ["honkaiimpact3rd", "honkaiimpact3", "崩坏3"],
    "app.games.honkai_star_rail" => ["honkaistarrail", "崩坏星穹铁道", "星穹铁道"],
    "app.games.it_takes_two" => ["ittakestwo", "双人成行"],
    "app.games.league_of_legends" => ["leagueoflegends", "lol", "英雄联盟"],
    "app.games.left_4_dead_2" => ["left4dead2", "l4d2", "求生之路2"],
    "app.games.lethal_company" => ["lethalcompany", "致命公司"],
    "app.games.marvel_rivals" => ["marvelrivals", "漫威争锋"],
    "app.games.minecraft" => ["minecraft", "minecraftjavaedition", "minecraftbedrockedition", "我的世界"],
    "app.games.monster_hunter_rise" => ["monsterhunterrise", "怪物猎人崛起"],
    "app.games.monster_hunter_wilds" => ["monsterhunterwilds", "怪物猎人荒野"],
    "app.games.monster_hunter_world" => ["monsterhunterworld", "怪物猎人世界"],
    "app.games.naraka_bladepoint" => ["narakabladepoint", "永劫无间"],
    "app.games.osu" => ["osu"],
    "app.games.overwatch_2" => ["overwatch2", "overwatch", "守望先锋", "守望先锋2", "守望先锋归来"],
    "app.games.oxygen_not_included" => ["oxygennotincluded", "缺氧"],
    "app.games.palworld" => ["palworld", "幻兽帕鲁"],
    "app.games.path_of_exile" => ["pathofexile", "流放之路"],
    "app.games.path_of_exile_2" => ["pathofexile2", "流放之路2"],
    "app.games.persona_5_royal" => ["persona5royal", "p5r", "女神异闻录5皇家版"],
    "app.games.phasmophobia" => ["phasmophobia", "恐鬼症"],
    "app.games.pubg" => ["pubgbattlegrounds", "playerunknownsbattlegrounds", "pubg", "绝地求生"],
    "app.games.rainbow_six_siege" => ["rainbowsixsiege", "tomclancysrainbowsixsiege", "r6s", "彩虹六号围攻"],
    "app.games.red_dead_redemption_2" => ["reddeadredemption2", "reddeadredemptionii", "rdr2", "荒野大镖客救赎2", "荒野大镖客2"],
    "app.games.rimworld" => ["rimworld", "环世界", "边缘世界"],
    "app.games.risk_of_rain_2" => ["riskofrain2", "riskofrainii", "雨中冒险2"],
    "app.games.rocket_league" => ["rocketleague", "火箭联盟"],
    "app.games.rust" => ["rust", "腐蚀"],
    "app.games.sekiro" => ["sekiroshadowsdietwice", "sekiro", "只狼", "只狼影逝二度"],
    "app.games.slay_the_spire" => ["slaythespire", "杀戮尖塔"],
    "app.games.snowbreak" => ["snowbreakcontainmentzone", "尘白禁区"],
    "app.games.split_fiction" => ["splitfiction", "双影奇境"],
    "app.games.starcraft_2" => ["starcraftii", "starcraft2", "星际争霸2", "星际争霸ii"],
    "app.games.stardew_valley" => ["stardewvalley", "星露谷物语"],
    "app.games.stellar_blade" => ["stellarblade", "剑星"],
    "app.games.team_fortress_2" => ["teamfortress2", "tf2", "军团要塞2"],
    "app.games.terraria" => ["terraria", "泰拉瑞亚"],
    "app.games.valorant" => ["valorant", "无畏契约"],
    "app.games.vrchat" => ["vrchat"],
    "app.games.warframe" => ["warframe", "星际战甲"],
    "app.games.witcher_3" => ["thewitcher3wildhunt", "witcher3wildhunt", "witcher3", "巫师3狂猎", "巫师3"],
    "app.games.world_of_warcraft" => ["worldofwarcraft", "wow", "魔兽世界"],
    "app.games.world_of_warcraft_classic" => ["worldofwarcraftclassic", "wowclassic", "魔兽世界经典怀旧服", "魔兽世界怀旧服"],
    "app.games.wuthering_waves" => ["wutheringwaves", "鸣潮"],
    "app.games.zenless_zone_zero" => ["zenlesszonezero", "zzz", "绝区零"],
}

/// Resolves a game title into the localized display string for `locale`, returning `raw` verbatim
/// when no catalog translation exists.
pub fn localized_game_name_for_locale<'a>(raw: &'a str, locale: &str) -> Cow<'a, str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Cow::Borrowed(raw);
    }
    let normalized = normalize_game_lookup_key(trimmed);
    if normalized.is_empty() {
        return Cow::Borrowed(trimmed);
    }
    translate_normalized_game(&normalized, locale).unwrap_or(Cow::Borrowed(trimmed))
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
    fn every_game_catalog_key_exists_in_en_and_zh_cn() {
        for &key in ALL_GAME_LOCALE_KEYS {
            let en = rust_i18n::t!(key, locale = "en");
            assert_ne!(en, key, "missing `en` translation for `{key}`");
            let zh = rust_i18n::t!(key, locale = "zh-CN");
            assert_ne!(zh, key, "missing `zh-CN` translation for `{key}`");
        }
    }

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
            localized_game_name_for_locale("Unknown Indie Gem", "zh-CN"),
            "Unknown Indie Gem"
        );
    }
}
