//! Local voice recording quality, pre-record buffer, output directory, and quota settings page.

use super::AppSettingsView;
use crate::app::{AppStore, PendingOp, with_store};
use crate::logging;
use crate::ui::components::{HoverButtonKind, hover_labeled_button, setting_dropdown_button};
use crate::ui::dialogs::open_confirm_dialog;
use crate::ui::tokens::setting_item_row;
use client_core::model::{
    PRE_RECORD_SECS_OPTIONS, RECORDING_BITRATE_OPTIONS_KBPS, RECORDING_DURATION_OPTIONS_SECS,
    RECORDING_STORAGE_OPTIONS_MB, RecordingSettings,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    h_flex,
    setting::{SettingGroup, SettingItem, SettingPage},
    switch::Switch,
};
use gpui_kit::{Entity, ParentElement as _, SharedString, Styled as _};
use rust_i18n::t;

impl AppSettingsView {
    // Builds the client-local Voice Recording `SettingPage` with Opus encoding parameters,
    // rolling pre-record settings, save directory picker, and bounded folder disk quota controls.
    pub(super) fn build_recording_page(&self) -> SettingPage {
        let store = self.store.clone();
        let defaults = RecordingSettings::default();

        fn format_duration_option(secs: u32) -> SharedString {
            if secs >= 3_600 && secs.is_multiple_of(3_600) {
                let hours = secs / 3_600;
                if hours == 1 {
                    t!("app.personal_settings.rec_duration_hour_one").into()
                } else {
                    t!("app.personal_settings.rec_duration_hours", hours = hours)
                        .to_string()
                        .into()
                }
            } else if secs >= 60 && secs.is_multiple_of(60) {
                let mins = secs / 60;
                if mins == 1 {
                    t!("app.personal_settings.rec_duration_min_one").into()
                } else {
                    t!("app.personal_settings.rec_duration_mins", mins = mins)
                        .to_string()
                        .into()
                }
            } else {
                t!("app.personal_settings.rec_duration_secs", secs = secs)
                    .to_string()
                    .into()
            }
        }

        fn format_bitrate_option(kbps: u16) -> SharedString {
            let mb_per_hour = (f64::from(kbps) * 3600.0 / 8.0 / 1024.0).round() as u32;
            format!("{kbps} kbps (~{mb_per_hour} MB/h)").into()
        }

        fn format_storage_option(mb: u64) -> SharedString {
            if mb >= 1_024 && mb.is_multiple_of(1_024) {
                format!("{} GB", mb / 1_024).into()
            } else {
                format!("{mb} MB").into()
            }
        }

        #[allow(clippy::too_many_arguments)]
        fn recording_switch_item(
            store: &Entity<AppStore>,
            item_id: &'static str,
            switch_id: &'static str,
            title: SharedString,
            desc: SharedString,
            default_val: bool,
            get: fn(&RecordingSettings) -> bool,
            set: fn(&mut RecordingSettings, bool),
        ) -> SettingItem {
            SettingItem::render({
                let store = store.clone();
                let title = title.clone();
                let desc = desc.clone();
                move |_, _, cx| {
                    let checked = get(store.read(cx).recording_settings());
                    let store = store.clone();
                    setting_item_row(
                        title.clone(),
                        Some(desc.clone()),
                        false,
                        Switch::new(switch_id)
                            .checked(checked)
                            .on_change(move |val, _, cx| {
                                let val = *val;
                                with_store(&store, cx, |s, cx| {
                                    s.update_recording_settings(|r| set(r, val), cx);
                                });
                            }),
                        cx,
                    )
                }
            })
            .on_reset(
                {
                    let store = store.clone();
                    move |cx| get(store.read(cx).recording_settings()) != default_val
                },
                {
                    let store = store.clone();
                    move |_, cx| {
                        with_store(&store, cx, |s, cx| {
                            s.update_recording_settings(|r| set(r, default_val), cx);
                        });
                    }
                },
            )
            .id(item_id)
            .keywords([title.to_string(), desc.to_string()])
        }

        #[allow(clippy::too_many_arguments)]
        fn recording_dropdown_item<T>(
            store: &Entity<AppStore>,
            item_id: &'static str,
            btn_id: &'static str,
            title: SharedString,
            desc: SharedString,
            extra_keyword: Option<&'static str>,
            presets: &[T],
            default_val: T,
            format_label: fn(T) -> SharedString,
            get: fn(&RecordingSettings) -> T,
            set: fn(&mut RecordingSettings, T),
        ) -> SettingItem
        where
            T: Copy + Eq + std::fmt::Display + std::str::FromStr + 'static,
        {
            let preset_options: Vec<(SharedString, SharedString)> = presets
                .iter()
                .map(|&v| (SharedString::from(v.to_string()), format_label(v)))
                .collect();
            let mut keywords = vec![title.to_string(), desc.to_string()];
            if let Some(extra) = extra_keyword {
                keywords.push(extra.to_owned());
            }
            SettingItem::render({
                let store = store.clone();
                let title = title.clone();
                let desc = desc.clone();
                move |options, _, cx| {
                    let current_val = get(store.read(cx).recording_settings());
                    let current: SharedString = current_val.to_string().into();
                    let mut opts = preset_options.clone();
                    if !opts.iter().any(|(val, _)| val == &current) {
                        opts.insert(0, (current.clone(), format_label(current_val)));
                    }
                    let store = store.clone();
                    setting_item_row(
                        title.clone(),
                        Some(desc.clone()),
                        false,
                        setting_dropdown_button(
                            btn_id,
                            title.clone(),
                            opts,
                            current,
                            options.size(),
                            move |val, cx| {
                                if let Ok(parsed) = val.parse::<T>() {
                                    with_store(&store, cx, |s, cx| {
                                        s.update_recording_settings(|r| set(r, parsed), cx);
                                    });
                                }
                            },
                        ),
                        cx,
                    )
                }
            })
            .on_reset(
                {
                    let store = store.clone();
                    move |cx| get(store.read(cx).recording_settings()) != default_val
                },
                {
                    let store = store.clone();
                    move |_, cx| {
                        with_store(&store, cx, |s, cx| {
                            s.update_recording_settings(|r| set(r, default_val), cx);
                        });
                    }
                },
            )
            .id(item_id)
            .keywords(keywords)
        }

        SettingPage::new(t!("app.personal_settings.tab_recording").to_string())
            .icon(IconName::CircleDot)
            .default_open(true)
            .group(
                SettingGroup::new()
                    .title(t!("app.personal_settings.group_recording_params").to_string())
                    .item(recording_switch_item(
                        &store,
                        "rec-pre-record-enabled",
                        "rec-pre-record-sw",
                        t!("app.personal_settings.rec_pre_record_label").into(),
                        t!("app.personal_settings.rec_pre_record_desc").into(),
                        defaults.pre_record_enabled,
                        |r| r.pre_record_enabled,
                        |r, v| r.pre_record_enabled = v,
                    ))
                    .item(recording_dropdown_item(
                        &store,
                        "rec-pre-record-secs",
                        "rec-pre-record-secs-btn",
                        t!("app.personal_settings.rec_pre_record_secs_label").into(),
                        t!("app.personal_settings.rec_pre_record_secs_desc").into(),
                        None,
                        &PRE_RECORD_SECS_OPTIONS,
                        defaults.pre_record_secs,
                        format_duration_option,
                        |r| r.pre_record_secs,
                        |r, v| r.pre_record_secs = v,
                    ))
                    .item(recording_dropdown_item(
                        &store,
                        "rec-bitrate",
                        "rec-bitrate-btn",
                        t!("app.personal_settings.rec_bitrate_label").into(),
                        t!("app.personal_settings.rec_bitrate_desc").into(),
                        Some("Opus"),
                        &RECORDING_BITRATE_OPTIONS_KBPS,
                        defaults.bitrate_kbps,
                        format_bitrate_option,
                        |r| r.bitrate_kbps,
                        |r, v| r.bitrate_kbps = v,
                    ))
                    .item(recording_dropdown_item(
                        &store,
                        "rec-max-duration",
                        "rec-max-duration-btn",
                        t!("app.personal_settings.rec_max_duration_label").into(),
                        t!("app.personal_settings.rec_max_duration_desc").into(),
                        None,
                        &RECORDING_DURATION_OPTIONS_SECS,
                        defaults.max_duration_secs,
                        format_duration_option,
                        |r| r.max_duration_secs,
                        |r, v| r.max_duration_secs = v,
                    ))
                    .item(recording_switch_item(
                        &store,
                        "rec-include-desktop",
                        "rec-include-desktop-sw",
                        t!("app.personal_settings.rec_include_desktop_label").into(),
                        t!("app.personal_settings.rec_include_desktop_desc").into(),
                        defaults.include_desktop_audio,
                        |r| r.include_desktop_audio,
                        |r, v| r.include_desktop_audio = v,
                    )),
            )
            .group(
                SettingGroup::new()
                    .title(t!("app.personal_settings.group_recording_storage").to_string())
                    .item({
                        let title: SharedString =
                            t!("app.personal_settings.rec_save_dir_label").into();
                        let choose_label: SharedString =
                            t!("app.personal_settings.rec_choose_folder").into();
                        let open_label: SharedString =
                            t!("app.personal_settings.rec_open_folder").into();
                        SettingItem::render({
                            let store = store.clone();
                            let title = title.clone();
                            let choose_label = choose_label.clone();
                            let open_label = open_label.clone();
                            move |options, _, cx| {
                                let effective_path: SharedString = store
                                    .read(cx)
                                    .effective_recordings_dir()
                                    .to_owned()
                                    .into();
                                let pick_store = store.clone();
                                let open_store = store.clone();
                                setting_item_row(
                                    title.clone(),
                                    Some(effective_path),
                                    true,
                                    h_flex()
                                        .flex_shrink_0()
                                        .items_center()
                                        .gap_2()
                                        .child(hover_labeled_button(
                                            "rec-choose-folder",
                                            HoverButtonKind::Outline,
                                            IconName::FolderOpen,
                                            choose_label.clone(),
                                            options.size(),
                                            false,
                                            move |btn| {
                                                btn.on_click(move |_, window, cx| {
                                                    with_store(&pick_store, cx, |s, cx| {
                                                        s.pick_recordings_folder(window, cx);
                                                    });
                                                })
                                            },
                                        ))
                                        .child(hover_labeled_button(
                                            "rec-open-folder",
                                            HoverButtonKind::Outline,
                                            IconName::Folder,
                                            open_label.clone(),
                                            options.size(),
                                            false,
                                            move |btn| {
                                                btn.on_click(move |_, window, cx| {
                                                    with_store(&open_store, cx, |s, cx| {
                                                        s.open_recordings_folder(window, cx);
                                                    });
                                                })
                                            },
                                        )),
                                    cx,
                                )
                            }
                        })
                        .on_reset(
                            {
                                let store = store.clone();
                                move |cx| store.read(cx).recording_settings().save_dir.is_some()
                            },
                            {
                                let store = store.clone();
                                move |_, cx| {
                                    with_store(&store, cx, |s, cx| s.reset_recordings_folder(cx));
                                }
                            },
                        )
                        .id("rec-save-dir")
                        .keywords([title.to_string(), choose_label.to_string()])
                    })
                    .item(recording_dropdown_item(
                        &store,
                        "rec-max-storage",
                        "rec-max-storage-btn",
                        t!("app.personal_settings.rec_max_storage_label").into(),
                        t!("app.personal_settings.rec_max_storage_desc").into(),
                        None,
                        &RECORDING_STORAGE_OPTIONS_MB,
                        defaults.max_storage_mb,
                        format_storage_option,
                        |r| r.max_storage_mb,
                        |r, v| r.max_storage_mb = v,
                    ))
                    .item({
                        let title: SharedString =
                            t!("app.personal_settings.rec_files_label").into();
                        let clear_label: SharedString =
                            t!("app.personal_settings.rec_clear_btn").into();
                        SettingItem::render({
                            let store = store.clone();
                            let title = title.clone();
                            let clear_label = clear_label.clone();
                            move |options, _, cx| {
                                let (stats, clearing) = {
                                    let s = store.read(cx);
                                    (
                                        s.recording_storage_stats(),
                                        s.is_pending(&PendingOp::ClearRecordings),
                                    )
                                };
                                let summary: SharedString = if stats.file_count == 0 {
                                    t!("app.personal_settings.rec_files_empty").into()
                                } else if stats.file_count == 1 {
                                    t!(
                                        "app.personal_settings.rec_files_summary_one",
                                        size = logging::format_bytes(stats.total_bytes)
                                    )
                                    .to_string()
                                    .into()
                                } else {
                                    t!(
                                        "app.personal_settings.rec_files_summary",
                                        count = stats.file_count,
                                        size = logging::format_bytes(stats.total_bytes)
                                    )
                                    .to_string()
                                    .into()
                                };
                                let no_files = stats.file_count == 0 && stats.total_bytes == 0;
                                let clear_store = store.clone();
                                let clear_summary = summary.clone();
                                setting_item_row(
                                    title.clone(),
                                    Some(summary),
                                    false,
                                    hover_labeled_button(
                                        "rec-clear-files",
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
                                                    PendingOp::ClearRecordings,
                                                    "clear-recordings",
                                                    t!(
                                                        "app.personal_settings.rec_clear_confirm_title"
                                                    ),
                                                    Some(clear_summary.clone()),
                                                    t!(
                                                        "app.personal_settings.rec_clear_confirm_desc"
                                                    ),
                                                    t!(
                                                        "app.personal_settings.rec_clear_confirm_action"
                                                    ),
                                                    move |window, cx| {
                                                        with_store(&confirm_store, cx, |s, cx| {
                                                            s.clear_recordings(window, cx);
                                                        });
                                                    },
                                                    window,
                                                    cx,
                                                );
                                            })
                                        },
                                    )
                                    .disabled(no_files),
                                    cx,
                                )
                            }
                        })
                        .id("rec-files-manage")
                        .keywords([title.to_string(), clear_label.to_string()])
                    }),
            )
    }
}
