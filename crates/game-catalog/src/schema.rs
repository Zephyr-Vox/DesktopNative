//! Shared schema definitions for the unified game catalog, denylist, and overlay bundles.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Target operating system for executable and denylist matching rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlatformOs {
    /// Microsoft Windows desktop.
    Windows,
    /// Apple macOS desktop.
    MacOs,
    /// Linux desktop (native and Wine/Proton).
    Linux,
}

impl PlatformOs {
    /// Returns the [`PlatformOs`] matching the active compilation target.
    pub const fn current() -> Self {
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(target_os = "macos")]
        {
            Self::MacOs
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            Self::Linux
        }
    }
}

/// Source tier of a game catalog data file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CatalogTier {
    /// Manually curated catalog entries with verified bilingual names and anti-cheat-safe rules.
    #[default]
    Curated,
    /// Bulk-imported long-tail entries (lower merge priority than [`Self::Curated`]).
    Imported,
}

/// Executable matching rule associating an OS process with a [`GameEntry`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutableRule {
    /// Operating system this executable rule applies to.
    pub os: PlatformOs,
    /// Executable filename (case-insensitive on Windows/macOS, stored lowercase).
    pub name: String,
    /// Optional relative path suffix using `/` separators (lowercase) for disambiguating generic
    /// executable names such as `client-win64-shipping.exe`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_suffix: Option<String>,
    /// Optional window title prefixes or aliases used to disambiguate shared/container processes
    /// (such as `javaw.exe`) or when kernel anti-cheat blocks full-path inspection.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub window_titles: Vec<String>,
}

impl ExecutableRule {
    /// Returns `true` when this rule requires a path suffix or window title for disambiguation.
    pub fn is_disambiguated(&self) -> bool {
        self.path_suffix.is_some() || !self.window_titles.is_empty()
    }
}

/// External storefront identifiers linked to a [`GameEntry`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StoreIds {
    /// Steam application identifiers (`appid` in `appmanifest_*.acf`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steam: Vec<u32>,
}

/// Single canonical game record combining localization names, search aliases, storefront IDs,
/// and cross-platform process detection rules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameEntry {
    /// Globally unique snake_case identifier (e.g. `"wuthering_waves"`).
    pub id: String,
    /// Localized display names keyed by BCP 47 locale tag (`"en"` required, `"zh-CN"`, etc.).
    pub names: BTreeMap<String, String>,
    /// Additional lookup aliases beyond `names` (abbreviations, legacy names, regional variants).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    /// External storefront identifiers for exact manifest matching.
    #[serde(default)]
    pub store_ids: StoreIds,
    /// Cross-platform executable matching rules.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub executables: Vec<ExecutableRule>,
}

impl GameEntry {
    /// Returns the canonical English display name reported across network presence payloads.
    pub fn canonical_name(&self) -> &str {
        self.names
            .get("en")
            .map(String::as_str)
            .or_else(|| self.names.values().next().map(String::as_str))
            .unwrap_or(&self.id)
    }

    /// Resolves the best localized display name for `locale`, falling back to canonical English.
    pub fn localized_name(&self, locale: &str) -> &str {
        if let Some(exact) = self.names.get(locale) {
            return exact.as_str();
        }
        let primary = locale.split(['-', '_']).next().unwrap_or("");
        if primary.eq_ignore_ascii_case("zh")
            && let Some(zh) = self.names.get("zh-CN")
        {
            return zh.as_str();
        }
        self.canonical_name()
    }
}

/// Per-OS non-game process exclusion rules (OS shell, browsers, editors, launchers, anti-cheat).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PlatformDenylist {
    /// Exact lowercase executable filenames to exclude unconditionally.
    #[serde(default)]
    pub exes: Vec<String>,
    /// Lowercase executable filename prefixes to exclude (e.g. `"unins"`, `"setup"`).
    #[serde(default)]
    pub exe_prefixes: Vec<String>,
    /// Lowercase executable filename suffixes to exclude (e.g. `"launcher.exe"`).
    #[serde(default)]
    pub exe_suffixes: Vec<String>,
    /// Lowercase substrings inside executable filenames to exclude (e.g. `"crashreport"`).
    #[serde(default)]
    pub exe_contains: Vec<String>,
    /// Lowercase path fragments (with `/` or `\` normalized to `/`) to exclude.
    #[serde(default)]
    pub path_fragments: Vec<String>,
}

/// Cross-platform denylist bundle embedded in [`CatalogBundle`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CatalogDenylist {
    /// Windows non-game exclusions.
    #[serde(default)]
    pub windows: PlatformDenylist,
    /// macOS non-game exclusions.
    #[serde(default)]
    pub macos: PlatformDenylist,
    /// Linux non-game exclusions.
    #[serde(default)]
    pub linux: PlatformDenylist,
}

impl CatalogDenylist {
    /// Returns the denylist rules for `os`.
    pub fn for_os(&self, os: PlatformOs) -> &PlatformDenylist {
        match os {
            PlatformOs::Windows => &self.windows,
            PlatformOs::MacOs => &self.macos,
            PlatformOs::Linux => &self.linux,
        }
    }
}

/// Self-contained serialized catalog payload produced by `build.rs` or loaded as a remote/local overlay.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CatalogBundle {
    /// Schema format version.
    pub version: u32,
    /// Per-OS non-game exclusion rules.
    #[serde(default)]
    pub denylist: CatalogDenylist,
    /// Deduplicated, validated game entries.
    #[serde(default)]
    pub games: Vec<GameEntry>,
}
