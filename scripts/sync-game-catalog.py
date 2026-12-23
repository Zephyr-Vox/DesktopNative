#!/usr/bin/env python3
"""Offline/online importer for generating `imported_*.json` game catalog shards.

Reads an external detectable-games dataset (such as Discord's public
`/api/v9/applications/detectable` snapshot), filters against `denylist.json`,
deduplicates against `curated_*.json` shards, automatically disambiguates shared
executable names via `path_suffix` or `window_titles`, and emits a schema-valid
`tier: "imported"` shard guaranteed to pass `crates/game-catalog/build.rs`.

Usage examples:
    python3 scripts/sync-game-catalog.py --self-test
    python3 scripts/sync-game-catalog.py --discord-file detectable.json
    python3 scripts/sync-game-catalog.py --fetch-discord --output crates/game-catalog/data/games/imported_detectable.json
"""

from __future__ import annotations

import argparse
import json
import re
import sys
import urllib.request
from collections import defaultdict
from pathlib import Path
from typing import Any

DISCORD_DETECTABLE_URL = "https://discord.com/api/v9/applications/detectable"
DEFAULT_OUTPUT_REL = Path("crates/game-catalog/data/games/imported_detectable.json")
DATA_DIR_REL = Path("crates/game-catalog/data")

DISCORD_OS_MAP = {
    "win32": "windows",
    "darwin": "macos",
    "linux": "linux",
}

# Generic basenames that must never be registered without a path_suffix or window title.
ALWAYS_DISAMBIGUATE_EXES = frozenset(
    {
        "game.exe",
        "client.exe",
        "start.exe",
        "main.exe",
        "app.exe",
        "gameclient.exe",
        "gameapp.exe",
        "client-win64-shipping.exe",
        "game-win64-shipping.exe",
        "hl2.exe",
        "java.exe",
        "javaw.exe",
        "dotnet.exe",
        "nw.exe",
        "electron.exe",
        "python.exe",
        "unity.exe",
        "fm.exe",
        "my.exe",
        "kingdomcome.exe",
    }
)

CJK_PUNCTUATION = frozenset("：·—－（）《》「」【】、。，！？")


def normalize_lookup_key(raw: str) -> str:
    """Mirrors `game_catalog::normalize::normalize_game_lookup_key`."""
    out: list[str] = []
    for ch in raw:
        if ch in ("™", "®", "©"):
            continue
        if ch.isascii() and ch.isalnum():
            out.append(ch.lower())
        elif not ch.isascii() and not ch.isspace() and ch not in CJK_PUNCTUATION:
            out.append(ch)
    return "".join(out)


def slugify_id(name: str) -> str:
    """Generates a deterministic `[a-z0-9_]+` catalog identifier from an English game title."""
    cleaned = name.replace("'", "").replace("’", "")
    slug = re.sub(r"[^a-z0-9]+", "_", cleaned.lower()).strip("_")
    slug = re.sub(r"_+", "_", slug)
    return slug


def load_denylist(denylist_path: Path) -> dict[str, dict[str, Any]]:
    raw = json.loads(denylist_path.read_text(encoding="utf-8"))
    compiled: dict[str, dict[str, Any]] = {}
    for os_name in ("windows", "macos", "linux"):
        section = raw.get(os_name, {})
        exes: set[str] = set()
        for entries in section.get("exes", {}).values():
            for exe in entries:
                exes.add(exe.strip().lower())
        compiled[os_name] = {
            "exes": exes,
            "prefixes": [s.strip().lower() for s in section.get("exe_prefixes", [])],
            "suffixes": [s.strip().lower() for s in section.get("exe_suffixes", [])],
            "contains": [s.strip().lower() for s in section.get("exe_contains", [])],
            "path_fragments": [
                s.strip().replace("\\", "/").lower()
                for s in section.get("path_fragments", [])
            ],
        }
    return compiled


def is_denylisted(
    denylist: dict[str, dict[str, Any]],
    os_name: str,
    exe_name: str,
    rel_path: str,
) -> bool:
    rules = denylist.get(os_name)
    if not rules:
        return False
    if exe_name in rules["exes"]:
        return True
    if any(exe_name.startswith(p) for p in rules["prefixes"]):
        return True
    if any(exe_name.endswith(s) for s in rules["suffixes"]):
        return True
    if any(c in exe_name for c in rules["contains"]):
        return True
    if rel_path and any(f in rel_path for f in rules["path_fragments"]):
        return True
    return False


def load_curated_state(games_dir: Path) -> tuple[set[str], set[str], set[tuple[str, str]]]:
    """Collects reserved IDs, normalized aliases, and unconditional EXEs from curated shards."""
    curated_ids: set[str] = set()
    curated_aliases: set[str] = set()
    curated_exact_exes: set[tuple[str, str]] = set()

    for shard_path in sorted(games_dir.glob("*.json")):
        shard = json.loads(shard_path.read_text(encoding="utf-8"))
        if shard.get("tier", "curated") != "curated":
            continue
        for game in shard.get("games", []):
            curated_ids.add(game["id"])
            for val in game.get("names", {}).values():
                key = normalize_lookup_key(val)
                if key:
                    curated_aliases.add(key)
            for alias in game.get("aliases", []):
                key = normalize_lookup_key(alias)
                if key:
                    curated_aliases.add(key)
            for exe in game.get("executables", []):
                if not exe.get("path_suffix") and not exe.get("window_titles"):
                    curated_exact_exes.add((exe["os"], exe["name"].strip().lower()))

    return curated_ids, curated_aliases, curated_exact_exes


def transform_discord_dataset(
    raw_items: list[dict[str, Any]],
    denylist: dict[str, dict[str, Any]],
    curated_ids: set[str],
    curated_aliases: set[str],
    curated_exact_exes: set[tuple[str, str]],
    translations: dict[str, str] | None = None,
) -> dict[str, Any]:
    """Cleans and deduplicates Discord detectable entries into a build-valid imported shard."""
    translations = translations or {}
    normalized_translations = {
        normalize_lookup_key(k): v.strip()
        for k, v in translations.items()
        if normalize_lookup_key(k) and v.strip()
    }

    candidates: list[dict[str, Any]] = []
    seen_ids: set[str] = set(curated_ids)
    seen_aliases: set[str] = set(curated_aliases)

    for item in raw_items:
        en_name = str(item.get("name", "")).strip()
        if not en_name:
            continue
        primary_key = normalize_lookup_key(en_name)
        if not primary_key or primary_key in seen_aliases:
            continue

        game_id = slugify_id(en_name)
        if not game_id or game_id in seen_ids:
            continue

        raw_exes = item.get("executables") or []
        parsed_exes: list[tuple[str, str, str | None]] = []
        seen_exe_keys: set[tuple[str, str, str | None]] = set()

        for exe in raw_exes:
            if exe.get("is_launcher"):
                continue
            os_name = DISCORD_OS_MAP.get(str(exe.get("os", "")).lower())
            if not os_name:
                continue
            raw_path = str(exe.get("name", "")).strip().replace("\\", "/").lstrip("/")
            if not raw_path:
                continue
            lower_path = raw_path.lower()
            base = lower_path.rsplit("/", 1)[-1]
            if not base:
                continue
            if is_denylisted(denylist, os_name, base, f"/{lower_path}"):
                continue
            if (os_name, base) in curated_exact_exes and "/" not in lower_path:
                continue
            path_suffix = lower_path if "/" in lower_path else None
            key = (os_name, base, path_suffix)
            if key not in seen_exe_keys:
                seen_exe_keys.add(key)
                parsed_exes.append(key)

        if not parsed_exes:
            continue

        # Filter optional aliases so they never collide with curated or earlier imported entries.
        clean_aliases: list[str] = []
        entry_keys = {primary_key}
        for raw_alias in item.get("aliases") or []:
            alias = str(raw_alias).strip()
            akey = normalize_lookup_key(alias)
            if akey and akey not in seen_aliases and akey not in entry_keys:
                clean_aliases.append(alias)
                entry_keys.add(akey)

        names: dict[str, str] = {"en": en_name}
        zh_name = translations.get(game_id) or normalized_translations.get(primary_key)
        if zh_name:
            zh_key = normalize_lookup_key(zh_name)
            if zh_key and (zh_key in entry_keys or zh_key not in seen_aliases):
                names["zh-CN"] = zh_name
                entry_keys.add(zh_key)

        seen_ids.add(game_id)
        seen_aliases.update(entry_keys)
        candidates.append(
            {
                "id": game_id,
                "names": names,
                "aliases": clean_aliases,
                "parsed_exes": parsed_exes,
            }
        )

    # Count how many games share each `(os, basename)` so colliding exes are always disambiguated.
    basename_owners: dict[tuple[str, str], set[str]] = defaultdict(set)
    for cand in candidates:
        for os_name, base, _ in cand["parsed_exes"]:
            basename_owners[(os_name, base)].add(cand["id"])

    games_out: list[dict[str, Any]] = []
    for cand in sorted(candidates, key=lambda c: c["id"]):
        exe_rules: list[dict[str, Any]] = []
        seen_rules: set[tuple[str, str, str | None, tuple[str, ...]]] = set()
        for os_name, base, path_suffix in cand["parsed_exes"]:
            must_disambiguate = (
                base in ALWAYS_DISAMBIGUATE_EXES
                or (os_name, base) in curated_exact_exes
                or len(basename_owners[(os_name, base)]) > 1
            )
            # Keep unique basenames unconditional so anti-cheat fallback without full paths still matches.
            rule: dict[str, Any] = {"os": os_name, "name": base}
            emitted_suffix: str | None = None
            emitted_titles: tuple[str, ...] = ()
            if must_disambiguate:
                if path_suffix:
                    rule["path_suffix"] = path_suffix
                    emitted_suffix = path_suffix
                else:
                    rule["window_titles"] = [cand["names"]["en"]]
                    emitted_titles = (cand["names"]["en"],)
            rule_key = (os_name, base, emitted_suffix, emitted_titles)
            if rule_key not in seen_rules:
                seen_rules.add(rule_key)
                exe_rules.append(rule)

        entry: dict[str, Any] = {
            "id": cand["id"],
            "names": cand["names"],
            "executables": exe_rules,
        }
        if cand["aliases"]:
            entry["aliases"] = cand["aliases"]
        games_out.append(entry)

    return {
        "version": 1,
        "tier": "imported",
        "games": games_out,
    }


def fetch_discord_detectable(url: str) -> list[dict[str, Any]]:
    req = urllib.request.Request(
        url,
        headers={"User-Agent": "ZephyrVox-CatalogSync/1.0"},
    )
    with urllib.request.urlopen(req, timeout=30) as resp:
        return json.loads(resp.read().decode("utf-8"))


def run_self_test(repo_root: Path) -> None:
    data_dir = repo_root / DATA_DIR_REL
    denylist = load_denylist(data_dir / "denylist.json")
    curated_ids, curated_aliases, curated_exact_exes = load_curated_state(
        data_dir / "games"
    )

    sample = [
        # Already curated -> must be skipped.
        {
            "name": "Counter-Strike 2",
            "executables": [{"os": "win32", "name": "game/bin/win64/cs2.exe"}],
        },
        # Launcher / denylisted only -> must be skipped.
        {
            "name": "Google Chrome",
            "executables": [{"os": "win32", "name": "chrome.exe"}],
        },
        # Clean unique game with duplicate multi-path variants that should collapse into one rule.
        {
            "name": "Slime Rancher 2",
            "aliases": ["SR2"],
            "executables": [
                {"os": "win32", "name": "bin/x64/slimerancher2.exe"},
                {"os": "win32", "name": "bin/x86/slimerancher2.exe"},
            ],
        },
        # Two distinct games sharing a generic exe -> both must be disambiguated.
        {
            "name": "Sample UE Alpha",
            "executables": [
                {"os": "win32", "name": "alpha/binaries/win64/shared-win64-shipping.exe"}
            ],
        },
        {
            "name": "Sample UE Beta",
            "executables": [{"os": "win32", "name": "shared-win64-shipping.exe"}],
        },
    ]

    result = transform_discord_dataset(
        sample,
        denylist,
        curated_ids,
        curated_aliases,
        curated_exact_exes,
        translations={"Slime Rancher 2": "史莱姆牧场 2"},
    )

    ids = [g["id"] for g in result["games"]]
    assert ids == ["sample_ue_alpha", "sample_ue_beta", "slime_rancher_2"], ids

    by_id = {g["id"]: g for g in result["games"]}
    assert by_id["slime_rancher_2"]["names"]["zh-CN"] == "史莱姆牧场 2"
    assert by_id["slime_rancher_2"]["executables"] == [
        {"os": "windows", "name": "slimerancher2.exe"}
    ]
    assert (
        by_id["sample_ue_alpha"]["executables"][0]["path_suffix"]
        == "alpha/binaries/win64/shared-win64-shipping.exe"
    )
    assert by_id["sample_ue_beta"]["executables"][0]["window_titles"] == [
        "Sample UE Beta"
    ]
    print(f"self-test passed ({len(curated_ids)} curated entries loaded)")


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Import and normalize external game lists into `crates/game-catalog/data/games/`."
    )
    parser.add_argument(
        "--self-test",
        action="store_true",
        help="Run built-in offline verification against repo denylist and curated shards.",
    )
    parser.add_argument(
        "--discord-file",
        type=Path,
        help="Local JSON file matching Discord's `/applications/detectable` array format.",
    )
    parser.add_argument(
        "--fetch-discord",
        action="store_true",
        help=f"Download live detectable applications JSON from {DISCORD_DETECTABLE_URL}.",
    )
    parser.add_argument(
        "--translations-file",
        type=Path,
        help="Optional JSON object mapping game id or English title to `zh-CN` localized name.",
    )
    parser.add_argument(
        "--output",
        type=Path,
        help=f"Output shard path (default: {DEFAULT_OUTPUT_REL}).",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Print summary statistics without writing the output shard.",
    )
    args = parser.parse_args()

    repo_root = Path(__file__).resolve().parent.parent
    if args.self_test:
        run_self_test(repo_root)
        return 0

    if not args.discord_file and not args.fetch_discord:
        parser.error("specify --discord-file, --fetch-discord, or --self-test")

    if args.discord_file:
        raw_items = json.loads(args.discord_file.read_text(encoding="utf-8"))
    else:
        raw_items = fetch_discord_detectable(DISCORD_DETECTABLE_URL)

    translations: dict[str, str] = {}
    if args.translations_file:
        translations = json.loads(args.translations_file.read_text(encoding="utf-8"))

    data_dir = repo_root / DATA_DIR_REL
    denylist = load_denylist(data_dir / "denylist.json")
    curated_ids, curated_aliases, curated_exact_exes = load_curated_state(
        data_dir / "games"
    )
    shard = transform_discord_dataset(
        raw_items,
        denylist,
        curated_ids,
        curated_aliases,
        curated_exact_exes,
        translations=translations,
    )

    output_path = args.output or (repo_root / DEFAULT_OUTPUT_REL)
    print(
        f"processed {len(raw_items)} raw records -> {len(shard['games'])} imported games "
        f"(curated baseline: {len(curated_ids)})"
    )
    if not args.dry_run:
        output_path.parent.mkdir(parents=True, exist_ok=True)
        output_path.write_text(
            json.dumps(shard, ensure_ascii=False, indent=2) + "\n",
            encoding="utf-8",
        )
        print(f"wrote {output_path}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
