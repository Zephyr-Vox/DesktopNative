//! Application version, release channel mirror, and auto-update settings page.

use super::AppSettingsView;
use crate::app::{PendingOp, with_store};
use crate::ui::components::{HoverButtonKind, hover_labeled_button, setting_dropdown_button};
use crate::ui::dialogs::open_confirm_dialog;
use crate::ui::tokens::{setting_item_row, tabular_numerals, ui_rem};
use client_core::model::{AppUpdateState, UpdateSourcePreference};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, StyledExt as _, h_flex,
    setting::{SettingGroup, SettingItem, SettingPage},
    v_flex,
};
use gpui_kit::{ParentElement as _, SharedString, Styled as _, div, prelude::FluentBuilder as _};
use rust_i18n::t;

impl AppSettingsView {
    // Builds the client-local About & Updates `SettingPage` with version info, source mirror,
    // background download progress, and manual restart-to-apply controls.
    pub(super) fn build_about_page(&self) -> SettingPage {
        let store = self.store.clone();
        let source_options = vec![
            (
                SharedString::from(UpdateSourcePreference::GithubDirect.as_str()),
                SharedString::from(t!("app.personal_settings.update_source_github").to_string()),
            ),
            (
                SharedString::from(UpdateSourcePreference::GhProxyMirror.as_str()),
                SharedString::from(t!("app.personal_settings.update_source_gh_proxy").to_string()),
            ),
        ];

        SettingPage::new(t!("app.personal_settings.tab_about").to_string())
            .icon(IconName::Download)
            .group(
                SettingGroup::new()
                    .title(t!("app.personal_settings.group_updates").to_string())
                    .item({
                        let title: SharedString =
                            t!("app.personal_settings.app_version_label").into();
                        let version_text: SharedString =
                            format!("v{}", env!("CARGO_PKG_VERSION")).into();
                        SettingItem::render({
                            let title = title.clone();
                            let version_text = version_text.clone();
                            move |_, _, cx| {
                                setting_item_row(
                                    title.clone(),
                                    None,
                                    false,
                                    div()
                                        .text_sm()
                                        .font_semibold()
                                        .font_features(tabular_numerals())
                                        .child(version_text.clone()),
                                    cx,
                                )
                            }
                        })
                        .id("about-app-version")
                        .keywords([title.to_string(), version_text.to_string(), "version".into()])
                    })
                    .item({
                        let title: SharedString =
                            t!("app.personal_settings.update_source_label").into();
                        let desc: SharedString =
                            t!("app.personal_settings.update_source_desc").into();
                        let default_source = UpdateSourcePreference::GithubDirect;
                        SettingItem::render({
                            let store = store.clone();
                            let source_options = source_options.clone();
                            let title = title.clone();
                            let desc = desc.clone();
                            move |options, _, cx| {
                                let current: SharedString =
                                    store.read(cx).update_source().as_str().into();
                                let store = store.clone();
                                setting_item_row(
                                    title.clone(),
                                    Some(desc.clone()),
                                    false,
                                    setting_dropdown_button(
                                        "about-update-source-btn",
                                        title.clone(),
                                        source_options.clone(),
                                        current,
                                        options.size(),
                                        move |val, cx| {
                                            let pref =
                                                UpdateSourcePreference::from_str_key(val.as_ref());
                                            with_store(&store, cx, |s, cx| {
                                                s.set_update_source(pref, cx);
                                            });
                                        },
                                    ),
                                    cx,
                                )
                            }
                        })
                        .on_reset(
                            {
                                let store = store.clone();
                                move |cx| store.read(cx).update_source() != default_source
                            },
                            {
                                let store = store.clone();
                                move |_, cx| {
                                    with_store(&store, cx, |s, cx| {
                                        s.set_update_source(default_source, cx);
                                    });
                                }
                            },
                        )
                        .id("about-update-source")
                        .keywords([title.to_string(), desc.to_string()])
                    })
                    .item({
                        let title: SharedString =
                            t!("app.personal_settings.update_status_label").into();
                        let check_label: SharedString =
                            t!("app.personal_settings.update_check_btn").into();
                        let restart_label: SharedString =
                            t!("app.personal_settings.update_restart_btn").into();
                        SettingItem::render({
                            let title = title.clone();
                            let check_label = check_label.clone();
                            let restart_label = restart_label.clone();
                            move |options, _, cx| {
                                let (update_state, applying, in_voice) = {
                                    let s = store.read(cx);
                                    (
                                        s.update_state().clone(),
                                        s.is_pending(&PendingOp::ApplyUpdate),
                                        s.is_in_voice_channel(),
                                    )
                                };
                                let supported = update_state.is_supported();
                                let busy = update_state.is_busy();
                                let download_progress = match &update_state {
                                    AppUpdateState::Downloading { progress, .. } => {
                                        Some(f32::from(*progress) / 100.0)
                                    }
                                    _ => None,
                                };
                                let ready_version =
                                    update_state.ready_version().map(str::to_owned);
                                let status_desc: SharedString = match &update_state {
                                    AppUpdateState::Unsupported => {
                                        t!("app.personal_settings.update_unsupported_desc").into()
                                    }
                                    AppUpdateState::Idle => {
                                        t!("app.personal_settings.update_idle_desc").into()
                                    }
                                    AppUpdateState::Checking => {
                                        t!("app.personal_settings.update_checking").into()
                                    }
                                    AppUpdateState::UpToDate => {
                                        t!("app.personal_settings.update_up_to_date").into()
                                    }
                                    AppUpdateState::Downloading { version, progress } => t!(
                                        "app.personal_settings.update_downloading",
                                        version = version,
                                        progress = progress
                                    )
                                    .to_string()
                                    .into(),
                                    AppUpdateState::ReadyToInstall { version, .. } => t!(
                                        "app.personal_settings.update_ready_desc",
                                        version = version
                                    )
                                    .to_string()
                                    .into(),
                                    AppUpdateState::Failed { message } => t!(
                                        "app.personal_settings.update_failed",
                                        error = message
                                    )
                                    .to_string()
                                    .into(),
                                };

                                let check_store = store.clone();
                                let restart_store = store.clone();
                                v_flex()
                                    .w_full()
                                    .gap_2()
                                    .child(setting_item_row(
                                        title.clone(),
                                        Some(status_desc),
                                        false,
                                        h_flex()
                                            .items_center()
                                            .gap_2()
                                            .flex_wrap()
                                            .when_some(ready_version, |row, version| {
                                                let restart_store = restart_store.clone();
                                                let restart_label = restart_label.clone();
                                                row.child(
                                                    hover_labeled_button(
                                                        "about-update-restart",
                                                        HoverButtonKind::Primary,
                                                        IconName::Download,
                                                        restart_label,
                                                        options.size(),
                                                        applying,
                                                        move |btn| {
                                                            btn.on_click(move |_, window, cx| {
                                                                if in_voice {
                                                                    let confirm_store =
                                                                        restart_store.clone();
                                                                    let version_badge: SharedString =
                                                                        format!("v{version}")
                                                                            .into();
                                                                    open_confirm_dialog(
                                                                        restart_store.clone(),
                                                                        PendingOp::ApplyUpdate,
                                                                        "apply-update-restart",
                                                                        t!(
                                                                            "app.personal_settings.update_restart_voice_confirm_title"
                                                                        ),
                                                                        Some(version_badge),
                                                                        t!(
                                                                            "app.personal_settings.update_restart_voice_confirm_desc"
                                                                        ),
                                                                        t!(
                                                                            "app.personal_settings.update_restart_btn"
                                                                        ),
                                                                        move |window, cx| {
                                                                            with_store(
                                                                                &confirm_store,
                                                                                cx,
                                                                                |s, cx| {
                                                                                    s.apply_pending_update_and_restart(window, cx);
                                                                                },
                                                                            );
                                                                        },
                                                                        window,
                                                                        cx,
                                                                    );
                                                                } else {
                                                                    with_store(
                                                                        &restart_store,
                                                                        cx,
                                                                        |s, cx| {
                                                                            s.apply_pending_update_and_restart(window, cx);
                                                                        },
                                                                    );
                                                                }
                                                            })
                                                        },
                                                    )
                                                    .disabled(applying),
                                                )
                                            })
                                            .child(
                                                hover_labeled_button(
                                                    "about-update-check",
                                                    HoverButtonKind::Outline,
                                                    IconName::RefreshCw,
                                                    check_label.clone(),
                                                    options.size(),
                                                    busy,
                                                    move |btn| {
                                                        btn.on_click(move |_, _, cx| {
                                                            check_store
                                                                .read(cx)
                                                                .check_for_updates();
                                                        })
                                                    },
                                                )
                                                .disabled(!supported || busy || applying),
                                            ),
                                        cx,
                                    ))
                                    .when_some(download_progress, |col, ratio| {
                                        col.child(
                                            div()
                                                .w_full()
                                                .h(ui_rem(4.))
                                                .rounded_full()
                                                .overflow_hidden()
                                                .bg(cx.theme().secondary)
                                                .child(
                                                    div()
                                                        .h_full()
                                                        .w(gpui_kit::relative(
                                                            ratio.clamp(0.0, 1.0),
                                                        ))
                                                        .rounded_full()
                                                        .bg(cx.theme().primary),
                                                ),
                                        )
                                    })
                            }
                        })
                        .id("about-update-status")
                        .keywords([
                            title.to_string(),
                            check_label.to_string(),
                            restart_label.to_string(),
                            "update".to_string(),
                            "upgrade".to_string(),
                        ])
                    }),
            )
    }
}
