//! High-performance $O(1)$ in-memory game catalog index with multi-signal process matching,
//! bidirectional title localization, and overlay merging for supplemental catalog bundles.

use crate::normalize::{normalize_game_lookup_key, normalize_match_path, path_matches_suffix};
use crate::schema::{CatalogBundle, GameEntry, PlatformDenylist, PlatformOs};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use thiserror::Error;

/// Errors returned when constructing or validating a [`GameCatalogIndex`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CatalogError {
    /// Failed to decompress or deserialize a catalog payload.
    #[error("failed to decode game catalog: {0}")]
    Decode(String),
    /// Catalog violated a structural uniqueness or schema invariant.
    #[error("invalid game catalog: {0}")]
    Validation(String),
}

/// Query describing an observed OS process for classification against [`GameCatalogIndex`].
#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessQuery<'a> {
    /// Operating system where the process was observed.
    pub os: Option<PlatformOs>,
    /// Executable filename (any case, e.g. `"Client-Win64-Shipping.exe"`).
    pub exe_name: &'a str,
    /// Full executable path when readable (`None` when blocked by kernel anti-cheat).
    pub full_path: Option<&'a str>,
    /// Active top-level window title, if available.
    pub window_title: Option<&'a str>,
    /// Resolved Steam `appid` when the executable lives inside a known Steam library.
    pub steam_app_id: Option<u32>,
}

// Indexed per-OS denylist supporting O(1) exact filename lookups plus bounded pattern checks.
#[derive(Debug, Default)]
struct DenylistIndex {
    exes: HashSet<String>,
    exe_prefixes: Vec<String>,
    exe_suffixes: Vec<String>,
    exe_contains: Vec<String>,
    path_fragments: Vec<String>,
}

impl DenylistIndex {
    fn from_rules(rules: &PlatformDenylist) -> Self {
        Self {
            exes: rules.exes.iter().map(|s| s.to_ascii_lowercase()).collect(),
            exe_prefixes: rules
                .exe_prefixes
                .iter()
                .map(|s| s.to_ascii_lowercase())
                .collect(),
            exe_suffixes: rules
                .exe_suffixes
                .iter()
                .map(|s| s.to_ascii_lowercase())
                .collect(),
            exe_contains: rules
                .exe_contains
                .iter()
                .map(|s| s.to_ascii_lowercase())
                .collect(),
            path_fragments: rules
                .path_fragments
                .iter()
                .map(|s| normalize_match_path(s))
                .collect(),
        }
    }

    fn matches(&self, exe_lower: &str, normalized_path_lower: &str) -> bool {
        if self.exes.contains(exe_lower) {
            return true;
        }
        if self.exe_prefixes.iter().any(|p| exe_lower.starts_with(p))
            || self.exe_suffixes.iter().any(|s| exe_lower.ends_with(s))
            || self.exe_contains.iter().any(|c| exe_lower.contains(c))
        {
            return true;
        }
        !normalized_path_lower.is_empty()
            && self
                .path_fragments
                .iter()
                .any(|fragment| normalized_path_lower.contains(fragment))
    }
}

// Pre-normalized conditional matching rule for shared or generic executable filenames.
#[derive(Debug)]
struct DisambiguatedExeRule {
    game_idx: usize,
    path_suffix: Option<String>,
    window_title_prefixes_lower: Vec<String>,
    window_title_keys: Vec<String>,
}

/// Pre-indexed read-only game catalog supporting $O(1)$ denylist checks, process matching,
/// Steam AppID lookup, and bidirectional localized display names.
#[derive(Debug)]
pub struct GameCatalogIndex {
    bundle: CatalogBundle,
    windows_deny: DenylistIndex,
    macos_deny: DenylistIndex,
    linux_deny: DenylistIndex,
    exact_exes: HashMap<(PlatformOs, String), usize>,
    ambiguous_exes: HashMap<(PlatformOs, String), Vec<DisambiguatedExeRule>>,
    steam_app_ids: HashMap<u32, usize>,
    aliases: HashMap<String, usize>,
}

impl GameCatalogIndex {
    /// Builds a [`GameCatalogIndex`] from a validated [`CatalogBundle`].
    ///
    /// # Errors
    /// Returns [`CatalogError::Validation`] if duplicate unconditional executable mappings or
    /// malformed entries are detected.
    pub fn from_bundle(bundle: CatalogBundle) -> Result<Self, CatalogError> {
        let windows_deny = DenylistIndex::from_rules(&bundle.denylist.windows);
        let macos_deny = DenylistIndex::from_rules(&bundle.denylist.macos);
        let linux_deny = DenylistIndex::from_rules(&bundle.denylist.linux);

        let mut exact_exes: HashMap<(PlatformOs, String), usize> = HashMap::new();
        let mut ambiguous_exes: HashMap<(PlatformOs, String), Vec<DisambiguatedExeRule>> =
            HashMap::new();
        let mut steam_app_ids: HashMap<u32, usize> = HashMap::new();
        let mut aliases: HashMap<String, usize> = HashMap::new();

        for (idx, game) in bundle.games.iter().enumerate() {
            if game.id.trim().is_empty() {
                return Err(CatalogError::Validation(
                    "game entry has empty `id`".to_owned(),
                ));
            }

            // Index canonical and localized names plus explicit aliases for bidirectional lookup.
            for name in game.names.values() {
                let key = normalize_game_lookup_key(name);
                if !key.is_empty() {
                    aliases.entry(key).or_insert(idx);
                }
            }
            for alias in &game.aliases {
                let key = normalize_game_lookup_key(alias);
                if !key.is_empty() {
                    aliases.entry(key).or_insert(idx);
                }
            }

            // Index storefront AppIDs.
            for &app_id in &game.store_ids.steam {
                steam_app_ids.entry(app_id).or_insert(idx);
            }

            // Index per-OS executable rules into exact vs disambiguated buckets.
            for exe in &game.executables {
                let exe_lower = exe.name.trim().to_ascii_lowercase();
                if exe_lower.is_empty() {
                    return Err(CatalogError::Validation(format!(
                        "game `{}` contains an empty executable name",
                        game.id
                    )));
                }
                if exe.is_disambiguated() {
                    let path_suffix = exe
                        .path_suffix
                        .as_deref()
                        .map(|s| {
                            normalize_match_path(s.trim())
                                .trim_start_matches('/')
                                .to_owned()
                        })
                        .filter(|s| !s.is_empty());
                    let window_title_prefixes_lower = exe
                        .window_titles
                        .iter()
                        .map(|t| t.trim().to_ascii_lowercase())
                        .filter(|t| !t.is_empty())
                        .collect();
                    let window_title_keys = exe
                        .window_titles
                        .iter()
                        .map(|t| normalize_game_lookup_key(t))
                        .filter(|t| !t.is_empty())
                        .collect();

                    ambiguous_exes.entry((exe.os, exe_lower)).or_default().push(
                        DisambiguatedExeRule {
                            game_idx: idx,
                            path_suffix,
                            window_title_prefixes_lower,
                            window_title_keys,
                        },
                    );
                } else if let Some(&existing_idx) = exact_exes.get(&(exe.os, exe_lower.clone()))
                    && existing_idx != idx
                {
                    return Err(CatalogError::Validation(format!(
                        "ambiguous unconditional executable `{exe_lower}` claimed by both `{}` and `{}`",
                        bundle.games[existing_idx].id, game.id
                    )));
                } else {
                    exact_exes.insert((exe.os, exe_lower), idx);
                }
            }
        }

        // Prefer longest (most specific) path suffix first inside each ambiguous executable bucket.
        for rules in ambiguous_exes.values_mut() {
            rules.sort_by_key(|rule| {
                std::cmp::Reverse(rule.path_suffix.as_deref().map_or(0, str::len))
            });
        }

        Ok(Self {
            bundle,
            windows_deny,
            macos_deny,
            linux_deny,
            exact_exes,
            ambiguous_exes,
            steam_app_ids,
            aliases,
        })
    }

    /// Merges `overlay` on top of this catalog (overriding entries with matching `id`, appending
    /// new entries, and extending denylist rules) and rebuilds the lookup index.
    ///
    /// # Errors
    /// Returns [`CatalogError::Validation`] if the merged bundle violates any uniqueness or schema invariant.
    pub fn with_overlay(&self, overlay: CatalogBundle) -> Result<Self, CatalogError> {
        let mut merged = self.bundle.clone();
        extend_denylist(&mut merged.denylist.windows, &overlay.denylist.windows);
        extend_denylist(&mut merged.denylist.macos, &overlay.denylist.macos);
        extend_denylist(&mut merged.denylist.linux, &overlay.denylist.linux);

        let mut id_positions: HashMap<String, usize> = merged
            .games
            .iter()
            .enumerate()
            .map(|(idx, g)| (g.id.clone(), idx))
            .collect();
        for entry in overlay.games {
            if let Some(&pos) = id_positions.get(&entry.id) {
                merged.games[pos] = entry;
            } else {
                id_positions.insert(entry.id.clone(), merged.games.len());
                merged.games.push(entry);
            }
        }

        Self::from_bundle(merged)
    }

    /// Returns all indexed game entries.
    pub fn games(&self) -> &[GameEntry] {
        &self.bundle.games
    }

    /// Returns `true` when `exe_name` or `full_path` matches a non-game exclusion rule for `os`.
    pub fn is_excluded(&self, os: PlatformOs, exe_name: &str, full_path: Option<&str>) -> bool {
        let exe_lower = exe_name.to_ascii_lowercase();
        let path_lower = full_path.map(normalize_match_path).unwrap_or_default();
        self.denylist_for(os).matches(&exe_lower, &path_lower)
    }

    /// Looks up a game entry by its Steam `appid`.
    pub fn match_steam_app_id(&self, app_id: u32) -> Option<&GameEntry> {
        self.steam_app_ids
            .get(&app_id)
            .and_then(|&idx| self.bundle.games.get(idx))
    }

    /// Classifies an observed process against Steam AppIDs, disambiguated executable rules, and
    /// exact executable rules.
    ///
    /// Returns `None` if the process matches the OS denylist or does not match any catalog rule.
    pub fn match_process(&self, query: &ProcessQuery<'_>) -> Option<&GameEntry> {
        let os = query.os.unwrap_or_else(PlatformOs::current);
        let exe_lower = query.exe_name.trim().to_ascii_lowercase();
        if exe_lower.is_empty() {
            return None;
        }
        let path_lower = query.full_path.map(normalize_match_path);

        if self
            .denylist_for(os)
            .matches(&exe_lower, path_lower.as_deref().unwrap_or(""))
        {
            return None;
        }

        // Match authoritative storefront AppID before filename heuristics.
        if let Some(app_id) = query.steam_app_id
            && let Some(entry) = self.match_steam_app_id(app_id)
        {
            return Some(entry);
        }

        // Evaluate disambiguated executable rules (longest path suffix first, then window title).
        if let Some(rules) = self.ambiguous_exes.get(&(os, exe_lower.clone())) {
            if let Some(path) = path_lower.as_deref() {
                for rule in rules {
                    if let Some(suffix) = rule.path_suffix.as_deref()
                        && path_matches_suffix(path, suffix)
                    {
                        return self.bundle.games.get(rule.game_idx);
                    }
                }
            }

            if let Some(title) = query.window_title.map(str::trim).filter(|t| !t.is_empty()) {
                let title_lower = title.to_ascii_lowercase();
                let title_key = normalize_game_lookup_key(title);
                for rule in rules {
                    let prefix_hit = rule
                        .window_title_prefixes_lower
                        .iter()
                        .any(|prefix| title_lower.starts_with(prefix));
                    let normalized_hit = !title_key.is_empty()
                        && rule
                            .window_title_keys
                            .iter()
                            .any(|key| title_key == *key || title_key.starts_with(key));
                    if prefix_hit || normalized_hit {
                        return self.bundle.games.get(rule.game_idx);
                    }
                }
            }
        }

        // Fall back to unambiguous exact executable name lookup.
        self.exact_exes
            .get(&(os, exe_lower))
            .and_then(|&idx| self.bundle.games.get(idx))
    }

    /// Looks up a game entry by any canonical name, localized name, or alias.
    pub fn lookup_by_name(&self, raw: &str) -> Option<&GameEntry> {
        let key = normalize_game_lookup_key(raw);
        if key.is_empty() {
            return None;
        }
        self.aliases
            .get(&key)
            .and_then(|&idx| self.bundle.games.get(idx))
    }

    /// Resolves `raw` to its canonical English display name if it matches a catalog entry.
    pub fn canonical_name(&self, raw: &str) -> Option<&str> {
        self.lookup_by_name(raw).map(GameEntry::canonical_name)
    }

    /// Resolves a game title into the localized display string for `locale`, returning the
    /// trimmed `raw` title verbatim when no catalog entry matches.
    pub fn localize_name<'a>(&self, raw: &'a str, locale: &str) -> Cow<'a, str> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Cow::Borrowed(raw);
        }
        match self.lookup_by_name(trimmed) {
            Some(entry) => Cow::Owned(entry.localized_name(locale).to_owned()),
            None => Cow::Borrowed(trimmed),
        }
    }

    // Selects the pre-indexed denylist bucket for `os`.
    fn denylist_for(&self, os: PlatformOs) -> &DenylistIndex {
        match os {
            PlatformOs::Windows => &self.windows_deny,
            PlatformOs::MacOs => &self.macos_deny,
            PlatformOs::Linux => &self.linux_deny,
        }
    }
}

// Appends non-duplicate denylist entries from `extra` into `target`.
fn extend_denylist(target: &mut PlatformDenylist, extra: &PlatformDenylist) {
    extend_unique(&mut target.exes, &extra.exes);
    extend_unique(&mut target.exe_prefixes, &extra.exe_prefixes);
    extend_unique(&mut target.exe_suffixes, &extra.exe_suffixes);
    extend_unique(&mut target.exe_contains, &extra.exe_contains);
    extend_unique(&mut target.path_fragments, &extra.path_fragments);
}

// Appends items from `extra` into `target`, skipping ASCII case-insensitive duplicates.
fn extend_unique(target: &mut Vec<String>, extra: &[String]) {
    for item in extra {
        if !target
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(item))
        {
            target.push(item.clone());
        }
    }
}
