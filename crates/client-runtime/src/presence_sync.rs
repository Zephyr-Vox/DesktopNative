//! Coordinated pure activity FSM driver and per-server `last_synced_projection` reconciler.

use crate::activity_fsm::{ActivityFsm, PublishedActivity};
use crate::convert::{core_presence_to_sdk, sdk_error_to_app_error};
use crate::server_actor::{RuntimeShared, ServerSlot};
use client_core::model::{ActivityPrivacy, AppError, PresenceStatus, UserActivity, UserPresence};
// Neural noise suppression auto-mode game activity sync is temporarily disabled.
// use client_core::model::ActivityKind;
use client_core::runtime::{EventReceiver, event_channel};
use client_platform::PowerNetworkEvent;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

/// Bounded wait for best-effort clearing packets before Windows suspends networking.
const SLEEP_CLEAR_BUDGET: Duration = Duration::from_millis(500);

/// Retry delay when a server rejects `presence.set` due to transient `RateLimited` or reconnect.
const PRESENCE_RETRY_DELAY: Duration = Duration::from_millis(1500);

/// Internal coordinator commands routed to the single serialized `ActivityFsm` task.
#[derive(Debug)]
pub enum ActivityCoordinatorCmd {
    Power(PowerNetworkEvent),
    Shutdown,
}

/// Computes the exact per-server [`UserPresence`] target from the server's status, privacy rule,
/// and current published global activity.
pub fn project_server_presence(
    status: PresenceStatus,
    privacy: ActivityPrivacy,
    published: Option<&PublishedActivity>,
) -> UserPresence {
    if status == PresenceStatus::Invisible || status == PresenceStatus::Offline {
        return UserPresence {
            status,
            activity: None,
        };
    }

    UserPresence {
        status,
        activity: published.map(|act| UserActivity::new(act.kind, act.name.clone(), privacy)),
    }
}

/// Returns `true` when two [`UserPresence`] values produce matching wire payloads (`status`,
/// `activity_type`, `name`, `privacy`).
pub fn matches_wire_presence(target: &UserPresence, wire_snapshot: &UserPresence) -> bool {
    if target.status != wire_snapshot.status {
        return false;
    }
    match (&target.activity, &wire_snapshot.activity) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.activity_type.trim() == b.activity_type.trim()
                && a.name.trim() == b.name.trim()
                && a.privacy == b.privacy
        }
        _ => false,
    }
}

/// Spawns the centralized activity FSM loop and connects OS signals + power events to per-server
/// `last_synced_projection` reconcilers.
pub fn spawn_activity_coordinator(
    shared: &Arc<RuntimeShared>,
    mut signal_rx: EventReceiver<client_platform::ActivitySignal>,
    detector_active: bool,
) -> mpsc::UnboundedSender<ActivityCoordinatorCmd> {
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    let weak_shared = Arc::downgrade(shared);
    let initial_snapshot = if detector_active {
        Some(shared.platform.activity.snapshot())
    } else {
        None
    };

    shared.tokio.spawn(async move {
        let mut fsm = ActivityFsm::new();
        if let Some(snapshot) = initial_snapshot
            && let Some(next_pub) = fsm.apply_snapshot(snapshot, Instant::now())
            && let Some(shared) = weak_shared.upgrade()
        {
            apply_published_to_servers(&shared, next_pub).await;
        }

        loop {
            let next_deadline = fsm.next_deadline();
            let sleep_fut = async {
                match next_deadline {
                    Some(deadline) => {
                        tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await
                    }
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::pin!(sleep_fut);

            tokio::select! {
                maybe_sig = signal_rx.recv(), if detector_active => {
                    let Some(sig) = maybe_sig else {
                        break;
                    };
                    if let Some(next_pub) = fsm.handle_signal(sig, Instant::now())
                        && let Some(shared) = weak_shared.upgrade()
                    {
                        apply_published_to_servers(&shared, next_pub).await;
                    }
                }
                maybe_cmd = cmd_rx.recv() => {
                    let Some(cmd) = maybe_cmd else {
                        break;
                    };
                    match cmd {
                        ActivityCoordinatorCmd::Shutdown => break,
                        ActivityCoordinatorCmd::Power(PowerNetworkEvent::SystemWillSleep) => {
                            if let Some(next_pub) = fsm.on_system_will_sleep(Instant::now())
                                && let Some(shared) = weak_shared.upgrade()
                            {
                                // Urgent best-effort clear before Windows finishes S0ix suspension.
                                best_effort_sleep_clear(&shared, next_pub).await;
                            } else if let Some(shared) = weak_shared.upgrade() {
                                best_effort_sleep_clear(&shared, None).await;
                            }
                        }
                        ActivityCoordinatorCmd::Power(PowerNetworkEvent::SystemDidWake) => {
                            let Some(shared) = weak_shared.upgrade() else {
                                break;
                            };
                            let snap = if detector_active {
                                shared.platform.activity.snapshot()
                            } else {
                                Default::default()
                            };
                            let updated = fsm.on_system_did_wake(snap, Instant::now());
                            let current_pub = updated.unwrap_or_else(|| fsm.published().cloned());
                            // Reset per-server sync state so reconnected servers re-reconcile fully.
                            invalidate_server_projections(&shared, current_pub);
                        }
                        ActivityCoordinatorCmd::Power(PowerNetworkEvent::NetworkChanged) => {}
                    }
                }
                () = &mut sleep_fut => {
                    if let Some(next_pub) = fsm.tick(Instant::now())
                        && let Some(shared) = weak_shared.upgrade()
                    {
                        apply_published_to_servers(&shared, next_pub).await;
                    }
                }
            }
        }
    });

    cmd_tx
}

// AI noise suppression auto-mode game activity sync is temporarily disabled.
// fn sync_audio_game_activity(shared: &RuntimeShared, published: Option<&PublishedActivity>) {
//     let game_active = published.is_some_and(|act| act.kind == ActivityKind::Playing);
//     shared.audio.set_game_active(game_active);
// }

async fn apply_published_to_servers(
    shared: &Arc<RuntimeShared>,
    next_pub: Option<PublishedActivity>,
) {
    // sync_audio_game_activity(shared, next_pub.as_ref());
    if let Some(ref act) = next_pub {
        tracing::info!(
            target: "client_runtime::activity",
            kind = act.kind.as_wire_str(),
            name = %act.name,
            process = %act.process_name,
            "local detected activity updated"
        );
    } else {
        tracing::info!(
            target: "client_runtime::activity",
            "local detected activity cleared"
        );
    }
    {
        let mut guard = shared
            .published_activity
            .write()
            .unwrap_or_else(|e| e.into_inner());
        *guard = next_pub;
    }

    for slot in shared.all_slots() {
        slot.presence_notify.notify_one();
    }
}

async fn best_effort_sleep_clear(shared: &Arc<RuntimeShared>, next_pub: Option<PublishedActivity>) {
    // sync_audio_game_activity(shared, next_pub.as_ref());
    {
        let mut guard = shared
            .published_activity
            .write()
            .unwrap_or_else(|e| e.into_inner());
        *guard = next_pub;
    }

    let mut handles = Vec::new();
    for slot in shared.all_slots() {
        let (client, status, should_clear) = {
            let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            let prev_synced_has_activity = st
                .last_synced_projection
                .as_ref()
                .is_some_and(|p| p.activity.is_some());
            let snapshot_has_activity = st
                .snapshot
                .as_ref()
                .is_some_and(|s| s.self_state.presence.activity.is_some());
            st.last_synced_projection = None;
            let status = st.effective_status();
            let should_clear = status != PresenceStatus::Invisible
                && status != PresenceStatus::Offline
                && (prev_synced_has_activity || snapshot_has_activity);
            (st.client.clone(), status, should_clear)
        };
        if should_clear && client.connection_status() == zephyrvox_sdk::ConnectionStatus::Live {
            let presence = core_presence_to_sdk(status, None);
            let slot_for_task = Arc::clone(&slot);
            handles.push(shared.tokio.spawn(async move {
                if tokio::time::timeout(SLEEP_CLEAR_BUDGET, client.set_presence(presence))
                    .await
                    .is_ok_and(|res| res.is_ok())
                {
                    let mut st = slot_for_task
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    st.last_synced_projection = Some(UserPresence {
                        status,
                        activity: None,
                    });
                }
            }));
        }
    }

    for handle in handles {
        let _ = handle.await;
    }
}

fn invalidate_server_projections(
    shared: &Arc<RuntimeShared>,
    current_pub: Option<PublishedActivity>,
) {
    // sync_audio_game_activity(shared, current_pub.as_ref());
    {
        let mut guard = shared
            .published_activity
            .write()
            .unwrap_or_else(|e| e.into_inner());
        *guard = current_pub;
    }
    for slot in shared.all_slots() {
        {
            let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            st.last_synced_projection = None;
        }
        slot.presence_notify.notify_one();
    }
}

enum SyncStep {
    Send {
        target: UserPresence,
        waiters: Vec<oneshot::Sender<Result<(), AppError>>>,
    },
    AlreadySynced(Vec<oneshot::Sender<Result<(), AppError>>>),
    NotLive(Vec<oneshot::Sender<Result<(), AppError>>>),
    Stop(Vec<oneshot::Sender<Result<(), AppError>>>),
    WaitSnapshot,
}

fn resolve_waiters(
    waiters: Vec<oneshot::Sender<Result<(), AppError>>>,
    result: &Result<(), AppError>,
) {
    for tx in waiters {
        let _ = tx.send(result.clone());
    }
}

/// Spawns one sequential per-server presence reconciler tied to `my_gen` so every server maintains
/// its own `last_synced_projection` without out-of-order updates or cross-server blocking.
pub fn spawn_server_presence_sync(
    shared: &Arc<RuntimeShared>,
    slot: Arc<ServerSlot>,
    my_gen: u64,
    client: zephyrvox_sdk::Client,
) -> tokio::task::JoinHandle<()> {
    let shared_for_task = Arc::clone(shared);
    let slot_for_task = Arc::clone(&slot);

    shared.tokio.spawn(async move {
        let shared = shared_for_task;
        loop {
            slot_for_task.presence_notify.notified().await;

            // Drain until server projection matches `last_synced_projection` or connection drops.
            loop {
                match next_sync_step(&shared, &slot_for_task, my_gen, &client) {
                    SyncStep::Stop(waiters) => {
                        resolve_waiters(waiters, &Err(AppError::NotConnected));
                        return;
                    }
                    SyncStep::NotLive(waiters) => {
                        resolve_waiters(waiters, &Err(AppError::NotConnected));
                        break;
                    }
                    SyncStep::WaitSnapshot => break,
                    SyncStep::AlreadySynced(waiters) => {
                        resolve_waiters(waiters, &Ok(()));
                        match next_voice_state_step(&slot_for_task, my_gen, &client) {
                            VoiceStateSyncStep::Stop => return,
                            VoiceStateSyncStep::Done => break,
                            VoiceStateSyncStep::Send {
                                self_muted,
                                self_deafened,
                            } => match client.set_voice_state(self_muted, self_deafened).await {
                                Ok(ack) => {
                                    let mut st = slot_for_task
                                        .state
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner());
                                    if st.client_gen != my_gen {
                                        return;
                                    }
                                    st.last_synced_voice_self_state =
                                        Some((ack.self_muted, ack.self_deafened));
                                    drop(st);
                                    shared.refresh_slot_snapshot(&slot_for_task, false);
                                }
                                Err(err) => {
                                    let mapped = sdk_error_to_app_error(&err);
                                    let terminal_for_voice = matches!(
                                        mapped,
                                        AppError::NotFound
                                            | AppError::InvalidInput
                                            | AppError::Forbidden
                                            | AppError::InvalidCredentials
                                            | AppError::SessionExpired
                                            | AppError::Banned
                                    );
                                    if terminal_for_voice {
                                        let mut st = slot_for_task
                                            .state
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner());
                                        if st.client_gen != my_gen {
                                            return;
                                        }
                                        st.last_synced_voice_self_state =
                                            Some((self_muted, self_deafened));
                                        break;
                                    }
                                    tracing::debug!(
                                        target: "client_runtime::voice",
                                        server_id = %slot_for_task.id,
                                        %err,
                                        "voice.state.set failed; will retry on live connection"
                                    );
                                    {
                                        let mut st = slot_for_task
                                            .state
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner());
                                        if st.client_gen != my_gen {
                                            return;
                                        }
                                        st.last_synced_voice_self_state = None;
                                    }
                                    if client.connection_status()
                                        != zephyrvox_sdk::ConnectionStatus::Live
                                    {
                                        break;
                                    }
                                    tokio::time::sleep(PRESENCE_RETRY_DELAY).await;
                                }
                            },
                        }
                    }
                    SyncStep::Send { target, waiters } => {
                        let sdk_presence = core_presence_to_sdk(target.status, target.activity.clone());
                        match client.set_presence(sdk_presence).await {
                            Ok(_) => {
                                resolve_waiters(waiters, &Ok(()));
                                let mut st =
                                    slot_for_task.state.lock().unwrap_or_else(|e| e.into_inner());
                                if st.client_gen != my_gen {
                                    return;
                                }
                                st.last_synced_projection = Some(target);
                                drop(st);
                                shared.refresh_slot_snapshot(&slot_for_task, false);
                            }
                            Err(err) => {
                                let mapped = sdk_error_to_app_error(&err);
                                resolve_waiters(waiters, &Err(mapped.clone()));
                                let non_retryable = matches!(
                                    mapped,
                                    AppError::InvalidInput
                                        | AppError::Forbidden
                                        | AppError::NotFound
                                        | AppError::InvalidCredentials
                                        | AppError::SessionExpired
                                        | AppError::Banned
                                );
                                if non_retryable {
                                    tracing::warn!(
                                        target: "client_runtime::presence",
                                        server_id = %slot_for_task.id,
                                        %err,
                                        "server rejected presence.set with non-retryable error; suppressing duplicate retries"
                                    );
                                    let mut st = slot_for_task
                                        .state
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner());
                                    if st.client_gen != my_gen {
                                        return;
                                    }
                                    st.last_synced_projection = Some(target);
                                    break;
                                }
                                tracing::debug!(
                                    target: "client_runtime::presence",
                                    server_id = %slot_for_task.id,
                                    %err,
                                    "per-server presence.set failed; clearing cached sync and waiting for retry/reconnect"
                                );
                                {
                                    let mut st = slot_for_task
                                        .state
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner());
                                    if st.client_gen != my_gen {
                                        return;
                                    }
                                    st.last_synced_projection = None;
                                }
                                if client.connection_status() != zephyrvox_sdk::ConnectionStatus::Live {
                                    // Will be woken immediately when `ClientEvent::Ready` / `SnapshotReplaced` arrives.
                                    break;
                                }
                                tokio::time::sleep(PRESENCE_RETRY_DELAY).await;
                            }
                        }
                    }
                }
            }
        }
    })
}

enum VoiceStateSyncStep {
    Send {
        self_muted: bool,
        self_deafened: bool,
    },
    Done,
    Stop,
}

fn next_voice_state_step(
    slot: &ServerSlot,
    my_gen: u64,
    client: &zephyrvox_sdk::Client,
) -> VoiceStateSyncStep {
    let st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.client_gen != my_gen {
        return VoiceStateSyncStep::Stop;
    }
    if client.connection_status() != zephyrvox_sdk::ConnectionStatus::Live
        || client.voice_session().is_none()
    {
        return VoiceStateSyncStep::Done;
    }
    let Some((muted, deafened)) = st.desired_voice_self_state else {
        return VoiceStateSyncStep::Done;
    };
    let normalized = (muted || deafened, deafened);
    if st.last_synced_voice_self_state == Some(normalized) {
        return VoiceStateSyncStep::Done;
    }
    VoiceStateSyncStep::Send {
        self_muted: normalized.0,
        self_deafened: normalized.1,
    }
}

fn next_sync_step(
    shared: &RuntimeShared,
    slot: &ServerSlot,
    my_gen: u64,
    client: &zephyrvox_sdk::Client,
) -> SyncStep {
    let published = shared
        .published_activity
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();

    let mut st = slot.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.client_gen != my_gen {
        return SyncStep::Stop(std::mem::take(&mut st.status_ack_waiters));
    }
    if client.connection_status() != zephyrvox_sdk::ConnectionStatus::Live {
        return SyncStep::NotLive(std::mem::take(&mut st.status_ack_waiters));
    }
    let Some(snap_presence) = st.snapshot.as_ref().map(|s| &s.self_state.presence) else {
        return SyncStep::WaitSnapshot;
    };
    let status = st.effective_status();
    if status == PresenceStatus::Offline {
        return SyncStep::NotLive(std::mem::take(&mut st.status_ack_waiters));
    }

    let target = project_server_presence(status, st.activity_privacy, published.as_ref());

    if st.last_synced_projection.as_ref() == Some(&target) {
        return SyncStep::AlreadySynced(std::mem::take(&mut st.status_ack_waiters));
    }

    // Before the first push on a fresh WS session, avoid sending a redundant `presence.set` if the
    // server's snapshot already matches our target on the wire (`status + type + name + privacy`).
    if st.last_synced_projection.is_none() && matches_wire_presence(&target, snap_presence) {
        st.last_synced_projection = Some(target);
        return SyncStep::AlreadySynced(std::mem::take(&mut st.status_ack_waiters));
    }

    SyncStep::Send {
        target,
        waiters: std::mem::take(&mut st.status_ack_waiters),
    }
}

/// Creates a disconnected no-op signal channel when the OS detector is unsupported.
pub fn empty_signal_receiver() -> EventReceiver<client_platform::ActivitySignal> {
    let (_tx, rx) = event_channel();
    rx
}

#[cfg(test)]
mod tests {
    use super::matches_wire_presence;
    use client_core::model::{
        ActivityKind, ActivityPrivacy, PresenceStatus, UserActivity, UserPresence,
    };

    #[test]
    fn matches_wire_presence_checks_activity_type_alongside_name_and_privacy() {
        let target = UserPresence {
            status: PresenceStatus::Online,
            activity: Some(UserActivity::new(
                ActivityKind::Playing,
                "Elden Ring",
                ActivityPrivacy::Public,
            )),
        };

        let same_wire = target.clone();
        assert!(matches_wire_presence(&target, &same_wire));

        let untyped_wire = UserPresence {
            status: PresenceStatus::Online,
            activity: Some(UserActivity {
                activity_type: String::new(),
                name: "Elden Ring".into(),
                privacy: ActivityPrivacy::Public,
            }),
        };
        assert!(!matches_wire_presence(&target, &untyped_wire));

        let different_type = UserPresence {
            status: PresenceStatus::Online,
            activity: Some(UserActivity::new(
                ActivityKind::Listening,
                "Elden Ring",
                ActivityPrivacy::Public,
            )),
        };
        assert!(!matches_wire_presence(&target, &different_type));
    }
}
