//! Background auto-update controller backed by Velopack on Windows.
//!
//! Checks GitHub Releases (direct or via the optional `gh-proxy.com` mirror), automatically
//! downloads available updates in the background with SHA verification handled by Velopack,
//! and stages installation until the user explicitly confirms restart (or until the next
//! cold start via `VelopackApp::set_auto_apply_on_startup(true)`).

use crate::server_actor::RuntimeShared;
use client_core::model::{AppError, AppUpdateState, UpdateSourcePreference};
use client_core::runtime::RuntimeEvent;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::task::JoinHandle;

/// Canonical GitHub repository URL hosting ZephyrVox desktop releases.
pub const GITHUB_REPO_URL: &str = "https://github.com/Zephyr-Vox/native-desktop";

// TODO: Remove `LEGACY_GITHUB_REPO_URL`, `REPO_URL_CANDIDATES`, and `resolve_repo_candidate`
// in a future release after the repository rename from `DesktopNative` to `native-desktop`
// completes and active clients have upgraded past this transition build.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const LEGACY_GITHUB_REPO_URL: &str = "https://github.com/Zephyr-Vox/DesktopNative";

// Ordered repository URLs tried during update checks (`native-desktop` first, falling back to
// `DesktopNative` while the repository rename transition is in progress).
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const REPO_URL_CANDIDATES: [&str; 2] = [GITHUB_REPO_URL, LEGACY_GITHUB_REPO_URL];

/// Optional proxy prefix for users in mainland China when `GhProxyMirror` is selected.
pub const GH_PROXY_PREFIX: &str = "https://gh-proxy.com/";

/// Optional environment variable overriding the update source URL or local directory for testing.
pub const UPDATE_URL_ENV: &str = "ZEPHYRVOX_UPDATE_URL";

/// Initial delay after runtime startup before running the first background update check.
const STARTUP_CHECK_DELAY: Duration = Duration::from_secs(8);

/// Interval between subsequent background update checks while the app remains running.
const PERIODIC_CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

/// Builds the release feed URL (`releases.<channel>.json`) for the given source preference.
///
/// Uses GitHub's `/releases/latest/download/...` redirect endpoint directly so update checks
/// never consume unauthenticated `api.github.com` rate limits and work seamlessly through
/// `gh-proxy.com`.
pub fn build_release_feed_url(source: UpdateSourcePreference, channel: &str) -> String {
    build_release_feed_url_for_repo(GITHUB_REPO_URL, source, channel)
}

// Builds the release feed URL (`releases.<channel>.json`) against an explicit repository base URL.
fn build_release_feed_url_for_repo(
    repo_url: &str,
    source: UpdateSourcePreference,
    channel: &str,
) -> String {
    let channel = channel.trim();
    let raw = format!("{repo_url}/releases/latest/download/releases.{channel}.json");
    apply_source_prefix(source, &raw)
}

/// Builds the download URL for a specific release asset (`full.nupkg` or `delta.nupkg`).
///
/// Assumes every published GitHub Release tag follows the `v<SemVer>` convention (for example
/// `v0.2.0`), enabling multi-hop delta chains across historical releases without querying the
/// GitHub REST API.
pub fn build_release_asset_url(
    source: UpdateSourcePreference,
    version: &str,
    file_name: &str,
) -> String {
    build_release_asset_url_for_repo(GITHUB_REPO_URL, source, version, file_name)
}

// Builds a tagged release asset download URL against an explicit repository base URL.
fn build_release_asset_url_for_repo(
    repo_url: &str,
    source: UpdateSourcePreference,
    version: &str,
    file_name: &str,
) -> String {
    let trimmed = version.trim();
    let tag = if trimmed.starts_with('v') {
        trimmed.to_owned()
    } else {
        format!("v{trimmed}")
    };
    let raw = format!("{repo_url}/releases/download/{tag}/{file_name}");
    apply_source_prefix(source, &raw)
}

// Tries `REPO_URL_CANDIDATES` in priority order and returns the first succeeding `(repo_url, value)`
// pair, falling back to `LEGACY_GITHUB_REPO_URL` until the repository rename completes.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn resolve_repo_candidate<T, E>(
    mut attempt: impl FnMut(&'static str) -> Result<T, E>,
) -> Result<(&'static str, T), E> {
    let mut last_err = None;
    for repo_url in REPO_URL_CANDIDATES {
        match attempt(repo_url) {
            Ok(value) => return Ok((repo_url, value)),
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err.expect("REPO_URL_CANDIDATES is non-empty"))
}

fn apply_source_prefix(source: UpdateSourcePreference, raw_url: &str) -> String {
    match source {
        UpdateSourcePreference::GithubDirect => raw_url.to_owned(),
        UpdateSourcePreference::GhProxyMirror => format!("{GH_PROXY_PREFIX}{raw_url}"),
    }
}

/// Coordinates background and manual update checks and exposes the current [`AppUpdateState`].
pub(crate) struct UpdaterController {
    state: StdMutex<AppUpdateState>,
    in_flight: AtomicBool,
    shutdown: AtomicBool,
    bg_task: StdMutex<Option<JoinHandle<()>>>,
}

impl UpdaterController {
    /// Probes the installation environment and initializes the updater state.
    pub(crate) fn new(preference: UpdateSourcePreference) -> Self {
        let initial_state = probe_initial_state(preference);
        Self {
            state: StdMutex::new(initial_state),
            in_flight: AtomicBool::new(false),
            shutdown: AtomicBool::new(false),
            bg_task: StdMutex::new(None),
        }
    }

    /// Returns a snapshot of the current [`AppUpdateState`].
    pub(crate) fn state(&self) -> AppUpdateState {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Updates internal state and notifies the UI shell if it changed.
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    fn set_state(&self, shared: &RuntimeShared, next: AppUpdateState) {
        let changed = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if *guard == next {
                false
            } else {
                *guard = next.clone();
                true
            }
        };
        if changed {
            shared.event_tx.send(RuntimeEvent::UpdateStateChanged(next));
        }
    }

    /// Spawns the periodic background check loop when running in an installed environment.
    pub(crate) fn start_background_loop(self: &Arc<Self>, shared: &Arc<RuntimeShared>) {
        if !self.state().is_supported() {
            return;
        }
        let weak_shared = Arc::downgrade(shared);
        let controller = Arc::clone(self);
        let handle = shared.tokio.spawn(async move {
            tokio::time::sleep(STARTUP_CHECK_DELAY).await;
            loop {
                if controller.shutdown.load(Ordering::Acquire) {
                    break;
                }
                let Some(shared) = weak_shared.upgrade() else {
                    break;
                };
                if !matches!(controller.state(), AppUpdateState::ReadyToInstall { .. }) {
                    controller.trigger_check(&shared);
                }
                tokio::time::sleep(PERIODIC_CHECK_INTERVAL).await;
            }
        });
        *self.bg_task.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
    }

    /// Stops the periodic background check loop during runtime shutdown.
    pub(crate) fn shutdown(&self) {
        self.shutdown.store(true, Ordering::Release);
        if let Some(handle) = self
            .bg_task
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            handle.abort();
        }
    }

    /// Triggers an asynchronous check-and-download cycle if one is not already running.
    pub(crate) fn trigger_check(self: &Arc<Self>, shared: &Arc<RuntimeShared>) {
        if self.shutdown.load(Ordering::Acquire) || !self.state().is_supported() {
            return;
        }
        if self.in_flight.swap(true, Ordering::AcqRel) {
            return;
        }

        #[cfg(target_os = "windows")]
        {
            let preference = shared.settings.snapshot().update_source;
            let controller = Arc::clone(self);
            let shared_clone = Arc::clone(shared);
            shared.tokio.spawn_blocking(move || {
                struct InFlightGuard(Arc<UpdaterController>);
                impl Drop for InFlightGuard {
                    fn drop(&mut self) {
                        self.0.in_flight.store(false, Ordering::Release);
                    }
                }
                let _guard = InFlightGuard(Arc::clone(&controller));
                windows_impl::check_and_download(&controller, &shared_clone, preference);
            });
        }

        #[cfg(not(target_os = "windows"))]
        {
            let _ = shared;
            self.in_flight.store(false, Ordering::Release);
        }
    }

    /// Schedules Velopack's updater to wait for this process to exit, apply the downloaded
    /// update, and relaunch the application.
    pub(crate) fn schedule_apply_pending_update_and_restart(
        &self,
        preference: UpdateSourcePreference,
    ) -> Result<(), AppError> {
        #[cfg(target_os = "windows")]
        {
            windows_impl::schedule_apply_pending_update_and_restart(preference)
        }

        #[cfg(not(target_os = "windows"))]
        {
            let _ = preference;
            Err(AppError::Internal(
                "automatic updates are not supported on this platform".into(),
            ))
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn probe_initial_state(_preference: UpdateSourcePreference) -> AppUpdateState {
    AppUpdateState::Unsupported
}

#[cfg(target_os = "windows")]
fn probe_initial_state(preference: UpdateSourcePreference) -> AppUpdateState {
    windows_impl::probe_initial_state(preference)
}

#[cfg(target_os = "windows")]
mod windows_impl {
    use super::{
        GITHUB_REPO_URL, UPDATE_URL_ENV, UpdaterController, build_release_asset_url_for_repo,
        build_release_feed_url_for_repo, resolve_repo_candidate,
    };
    use crate::server_actor::RuntimeShared;
    use client_core::model::{AppError, AppUpdateState, UpdateSourcePreference};
    use std::path::Path;
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex as StdMutex, mpsc};
    use velopack::bundle::Manifest;
    use velopack::sources::{AutoSource, UpdateSource};
    use velopack::{
        Error as VelopackError, HttpHeader, HttpOptions, UpdateCheck, UpdateManager, VelopackAsset,
        VelopackAssetFeed, download,
    };

    const FEED_TIMEOUT_MS: u64 = 15_000;
    const DOWNLOAD_TIMEOUT_MS: u64 = 5 * 60 * 1000;

    /// Custom Velopack `UpdateSource` fetching GitHub Releases directly or via `gh-proxy.com`.
    struct GithubMirrorSource {
        preference: UpdateSourcePreference,
        // Records whichever repository URL served the release feed so subsequent package
        // downloads hit the same repository without redundant fallback attempts.
        resolved_repo_url: StdMutex<&'static str>,
    }

    impl GithubMirrorSource {
        fn new(preference: UpdateSourcePreference) -> Self {
            Self {
                preference,
                resolved_repo_url: StdMutex::new(GITHUB_REPO_URL),
            }
        }

        fn http_options(timeout_ms: u64) -> HttpOptions {
            HttpOptions {
                Headers: vec![HttpHeader {
                    Name: "User-Agent".to_owned(),
                    Value: format!("ZephyrVox/{}", env!("CARGO_PKG_VERSION")),
                }],
                TimeoutMilliseconds: timeout_ms,
            }
        }
    }

    impl UpdateSource for GithubMirrorSource {
        fn get_release_feed(
            &self,
            channel: &str,
            _app: &Manifest,
            _staged_user_id: &str,
        ) -> Result<VelopackAssetFeed, VelopackError> {
            let options = Self::http_options(FEED_TIMEOUT_MS);
            let (repo_url, feed) = resolve_repo_candidate(|candidate| {
                let url = build_release_feed_url_for_repo(candidate, self.preference, channel);
                let json = download::download_url_as_string(&url, Some(&options))?;
                let feed = serde_json::from_str::<VelopackAssetFeed>(&json)?;
                Ok::<_, VelopackError>(feed)
            })?;
            if repo_url != GITHUB_REPO_URL {
                tracing::debug!(
                    target: "client_runtime::updater",
                    repo_url,
                    "primary release feed unavailable; fell back to legacy repository URL"
                );
            }
            *self
                .resolved_repo_url
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = repo_url;
            Ok(feed)
        }

        fn download_release_entry(
            &self,
            asset: &VelopackAsset,
            local_file: &Path,
            progress_sender: Option<mpsc::Sender<i16>>,
        ) -> Result<(), VelopackError> {
            let repo_url = *self
                .resolved_repo_url
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let url = build_release_asset_url_for_repo(
                repo_url,
                self.preference,
                &asset.Version,
                &asset.FileName,
            );
            let options = Self::http_options(DOWNLOAD_TIMEOUT_MS);
            download::download_url_to_file(&url, local_file, Some(&options), move |progress| {
                if let Some(tx) = &progress_sender {
                    let _ = tx.send(progress);
                }
            })
        }
    }

    fn build_update_manager(
        preference: UpdateSourcePreference,
    ) -> Result<UpdateManager, VelopackError> {
        let override_url = std::env::var(UPDATE_URL_ENV)
            .ok()
            .map(|raw| raw.trim().to_owned())
            .filter(|val| !val.is_empty());

        let source: Box<dyn UpdateSource> = match override_url {
            Some(custom) => {
                tracing::info!(
                    target: "client_runtime::updater",
                    update_source = %custom,
                    "using custom update source from environment override"
                );
                Box::new(AutoSource::new(&custom))
            }
            None => Box::new(GithubMirrorSource::new(preference)),
        };

        UpdateManager::new_boxed(source, None, None)
    }

    fn non_empty_notes(notes: &str) -> Option<String> {
        let trimmed = notes.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    }

    fn pending_asset_state(asset: VelopackAsset) -> AppUpdateState {
        AppUpdateState::ReadyToInstall {
            version: asset.Version,
            release_notes: non_empty_notes(&asset.NotesMarkdown),
        }
    }

    pub(super) fn probe_initial_state(preference: UpdateSourcePreference) -> AppUpdateState {
        let mgr = match build_update_manager(preference) {
            Ok(mgr) => mgr,
            Err(err) => {
                tracing::debug!(
                    target: "client_runtime::updater",
                    %err,
                    "auto-updater unavailable in current execution environment"
                );
                return AppUpdateState::Unsupported;
            }
        };

        if mgr.get_is_portable() {
            tracing::info!(
                target: "client_runtime::updater",
                "running in portable mode; automatic updates disabled"
            );
            return AppUpdateState::Unsupported;
        }

        if let Some(asset) = mgr.get_update_pending_restart() {
            tracing::info!(
                target: "client_runtime::updater",
                version = %asset.Version,
                "detected pre-downloaded update awaiting restart"
            );
            return pending_asset_state(asset);
        }

        AppUpdateState::Idle
    }

    pub(super) fn check_and_download(
        controller: &Arc<UpdaterController>,
        shared: &Arc<RuntimeShared>,
        preference: UpdateSourcePreference,
    ) {
        if controller.shutdown.load(Ordering::Acquire) {
            return;
        }

        let mgr = match build_update_manager(preference) {
            Ok(mgr) => mgr,
            Err(VelopackError::NotInstalled(_)) | Err(VelopackError::NotSupported(_)) => {
                controller.set_state(shared, AppUpdateState::Unsupported);
                return;
            }
            Err(err) => {
                tracing::warn!(
                    target: "client_runtime::updater",
                    %err,
                    "failed to initialize update manager"
                );
                controller.set_state(
                    shared,
                    AppUpdateState::Failed {
                        message: err.to_string(),
                    },
                );
                return;
            }
        };

        if mgr.get_is_portable() {
            controller.set_state(shared, AppUpdateState::Unsupported);
            return;
        }

        controller.set_state(shared, AppUpdateState::Checking);
        tracing::info!(
            target: "client_runtime::updater",
            source = preference.as_str(),
            "checking for application updates"
        );

        let check = match mgr.check_for_updates() {
            Ok(check) => check,
            Err(err) => {
                tracing::warn!(
                    target: "client_runtime::updater",
                    %err,
                    "update check failed"
                );
                if let Some(asset) = mgr.get_update_pending_restart() {
                    controller.set_state(shared, pending_asset_state(asset));
                } else {
                    controller.set_state(
                        shared,
                        AppUpdateState::Failed {
                            message: err.to_string(),
                        },
                    );
                }
                return;
            }
        };

        match check {
            UpdateCheck::NoUpdateAvailable | UpdateCheck::RemoteIsEmpty => {
                if let Some(asset) = mgr.get_update_pending_restart() {
                    controller.set_state(shared, pending_asset_state(asset));
                } else {
                    controller.set_state(shared, AppUpdateState::UpToDate);
                }
            }
            UpdateCheck::UpdateAvailable(info) => {
                let target_version = info.TargetFullRelease.Version.clone();
                let release_notes = non_empty_notes(&info.TargetFullRelease.NotesMarkdown);
                tracing::info!(
                    target: "client_runtime::updater",
                    version = %target_version,
                    deltas = info.DeltasToTarget.len(),
                    "update available; starting background download"
                );
                controller.set_state(
                    shared,
                    AppUpdateState::Downloading {
                        version: target_version.clone(),
                        progress: 0,
                    },
                );

                let (progress_tx, progress_rx) = mpsc::channel::<i16>();
                let progress_controller = Arc::clone(controller);
                let progress_shared = Arc::clone(shared);
                let progress_version = target_version.clone();
                let progress_thread = std::thread::Builder::new()
                    .name("zephyr-update-progress".to_owned())
                    .spawn(move || {
                        while let Ok(pct) = progress_rx.recv() {
                            if progress_controller.shutdown.load(Ordering::Acquire) {
                                break;
                            }
                            let clamped = u8::try_from(pct.clamp(0, 100)).unwrap_or(100);
                            progress_controller.set_state(
                                &progress_shared,
                                AppUpdateState::Downloading {
                                    version: progress_version.clone(),
                                    progress: clamped,
                                },
                            );
                        }
                    })
                    .ok();

                let download_res = mgr.download_updates(&info, Some(progress_tx));
                if let Some(handle) = progress_thread {
                    let _ = handle.join();
                }
                if controller.shutdown.load(Ordering::Acquire) {
                    return;
                }

                match download_res {
                    Ok(()) => {
                        tracing::info!(
                            target: "client_runtime::updater",
                            version = %target_version,
                            "update downloaded and verified; ready to install on restart"
                        );
                        controller.set_state(
                            shared,
                            AppUpdateState::ReadyToInstall {
                                version: target_version,
                                release_notes,
                            },
                        );
                    }
                    Err(err) => {
                        tracing::warn!(
                            target: "client_runtime::updater",
                            version = %target_version,
                            %err,
                            "update download failed"
                        );
                        controller.set_state(
                            shared,
                            AppUpdateState::Failed {
                                message: err.to_string(),
                            },
                        );
                    }
                }
            }
        }
    }

    pub(super) fn schedule_apply_pending_update_and_restart(
        preference: UpdateSourcePreference,
    ) -> Result<(), AppError> {
        let mgr =
            build_update_manager(preference).map_err(|err| AppError::Internal(err.to_string()))?;
        let Some(asset) = mgr.get_update_pending_restart() else {
            return Err(AppError::NotFound);
        };
        tracing::info!(
            target: "client_runtime::updater",
            version = %asset.Version,
            "scheduling Velopack update apply and restart upon process exit"
        );
        mgr.wait_exit_then_apply_updates(&asset, false, true, Vec::<String>::new())
            .map_err(|err| AppError::Internal(err.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_feed_urls_support_github_direct_and_gh_proxy() {
        assert_eq!(
            build_release_feed_url(UpdateSourcePreference::GithubDirect, "win-x64"),
            "https://github.com/Zephyr-Vox/native-desktop/releases/latest/download/releases.win-x64.json"
        );
        assert_eq!(
            build_release_feed_url(UpdateSourcePreference::GhProxyMirror, "win-x64"),
            "https://gh-proxy.com/https://github.com/Zephyr-Vox/native-desktop/releases/latest/download/releases.win-x64.json"
        );
    }

    #[test]
    fn release_asset_urls_normalize_v_tag_for_both_sources() {
        assert_eq!(
            build_release_asset_url(
                UpdateSourcePreference::GithubDirect,
                "0.2.0",
                "ZephyrVoxApp-0.2.0-delta.nupkg"
            ),
            "https://github.com/Zephyr-Vox/native-desktop/releases/download/v0.2.0/ZephyrVoxApp-0.2.0-delta.nupkg"
        );
        assert_eq!(
            build_release_asset_url(
                UpdateSourcePreference::GhProxyMirror,
                "v0.2.0",
                "ZephyrVoxApp-0.2.0-full.nupkg"
            ),
            "https://gh-proxy.com/https://github.com/Zephyr-Vox/native-desktop/releases/download/v0.2.0/ZephyrVoxApp-0.2.0-full.nupkg"
        );
    }

    #[test]
    fn repo_candidate_resolution_prefers_native_desktop_and_falls_back_to_legacy() {
        let mut visited = Vec::new();
        let (repo, value) = resolve_repo_candidate(|candidate| {
            visited.push(candidate);
            if candidate == GITHUB_REPO_URL {
                Err("404 not found")
            } else {
                Ok("legacy-feed")
            }
        })
        .expect("fallback should succeed");
        assert_eq!(visited, vec![GITHUB_REPO_URL, LEGACY_GITHUB_REPO_URL]);
        assert_eq!(repo, LEGACY_GITHUB_REPO_URL);
        assert_eq!(value, "legacy-feed");

        let mut primary_only = Vec::new();
        let (repo, value) = resolve_repo_candidate(|candidate| {
            primary_only.push(candidate);
            Ok::<_, &'static str>("primary-feed")
        })
        .expect("primary should succeed");
        assert_eq!(primary_only, vec![GITHUB_REPO_URL]);
        assert_eq!(repo, GITHUB_REPO_URL);
        assert_eq!(value, "primary-feed");

        let err = resolve_repo_candidate(Err::<(), _>)
            .expect_err("all failures should return last error");
        assert_eq!(err, LEGACY_GITHUB_REPO_URL);
    }
}
