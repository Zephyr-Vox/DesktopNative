//! On-demand loader for bundled pure-Rust neural denoiser weight files (`.zvdenoise`).
//!
//! Resolves model archives via [`client_platform::resolve_resource_file`] so weights remain on
//! disk outside the executable (`resources/models/` in packaged builds, `assets/models/` in local
//! development) and consume zero resident memory while idle in Standby or when AI noise
//! suppression is disabled.

use audiokit_engine::{LoadedModel, ModelArch};

/// Relative sidecar resource path for the Split-Band GTCRN standard denoiser weights.
pub const GTCRN_MODEL_RELATIVE_PATH: &str = "models/gtcrn_v1.zvdenoise";

/// Relative sidecar resource path for the DeepFilterNet3-LL high-quality denoiser weights.
pub const DFNET3_LL_MODEL_RELATIVE_PATH: &str = "models/dfnet3_ll_v1.zvdenoise";

/// Returns the relative sidecar resource path for the requested denoiser architecture.
pub const fn model_relative_path(arch: ModelArch) -> &'static str {
    match arch {
        ModelArch::GtcrnSplitBand => GTCRN_MODEL_RELATIVE_PATH,
        ModelArch::DeepFilterNet3Ll => DFNET3_LL_MODEL_RELATIVE_PATH,
    }
}

/// Resolves and loads the verified `.zvdenoise` weight archive for `arch` from disk.
///
/// Intended to run on a blocking background worker (`tokio::task::spawn_blocking`) so disk I/O
/// and CRC32 verification never block the UI shell or real-time audio worker.
pub fn load_denoise_model(arch: ModelArch) -> Result<LoadedModel, String> {
    let relative = model_relative_path(arch);
    let path = client_platform::resolve_resource_file(relative).ok_or_else(|| {
        format!("AI noise suppression model file not found in resources: {relative}")
    })?;
    let model = LoadedModel::from_file(&path).map_err(|err| {
        format!(
            "failed to load AI noise suppression model {}: {err}",
            path.display()
        )
    })?;
    if model.arch() != arch {
        return Err(format!(
            "AI noise suppression model {} architecture mismatch: expected {:?}, got {:?}",
            path.display(),
            arch,
            model.arch()
        ));
    }
    Ok(model)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_relative_paths_match_packaged_assets() {
        assert_eq!(
            model_relative_path(ModelArch::GtcrnSplitBand),
            "models/gtcrn_v1.zvdenoise"
        );
        assert_eq!(
            model_relative_path(ModelArch::DeepFilterNet3Ll),
            "models/dfnet3_ll_v1.zvdenoise"
        );
    }

    #[test]
    fn bundled_denoise_models_resolve_verify_and_drop_cleanly() {
        let gtcrn = load_denoise_model(ModelArch::GtcrnSplitBand)
            .expect("bundled GTCRN .zvdenoise model should resolve and load");
        assert_eq!(gtcrn.arch(), ModelArch::GtcrnSplitBand);
        assert_eq!(gtcrn.delay_samples(), 1470);
        assert!(gtcrn.resident_bytes() > 0);
        assert_eq!(gtcrn.strong_count(), 1);
        drop(gtcrn);

        let dfnet = load_denoise_model(ModelArch::DeepFilterNet3Ll)
            .expect("bundled DeepFilterNet3-LL .zvdenoise model should resolve and load");
        assert_eq!(dfnet.arch(), ModelArch::DeepFilterNet3Ll);
        assert_eq!(dfnet.delay_samples(), 480);
        assert!(dfnet.resident_bytes() > 0);
        assert_eq!(dfnet.strong_count(), 1);
        drop(dfnet);
    }
}
