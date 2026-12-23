//! Unified offline game catalog, non-game denylist, process matcher, and bidirectional
//! display-name localizer for ZephyrVox DesktopNative.
//!
//! Serves as the single source of truth shared by `client-platform` (OS process & storefront
//! identification) and the UI shell (localized presence display), eliminating manual duplication
//! across executable tables and translation files.

pub mod index;
pub mod normalize;
pub mod schema;

pub use index::{CatalogError, GameCatalogIndex, ProcessQuery};
pub use normalize::{normalize_game_lookup_key, normalize_match_path, path_matches_suffix};
pub use schema::{
    CatalogBundle, CatalogDenylist, CatalogTier, ExecutableRule, GameEntry, PlatformDenylist,
    PlatformOs, StoreIds,
};

use flate2::read::DeflateDecoder;
use std::io::Read as _;
use std::sync::OnceLock;

const BUILT_IN_CATALOG_DEFLATE: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/catalog.deflate"));

static GLOBAL_CATALOG: OnceLock<GameCatalogIndex> = OnceLock::new();

/// Decodes the compressed built-in [`CatalogBundle`] validated and packed at compile time.
///
/// # Errors
/// Returns [`CatalogError::Decode`] if the embedded payload fails decompression or JSON decoding.
pub fn built_in_bundle() -> Result<CatalogBundle, CatalogError> {
    let mut decoder = DeflateDecoder::new(BUILT_IN_CATALOG_DEFLATE);
    let mut json_bytes = Vec::new();
    decoder
        .read_to_end(&mut json_bytes)
        .map_err(|err| CatalogError::Decode(format!("inflate built-in catalog: {err}")))?;
    serde_json::from_slice(&json_bytes)
        .map_err(|err| CatalogError::Decode(format!("parse built-in catalog JSON: {err}")))
}

/// Returns the process-wide cached [`GameCatalogIndex`] built from the embedded catalog.
pub fn global_catalog() -> &'static GameCatalogIndex {
    GLOBAL_CATALOG.get_or_init(|| {
        let bundle = built_in_bundle().expect("built-in game catalog validated by build.rs");
        GameCatalogIndex::from_bundle(bundle).expect("built-in game catalog index must build")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn built_in_catalog_loads_and_covers_bilingual_names() {
        let catalog = global_catalog();
        assert!(
            catalog.games().len() >= 170,
            "expected at least 170 curated games, found {}",
            catalog.games().len()
        );
        for game in catalog.games() {
            assert!(
                game.names.get("en").is_some_and(|s| !s.trim().is_empty()),
                "missing `en` name for `{}`",
                game.id
            );
            assert!(
                game.names
                    .get("zh-CN")
                    .is_some_and(|s| !s.trim().is_empty()),
                "missing `zh-CN` name for `{}`",
                game.id
            );
            assert!(
                !game.executables.is_empty(),
                "curated game `{}` must define at least one executable rule",
                game.id
            );
        }
    }

    #[test]
    fn denylist_blocks_browsers_launchers_anticheat_and_path_fragments() {
        let catalog = global_catalog();
        assert!(catalog.is_excluded(
            PlatformOs::Windows,
            "chrome.exe",
            Some(r"C:\Program Files\Google\Chrome\Application\chrome.exe")
        ));
        assert!(catalog.is_excluded(PlatformOs::Windows, "kuro_launcher.exe", None));
        assert!(catalog.is_excluded(PlatformOs::Windows, "sguard64.exe", None));
        assert!(catalog.is_excluded(
            PlatformOs::Windows,
            "helper.exe",
            Some(r"D:\Games\Foo\AntiCheatExpert\helper.exe")
        ));
        assert!(!catalog.is_excluded(
            PlatformOs::Windows,
            "eldenring.exe",
            Some(r"D:\SteamLibrary\steamapps\common\ELDEN RING\Game\eldenring.exe")
        ));
    }

    #[test]
    fn duplicate_unconditional_executable_is_rejected() {
        let bundle = CatalogBundle {
            version: 1,
            denylist: CatalogDenylist::default(),
            games: vec![
                GameEntry {
                    id: "game_a".to_owned(),
                    names: BTreeMap::from([("en".to_owned(), "Game A".to_owned())]),
                    aliases: Vec::new(),
                    store_ids: StoreIds::default(),
                    executables: vec![ExecutableRule {
                        os: PlatformOs::Windows,
                        name: "game.exe".to_owned(),
                        path_suffix: None,
                        window_titles: Vec::new(),
                    }],
                },
                GameEntry {
                    id: "game_b".to_owned(),
                    names: BTreeMap::from([("en".to_owned(), "Game B".to_owned())]),
                    aliases: Vec::new(),
                    store_ids: StoreIds::default(),
                    executables: vec![ExecutableRule {
                        os: PlatformOs::Windows,
                        name: "game.exe".to_owned(),
                        path_suffix: None,
                        window_titles: Vec::new(),
                    }],
                },
            ],
        };

        let err = GameCatalogIndex::from_bundle(bundle)
            .expect_err("duplicate unconditional exe must be rejected");
        assert!(matches!(err, CatalogError::Validation(_)));
    }

    #[test]
    fn disambiguated_rules_distinguish_shared_unreal_and_java_executables() {
        let catalog = global_catalog();

        // Wuthering Waves uses a generic UE shipping exe: path suffix and window title both match.
        let wuwa_by_path = catalog
            .match_process(&ProcessQuery {
                os: Some(PlatformOs::Windows),
                exe_name: "Client-Win64-Shipping.exe",
                full_path: Some(
                    r"D:\Games\Wuthering Waves\Wuthering Waves Game\Client\Binaries\Win64\Client-Win64-Shipping.exe",
                ),
                window_title: Some(""),
                steam_app_id: None,
            })
            .expect("Wuthering Waves should match by path suffix");
        assert_eq!(wuwa_by_path.id, "wuthering_waves");

        let wuwa_by_title = catalog
            .match_process(&ProcessQuery {
                os: Some(PlatformOs::Windows),
                exe_name: "Client-Win64-Shipping.exe",
                full_path: None,
                window_title: Some("鸣潮"),
                steam_app_id: None,
            })
            .expect("Wuthering Waves should match by window title when path is blocked");
        assert_eq!(wuwa_by_title.id, "wuthering_waves");

        // Unrelated generic Client-Win64-Shipping.exe must NOT falsely match Wuthering Waves.
        assert!(
            catalog
                .match_process(&ProcessQuery {
                    os: Some(PlatformOs::Windows),
                    exe_name: "Client-Win64-Shipping.exe",
                    full_path: Some(
                        r"D:\Games\OtherUEGame\Binaries\Win64\Client-Win64-Shipping.exe"
                    ),
                    window_title: Some("Other UE Game"),
                    steam_app_id: None,
                })
                .is_none()
        );

        // Java VM only matches Minecraft when window title starts with Minecraft.
        assert!(
            catalog
                .match_process(&ProcessQuery {
                    os: Some(PlatformOs::Windows),
                    exe_name: "javaw.exe",
                    full_path: Some(r"C:\Java\bin\javaw.exe"),
                    window_title: Some("IntelliJ Helper"),
                    steam_app_id: None,
                })
                .is_none()
        );
        let mc = catalog
            .match_process(&ProcessQuery {
                os: Some(PlatformOs::Windows),
                exe_name: "javaw.exe",
                full_path: Some(r"C:\Java\bin\javaw.exe"),
                window_title: Some("Minecraft* 1.21.4 - Singleplayer"),
                steam_app_id: None,
            })
            .expect("Minecraft Java should match");
        assert_eq!(mc.id, "minecraft");

        // Shared Source engine binary `hl2.exe` separates Garry's Mod from Half-Life 2 cleanly.
        let gmod = catalog
            .match_process(&ProcessQuery {
                os: Some(PlatformOs::Windows),
                exe_name: "hl2.exe",
                full_path: Some(r"D:\SteamLibrary\steamapps\common\GarrysMod\hl2.exe"),
                window_title: Some("Garry's Mod"),
                steam_app_id: None,
            })
            .expect("Garry's Mod hl2.exe should match");
        assert_eq!(gmod.id, "garrys_mod");

        let hl2 = catalog
            .match_process(&ProcessQuery {
                os: Some(PlatformOs::Windows),
                exe_name: "hl2.exe",
                full_path: Some(r"D:\SteamLibrary\steamapps\common\Half-Life 2\hl2.exe"),
                window_title: Some("Half-Life 2"),
                steam_app_id: None,
            })
            .expect("Half-Life 2 hl2.exe should match");
        assert_eq!(hl2.id, "half_life_2");

        // Modern Terraria tModLoader runs under `dotnet.exe` with `tModLoader` window title.
        let tmod = catalog
            .match_process(&ProcessQuery {
                os: Some(PlatformOs::Windows),
                exe_name: "dotnet.exe",
                full_path: Some(r"C:\Program Files\dotnet\dotnet.exe"),
                window_title: Some("tModLoader v2024.11"),
                steam_app_id: None,
            })
            .expect("tModLoader dotnet.exe should map to Terraria");
        assert_eq!(tmod.id, "terraria");
    }

    #[test]
    fn steam_app_id_and_bidirectional_localization_work_uniformly() {
        let catalog = global_catalog();

        let cs2 = catalog
            .match_steam_app_id(730)
            .expect("Steam AppID 730 maps to Counter-Strike 2");
        assert_eq!(cs2.canonical_name(), "Counter-Strike 2");
        assert_eq!(cs2.localized_name("zh-CN"), "反恐精英 2");

        assert_eq!(
            catalog.localize_name("Grand Theft Auto V Enhanced", "zh-CN"),
            "侠盗猎车手 V 增强版"
        );
        assert_eq!(
            catalog.localize_name("侠盗猎车手 V 增强版", "en"),
            "Grand Theft Auto V Enhanced"
        );
        assert_eq!(catalog.localize_name("ELDEN RING™", "zh-CN"), "艾尔登法环");
        assert_eq!(catalog.localize_name("原神", "en"), "Genshin Impact");
        assert_eq!(
            catalog.localize_name("Tom Clancy's Rainbow Six® Siege", "zh-CN"),
            "彩虹六号：围攻"
        );
        assert_eq!(
            catalog.localize_name("Unknown Indie Gem", "zh-CN"),
            "Unknown Indie Gem"
        );
    }

    #[test]
    fn overlay_extends_and_overrides_built_in_catalog() {
        let base = global_catalog();
        let overlay = CatalogBundle {
            version: 1,
            denylist: CatalogDenylist::default(),
            games: vec![GameEntry {
                id: "custom_indie".to_owned(),
                names: BTreeMap::from([
                    ("en".to_owned(), "Custom Indie".to_owned()),
                    ("zh-CN".to_owned(), "自定义独立游戏".to_owned()),
                ]),
                aliases: vec!["c-indie".to_owned()],
                store_ids: StoreIds {
                    steam: vec![999_999],
                },
                executables: vec![ExecutableRule {
                    os: PlatformOs::Windows,
                    name: "customindie.exe".to_owned(),
                    path_suffix: None,
                    window_titles: Vec::new(),
                }],
            }],
        };

        let merged = base.with_overlay(overlay).expect("apply catalog overlay");
        assert_eq!(merged.localize_name("c-indie", "zh-CN"), "自定义独立游戏");
        assert_eq!(
            merged
                .match_steam_app_id(999_999)
                .map(GameEntry::canonical_name),
            Some("Custom Indie")
        );
    }
}
