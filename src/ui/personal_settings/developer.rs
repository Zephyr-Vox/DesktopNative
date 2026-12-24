//! Diagnostic logging level, log bundle export, and cleanup settings page.

use super::AppSettingsView;
use crate::app::{PendingOp, with_store};
use crate::logging;
use crate::ui::components::{HoverButtonKind, hover_labeled_button};
use crate::ui::dialogs::open_confirm_dialog;
use crate::ui::tokens::setting_item_row;
use client_core::model::{DEFAULT_HIDE_STARTUP_CONSOLE, LogLevelPreference};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    h_flex,
    setting::{SettingGroup, SettingItem, SettingPage},
    switch::Switch,
};
use gpui_kit::{ParentElement as _, SharedString, Styled as _};
use rust_i18n::t;

impl AppSettingsView {
    // Builds the client-local Developer & Debug `SettingPage` with log level, export, and cleanup.
    pub(super) fn build_developer_page(&self) -> SettingPage {
        let store = self.store.clone();
        SettingPage::new(t!("app.personal_settings.tab_developer").to_string())
            .icon(IconName::Bug)
            .group(
                SettingGroup::new()
                    .title(t!("app.personal_settings.group_diagnostics").to_string())
                .item({
                    let title: SharedString = t!("app.personal_settings.debug_log_label").into();
                    let base_desc: SharedString = t!("app.personal_settings.debug_log_desc").into();
                    let env_override_note: SharedString =
                        t!("app.personal_settings.debug_log_env_override").into();
                    SettingItem::render({
                        let store = store.clone();
                        let title = title.clone();
                        let base_desc = base_desc.clone();
                        let env_override_note = env_override_note.clone();
                        move |_, _, cx| {
                            let checked = store.read(cx).log_level().is_debug();
                            let desc: SharedString = if logging::is_env_override_active() {
                                format!("{base_desc}\n{env_override_note}").into()
                            } else {
                                base_desc.clone()
                            };
                            let store = store.clone();
                            setting_item_row(
                                title.clone(),
                                Some(desc),
                                false,
                                Switch::new("diagnostics-debug-log-sw")
                                    .checked(checked)
                                    .on_change(move |val, _, cx| {
                                        let level = if *val {
                                            LogLevelPreference::Debug
                                        } else {
                                            LogLevelPreference::Info
                                        };
                                        with_store(&store, cx, |s, cx| {
                                            s.set_log_level(level, cx);
                                        });
                                    }),
                                cx,
                            )
                        }
                    })
                    .on_reset(
                        {
                            let store = store.clone();
                            move |cx| store.read(cx).log_level() != LogLevelPreference::Info
                        },
                        {
                            let store = store.clone();
                            move |_, cx| {
                                with_store(&store, cx, |s, cx| {
                                    s.set_log_level(LogLevelPreference::Info, cx);
                                });
                            }
                        },
                    )
                    .id("diagnostics-debug-log")
                    .keywords([
                        title.to_string(),
                        base_desc.to_string(),
                        "log".to_string(),
                        "debug".to_string(),
                    ])
                })
                .item({
                    let title: SharedString =
                        t!("app.personal_settings.hide_startup_console_label").into();
                    let desc: SharedString =
                        t!("app.personal_settings.hide_startup_console_desc").into();
                    SettingItem::render({
                        let store = store.clone();
                        let title = title.clone();
                        let desc = desc.clone();
                        move |_, _, cx| {
                            let checked = store.read(cx).hide_startup_console();
                            let store = store.clone();
                            setting_item_row(
                                title.clone(),
                                Some(desc.clone()),
                                false,
                                Switch::new("diagnostics-hide-startup-console-sw")
                                    .checked(checked)
                                    .on_change(move |val, _, cx| {
                                        let val = *val;
                                        with_store(&store, cx, |s, cx| {
                                            s.set_hide_startup_console(val, cx);
                                        });
                                    }),
                                cx,
                            )
                        }
                    })
                    .on_reset(
                        {
                            let store = store.clone();
                            move |cx| {
                                store.read(cx).hide_startup_console()
                                    != DEFAULT_HIDE_STARTUP_CONSOLE
                            }
                        },
                        {
                            let store = store.clone();
                            move |_, cx| {
                                with_store(&store, cx, |s, cx| {
                                    s.set_hide_startup_console(DEFAULT_HIDE_STARTUP_CONSOLE, cx);
                                });
                            }
                        },
                    )
                    .id("diagnostics-hide-startup-console")
                    .keywords([
                        title.to_string(),
                        desc.to_string(),
                        "console".to_string(),
                        "terminal".to_string(),
                    ])
                })
                .item({
                    let title: SharedString = t!("app.personal_settings.log_files_label").into();
                    let open_label: SharedString = t!("app.personal_settings.open_logs_dir").into();
                    let export_label: SharedString = t!("app.personal_settings.export_logs").into();
                    let clear_label: SharedString = t!("app.personal_settings.clear_logs").into();
                    SettingItem::render({
                        let title = title.clone();
                        let open_label = open_label.clone();
                        let export_label = export_label.clone();
                        let clear_label = clear_label.clone();
                        move |options, _, cx| {
                            let (stats, exporting, clearing) = {
                                let s = store.read(cx);
                                (
                                    s.log_storage_stats(),
                                    s.is_pending(&PendingOp::ExportLogs),
                                    s.is_pending(&PendingOp::ClearLogs),
                                )
                            };
                            let summary: SharedString = if stats.file_count == 0 {
                                t!("app.personal_settings.log_files_empty").into()
                            } else {
                                t!(
                                    "app.personal_settings.log_files_summary",
                                    count = stats.file_count,
                                    size = logging::format_bytes(stats.total_bytes)
                                )
                                .to_string()
                                .into()
                            };
                            let no_logs = stats.file_count == 0 && stats.total_bytes == 0;
                            let open_store = store.clone();
                            let export_store = store.clone();
                            let clear_store = store.clone();
                            let clear_summary = summary.clone();
                            setting_item_row(
                                title.clone(),
                                Some(summary),
                                false,
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .flex_wrap()
                                    .child(hover_labeled_button(
                                        "diagnostics-open-logs",
                                        HoverButtonKind::Outline,
                                        IconName::Folder,
                                        open_label.clone(),
                                        options.size(),
                                        false,
                                        move |btn| {
                                            btn.on_click(move |_, window, cx| {
                                                with_store(&open_store, cx, |s, cx| {
                                                    s.open_logs_folder(window, cx);
                                                });
                                            })
                                        },
                                    ))
                                    .child(
                                        hover_labeled_button(
                                            "diagnostics-export-logs",
                                            HoverButtonKind::Outline,
                                            IconName::Download,
                                            export_label.clone(),
                                            options.size(),
                                            exporting,
                                            move |btn| {
                                                btn.on_click(move |_, window, cx| {
                                                    with_store(&export_store, cx, |s, cx| {
                                                        s.export_logs_archive(window, cx);
                                                    });
                                                })
                                            },
                                        )
                                        .disabled(clearing),
                                    )
                                    .child(
                                        hover_labeled_button(
                                            "diagnostics-clear-logs",
                                            HoverButtonKind::DangerOutline,
                                            IconName::Trash,
                                            clear_label.clone(),
                                            options.size(),
                                            clearing,
                                            move |btn| {
                                                btn.on_click(move |_, window, cx| {
                                                    let confirm_store = clear_store.clone();
                                                    open_confirm_dialog(
                                                        clear_store.clone(),
                                                        PendingOp::ClearLogs,
                                                        "clear-logs",
                                                        t!(
                                                            "app.personal_settings.clear_logs_confirm_title"
                                                        ),
                                                        Some(clear_summary.clone()),
                                                        t!(
                                                            "app.personal_settings.clear_logs_confirm_desc"
                                                        ),
                                                        t!(
                                                            "app.personal_settings.clear_logs_confirm_action"
                                                        ),
                                                        move |window, cx| {
                                                            with_store(
                                                                &confirm_store,
                                                                cx,
                                                                |s, cx| {
                                                                    s.clear_diagnostic_logs(
                                                                        window, cx,
                                                                    );
                                                                },
                                                            );
                                                        },
                                                        window,
                                                        cx,
                                                    );
                                                })
                                            },
                                        )
                                        .disabled(exporting || no_logs),
                                    ),
                                cx,
                            )
                        }
                    })
                    .id("diagnostics-log-files")
                    .keywords([
                        title.to_string(),
                        open_label.to_string(),
                        export_label.to_string(),
                        clear_label.to_string(),
                        "zip".to_string(),
                        "logs".to_string(),
                    ])
                }),
        )
    }
}
