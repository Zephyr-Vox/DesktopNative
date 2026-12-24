//! Trimmed on-demand Lucide SVG icon asset source for ZephyrVox DesktopNative.
//!
//! Combines `gpui-kit`'s default component icon set (`gpui_kit::assets::Assets`, 106 icons) with
//! only the additional Lucide icons actually referenced by `DesktopNative`, allowing LTO to drop
//! the remaining ~1,700 unused SVG files (~7 MiB) from `AllAssets`.

use gpui_kit::{AssetSource, Result, SharedString};
use std::borrow::Cow;

gpui_kit::assets::icon_assets!(
    ExtraAppIcons,
    [
        Activity,
        AppWindow,
        AudioLines,
        Bug,
        CircleDot,
        CircleUser,
        Crown,
        Download,
        FolderOpen,
        Gamepad2,
        Hash,
        Headphones,
        Hourglass,
        Image,
        KeyRound,
        Keyboard,
        Languages,
        Lock,
        LogOut,
        Megaphone,
        MicOff,
        Monitor,
        MonitorOff,
        Music,
        Pencil,
        PhoneOff,
        Pin,
        Radio,
        Server,
        Shield,
        ShieldAlert,
        ShieldOff,
        Signal,
        SignalLow,
        Sparkles,
        Square,
        Trash,
        UserMinus,
        Users,
        Volume2,
        VolumeOff,
        VolumeX,
        X,
        ZoomIn,
        ZoomOut,
    ]
);

/// Minimal composite [`AssetSource`] serving only GPUI Component defaults and ZephyrVox icons.
#[derive(Clone, Copy, Debug, Default)]
pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = ExtraAppIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut items = gpui_kit::assets::Assets.list(path)?;
        for extra in ExtraAppIcons.list(path)? {
            if !items.contains(&extra) {
                items.push(extra);
            }
        }
        Ok(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::{Path, PathBuf};

    fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_rs_files(&path, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                out.push(path);
            }
        }
    }

    fn pascal_to_kebab(ident: &str) -> String {
        let chars: Vec<char> = ident.chars().collect();
        let mut out = String::with_capacity(ident.len() + 4);
        for (idx, &ch) in chars.iter().enumerate() {
            if idx > 0 {
                let prev = chars[idx - 1];
                let need_dash = (ch.is_ascii_uppercase()
                    && (prev.is_ascii_lowercase() || prev.is_ascii_digit()))
                    || (ch.is_ascii_digit() && prev.is_ascii_alphabetic());
                if need_dash {
                    out.push('-');
                }
            }
            out.push(ch.to_ascii_lowercase());
        }
        out
    }

    #[test]
    fn every_icon_name_referenced_in_src_is_present_in_app_assets() {
        let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        collect_rs_files(&src_dir, &mut files);
        assert!(!files.is_empty());

        let mut variants = BTreeSet::new();
        for file in files {
            let content = fs::read_to_string(&file).expect("read source file");
            let mut rest = content.as_str();
            while let Some(idx) = rest.find("IconName::") {
                let after = &rest[idx + "IconName::".len()..];
                let len = after
                    .bytes()
                    .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                    .count();
                if len > 0 {
                    variants.insert(after[..len].to_string());
                }
                rest = &after[len..];
            }
        }
        assert!(!variants.is_empty(), "expected IconName usages in src/");

        let mut missing = Vec::new();
        for variant in variants {
            let svg_path = format!("icons/{}.svg", pascal_to_kebab(&variant));
            match AppAssets.load(&svg_path) {
                Ok(Some(bytes)) if !bytes.is_empty() => {}
                _ => missing.push(format!("{variant} ({svg_path})")),
            }
        }
        assert!(
            missing.is_empty(),
            "missing icons in AppAssets (add them to ExtraAppIcons in src/assets.rs): {missing:?}"
        );
    }
}
