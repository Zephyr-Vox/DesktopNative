//! Top-level GPUI desktop UI shell and view modules.

pub mod account_settings;
pub mod channel_tree;
pub mod components;
#[cfg(feature = "mock-runtime")]
pub mod debug_panel;
pub mod dialogs;
pub mod member_list;
pub mod member_menu;
pub mod onboarding;
pub mod personal_settings;
pub mod select_items;
pub mod server_rail;
pub mod server_settings;
pub mod smooth_scroll;
pub mod stage;
pub mod theme;
pub mod title_bar;
pub mod tokens;
pub mod voice_flyouts;

use crate::app::{ActiveOverlay, AppStore, PendingOp, RecordingNotice, error_message, with_store};
use crate::fonts::app_root_font;
use crate::i18n::AppLocale;
use crate::ui::account_settings::AccountSettingsView;
use crate::ui::channel_tree::render_channel_sidebar;
use crate::ui::components::{
    HoverButtonKind, IconLabel, auth_revoked_message, hover_button, render_workspace_skeleton,
};
#[cfg(feature = "mock-runtime")]
use crate::ui::debug_panel::render_debug_panel;
use crate::ui::member_list::render_member_directory;
use crate::ui::member_menu::render_member_context_menu;
use crate::ui::onboarding::OnboardingView;
use crate::ui::personal_settings::AppSettingsView;
use crate::ui::server_rail::{render_server_context_menu, render_server_rail};
use crate::ui::server_settings::ServerSettingsView;
use crate::ui::stage::render_main_stage;
use crate::ui::title_bar::render_title_bar;
use crate::ui::tokens::{
    MODAL_WIDTH_SM, modal_body_text, modal_card, modal_icon_heading, stage_surface_bg,
};
use client_core::model::{AuthRevokedReason, ServerConnectionState};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, WindowExt as _, h_flex,
    input::{InputEvent, InputState},
    notification::Notification,
    v_flex, window_corner_radii,
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, KeyBinding, ObjectFit, ParentElement as _, Render, Styled as _, StyledImage as _,
    Subscription, Window, actions, div, img, prelude::FluentBuilder as _,
};
use rust_i18n::t;

#[cfg(feature = "mock-runtime")]
actions!(zephyr_ui, [CloseOverlay, ToggleDebugPanel]);

#[cfg(not(feature = "mock-runtime"))]
actions!(zephyr_ui, [CloseOverlay]);

/// Registers global UI keybindings (`Escape`, plus `F12` when `mock-runtime` is enabled) on the GPUI application.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", CloseOverlay, None),
        #[cfg(feature = "mock-runtime")]
        KeyBinding::new("f12", ToggleDebugPanel, None),
    ]);
}

/// Root desktop window view coordinating overlays, onboarding, 3-column workspace,
/// status banners, and the Stage-1 Debug Panel.
pub struct RootView {
    store: Entity<AppStore>,
    focus_handle: FocusHandle,
    onboarding: Entity<OnboardingView>,
    app_settings: Entity<AppSettingsView>,
    account_settings: Entity<AccountSettingsView>,
    server_settings: Entity<ServerSettingsView>,
    member_search_input: Entity<InputState>,
    last_locale: AppLocale,
    _subscriptions: Vec<Subscription>,
}

impl RootView {
    /// Constructs the [`RootView`] and binds all child subviews and input subscriptions.
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        let locale = store.read(cx).locale();
        let onboarding = cx.new(|cx| OnboardingView::new(store.clone(), window, cx));
        let app_settings = cx.new(|cx| AppSettingsView::new(store.clone(), window, cx));
        let account_settings = cx.new(|cx| AccountSettingsView::new(store.clone(), window, cx));
        let server_settings = cx.new(|cx| ServerSettingsView::new(store.clone(), window, cx));
        let member_search_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("app.members.search_placeholder").to_string())
        });

        // Drain any errors or recording completion notices queued while hidden to tray.
        Self::flush_pending_notifications(&store, window, cx);

        // Propagate store notifications, workspace-scoped voice telemetry, and live search text
        // changes to RootView. Full-screen settings/onboarding overlays ignore 30Hz telemetry ticks.
        let store_sub = cx.observe_in(&store, window, |_, store, window, cx| {
            Self::flush_pending_notifications(&store, window, cx);
            cx.notify();
        });
        let telemetry = store.read(cx).telemetry().clone();
        let telemetry_sub = cx.observe(&telemetry, |this, _, cx| {
            if this.store.read(cx).active_overlay() == ActiveOverlay::None {
                cx.notify();
            }
        });
        let search_sub = cx.subscribe(&member_search_input, {
            let store = store.clone();
            move |_, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let query = input.read(cx).value().to_string();
                    with_store(&store, cx, |s, cx| s.set_member_search_query(query, cx));
                }
            }
        });
        let activation_sub = cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                with_store(&this.store, cx, |s, _| s.on_window_activated());
            } else {
                with_store(&this.store, cx, |s, cx| s.on_window_deactivated(cx));
            }
        });
        let bounds_sub = cx.observe_window_bounds(window, |this, window, cx| {
            crate::platform::record_window_geometry(&this.store, window, cx);
        });

        Self {
            store,
            focus_handle,
            onboarding,
            app_settings,
            account_settings,
            server_settings,
            member_search_input,
            last_locale: locale,
            _subscriptions: vec![
                store_sub,
                telemetry_sub,
                search_sub,
                activation_sub,
                bounds_sub,
            ],
        }
    }

    // Drains queued background errors and local recording notices onto `window`'s notification stack.
    fn flush_pending_notifications(store: &Entity<AppStore>, window: &mut Window, cx: &mut App) {
        let (errors, rec_notices) = store.update(cx, |s, _| {
            (s.drain_background_errors(), s.drain_recording_notices())
        });
        for err in errors {
            window.push_notification(Notification::error(error_message(&err)), cx);
        }
        for notice in rec_notices {
            match notice {
                RecordingNotice::Saved(report) => {
                    if report.bytes_written == 0
                        && matches!(
                            report.stop_reason,
                            client_core::model::RecordingStopReason::Manual
                                | client_core::model::RecordingStopReason::ChannelLeft
                        )
                    {
                        continue;
                    }
                    let duration =
                        client_core::model::format_recording_duration(report.duration_ms);
                    let file_name = std::path::Path::new(&report.file_path)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(&report.file_path);
                    let notification = match report.stop_reason {
                        client_core::model::RecordingStopReason::MaxDurationReached => {
                            Notification::warning(
                                t!(
                                    "app.voice.recording_saved_max_duration",
                                    duration = duration,
                                    file = file_name
                                )
                                .to_string(),
                            )
                        }
                        client_core::model::RecordingStopReason::StorageLimitReached => {
                            Notification::warning(
                                t!(
                                    "app.voice.recording_saved_storage_limit",
                                    duration = duration,
                                    file = file_name
                                )
                                .to_string(),
                            )
                        }
                        client_core::model::RecordingStopReason::IoError(err) => {
                            Notification::error(
                                t!("app.voice.recording_failed", error = err).to_string(),
                            )
                        }
                        client_core::model::RecordingStopReason::Manual
                        | client_core::model::RecordingStopReason::ChannelLeft => {
                            Notification::success(
                                t!(
                                    "app.voice.recording_saved",
                                    duration = duration,
                                    file = file_name
                                )
                                .to_string(),
                            )
                        }
                    };
                    window.push_notification(notification, cx);
                }
                RecordingNotice::Error(detail) => {
                    window.push_notification(
                        Notification::error(
                            t!("app.voice.recording_failed", error = detail).to_string(),
                        ),
                        cx,
                    );
                }
            }
        }
    }

    // Refreshes persistent input placeholders whenever the UI locale changes.
    fn sync_localized_placeholders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let locale = self.store.read(cx).locale();
        if locale == self.last_locale {
            return;
        }
        self.last_locale = locale;
        self.member_search_input.update(cx, |input, cx| {
            input.set_placeholder(t!("app.members.search_placeholder").to_string(), window, cx);
        });
    }

    // Renders the blocking terminal dialog when the server terminates the session (`4002`).
    fn render_revoked_view(&self, reason: AuthRevokedReason, cx: &App) -> impl IntoElement {
        let wallpaper_opacity = self.store.read(cx).workspace_background_opacity();
        div()
            .flex_1()
            .h_full()
            .p_4()
            .flex()
            .items_center()
            .justify_center()
            .bg(stage_surface_bg(wallpaper_opacity, cx))
            .child(
                modal_card(MODAL_WIDTH_SM, cx)
                    .border_color(cx.theme().danger)
                    .child(modal_icon_heading(
                        IconName::ShieldOff,
                        t!("app.auth_revoked.title"),
                        cx.theme().danger,
                        cx.theme().foreground,
                    ))
                    .child(modal_body_text(auth_revoked_message(reason), cx))
                    .child(
                        hover_button("auth-revoked-return", HoverButtonKind::Primary, {
                            let store = self.store.clone();
                            move |btn| {
                                btn.w_full()
                                    .label(t!("app.auth_revoked.return_login"))
                                    .on_click(move |_, window, cx| {
                                        with_store(&store, cx, |s, cx| s.logout(window, cx));
                                    })
                            }
                        })
                        .loading(self.store.read(cx).is_pending(&PendingOp::Logout)),
                    ),
            )
    }
}

impl Focusable for RootView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for RootView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_localized_placeholders(window, cx);
        let radii = window_corner_radii(window, cx);
        let store_ref = self.store.read(cx);
        let overlay = store_ref.active_overlay();
        let active_profile = store_ref.active_server().cloned();
        let snapshot = store_ref.snapshot().cloned();
        let right_open = store_ref.right_sidebar_open();
        #[cfg(feature = "mock-runtime")]
        let debug_open = store_ref.debug_panel_open();
        let show_workspace_skeleton = store_ref.show_workspace_skeleton();

        let show_plaintext_banner = active_profile.as_ref().is_some_and(|p| {
            !p.card.tls
                && matches!(
                    p.connection,
                    ServerConnectionState::Ready
                        | ServerConnectionState::Syncing
                        | ServerConnectionState::Reconnecting
                )
        });

        let show_workspace_wallpaper =
            matches!(overlay, ActiveOverlay::None | ActiveOverlay::AddServer);
        let wallpaper_image = show_workspace_wallpaper
            .then(|| self.store.read(cx).workspace_background_image())
            .flatten();
        let wallpaper_opacity = wallpaper_image
            .as_ref()
            .map(|_| self.store.read(cx).background_settings().opacity);

        v_flex()
            .relative()
            .size_full()
            .overflow_hidden()
            .rounded_tl(radii.top_left)
            .rounded_tr(radii.top_right)
            .rounded_bl(radii.bottom_left)
            .rounded_br(radii.bottom_right)
            .font(app_root_font())
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .when_some(wallpaper_image, |root, image| {
                let op = wallpaper_opacity.unwrap_or(1.0);
                root.child(
                    div().absolute().inset_0().child(
                        img(image)
                            .size_full()
                            .object_fit(ObjectFit::Cover)
                            .opacity(op),
                    ),
                )
            })
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &CloseOverlay, _, cx| {
                let current = this.store.read(cx).active_overlay();
                if this.store.read(cx).member_menu().is_some()
                    || this.store.read(cx).server_menu().is_some()
                    || this.store.read(cx).zephyrpass_menu_open()
                    || this.store.read(cx).capsule_flyout().is_some()
                {
                    let store = this.store.clone();
                    with_store(&store, cx, |s, cx| {
                        s.close_member_menu(cx);
                        s.close_server_menu(cx);
                        s.close_zephyrpass_menu(cx);
                        s.close_capsule_flyout(cx);
                    });
                } else if current != ActiveOverlay::None {
                    let store = this.store.clone();
                    with_store(&store, cx, |s, cx| s.set_overlay(ActiveOverlay::None, cx));
                } else {
                    #[cfg(feature = "mock-runtime")]
                    if this.store.read(cx).debug_panel_open() {
                        let store = this.store.clone();
                        with_store(&store, cx, |s, cx| s.toggle_debug_panel(cx));
                    }
                }
            }))
            .map(|el| {
                #[cfg(feature = "mock-runtime")]
                {
                    el.on_action(cx.listener(|this, _: &ToggleDebugPanel, _, cx| {
                        let store = this.store.clone();
                        with_store(&store, cx, |s, cx| s.toggle_debug_panel(cx));
                    }))
                }
                #[cfg(not(feature = "mock-runtime"))]
                {
                    el
                }
            })
            .child(render_title_bar(&self.store, cx))
            .when(show_plaintext_banner, |col| {
                col.child(
                    h_flex()
                        .w_full()
                        .px_4()
                        .py_1()
                        .gap_2()
                        .items_center()
                        .justify_center()
                        .bg(cx.theme().secondary)
                        .border_b_1()
                        .border_color(cx.theme().warning)
                        .child(
                            IconLabel::new(
                                IconName::TriangleAlert,
                                t!("app.banner.plaintext_mode"),
                            )
                            .xsmall()
                            .color(cx.theme().warning)
                            .no_truncate(),
                        ),
                )
            })
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(match overlay {
                        ActiveOverlay::AppSettings(_) => {
                            self.app_settings.clone().into_any_element()
                        }
                        ActiveOverlay::AccountSettings(_) => {
                            self.account_settings.clone().into_any_element()
                        }
                        ActiveOverlay::ServerSettings(_) => {
                            self.server_settings.clone().into_any_element()
                        }
                        ActiveOverlay::AddServer => h_flex()
                            .flex_1()
                            .h_full()
                            .child(render_server_rail(&self.store, window, cx))
                            .child(self.onboarding.clone())
                            .into_any_element(),
                        ActiveOverlay::None => {
                            let body = match (&active_profile, &snapshot) {
                                (Some(profile), _)
                                    if matches!(
                                        profile.connection,
                                        ServerConnectionState::Revoked(_)
                                    ) =>
                                {
                                    let ServerConnectionState::Revoked(reason) = profile.connection
                                    else {
                                        unreachable!()
                                    };
                                    self.render_revoked_view(reason, cx).into_any_element()
                                }
                                _ if show_workspace_skeleton => {
                                    render_workspace_skeleton(right_open, wallpaper_opacity, cx)
                                        .into_any_element()
                                }
                                (Some(profile), Some(snap))
                                    if matches!(
                                        profile.connection,
                                        ServerConnectionState::Ready
                                            | ServerConnectionState::Syncing
                                            | ServerConnectionState::Reconnecting
                                    ) =>
                                {
                                    h_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .h_full()
                                        .child(render_channel_sidebar(
                                            &self.store,
                                            profile,
                                            snap,
                                            cx,
                                        ))
                                        .child(render_main_stage(&self.store, snap, window, cx))
                                        .when(right_open, |row| {
                                            row.child(render_member_directory(
                                                &self.store,
                                                snap,
                                                &self.member_search_input,
                                                cx,
                                            ))
                                        })
                                        .into_any_element()
                                }
                                (None, _) => div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .bg(stage_surface_bg(wallpaper_opacity, cx))
                                    .into_any_element(),
                                _ => self.onboarding.clone().into_any_element(),
                            };

                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .child(render_server_rail(&self.store, window, cx))
                                .child(body)
                                .into_any_element()
                        }
                    })
                    .map(|row| {
                        #[cfg(feature = "mock-runtime")]
                        {
                            row.when(debug_open, |row| {
                                row.child(render_debug_panel(&self.store, cx))
                            })
                        }
                        #[cfg(not(feature = "mock-runtime"))]
                        {
                            row
                        }
                    }),
            )
            .when_some(
                self.store
                    .read(cx)
                    .server_menu()
                    .cloned()
                    .filter(|_| matches!(overlay, ActiveOverlay::None | ActiveOverlay::AddServer)),
                |root, menu| root.child(render_server_context_menu(&self.store, &menu, cx)),
            )
            .when_some(
                self.store
                    .read(cx)
                    .member_menu()
                    .zip(snapshot.as_ref())
                    .filter(|_| overlay == ActiveOverlay::None),
                |root, (menu, snap)| {
                    root.child(render_member_context_menu(
                        &self.store,
                        snap,
                        menu,
                        window,
                        cx,
                    ))
                },
            )
    }
}
