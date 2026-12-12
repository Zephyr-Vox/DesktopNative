//! Runtime ↔ UI Shell communication framework.
//!
//! Defines the executor-agnostic async channels, immutable snapshot/telemetry event streams,
//! and [`ClientRuntime`] / [`DebugRuntime`] traits separating the GPUI UI Shell from concrete
//! runtime implementations (`MockRuntime` or the future `RustSDK` + `AudioKit` runtime).
//!
//! This module intentionally has zero dependency on `gpui-kit` or `crate::mock`.

pub mod channel;
pub mod events;
pub mod handle;

pub use channel::{
    BoxFuture, EventReceiver, EventSender, OneshotReceiver, OneshotSender, WatchReceiver,
    WatchSender, event_channel, oneshot, watch_channel,
};
pub use events::{LocalAudioCommand, RuntimeEvent, TrayRuntimeAction, VoiceTelemetry};
pub use handle::{ClientRuntime, DebugRuntime, RuntimeChannels, RuntimeHandle};

#[cfg(test)]
mod boundary_tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
        let entries = fs::read_dir(dir).expect("source directory should be readable");
        for entry in entries {
            let path = entry.expect("dir entry should be readable").path();
            if path.is_dir() {
                collect_rs_files(&path, out);
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
                out.push(path);
            }
        }
    }

    // Strips single-line comments and everything inside `#[cfg(test)]` blocks so doc comments
    // and boundary-test string literals themselves never trigger false positives.
    fn production_code_lines(source: &str) -> Vec<(usize, &str)> {
        let mut out = Vec::new();
        for (idx, line) in source.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed == "#[cfg(test)]" {
                break;
            }
            if trimmed.starts_with("//") {
                continue;
            }
            let code = trimmed.split("//").next().unwrap_or("");
            out.push((idx + 1, code));
        }
        out
    }

    fn assert_no_forbidden_tokens(sub_dir: &str, forbidden: &[&str]) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join(sub_dir);
        let mut files = Vec::new();
        collect_rs_files(&root, &mut files);
        assert!(
            !files.is_empty(),
            "expected at least one Rust file under src/{sub_dir}"
        );

        let mut violations = Vec::new();
        for file in files {
            let content = fs::read_to_string(&file).expect("Rust source file should be readable");
            for (line_no, code) in production_code_lines(&content) {
                for token in forbidden {
                    if code.contains(token) {
                        violations.push(format!(
                            "{}:{line_no} references forbidden token `{token}`",
                            file.display()
                        ));
                    }
                }
            }
        }
        assert!(
            violations.is_empty(),
            "architecture boundary violations in src/{sub_dir}:\n{}",
            violations.join("\n")
        );
    }

    #[test]
    fn headless_layers_never_depend_on_gpui() {
        for layer in ["model", "runtime", "mock"] {
            assert_no_forbidden_tokens(layer, &["gpui_kit", "gpui::"]);
        }
    }

    #[test]
    fn model_layer_is_pure_and_independent() {
        assert_no_forbidden_tokens(
            "model",
            &[
                "crate::runtime",
                "crate::mock",
                "crate::app",
                "crate::ui",
                "crate::platform",
            ],
        );
    }

    #[test]
    fn runtime_layer_never_depends_on_mock_or_ui() {
        assert_no_forbidden_tokens(
            "runtime",
            &["crate::mock", "crate::app", "crate::ui", "crate::platform"],
        );
    }

    #[test]
    fn app_and_ui_shell_never_import_mock_directly() {
        assert_no_forbidden_tokens("app", &["crate::mock"]);
        assert_no_forbidden_tokens("ui", &["crate::mock"]);
    }
}
