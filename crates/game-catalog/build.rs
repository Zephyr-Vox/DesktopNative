//! Build-time validator and compressor for the unified `game-catalog` data shards.
//!
//! Reads `data/denylist.json` and every `data/games/*.json` shard, merges `imported` shards
//! followed by `curated` shards (so curated entries override imported ones by `id`), enforces
//! strict uniqueness and ambiguity invariants, and writes a deflate-compressed bundle to
//! `$OUT_DIR/catalog.deflate`.

use flate2::Compression;
use flate2::write::DeflateEncoder;
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::env;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

#[path = "src/normalize.rs"]
#[allow(dead_code)]
mod normalize;
#[path = "src/schema.rs"]
#[allow(dead_code)]
mod schema;

use normalize::normalize_game_lookup_key;
use schema::{
    CatalogBundle, CatalogDenylist, CatalogTier, GameEntry, PlatformDenylist, PlatformOs,
};

// On-disk JSON shard envelope holding either curated or imported game records.
#[derive(Debug, Deserialize)]
struct GamesShardFile {
    version: u32,
    #[serde(default)]
    tier: CatalogTier,
    games: Vec<GameEntry>,
}

// On-disk per-OS denylist grouping exact executables by semantic category.
#[derive(Debug, Default, Deserialize)]
struct RawPlatformDenylist {
    #[serde(default)]
    exes: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    exe_prefixes: Vec<String>,
    #[serde(default)]
    exe_suffixes: Vec<String>,
    #[serde(default)]
    exe_contains: Vec<String>,
    #[serde(default)]
    path_fragments: Vec<String>,
}

// On-disk root denylist JSON file across supported desktop operating systems.
#[derive(Debug, Default, Deserialize)]
struct RawDenylistFile {
    version: u32,
    #[serde(default)]
    windows: RawPlatformDenylist,
    #[serde(default)]
    macos: RawPlatformDenylist,
    #[serde(default)]
    linux: RawPlatformDenylist,
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let data_dir = manifest_dir.join("data");
    let denylist_path = data_dir.join("denylist.json");
    let games_dir = data_dir.join("games");

    println!("cargo:rerun-if-changed={}", data_dir.display());
    println!("cargo:rerun-if-changed={}", denylist_path.display());
    println!("cargo:rerun-if-changed={}", games_dir.display());

    let denylist = load_and_compile_denylist(&denylist_path);
    let games = load_and_validate_games(&games_dir, &denylist);

    let bundle = CatalogBundle {
        version: 1,
        denylist,
        games,
    };

    let json = serde_json::to_vec(&bundle).expect("serialize compiled game catalog");
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::best());
    encoder
        .write_all(&json)
        .expect("compress compiled game catalog");
    let compressed = encoder
        .finish()
        .expect("finish deflate stream for game catalog");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    fs::write(out_dir.join("catalog.deflate"), compressed).expect("write catalog.deflate");
}

// Parses `denylist.json` and flattens categorized rules into sorted per-OS denylists.
fn load_and_compile_denylist(path: &Path) -> CatalogDenylist {
    let raw = fs::read_to_string(path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
    let parsed: RawDenylistFile = serde_json::from_str(&raw)
        .unwrap_or_else(|err| panic!("failed to parse {}: {err}", path.display()));
    assert_eq!(
        parsed.version,
        1,
        "unsupported denylist schema version {} in {}",
        parsed.version,
        path.display()
    );

    CatalogDenylist {
        windows: compile_platform_denylist(parsed.windows),
        macos: compile_platform_denylist(parsed.macos),
        linux: compile_platform_denylist(parsed.linux),
    }
}

// Deduplicates and normalizes all denylist patterns for a single operating system.
fn compile_platform_denylist(raw: RawPlatformDenylist) -> PlatformDenylist {
    let mut exes = Vec::new();
    let mut seen = HashSet::new();
    for entries in raw.exes.into_values() {
        for exe in entries {
            let norm = exe.trim().to_ascii_lowercase();
            assert!(!norm.is_empty(), "denylist contains empty executable entry");
            if seen.insert(norm.clone()) {
                exes.push(norm);
            }
        }
    }
    exes.sort();

    PlatformDenylist {
        exes,
        exe_prefixes: normalize_list(raw.exe_prefixes, false),
        exe_suffixes: normalize_list(raw.exe_suffixes, false),
        exe_contains: normalize_list(raw.exe_contains, false),
        path_fragments: normalize_list(raw.path_fragments, true),
    }
}

// Lowercases, deduplicates, sorts, and optionally normalizes path separators in pattern lists.
fn normalize_list(items: Vec<String>, normalize_slashes: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        let mut norm = item.trim().to_ascii_lowercase();
        if normalize_slashes {
            norm = norm.replace('\\', "/");
        }
        assert!(!norm.is_empty(), "denylist pattern must not be empty");
        if seen.insert(norm.clone()) {
            out.push(norm);
        }
    }
    out.sort();
    out
}

// Loads all game shards, merges `curated` over `imported`, and validates global uniqueness invariants.
fn load_and_validate_games(games_dir: &Path, denylist: &CatalogDenylist) -> Vec<GameEntry> {
    let mut shard_paths: Vec<PathBuf> = fs::read_dir(games_dir)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", games_dir.display()))
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            (path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("json"))
                .then_some(path)
        })
        .collect();
    shard_paths.sort();
    assert!(
        !shard_paths.is_empty(),
        "expected at least one game catalog shard under {}",
        games_dir.display()
    );

    let mut imported_shards = Vec::new();
    let mut curated_shards = Vec::new();

    for path in shard_paths {
        println!("cargo:rerun-if-changed={}", path.display());
        let raw = fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
        let shard: GamesShardFile = serde_json::from_str(&raw)
            .unwrap_or_else(|err| panic!("failed to parse {}: {err}", path.display()));
        assert_eq!(
            shard.version,
            1,
            "unsupported game shard schema version {} in {}",
            shard.version,
            path.display()
        );
        match shard.tier {
            CatalogTier::Imported => imported_shards.push((path, shard)),
            CatalogTier::Curated => curated_shards.push((path, shard)),
        }
    }

    // Merge imported shards first, then allow curated shards to override by `id`.
    let mut merged_by_id: BTreeMap<String, (CatalogTier, GameEntry)> = BTreeMap::new();
    for (tier, shards) in [
        (CatalogTier::Imported, imported_shards),
        (CatalogTier::Curated, curated_shards),
    ] {
        let mut seen_in_tier = HashSet::new();
        for (path, shard) in shards {
            for mut game in shard.games {
                validate_single_entry(&mut game, tier, &path);
                assert!(
                    seen_in_tier.insert(game.id.clone()),
                    "duplicate game id `{}` within {:?} shards (conflict in {})",
                    game.id,
                    tier,
                    path.display()
                );
                merged_by_id.insert(game.id.clone(), (tier, game));
            }
        }
    }

    let deny_sets = [
        (
            PlatformOs::Windows,
            denylist
                .windows
                .exes
                .iter()
                .map(String::as_str)
                .collect::<HashSet<_>>(),
        ),
        (
            PlatformOs::MacOs,
            denylist
                .macos
                .exes
                .iter()
                .map(String::as_str)
                .collect::<HashSet<_>>(),
        ),
        (
            PlatformOs::Linux,
            denylist
                .linux
                .exes
                .iter()
                .map(String::as_str)
                .collect::<HashSet<_>>(),
        ),
    ]
    .into_iter()
    .collect::<HashMap<_, _>>();

    let mut seen_aliases: HashMap<String, String> = HashMap::new();
    let mut seen_exact_exes: HashMap<(PlatformOs, String), String> = HashMap::new();
    let mut seen_steam_ids: HashMap<u32, String> = HashMap::new();
    let mut final_games = Vec::with_capacity(merged_by_id.len());

    for (_, (_, game)) in merged_by_id {
        // Validate unique normalized aliases across distinct games.
        let mut entry_keys = HashSet::new();
        for name in game.names.values() {
            let key = normalize_game_lookup_key(name);
            assert!(
                !key.is_empty(),
                "game `{}` has name `{name}` that normalizes to empty",
                game.id
            );
            entry_keys.insert(key);
        }
        for alias in &game.aliases {
            let key = normalize_game_lookup_key(alias);
            assert!(
                !key.is_empty(),
                "game `{}` has alias `{alias}` that normalizes to empty",
                game.id
            );
            entry_keys.insert(key);
        }
        for key in entry_keys {
            if let Some(prev_id) = seen_aliases.insert(key.clone(), game.id.clone()) {
                panic!(
                    "normalized game alias `{key}` collides between `{prev_id}` and `{}`",
                    game.id
                );
            }
        }

        // Validate Steam AppID uniqueness.
        for &app_id in &game.store_ids.steam {
            if let Some(prev_id) = seen_steam_ids.insert(app_id, game.id.clone()) {
                panic!(
                    "Steam AppID {app_id} collides between `{prev_id}` and `{}`",
                    game.id
                );
            }
        }

        // Validate executable uniqueness and denylist safety.
        for exe in &game.executables {
            let deny_set = deny_sets.get(&exe.os).expect("os denylist exists");
            assert!(
                !deny_set.contains(exe.name.as_str()),
                "game `{}` executable `{}` ({:?}) conflicts with denylist",
                game.id,
                exe.name,
                exe.os
            );
            if !exe.is_disambiguated()
                && let Some(prev_id) =
                    seen_exact_exes.insert((exe.os, exe.name.clone()), game.id.clone())
                && prev_id != game.id
            {
                panic!(
                    "unconditional executable `{}` ({:?}) claimed by both `{prev_id}` and `{}`; add `path_suffix` or `window_titles` to disambiguate",
                    exe.name, exe.os, game.id
                );
            }
        }

        final_games.push(game);
    }

    final_games
}

// Normalizes and validates one game record against tier-specific schema requirements.
fn validate_single_entry(game: &mut GameEntry, tier: CatalogTier, path: &Path) {
    assert!(
        !game.id.is_empty()
            && game
                .id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
        "invalid game id `{}` in {} (must match `[a-z0-9_]+`)",
        game.id,
        path.display()
    );
    assert!(
        game.names.get("en").is_some_and(|s| !s.trim().is_empty()),
        "game `{}` in {} must provide a non-empty `en` name",
        game.id,
        path.display()
    );
    if tier == CatalogTier::Curated {
        assert!(
            game.names
                .get("zh-CN")
                .is_some_and(|s| !s.trim().is_empty()),
            "curated game `{}` in {} must provide a non-empty `zh-CN` name",
            game.id,
            path.display()
        );
    }

    for exe in &mut game.executables {
        exe.name = exe.name.trim().to_ascii_lowercase();
        assert!(
            !exe.name.is_empty(),
            "game `{}` in {} contains an empty executable name",
            game.id,
            path.display()
        );
        if let Some(suffix) = &mut exe.path_suffix {
            *suffix = suffix
                .trim()
                .replace('\\', "/")
                .to_ascii_lowercase()
                .trim_start_matches('/')
                .to_owned();
            assert!(
                !suffix.is_empty(),
                "game `{}` in {} has empty `path_suffix`",
                game.id,
                path.display()
            );
        }
    }
}
