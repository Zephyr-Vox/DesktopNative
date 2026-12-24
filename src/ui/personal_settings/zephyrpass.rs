//! ZephyrPass identity sessions and encrypted cross-device cloud-sync settings page.

use super::AppSettingsView;
use crate::app::{PendingOp, with_store};
use crate::ui::components::{HoverButtonKind, hover_labeled_button, inline_notice, user_avatar};
use crate::ui::dialogs::open_confirm_dialog;
use crate::ui::tokens::{setting_item_row, ui_px, ui_rem};
use client_core::model::{CloudSyncPhase, DEFAULT_ZEPHYRPASS_ISSUER};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, Size, StyledExt as _, h_flex,
    setting::{SettingField, SettingGroup, SettingItem, SettingPage},
    spinner::Spinner,
    switch::Switch,
    v_flex,
};
use gpui_kit::{
    IntoElement, ParentElement as _, SharedString, Styled as _, div, prelude::FluentBuilder as _,
};
use rust_i18n::t;

impl AppSettingsView {
    // Builds the global ZephyrPass account & cross-device cloud-sync `SettingPage`.
    pub(super) fn build_zephyrpass_page(&self) -> SettingPage {
        let store = self.store.clone();
        SettingPage::new(t!("app.onboarding.zephyrpass_brand").to_string())
            .icon(IconName::CircleUser)
            .default_open(true)
            .resettable(false)
            .group(
                SettingGroup::new()
                    .title(t!("app.personal_settings.group_zephyrpass_account").to_string())
                    .item(
                        SettingItem::render({
                            let store = store.clone();
                            move |options, _, cx| {
                                let state = store.read(cx);
                                let size = options.size();
                                if let Some(issuer) =
                                    state.pending_zephyrpass_login_issuer().map(str::to_owned)
                                {
                                    let store_cancel = store.clone();
                                    return h_flex()
                                        .w_full()
                                        .items_center()
                                        .justify_between()
                                        .gap_4()
                                        .child(
                                            h_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .items_center()
                                                .gap_2()
                                                .child(
                                                    Spinner::new().small().color(cx.theme().primary),
                                                )
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .text_sm()
                                                        .child(t!(
                                                            "app.onboarding.zephyrpass_waiting_browser"
                                                        )),
                                                ),
                                        )
                                        .child(hover_labeled_button(
                                            "app-zp-cancel-login",
                                            HoverButtonKind::Outline,
                                            IconName::X,
                                            t!("app.common.cancel"),
                                            size,
                                            false,
                                            move |btn| {
                                                btn.on_click(move |_, _, cx| {
                                                    let iss = issuer.clone();
                                                    with_store(&store_cancel, cx, |s, cx| {
                                                        s.cancel_zephyrpass_login(&iss, cx);
                                                    });
                                                })
                                            },
                                        ))
                                        .into_any_element();
                                }

                                let Some(sess) = state.primary_zephyrpass_session().cloned() else {
                                    let store_login = store.clone();
                                    return setting_item_row(
                                        t!("app.onboarding.zephyrpass_brand"),
                                        Some(t!("app.rail.zephyrpass_not_signed_in").into()),
                                        false,
                                        hover_labeled_button(
                                            "app-zp-sign-in",
                                            HoverButtonKind::Primary,
                                            IconName::KeyRound,
                                            t!("app.onboarding.sign_in_with_zephyrpass"),
                                            size,
                                            false,
                                            move |btn| {
                                                btn.on_click(move |_, window, cx| {
                                                    with_store(&store_login, cx, |s, cx| {
                                                        s.start_zephyrpass_login(
                                                            DEFAULT_ZEPHYRPASS_ISSUER.to_owned(),
                                                            window,
                                                            cx,
                                                        );
                                                    });
                                                })
                                            },
                                        ),
                                        cx,
                                    )
                                    .into_any_element();
                                };

                                let avatar_image = state
                                    .zephyrpass_avatar_source(sess.profile.avatar_url.as_deref());
                                let issuer_key =
                                    sess.issuer.trim().trim_end_matches('/').to_owned();
                                let logging_out =
                                    state.is_pending(&PendingOp::ZephyrPassLogout(issuer_key));
                                let missing_services = !sess.has_services_scope;
                                let issuer_manage = sess.issuer.clone();
                                let issuer_logout = sess.issuer.clone();
                                let issuer_reauth = sess.issuer.clone();
                                let store_manage = store.clone();
                                let store_logout = store.clone();
                                let store_reauth = store.clone();

                                v_flex()
                                    .w_full()
                                    .gap_3()
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .justify_between()
                                            .gap_4()
                                            .child(
                                                h_flex()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .items_center()
                                                    .gap_3()
                                                    .child(user_avatar(
                                                        &sess.profile.nickname,
                                                        avatar_image,
                                                        Size::Size(ui_px(44., cx)),
                                                        cx,
                                                    ))
                                                    .child(
                                                        v_flex()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .gap_0p5()
                                                            .child(
                                                                div()
                                                                    .min_w_0()
                                                                    .line_height(ui_rem(20.))
                                                                    .truncate()
                                                                    .text_sm()
                                                                    .font_semibold()
                                                                    .child(sess.profile.nickname),
                                                            )
                                                            .child(
                                                                div()
                                                                    .min_w_0()
                                                                    .line_height(ui_rem(16.))
                                                                    .truncate()
                                                                    .text_xs()
                                                                    .text_color(
                                                                        cx.theme().muted_foreground,
                                                                    )
                                                                    .child(format!(
                                                                        "@{}",
                                                                        sess.profile.username
                                                                    )),
                                                            ),
                                                    ),
                                            )
                                            .child(
                                                h_flex()
                                                    .flex_shrink_0()
                                                    .items_center()
                                                    .gap_2()
                                                    .child(hover_labeled_button(
                                                        "app-zp-manage",
                                                        HoverButtonKind::Outline,
                                                        IconName::Globe,
                                                        t!(
                                                            "app.account_settings.manage_on_zephyrpass"
                                                        ),
                                                        size,
                                                        false,
                                                        move |btn| {
                                                            btn.on_click(move |_, window, cx| {
                                                                let target = issuer_manage.clone();
                                                                with_store(
                                                                    &store_manage,
                                                                    cx,
                                                                    |s, cx| {
                                                                        s.open_external_url(
                                                                            &target, window, cx,
                                                                        );
                                                                    },
                                                                );
                                                            })
                                                        },
                                                    ))
                                                    .child(hover_labeled_button(
                                                        "app-zp-sign-out",
                                                        HoverButtonKind::DangerOutline,
                                                        IconName::LogOut,
                                                        t!(
                                                            "app.account_settings.sign_out_zephyrpass"
                                                        ),
                                                        size,
                                                        logging_out,
                                                        move |btn| {
                                                            btn.on_click(move |_, window, cx| {
                                                                let iss = issuer_logout.clone();
                                                                with_store(
                                                                    &store_logout,
                                                                    cx,
                                                                    |s, cx| {
                                                                        s.logout_zephyrpass(
                                                                            iss, window, cx,
                                                                        );
                                                                    },
                                                                );
                                                            })
                                                        },
                                                    )),
                                            ),
                                    )
                                    .when(missing_services, |col| {
                                        col.child(inline_notice(
                                            IconName::TriangleAlert,
                                            cx.theme().warning,
                                            t!("app.error.zephyrpass_insufficient_scope"),
                                        ))
                                        .child(
                                            h_flex().justify_end().child(hover_labeled_button(
                                                "app-zp-reauth-services",
                                                HoverButtonKind::Primary,
                                                IconName::KeyRound,
                                                t!("app.onboarding.zephyrpass_reauthorize"),
                                                size,
                                                false,
                                                move |btn| {
                                                    btn.on_click(move |_, window, cx| {
                                                        let iss = issuer_reauth.clone();
                                                        with_store(&store_reauth, cx, |s, cx| {
                                                            s.start_zephyrpass_login(
                                                                iss, window, cx,
                                                            );
                                                        });
                                                    })
                                                },
                                            )),
                                        )
                                    })
                                    .into_any_element()
                            }
                        })
                        .id("app-zephyrpass-account")
                        .keywords([
                            "ZephyrPass".to_string(),
                            t!("app.personal_settings.group_zephyrpass_account").to_string(),
                        ]),
                    ),
            )
            .group(
                SettingGroup::new()
                    .title(t!("app.personal_settings.group_cloud_sync").to_string())
                    .item(
                        SettingItem::render({
                            let store = store.clone();
                            let title = t!("app.personal_settings.zp_cloud_sync_enabled").to_string();
                            move |_, _, cx| {
                                let state = store.read(cx);
                                let signed_in = state.primary_zephyrpass_session().is_some();
                                let login_busy =
                                    state.pending_zephyrpass_login_issuer().is_some();
                                let checked = state.cloud_sync().enabled;
                                let store = store.clone();
                                setting_item_row(
                                    title.clone(),
                                    None,
                                    false,
                                    Switch::new("app-zp-cloud-sync-sw")
                                        .checked(checked)
                                        .disabled(!signed_in || login_busy)
                                        .on_change(move |val, window, cx| {
                                            let val = *val;
                                            with_store(&store, cx, |s, cx| {
                                                s.set_cloud_sync_enabled(val, window, cx);
                                            });
                                        }),
                                    cx,
                                )
                            }
                        })
                        .id("app-zp-cloud-sync-enabled")
                        .keywords([
                            "sync".to_string(),
                            "cloud".to_string(),
                            t!("app.personal_settings.zp_cloud_sync_enabled").to_string(),
                        ]),
                    )
                    .item(
                        SettingItem::render({
                            let store = store.clone();
                            let title = t!("app.personal_settings.zp_sync_settings").to_string();
                            move |_, _, cx| {
                                let state = store.read(cx);
                                let signed_in = state.primary_zephyrpass_session().is_some();
                                let prefs = state.cloud_sync();
                                let checked = prefs.sync_settings;
                                let disabled = !signed_in || !prefs.enabled;
                                let store = store.clone();
                                setting_item_row(
                                    title.clone(),
                                    None,
                                    false,
                                    Switch::new("app-zp-sync-settings-sw")
                                        .checked(checked)
                                        .disabled(disabled)
                                        .on_change(move |val, window, cx| {
                                            let val = *val;
                                            with_store(&store, cx, |s, cx| {
                                                s.set_cloud_sync_settings(val, window, cx);
                                            });
                                        }),
                                    cx,
                                )
                            }
                        })
                        .id("app-zp-sync-settings")
                        .keywords([
                            "sync".to_string(),
                            "settings".to_string(),
                            t!("app.personal_settings.zp_sync_settings").to_string(),
                        ]),
                    )
                    .item(
                        SettingItem::render({
                            let store = store.clone();
                            let title = t!("app.personal_settings.zp_sync_servers").to_string();
                            move |_, _, cx| {
                                let state = store.read(cx);
                                let signed_in = state.primary_zephyrpass_session().is_some();
                                let prefs = state.cloud_sync();
                                let checked = prefs.sync_servers;
                                let disabled = !signed_in || !prefs.enabled;
                                let store = store.clone();
                                setting_item_row(
                                    title.clone(),
                                    None,
                                    false,
                                    Switch::new("app-zp-sync-servers-sw")
                                        .checked(checked)
                                        .disabled(disabled)
                                        .on_change(move |val, window, cx| {
                                            let val = *val;
                                            with_store(&store, cx, |s, cx| {
                                                s.set_cloud_sync_servers(val, window, cx);
                                            });
                                        }),
                                    cx,
                                )
                            }
                        })
                        .id("app-zp-sync-servers")
                        .keywords([
                            "sync".to_string(),
                            "servers".to_string(),
                            t!("app.personal_settings.zp_sync_servers").to_string(),
                        ]),
                    )
                    .item(
                        SettingItem::render({
                            let store = store.clone();
                            let title = t!("app.personal_settings.zp_sync_status").to_string();
                            move |options, _, cx| {
                                let state = store.read(cx);
                                let size = options.size();
                                let primary = state.primary_zephyrpass_session();
                                let signed_in = primary.is_some();
                                let has_sync_scope = primary.is_some_and(|s| s.has_sync_scope);
                                let prefs = state.cloud_sync();
                                let status = state.cloud_sync_status();
                                let syncing = state.is_pending(&PendingOp::CloudSyncNow)
                                    || status.phase == CloudSyncPhase::Syncing;
                                let clearing = state.is_pending(&PendingOp::ClearCloudSyncData);
                                let login_busy =
                                    state.pending_zephyrpass_login_issuer().is_some();

                                let needs_scope = signed_in
                                    && (status.phase == CloudSyncPhase::ScopeRequired
                                        || (prefs.enabled && !has_sync_scope));

                                let status_desc: SharedString = if !signed_in {
                                    t!("app.rail.zephyrpass_not_signed_in").into()
                                } else if syncing {
                                    t!("app.personal_settings.zp_sync_status_syncing").into()
                                } else if needs_scope {
                                    t!("app.personal_settings.zp_sync_status_scope_required").into()
                                } else {
                                    match &status.phase {
                                        CloudSyncPhase::SchemaTooNew => {
                                            t!("app.error.zephyrpass_sync_schema_too_new").into()
                                        }
                                        CloudSyncPhase::Error(detail) => detail.clone().into(),
                                        CloudSyncPhase::Synced | CloudSyncPhase::Idle => {
                                            if let Some(ms) = status.last_synced_at_ms {
                                                t!(
                                                    "app.personal_settings.zp_sync_last_synced",
                                                    time = format_local_sync_time(ms)
                                                )
                                                .to_string()
                                                .into()
                                            } else {
                                                t!("app.personal_settings.zp_sync_status_never")
                                                    .into()
                                            }
                                        }
                                        CloudSyncPhase::Syncing
                                        | CloudSyncPhase::ScopeRequired => {
                                            t!("app.personal_settings.zp_sync_status_syncing")
                                                .into()
                                        }
                                    }
                                };

                                let control = if needs_scope {
                                    let store = store.clone();
                                    hover_labeled_button(
                                        "app-zp-authorize-sync",
                                        HoverButtonKind::Primary,
                                        IconName::KeyRound,
                                        t!("app.personal_settings.zp_authorize_sync"),
                                        size,
                                        false,
                                        move |btn| {
                                            btn.on_click(move |_, window, cx| {
                                                with_store(&store, cx, |s, cx| {
                                                    s.authorize_zephyrpass_sync(true, window, cx);
                                                });
                                            })
                                        },
                                    )
                                    .disabled(login_busy)
                                } else {
                                    let store = store.clone();
                                    hover_labeled_button(
                                        "app-zp-sync-now",
                                        HoverButtonKind::Outline,
                                        IconName::RefreshCw,
                                        t!("app.personal_settings.zp_sync_now"),
                                        size,
                                        syncing,
                                        move |btn| {
                                            btn.on_click(move |_, window, cx| {
                                                with_store(&store, cx, |s, cx| {
                                                    s.sync_cloud_now(true, window, cx);
                                                });
                                            })
                                        },
                                    )
                                    .disabled(
                                        !signed_in
                                            || !prefs.enabled
                                            || !has_sync_scope
                                            || clearing
                                            || login_busy,
                                    )
                                };

                                setting_item_row(title.clone(), Some(status_desc), false, control, cx)
                            }
                        })
                        .id("app-zp-sync-status")
                        .keywords([
                            "sync".to_string(),
                            t!("app.personal_settings.zp_sync_now").to_string(),
                        ]),
                    )
                    .item(
                        SettingItem::new(
                            t!("app.personal_settings.zp_clear_cloud_data").to_string(),
                            SettingField::render({
                                let store = store.clone();
                                move |options, _, cx| {
                                    let state = store.read(cx);
                                    let primary = state.primary_zephyrpass_session();
                                    let can_clear = primary.is_some_and(|s| s.has_sync_scope);
                                    let syncing = state.is_pending(&PendingOp::CloudSyncNow)
                                        || state.cloud_sync_status().phase
                                            == CloudSyncPhase::Syncing;
                                    let clearing =
                                        state.is_pending(&PendingOp::ClearCloudSyncData);
                                    let store = store.clone();
                                    hover_labeled_button(
                                        "app-zp-clear-cloud",
                                        HoverButtonKind::DangerOutline,
                                        IconName::Trash,
                                        t!("app.personal_settings.zp_clear_cloud_action"),
                                        options.size(),
                                        clearing,
                                        move |btn| {
                                            btn.on_click(move |_, window, cx| {
                                                let store_confirm = store.clone();
                                                open_confirm_dialog(
                                                    store.clone(),
                                                    PendingOp::ClearCloudSyncData,
                                                    "confirm-clear-cloud-sync",
                                                    t!("app.confirm.clear_cloud_sync_title"),
                                                    None,
                                                    t!("app.confirm.clear_cloud_sync_desc"),
                                                    t!("app.personal_settings.zp_clear_cloud_action"),
                                                    move |window, cx| {
                                                        with_store(&store_confirm, cx, |s, cx| {
                                                            s.clear_cloud_sync_data(
                                                                true, window, cx,
                                                            );
                                                        });
                                                    },
                                                    window,
                                                    cx,
                                                );
                                            })
                                        },
                                    )
                                    .disabled(!can_clear || syncing)
                                }
                            }),
                        )
                        .id("app-zp-clear-cloud-data")
                        .keywords([
                            "sync".to_string(),
                            "clear".to_string(),
                            t!("app.personal_settings.zp_clear_cloud_data").to_string(),
                        ]),
                    ),
            )
    }
}

// Formats a Unix millisecond timestamp into a compact local `YYYY-MM-DD HH:MM:SS` string.
fn format_local_sync_time(unix_ms: i64) -> String {
    let Ok(ts) = jiff::Timestamp::from_millisecond(unix_ms) else {
        return String::new();
    };
    let z = jiff::ZonedDateTime::new(ts, jiff::tz::TimeZone::system());
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        z.year(),
        z.month(),
        z.day(),
        z.hour(),
        z.minute(),
        z.second()
    )
}
