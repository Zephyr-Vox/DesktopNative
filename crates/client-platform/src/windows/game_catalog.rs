//! Windows executable & storefront game identification (`"playing"` only).
//!
//! Combines strict non-game denylists (OS shell, browsers, editors, chat/voice apps, launchers,
//! overlays, crash reporters, streaming tools, media players) with local storefront metadata
//! (Steam `libraryfolders.vdf` + `appmanifest_*.acf`, Epic `.item` manifests, Xbox
//! `MicrosoftGame.config`), curated standalone executables, engine shipping heuristics (Unreal /
//! Unity), and PE version metadata to produce clean game titles offline with zero network calls.

use crate::activity::ForegroundGameObservation;
use crate::windows::win32::to_wide_null;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::core::PCWSTR;

/// Maximum UTF-8 byte length kept for reported game titles (`CommunityServer` bounds `Name <= 256`).
const MAX_GAME_NAME_BYTES: usize = 128;

// Executables that are strictly non-games and must immediately clear any active warmup candidate.
const HARD_EXCLUDED_EXES: &[&str] = &[
    // Self & OS shell
    "zephyrvox.exe",
    "desktop-native.exe",
    "explorer.exe",
    "dwm.exe",
    "svchost.exe",
    "searchhost.exe",
    "searchapp.exe",
    "shellexperiencehost.exe",
    "startmenuexperiencehost.exe",
    "lockapp.exe",
    "logonui.exe",
    "textinputhost.exe",
    "applicationframehost.exe",
    "systemsettings.exe",
    "taskmgr.exe",
    "conhost.exe",
    "rundll32.exe",
    "dllhost.exe",
    "msiexec.exe",
    "smartscreen.exe",
    "mmc.exe",
    "regedit.exe",
    // Browsers
    "chrome.exe",
    "msedge.exe",
    "msedgewebview2.exe",
    "firefox.exe",
    "brave.exe",
    "opera.exe",
    "opera_gx.exe",
    "vivaldi.exe",
    "arc.exe",
    "iexplore.exe",
    "360chrome.exe",
    "360se.exe",
    "qqbrowser.exe",
    "chromium.exe",
    "waterfox.exe",
    "librewolf.exe",
    // Editors, IDEs, Terminals, Office
    "code.exe",
    "devenv.exe",
    "cursor.exe",
    "windsurf.exe",
    "idea64.exe",
    "clion64.exe",
    "pycharm64.exe",
    "rustrover64.exe",
    "goland64.exe",
    "rider64.exe",
    "unity.exe",
    "unrealeditor.exe",
    "ue4editor.exe",
    "godot.exe",
    "blender.exe",
    "notepad.exe",
    "notepad++.exe",
    "sublime_text.exe",
    "obsidian.exe",
    "notion.exe",
    "winword.exe",
    "excel.exe",
    "powerpnt.exe",
    "outlook.exe",
    "onenote.exe",
    "wps.exe",
    "windowsterminal.exe",
    "wt.exe",
    "pwsh.exe",
    "powershell.exe",
    "cmd.exe",
    // Chat, Social & Conferencing
    "discord.exe",
    "discordptb.exe",
    "discordcanary.exe",
    "qq.exe",
    "wechat.exe",
    "weixin.exe",
    "feishu.exe",
    "lark.exe",
    "dingtalk.exe",
    "slack.exe",
    "teams.exe",
    "ms-teams.exe",
    "telegram.exe",
    "zoom.exe",
    "kook.exe",
    "oopz.exe",
    "ts3client_win64.exe",
    // Game Launchers, Store Clients, Overlays, Anti-Cheat, Crash Handlers
    "steam.exe",
    "steamwebhelper.exe",
    "steamservice.exe",
    "gameoverlayui.exe",
    "epicgameslauncher.exe",
    "epicwebhelper.exe",
    "eosoverlayrenderer-win64-shipping.exe",
    "crashreportclient.exe",
    "unrealcefsubprocess.exe",
    "unitycrashhandler64.exe",
    "unitycrashhandler32.exe",
    "battle.net.exe",
    "agent.exe",
    "eaapp.exe",
    "eadesktop.exe",
    "eabackgroundservice.exe",
    "origin.exe",
    "ubisoftconnect.exe",
    "upc.exe",
    "galaxyclient.exe",
    "riotclientservices.exe",
    "riotclientux.exe",
    "riotclientuxrender.exe",
    "leagueclient.exe",
    "leagueclientux.exe",
    "leagueclientuxrender.exe",
    "wegame.exe",
    "tgp_daemon.exe",
    "xboxpcapp.exe",
    "xboxapp.exe",
    "gamingservices.exe",
    "hyp.exe",
    "playnite.desktopapp.exe",
    "playnite.fullscreenapp.exe",
    "vortex.exe",
    "modorganizer.exe",
    "easyanticheat.exe",
    "easyanticheat_eos.exe",
    "beservice.exe",
    "vgtray.exe",
    "ace-tray.exe",
    "nvcplui.exe",
    "nvcontainer.exe",
    "geforceexperience.exe",
    // Streaming tools & Standalone Music/Media Players
    "obs64.exe",
    "obs32.exe",
    "streamlabs obs.exe",
    "spotify.exe",
    "cloudmusic.exe",
    "qqmusic.exe",
    "kugou.exe",
    "kwmusic.exe",
    "sodamusic.exe",
    "applemusic.exe",
    "itunes.exe",
    "foobar2000.exe",
    "musicbee.exe",
    "aimp.exe",
    "yesplaymusic.exe",
    "lx-music-desktop.exe",
    "vlc.exe",
    "potplayermini64.exe",
    "potplayermini.exe",
    "mpv.exe",
];

// Path substrings that mark OS directories, redistributables, launchers, or anti-cheat subfolders.
const EXCLUDED_PATH_FRAGMENTS: &[&str] = &[
    "\\windows\\system32\\",
    "\\windows\\syswow64\\",
    "\\windows\\immersivecontrolpanel\\",
    "\\steamworks shared\\",
    "\\_commonredist\\",
    "\\vcredist\\",
    "\\directx\\",
    "\\easyanticheat\\",
    "\\battleye\\",
    "\\riot client\\",
    "\\crashreporter\\",
];

// Generic placeholder PE strings that should not override a better directory/manifest name.
const GENERIC_PE_NAMES: &[&str] = &[
    "bootstrappackagedgame",
    "unreal engine",
    "unrealengine",
    "unity player",
    "unityplayer",
    "game",
    "application",
    "client",
];

// Curated standalone & launcher-launched popular games (`exe_lower -> canonical display name`).
const CURATED_GAMES: &[(&str, &str)] = &[
    ("cs2.exe", "Counter-Strike 2"),
    ("dota2.exe", "Dota 2"),
    ("valorant-win64-shipping.exe", "VALORANT"),
    ("league of legends.exe", "League of Legends"),
    ("yuanshen.exe", "Genshin Impact"),
    ("genshinimpact.exe", "Genshin Impact"),
    ("starrail.exe", "Honkai: Star Rail"),
    ("zenlesszonezero.exe", "Zenless Zone Zero"),
    ("bh3.exe", "Honkai Impact 3rd"),
    ("eldenring.exe", "ELDEN RING"),
    ("b1-win64-shipping.exe", "Black Myth: Wukong"),
    ("cyberpunk2077.exe", "Cyberpunk 2077"),
    ("bg3.exe", "Baldur's Gate 3"),
    ("bg3_dx11.exe", "Baldur's Gate 3"),
    ("narakabladepoint.exe", "NARAKA: BLADEPOINT"),
    ("overwatch.exe", "Overwatch 2"),
    ("r5apex.exe", "Apex Legends"),
    ("r5apex_dx12.exe", "Apex Legends"),
    ("tslgame.exe", "PUBG: BATTLEGROUNDS"),
    ("fortniteclient-win64-shipping.exe", "Fortnite"),
    ("minecraft.windows.exe", "Minecraft"),
    ("osu!.exe", "osu!"),
    ("palworld-win64-shipping.exe", "Palworld"),
    ("helldivers2.exe", "HELLDIVERS 2"),
    ("hades.exe", "Hades"),
    ("hades2.exe", "Hades II"),
    ("terraria.exe", "Terraria"),
    ("stardew valley.exe", "Stardew Valley"),
    ("ffxiv_dx11.exe", "FINAL FANTASY XIV"),
    ("wow.exe", "World of Warcraft"),
    ("wowclassic.exe", "World of Warcraft Classic"),
    ("diablo iv.exe", "Diablo IV"),
    ("pathofexile.exe", "Path of Exile"),
    ("pathofexile_x64.exe", "Path of Exile"),
    ("pathofexilesteam.exe", "Path of Exile"),
    ("pathofexile2.exe", "Path of Exile 2"),
    ("deltaforceclient-win64-shipping.exe", "Delta Force"),
    ("gta5.exe", "Grand Theft Auto V"),
    ("gta5_enhanced.exe", "Grand Theft Auto V Enhanced"),
    ("rdr2.exe", "Red Dead Redemption 2"),
    ("escapefromtarkov.exe", "Escape from Tarkov"),
    ("monsterhunterwilds.exe", "Monster Hunter Wilds"),
    ("monsterhunterworld.exe", "Monster Hunter: World"),
    ("monsterhunterrise.exe", "Monster Hunter Rise"),
    ("sekiro.exe", "Sekiro: Shadows Die Twice"),
    ("darksoulsiii.exe", "Dark Souls III"),
    ("hollow_knight.exe", "Hollow Knight"),
    ("witcher3.exe", "The Witcher 3: Wild Hunt"),
    ("rainbowsix.exe", "Rainbow Six Siege"),
    ("rainbowsix_vulkan.exe", "Rainbow Six Siege"),
    ("deadbydaylight-win64-shipping.exe", "Dead by Daylight"),
    ("rocketleague.exe", "Rocket League"),
    ("rustclient.exe", "Rust"),
    ("left4dead2.exe", "Left 4 Dead 2"),
    ("tf_win64.exe", "Team Fortress 2"),
    ("warframe.x64.exe", "Warframe"),
    ("destiny2.exe", "Destiny 2"),
    ("forzahorizon5.exe", "Forza Horizon 5"),
    ("civilizationvi.exe", "Sid Meier's Civilization VI"),
    ("civilizationvi_dx12.exe", "Sid Meier's Civilization VI"),
    (
        "civ7_win64_dx12_finalrelease.exe",
        "Sid Meier's Civilization VII",
    ),
    ("factorio.exe", "Factorio"),
    ("rimworldwin64.exe", "RimWorld"),
    ("slaythespire.exe", "Slay the Spire"),
    ("p5r.exe", "Persona 5 Royal"),
    ("marvel-win64-shipping.exe", "Marvel Rivals"),
    ("hearthstone.exe", "Hearthstone"),
    ("sc2_x64.exe", "StarCraft II"),
    ("vrchat.exe", "VRChat"),
    ("lethal company.exe", "Lethal Company"),
    ("phasmophobia.exe", "Phasmophobia"),
];

#[derive(Debug, Deserialize)]
struct EpicManifest {
    #[serde(rename = "DisplayName")]
    display_name: Option<String>,
    #[serde(rename = "InstallLocation")]
    install_location: Option<String>,
}

/// Offline index classifying Windows executables into clean game observations.
#[derive(Debug, Default)]
pub(crate) struct GameCatalog {
    curated_exes: HashMap<&'static str, &'static str>,
    steam_dirs: HashMap<String, String>,
    scanned_steam_roots: HashSet<PathBuf>,
    epic_installs: Vec<(String, String)>,
}

impl GameCatalog {
    /// Builds a [`GameCatalog`] preloaded from local Steam libraries and Epic manifests.
    pub(crate) fn load_local() -> Self {
        let mut catalog = Self {
            curated_exes: CURATED_GAMES.iter().copied().collect(),
            steam_dirs: HashMap::new(),
            scanned_steam_roots: HashSet::new(),
            epic_installs: Vec::new(),
        };

        for root in default_steam_roots() {
            catalog.scan_steam_root(&root);
        }
        catalog.load_epic_manifests_from_default_dir();
        catalog
    }

    /// Classifies a foreground executable into `Some(ForegroundGameObservation)` if it represents
    /// a running game, or `None` for non-games / launchers / overlays / editors.
    pub(crate) fn classify(
        &mut self,
        pid: u32,
        exe_path: &Path,
        window_title: &str,
    ) -> Option<ForegroundGameObservation> {
        let exe_name = exe_path.file_name()?.to_str()?;
        let exe_lower = exe_name.to_ascii_lowercase();
        let path_lower = normalize_windows_path(&exe_path.to_string_lossy());

        if is_hard_excluded(&exe_lower, &path_lower) {
            return None;
        }

        // Special case: Java VM (`javaw.exe`) can be any CLI/IDE helper, so match only Minecraft.
        if exe_lower == "javaw.exe" || exe_lower == "java.exe" {
            let trimmed_title = window_title.trim();
            if trimmed_title.to_ascii_lowercase().starts_with("minecraft") {
                return Some(ForegroundGameObservation {
                    pid,
                    name: truncate_utf8("Minecraft", MAX_GAME_NAME_BYTES),
                    process_name: exe_lower,
                });
            }
            return None;
        }

        // 1. Curated standalone/popular EXE catalog.
        if let Some(&canonical) = self.curated_exes.get(exe_lower.as_str()) {
            return Some(ForegroundGameObservation {
                pid,
                name: truncate_utf8(canonical, MAX_GAME_NAME_BYTES),
                process_name: exe_lower,
            });
        }

        // 2. Steam library directory (`...\steamapps\common\<GameDir>\...`).
        if let Some((steam_root, install_dir)) = extract_steam_common_dir(exe_path) {
            self.scan_steam_root(&steam_root);
            let dir_key = install_dir.to_ascii_lowercase();
            let resolved = self
                .steam_dirs
                .get(&dir_key)
                .cloned()
                .or_else(|| read_pe_display_name(exe_path))
                .unwrap_or_else(|| sanitize_title(&install_dir));
            if !resolved.is_empty() {
                return Some(ForegroundGameObservation {
                    pid,
                    name: truncate_utf8(&resolved, MAX_GAME_NAME_BYTES),
                    process_name: exe_lower,
                });
            }
        }

        // 3. Epic Games manifest install prefix match.
        if let Some(display) = self.match_epic_install(&path_lower) {
            return Some(ForegroundGameObservation {
                pid,
                name: truncate_utf8(&display, MAX_GAME_NAME_BYTES),
                process_name: exe_lower,
            });
        }

        // 4. Xbox / PC Game Pass (`MicrosoftGame.config` or `\XboxGames\<GameName>`).
        if let Some(xbox_name) =
            find_microsoft_game_config_name(exe_path).or_else(|| extract_xbox_games_dir(exe_path))
        {
            return Some(ForegroundGameObservation {
                pid,
                name: truncate_utf8(&xbox_name, MAX_GAME_NAME_BYTES),
                process_name: exe_lower,
            });
        }

        // 5. Known publisher game folders (`\Riot Games\<Dir>`, `\HoYoPlay\games\<Dir>`, etc.).
        if let Some(folder_name) = extract_publisher_game_dir(&path_lower) {
            let resolved =
                read_pe_display_name(exe_path).unwrap_or_else(|| sanitize_title(&folder_name));
            if !resolved.is_empty() {
                return Some(ForegroundGameObservation {
                    pid,
                    name: truncate_utf8(&resolved, MAX_GAME_NAME_BYTES),
                    process_name: exe_lower,
                });
            }
        }

        // 6. Packaged game engine runtimes (Unreal `*-Win64-Shipping.exe` / Unity `UnityPlayer.dll`).
        if is_packaged_game_runtime(exe_path, &exe_lower) {
            let resolved = read_pe_display_name(exe_path)
                .or_else(|| fallback_name_from_exe_stem(exe_name))
                .unwrap_or_default();
            if !resolved.is_empty() {
                return Some(ForegroundGameObservation {
                    pid,
                    name: truncate_utf8(&resolved, MAX_GAME_NAME_BYTES),
                    process_name: exe_lower,
                });
            }
        }

        None
    }

    /// Fallback classifier used when `OpenProcess` is blocked by elevated/kernel anti-cheat drivers
    /// and only the bare executable filename from ToolHelp + window title are accessible.
    pub(crate) fn classify_exe_name(
        &self,
        pid: u32,
        exe_name: &str,
        window_title: &str,
    ) -> Option<ForegroundGameObservation> {
        let exe_lower = exe_name.to_ascii_lowercase();
        if is_hard_excluded(&exe_lower, "") {
            return None;
        }
        if let Some(&canonical) = self.curated_exes.get(exe_lower.as_str()) {
            return Some(ForegroundGameObservation {
                pid,
                name: truncate_utf8(canonical, MAX_GAME_NAME_BYTES),
                process_name: exe_lower,
            });
        }
        if (exe_lower.ends_with("-win64-shipping.exe")
            || exe_lower.ends_with("-wingdk-shipping.exe")
            || exe_lower.contains("_enhanced.exe"))
            && let Some(name) = fallback_name_from_exe_stem(exe_name).or_else(|| {
                (!window_title.trim().is_empty()).then(|| window_title.trim().to_owned())
            })
        {
            return Some(ForegroundGameObservation {
                pid,
                name: truncate_utf8(&name, MAX_GAME_NAME_BYTES),
                process_name: exe_lower,
            });
        }
        None
    }

    fn scan_steam_root(&mut self, root: &Path) {
        let canonical_root = PathBuf::from(normalize_windows_path(&root.to_string_lossy()));
        if !self.scanned_steam_roots.insert(canonical_root.clone()) {
            return;
        }
        let steamapps = root.join("steamapps");
        if !steamapps.is_dir() {
            return;
        }

        // Also follow secondary Steam library paths declared in `libraryfolders.vdf`.
        let vdf_path = steamapps.join("libraryfolders.vdf");
        if let Ok(content) = fs::read_to_string(&vdf_path) {
            for lib_path in parse_steam_library_folders_vdf(&content) {
                self.scan_steam_root(&lib_path);
            }
        }

        if let Ok(entries) = fs::read_dir(&steamapps) {
            for entry in entries.flatten() {
                let path = entry.path();
                let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if fname.starts_with("appmanifest_")
                    && fname.ends_with(".acf")
                    && let Ok(text) = fs::read_to_string(&path)
                    && let Some((install_dir, name)) = parse_steam_appmanifest(&text)
                {
                    self.steam_dirs
                        .entry(install_dir.to_ascii_lowercase())
                        .or_insert(name);
                }
            }
        }
    }

    fn load_epic_manifests_from_default_dir(&mut self) {
        let program_data = std::env::var_os("ProgramData")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
        let manifests_dir = program_data
            .join("Epic")
            .join("EpicGamesLauncher")
            .join("Data")
            .join("Manifests");
        if let Ok(entries) = fs::read_dir(manifests_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) == Some("item")
                    && let Ok(raw) = fs::read_to_string(&path)
                    && let Some((loc, display)) = parse_epic_manifest(&raw)
                {
                    self.epic_installs.push((loc, display));
                }
            }
        }
        // Prefer deepest matching install directory first.
        self.epic_installs
            .sort_by_key(|item| std::cmp::Reverse(item.0.len()));
    }

    fn match_epic_install(&self, normalized_exe_path_lower: &str) -> Option<String> {
        for (prefix, display) in &self.epic_installs {
            if normalized_exe_path_lower.starts_with(prefix) {
                return Some(display.clone());
            }
        }
        None
    }
}

/// Returns `true` when `exe_lower` or `path_lower` belongs to an excluded non-game app/component.
pub(crate) fn is_hard_excluded(exe_lower: &str, path_lower: &str) -> bool {
    if HARD_EXCLUDED_EXES.contains(&exe_lower) {
        return true;
    }
    if exe_lower.starts_with("zephyrvox")
        || exe_lower.starts_with("unins")
        || exe_lower.starts_with("setup")
        || exe_lower.ends_with("crashhandler.exe")
        || exe_lower.ends_with("launcher.exe")
        || exe_lower.contains("crashreport")
        || exe_lower.contains("webhelper")
        || exe_lower.contains("cefsubprocess")
        || matches!(
            exe_lower,
            "redprelauncher.exe"
                | "dowser.exe"
                | "start_protected_game.exe"
                | "crashpad_handler.exe"
        )
    {
        return true;
    }
    EXCLUDED_PATH_FRAGMENTS
        .iter()
        .any(|fragment| path_lower.contains(fragment))
}

fn default_steam_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(pf86) = std::env::var_os("ProgramFiles(x86)") {
        roots.push(PathBuf::from(pf86).join("Steam"));
    }
    if let Some(pf) = std::env::var_os("ProgramFiles") {
        roots.push(PathBuf::from(pf).join("Steam"));
    }
    roots.push(PathBuf::from(r"C:\Program Files (x86)\Steam"));
    roots
}

/// Extracts quoted `"key" "value"` pairs from Valve VDF / ACF files (supports nested braces).
pub(crate) fn parse_steam_library_folders_vdf(text: &str) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for line in text.lines() {
        if let Some((key, value)) = parse_vdf_kv_line(line)
            && key.eq_ignore_ascii_case("path")
            && !value.is_empty()
        {
            paths.push(PathBuf::from(value.replace("\\\\", "\\")));
        }
    }
    paths
}

/// Extracts `(installdir, name)` from a Steam `appmanifest_*.acf` file.
pub(crate) fn parse_steam_appmanifest(text: &str) -> Option<(String, String)> {
    let mut install_dir = None;
    let mut name = None;
    for line in text.lines() {
        if let Some((key, value)) = parse_vdf_kv_line(line) {
            if key.eq_ignore_ascii_case("installdir") && !value.is_empty() {
                install_dir = Some(value);
            } else if key.eq_ignore_ascii_case("name") && !value.is_empty() {
                name = Some(value);
            }
        }
    }
    match (install_dir, name) {
        (Some(dir), Some(title)) => Some((dir, title)),
        _ => None,
    }
}

fn parse_vdf_kv_line(line: &str) -> Option<(String, String)> {
    let mut parts = Vec::with_capacity(2);
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '"' {
            let mut token = String::new();
            while let Some(inner) = chars.next() {
                if inner == '\\'
                    && let Some(&escaped) = chars.peek()
                {
                    token.push('\\');
                    token.push(escaped);
                    chars.next();
                    continue;
                }
                if inner == '"' {
                    break;
                }
                token.push(inner);
            }
            parts.push(token);
            if parts.len() == 2 {
                return Some((parts.remove(0), parts.remove(0)));
            }
        }
    }
    None
}

/// Parses an Epic Games Launcher `.item` manifest into `(normalized_prefix_lower, display_name)`.
pub(crate) fn parse_epic_manifest(raw: &str) -> Option<(String, String)> {
    let parsed: EpicManifest = serde_json::from_str(raw).ok()?;
    let display = parsed.display_name?.trim().to_owned();
    let loc = parsed.install_location?.trim().to_owned();
    if display.is_empty() || loc.is_empty() {
        return None;
    }
    let mut norm = normalize_windows_path(&loc);
    if !norm.ends_with('\\') {
        norm.push('\\');
    }
    Some((norm, display))
}

fn extract_steam_common_dir(exe_path: &Path) -> Option<(PathBuf, String)> {
    let raw = exe_path.to_string_lossy();
    let lower = raw.to_ascii_lowercase();
    let needle = "\\steamapps\\common\\";
    let idx = lower.find(needle)?;
    let steam_root = PathBuf::from(&raw[..idx]);
    let rest = &raw[idx + needle.len()..];
    let game_dir = rest.split('\\').next()?.trim();
    if game_dir.is_empty() {
        return None;
    }
    Some((steam_root, game_dir.to_owned()))
}

fn extract_xbox_games_dir(exe_path: &Path) -> Option<String> {
    let raw = exe_path.to_string_lossy();
    let lower = raw.to_ascii_lowercase();
    let needle = "\\xboxgames\\";
    let idx = lower.find(needle)?;
    let rest = &raw[idx + needle.len()..];
    let dir = rest.split('\\').next()?.trim();
    (!dir.is_empty()).then(|| sanitize_title(dir))
}

fn find_microsoft_game_config_name(exe_path: &Path) -> Option<String> {
    let mut cur = exe_path.parent();
    for _ in 0..4 {
        let dir = cur?;
        let cfg = dir.join("MicrosoftGame.config");
        if cfg.is_file()
            && let Ok(xml) = fs::read_to_string(&cfg)
            && let Some(name) = extract_xml_attr(&xml, "DefaultDisplayName")
        {
            return Some(sanitize_title(&name));
        }
        cur = dir.parent();
    }
    None
}

fn extract_xml_attr(xml: &str, attr_name: &str) -> Option<String> {
    let needle = format!("{attr_name}=\"");
    let start = xml.find(&needle)? + needle.len();
    let end = xml[start..].find('"')?;
    let value = xml[start..start + end].trim();
    (!value.is_empty()).then(|| value.to_owned())
}

fn extract_publisher_game_dir(path_lower: &str) -> Option<String> {
    for needle in ["\\riot games\\", "\\hoyoplay\\games\\", "\\wegameapps\\"] {
        if let Some(idx) = path_lower.find(needle) {
            let rest = &path_lower[idx + needle.len()..];
            if let Some(dir) = rest.split('\\').next() {
                let cleaned = sanitize_title(dir);
                if !cleaned.is_empty() {
                    return Some(cleaned);
                }
            }
        }
    }
    None
}

fn is_packaged_game_runtime(exe_path: &Path, exe_lower: &str) -> bool {
    if exe_lower.ends_with("-win64-shipping.exe") || exe_lower.ends_with("-wingdk-shipping.exe") {
        return true;
    }
    if let Some(parent) = exe_path.parent()
        && let Some(stem) = exe_path.file_stem().and_then(|s| s.to_str())
        && parent.join("UnityPlayer.dll").is_file()
        && parent.join(format!("{stem}_Data")).is_dir()
    {
        return true;
    }
    false
}

fn fallback_name_from_exe_stem(exe_name: &str) -> Option<String> {
    let mut stem = exe_name
        .strip_suffix(".exe")
        .or_else(|| exe_name.strip_suffix(".EXE"))
        .unwrap_or(exe_name);
    for suffix in ["-Win64-Shipping", "-WinGDK-Shipping", "_x64", "-x64"] {
        if stem
            .to_ascii_lowercase()
            .ends_with(&suffix.to_ascii_lowercase())
        {
            stem = &stem[..stem.len() - suffix.len()];
            break;
        }
    }
    let cleaned = sanitize_title(stem);
    (!cleaned.is_empty()).then_some(cleaned)
}

fn sanitize_title(raw: &str) -> String {
    raw.replace('_', " ").trim().to_owned()
}

fn normalize_windows_path(raw: &str) -> String {
    raw.replace('/', "\\").to_ascii_lowercase()
}

fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].trim_end().to_owned()
}

/// Reads `ProductName` / `FileDescription` from the PE version resource of `exe_path`.
fn read_pe_display_name(exe_path: &Path) -> Option<String> {
    let wide_path = to_wide_null(&exe_path.to_string_lossy());
    // SAFETY: `wide_path` is null-terminated UTF-16 for the call duration.
    let size = unsafe { GetFileVersionInfoSizeW(PCWSTR(wide_path.as_ptr()), None) };
    if size == 0 {
        return None;
    }
    let mut buffer = vec![0_u8; size as usize];
    // SAFETY: `buffer` has at least `size` bytes returned by `GetFileVersionInfoSizeW`.
    if unsafe {
        GetFileVersionInfoW(
            PCWSTR(wide_path.as_ptr()),
            None,
            size,
            buffer.as_mut_ptr() as *mut c_void,
        )
    }
    .is_err()
    {
        return None;
    }

    let mut translations: Vec<(u16, u16)> =
        vec![(0x0409, 0x04B0), (0x0804, 0x04B0), (0x0409, 0x04E4)];
    let trans_sub = to_wide_null("\\VarFileInfo\\Translation");
    let mut trans_ptr: *mut c_void = std::ptr::null_mut();
    let mut trans_len: u32 = 0;
    // SAFETY: `buffer` holds a valid `GetFileVersionInfoW` resource block.
    if unsafe {
        VerQueryValueW(
            buffer.as_ptr() as *const c_void,
            PCWSTR(trans_sub.as_ptr()),
            &mut trans_ptr,
            &mut trans_len,
        )
    }
    .as_bool()
        && !trans_ptr.is_null()
        && trans_len >= 4
    {
        // SAFETY: `trans_ptr` points to `trans_len` bytes of `(u16 lang, u16 codepage)` pairs inside `buffer`.
        let pairs = unsafe {
            std::slice::from_raw_parts(trans_ptr as *const [u16; 2], (trans_len as usize) / 4)
        };
        for pair in pairs.iter().rev() {
            translations.insert(0, (pair[0], pair[1]));
        }
    }

    for (lang, cp) in translations {
        for field in ["ProductName", "FileDescription"] {
            let subblock = to_wide_null(&format!("\\StringFileInfo\\{lang:04X}{cp:04X}\\{field}"));
            let mut val_ptr: *mut c_void = std::ptr::null_mut();
            let mut val_len: u32 = 0;
            // SAFETY: `subblock` is null-terminated UTF-16 and `buffer` outlives the returned slice.
            if unsafe {
                VerQueryValueW(
                    buffer.as_ptr() as *const c_void,
                    PCWSTR(subblock.as_ptr()),
                    &mut val_ptr,
                    &mut val_len,
                )
            }
            .as_bool()
                && !val_ptr.is_null()
                && val_len > 1
            {
                // SAFETY: `VerQueryValueW` returns UTF-16 `u16` length including trailing null.
                let slice =
                    unsafe { std::slice::from_raw_parts(val_ptr as *const u16, val_len as usize) };
                let nul_trimmed = slice.split(|&ch| ch == 0).next().unwrap_or(slice);
                let text = String::from_utf16_lossy(nul_trimmed).trim().to_owned();
                if !text.is_empty()
                    && !GENERIC_PE_NAMES.contains(&text.to_ascii_lowercase().as_str())
                {
                    return Some(text);
                }
            }
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steam_vdf_and_acf_parsers_extract_libraries_and_game_names() {
        let vdf = r#"
"libraryfolders"
{
	"0"
	{
		"path"		"C:\\Program Files (x86)\\Steam"
	}
	"1"
	{
		"path"		"D:\\SteamLibrary"
	}
}
"#;
        let libs = parse_steam_library_folders_vdf(vdf);
        assert_eq!(
            libs,
            vec![
                PathBuf::from(r"C:\Program Files (x86)\Steam"),
                PathBuf::from(r"D:\SteamLibrary"),
            ]
        );

        let acf = r#"
"AppState"
{
	"appid"		"730"
	"name"		"Counter-Strike 2"
	"installdir"	"Counter-Strike Global Offensive"
}
"#;
        let parsed = parse_steam_appmanifest(acf).expect("valid acf");
        assert_eq!(
            parsed,
            (
                "Counter-Strike Global Offensive".to_owned(),
                "Counter-Strike 2".to_owned()
            )
        );
    }

    #[test]
    fn epic_manifest_parser_and_catalog_classify_games_while_blocking_browsers_and_launchers() {
        let epic_json = r#"{
            "DisplayName": "Alan Wake 2",
            "InstallLocation": "E:/Games/Epic/AlanWake2"
        }"#;
        let mut catalog = GameCatalog {
            curated_exes: CURATED_GAMES.iter().copied().collect(),
            epic_installs: vec![parse_epic_manifest(epic_json).expect("epic manifest")],
            ..Default::default()
        };

        assert!(
            catalog
                .classify(
                    1,
                    Path::new(r"C:\Program Files\Google\Chrome\Application\chrome.exe"),
                    "YouTube - Chrome"
                )
                .is_none()
        );
        assert!(
            catalog
                .classify(
                    2,
                    Path::new(r"C:\Program Files (x86)\Steam\steam.exe"),
                    "Steam"
                )
                .is_none()
        );
        assert!(
            catalog
                .classify(
                    3,
                    Path::new(r"C:\Program Files\obs-studio\bin\64bit\obs64.exe"),
                    "OBS 30"
                )
                .is_none()
        );

        let cs2 = catalog
            .classify(
                42,
                Path::new(r"D:\SteamLibrary\steamapps\common\Counter-Strike Global Offensive\game\bin\win64\cs2.exe"),
                "Counter-Strike 2",
            )
            .expect("cs2 detected");
        assert_eq!(cs2.name, "Counter-Strike 2");
        assert_eq!(cs2.pid, 42);

        let aw2 = catalog
            .classify(
                43,
                Path::new(r"E:\Games\Epic\AlanWake2\AlanWake2.exe"),
                "Alan Wake 2",
            )
            .expect("epic game detected");
        assert_eq!(aw2.name, "Alan Wake 2");
    }

    #[test]
    fn unreal_shipping_and_java_minecraft_heuristics_avoid_false_positives() {
        let mut catalog = GameCatalog::default();
        assert!(
            catalog
                .classify(5, Path::new(r"C:\Java\bin\javaw.exe"), "IntelliJ Helper")
                .is_none()
        );
        let mc = catalog
            .classify(
                6,
                Path::new(r"C:\Java\bin\javaw.exe"),
                "Minecraft* 1.21.4 - Singleplayer",
            )
            .expect("minecraft java");
        assert_eq!(mc.name, "Minecraft");

        let indie = catalog
            .classify(
                7,
                Path::new(r"D:\Games\CoolGame\Binaries\Win64\CoolGame-Win64-Shipping.exe"),
                "CoolGame",
            )
            .expect("unreal packaged game");
        assert_eq!(indie.name, "CoolGame");
    }
}
