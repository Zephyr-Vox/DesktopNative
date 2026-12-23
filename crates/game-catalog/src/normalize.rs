//! Shared string and path normalization routines used by both catalog indexing and runtime lookup.

// Returns `true` for CJK punctuation characters stripped during game-title lookup normalization.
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

/// Strips spaces, punctuation, and trademark symbols (`™`, `®`, `©`) and folds ASCII letters to
/// lowercase so storefront titles, PE metadata, and localized names normalize identically.
pub fn normalize_game_lookup_key(raw: &str) -> String {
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

/// Normalizes a filesystem path for cross-platform suffix and fragment matching by converting
/// backslashes to `/` and folding ASCII letters to lowercase.
pub fn normalize_match_path(raw: &str) -> String {
    raw.replace('\\', "/").to_ascii_lowercase()
}

/// Checks whether a normalized `path_lower` ends with `suffix_lower` aligned on a `/` segment
/// boundary (preventing partial directory name collisions).
pub fn path_matches_suffix(path_lower: &str, suffix_lower: &str) -> bool {
    if !path_lower.ends_with(suffix_lower) {
        return false;
    }
    if path_lower.len() == suffix_lower.len() {
        return true;
    }
    let boundary_idx = path_lower.len() - suffix_lower.len();
    path_lower.as_bytes()[boundary_idx - 1] == b'/'
}
