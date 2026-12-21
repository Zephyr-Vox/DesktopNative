//! Full-screen per-server Account Settings overlay built on `gpui-kit`'s native `Settings` component.
//!
//! Each self-hosted community server owns an independent account directory, so profile
//! details, avatar uploads, password updates, and sign-out actions are scoped to the
//! currently active server rather than global client preferences.

use crate::app::{AccountSettingsTab, ActiveOverlay, AppStore, PendingOp, with_store};
use crate::i18n::AppLocale;
use crate::ui::components::{
    HoverButtonKind, accent_tag, hover_button, hover_labeled_button, secondary_tag,
    setting_dropdown_button, user_avatar,
};
use crate::ui::tokens::{
    header_bar, scaled_settings_sidebar, section_heading, setting_item_row, tabular_numerals,
    ui_px, ui_rem,
};
use client_core::model::{ActivityPrivacy, AuthSource};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, Size, StyledExt as _, WindowExt as _,
    group_box::GroupBoxVariant,
    h_flex,
    input::{Input, InputEvent, InputState},
    notification::Notification,
    progress::Progress,
    setting::{
        SelectIndex, SettingField, SettingGroup, SettingItem, SettingPage, SettingSection,
        Settings, SettingsState,
    },
    v_flex,
};
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, SharedString,
    Styled as _, Subscription, Window, div, prelude::FluentBuilder as _,
};
use rust_i18n::t;

/// Full-screen overlay view for per-server self profile and account security settings.
pub struct AccountSettingsView {
    store: Entity<AppStore>,
    settings_state: Entity<SettingsState>,
    nickname_input: Entity<InputState>,
    old_password_input: Entity<InputState>,
    new_password_input: Entity<InputState>,
    confirm_password_input: Entity<InputState>,
    synced_user_key: String,
    last_synced_tab: Option<AccountSettingsTab>,
    last_locale: AppLocale,
    _subscriptions: Vec<Subscription>,
}

impl AccountSettingsView {
    /// Creates a new [`AccountSettingsView`] backed by `gpui-kit`'s [`Settings`].
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let locale = store.read(cx).locale();
        let settings_state = cx.new(|cx| SettingsState::new(window, cx));
        let settings_sub = cx.observe(&settings_state, |_, _, cx| cx.notify());
        let store_sub = cx.observe(&store, |this, store, cx| {
            if !matches!(
                store.read(cx).active_overlay(),
                ActiveOverlay::AccountSettings(_)
            ) {
                this.last_synced_tab = None;
            }
            cx.notify();
        });

        let nickname_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("app.personal_settings.nickname_placeholder").to_string())
        });
        let old_password_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("app.personal_settings.current_password_placeholder").to_string())
                .masked(true)
        });
        let new_password_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("app.personal_settings.new_password_placeholder").to_string())
                .masked(true)
        });
        let confirm_password_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(
                    t!("app.personal_settings.confirm_new_password_placeholder").to_string(),
                )
                .masked(true)
        });

        let mut subscriptions = vec![settings_sub, store_sub];
        subscriptions.push(cx.subscribe_in(
            &nickname_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. })
                    && !this
                        .store
                        .read(cx)
                        .is_pending(&PendingOp::UpdateSelfNickname)
                {
                    this.submit_nickname(window, cx);
                }
            },
        ));
        for input in [
            &old_password_input,
            &new_password_input,
            &confirm_password_input,
        ] {
            subscriptions.push(cx.subscribe_in(
                input,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. })
                        && !this
                            .store
                            .read(cx)
                            .is_pending(&PendingOp::ChangeSelfPassword)
                        && !this.store.read(cx).is_pending(&PendingOp::Logout)
                    {
                        this.submit_password_change(window, cx);
                    }
                },
            ));
        }

        Self {
            store,
            settings_state,
            nickname_input,
            old_password_input,
            new_password_input,
            confirm_password_input,
            synced_user_key: String::new(),
            last_synced_tab: None,
            last_locale: locale,
            _subscriptions: subscriptions,
        }
    }

    // Dispatches a nickname update from either the Save button or pressing Enter.
    fn submit_nickname(&self, window: &mut Window, cx: &mut Context<Self>) {
        let nick = self.nickname_input.read(cx).value();
        let store = self.store.clone();
        with_store(&store, cx, |s, cx| {
            s.update_self_nickname(&nick, window, cx);
        });
    }

    // Validates and dispatches a self password update from either the Submit button or pressing Enter.
    fn submit_password_change(&self, window: &mut Window, cx: &mut Context<Self>) {
        submit_account_password_change(
            &self.store,
            &self.old_password_input,
            &self.new_password_input,
            &self.confirm_password_input,
            window,
            cx,
        );
    }

    // Updates account form placeholders when the active UI locale changes.
    fn sync_localized_placeholders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let locale = self.store.read(cx).locale();
        if locale == self.last_locale {
            return;
        }
        self.last_locale = locale;
        self.nickname_input.update(cx, |input, cx| {
            input.set_placeholder(
                t!("app.personal_settings.nickname_placeholder").to_string(),
                window,
                cx,
            );
        });
        self.old_password_input.update(cx, |input, cx| {
            input.set_placeholder(
                t!("app.personal_settings.current_password_placeholder").to_string(),
                window,
                cx,
            );
        });
        self.new_password_input.update(cx, |input, cx| {
            input.set_placeholder(
                t!("app.personal_settings.new_password_placeholder").to_string(),
                window,
                cx,
            );
        });
        self.confirm_password_input.update(cx, |input, cx| {
            input.set_placeholder(
                t!("app.personal_settings.confirm_new_password_placeholder").to_string(),
                window,
                cx,
            );
        });
    }

    // Refreshes the nickname input and clears sensitive password fields when switching server or persona.
    fn sync_profile_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store_ref = self.store.read(cx);
        let server_id = store_ref.active_server_id().to_string();
        let key = store_ref
            .snapshot()
            .map(|snap| {
                format!(
                    "{server_id}:{}:{}",
                    snap.self_state.id, snap.self_state.nickname
                )
            })
            .unwrap_or_default();
        if key != self.synced_user_key {
            self.synced_user_key = key;
            self.old_password_input
                .update(cx, |input, cx| input.set_value(String::new(), window, cx));
            self.new_password_input
                .update(cx, |input, cx| input.set_value(String::new(), window, cx));
            self.confirm_password_input
                .update(cx, |input, cx| input.set_value(String::new(), window, cx));
            if let Some(nick) = self
                .store
                .read(cx)
                .snapshot()
                .map(|snap| snap.self_state.nickname.clone())
            {
                self.nickname_input
                    .update(cx, |input, cx| input.set_value(nick, window, cx));
            }
        }
    }

    // Synchronizes externally requested overlay tab selection with `SettingsState`.
    fn sync_selected_page(&mut self, requested_tab: AccountSettingsTab, cx: &mut Context<Self>) {
        if self.last_synced_tab == Some(requested_tab) {
            return;
        }
        self.last_synced_tab = Some(requested_tab);

        let page_ix = match requested_tab {
            AccountSettingsTab::Profile => 0,
            AccountSettingsTab::Privacy => 1,
            AccountSettingsTab::Security => 2,
        };
        self.settings_state.update(cx, |state, cx| {
            state.set_selected_index(
                SelectIndex {
                    page_ix,
                    group_ix: None,
                },
                cx,
            );
        });
    }

    // Builds the Profile `SettingPage` (ZephyrPass sync card for federated accounts, or local avatar + nickname).
    fn build_profile_page(&self, is_zephyrpass: bool, zp_issuer: Option<String>) -> SettingPage {
        let store = self.store.clone();
        let nickname_input = self.nickname_input.clone();

        if is_zephyrpass {
            return SettingPage::new(t!("app.personal_settings.tab_profile").to_string())
                .icon(IconName::User)
                .default_open(true)
                .resettable(false)
                .group(
                    SettingGroup::new()
                        .title(t!("app.account_settings.zephyrpass_profile_group").to_string())
                        .item(
                            SettingItem::render({
                                let store = store.clone();
                                let issuer = zp_issuer.clone();
                                move |options, _, cx| {
                                    let store_ref = store.read(cx);
                                    let Some(snap) = store_ref.snapshot().cloned() else {
                                        return div().into_any_element();
                                    };
                                    let avatar_image = store_ref
                                        .avatar_source(snap.self_state.avatar.as_deref());
                                    let syncing =
                                        store_ref.is_pending(&PendingOp::SyncSelfProfile);
                                    let size = options.size();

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
                                                            &snap.self_state.nickname,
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
                                                                    h_flex()
                                                                        .items_center()
                                                                        .gap_1p5()
                                                                        .min_w_0()
                                                                        .child(
                                                                            div()
                                                                                .min_w_0()
                                                                                .truncate()
                                                                                .text_sm()
                                                                                .font_semibold()
                                                                                .child(
                                                                                    snap.self_state
                                                                                        .nickname
                                                                                        .clone(),
                                                                                ),
                                                                        )
                                                                        .child(
                                                                            accent_tag(t!(
                                                                                "app.onboarding.zephyrpass_brand"
                                                                            ))
                                                                            .flex_shrink_0(),
                                                                        ),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .min_w_0()
                                                                        .truncate()
                                                                        .text_xs()
                                                                        .text_color(
                                                                            cx.theme()
                                                                                .muted_foreground,
                                                                        )
                                                                        .child(format!(
                                                                            "@{}",
                                                                            snap.self_state
                                                                                .username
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
                                                            "zp-sync-profile",
                                                            HoverButtonKind::Primary,
                                                            IconName::RefreshCw,
                                                            t!("app.account_settings.sync_profile"),
                                                            size,
                                                            syncing,
                                                            {
                                                                let store = store.clone();
                                                                move |btn| {
                                                                    btn.on_click(
                                                                        move |_, window, cx| {
                                                                            with_store(
                                                                                &store,
                                                                                cx,
                                                                                |s, cx| {
                                                                                    s.sync_self_profile(
                                                                                        window, cx,
                                                                                    );
                                                                                },
                                                                            );
                                                                        },
                                                                    )
                                                                }
                                                            },
                                                        ))
                                                        .when_some(issuer.clone(), |row, url| {
                                                            let store = store.clone();
                                                            row.child(hover_labeled_button(
                                                                "zp-manage-profile",
                                                                HoverButtonKind::Outline,
                                                                IconName::Globe,
                                                                t!(
                                                                    "app.account_settings.manage_on_zephyrpass"
                                                                ),
                                                                size,
                                                                false,
                                                                move |btn| {
                                                                    btn.on_click(
                                                                        move |_, window, cx| {
                                                                            let target =
                                                                                url.clone();
                                                                            with_store(
                                                                                &store,
                                                                                cx,
                                                                                |s, cx| {
                                                                                    s.open_external_url(
                                                                                        &target,
                                                                                        window,
                                                                                        cx,
                                                                                    );
                                                                                },
                                                                            );
                                                                        },
                                                                    )
                                                                },
                                                            ))
                                                        }),
                                                ),
                                        )
                                        .into_any_element()
                                }
                            })
                            .id("account-zephyrpass-profile")
                            .keywords([
                                "ZephyrPass".to_string(),
                                t!("app.account_settings.sync_profile").to_string(),
                            ]),
                        ),
                );
        }

        SettingPage::new(t!("app.personal_settings.tab_profile").to_string())
            .icon(IconName::User)
            .default_open(true)
            .resettable(false)
            .group(
                SettingGroup::new()
                    .title(t!("app.personal_settings.avatar_label").to_string())
                    .item(
                        SettingItem::render({
                            let store = store.clone();
                            move |options, _, cx| {
                                let store_ref = store.read(cx);
                                let Some(snap) = store_ref.snapshot().cloned() else {
                                    return div().into_any_element();
                                };
                                let has_avatar = snap.self_state.avatar.is_some();
                                let avatar_image =
                                    store_ref.avatar_source(snap.self_state.avatar.as_deref());
                                let uploading = store_ref.is_pending(&PendingOp::UploadSelfAvatar);
                                let deleting = store_ref.is_pending(&PendingOp::DeleteSelfAvatar);
                                let upload_progress = store_ref.avatar_upload_progress();
                                let size = options.size();

                                v_flex()
                                    .w_full()
                                    .gap_3()
                                    .child(setting_item_row(
                                        t!("app.personal_settings.avatar_label"),
                                        Some(t!("app.personal_settings.avatar_constraints").into()),
                                        true,
                                        h_flex()
                                            .flex_shrink_0()
                                            .items_center()
                                            .gap_3()
                                            .child(user_avatar(
                                                &snap.self_state.nickname,
                                                avatar_image,
                                                Size::Size(ui_px(40., cx)),
                                                cx,
                                            ))
                                            .child(
                                                hover_button(
                                                    "profile-upload-avatar",
                                                    HoverButtonKind::Primary,
                                                    {
                                                        let store = store.clone();
                                                        move |btn| {
                                                            btn.with_size(size)
                                                                .label(t!(
                                                                    "app.personal_settings.upload_avatar"
                                                                ))
                                                                .on_click(move |_, window, cx| {
                                                                    with_store(&store, cx, |s, cx| {
                                                                        s.pick_and_upload_self_avatar(
                                                                            window, cx,
                                                                        );
                                                                    });
                                                                })
                                                        }
                                                    },
                                                )
                                                .loading(uploading)
                                                .disabled(deleting),
                                            )
                                            .when(has_avatar, |row| {
                                                let store = store.clone();
                                                row.child(
                                                    hover_button(
                                                        "profile-delete-avatar",
                                                        HoverButtonKind::DangerOutline,
                                                        move |btn| {
                                                            btn.with_size(size)
                                                                .label(t!(
                                                                    "app.personal_settings.delete_avatar"
                                                                ))
                                                                .on_click(move |_, window, cx| {
                                                                    with_store(&store, cx, |s, cx| {
                                                                        s.set_self_avatar(
                                                                            None, window, cx,
                                                                        );
                                                                    });
                                                                })
                                                        },
                                                    )
                                                    .loading(deleting)
                                                    .disabled(uploading),
                                                )
                                            }),
                                        cx,
                                    ))
                                    .when_some(upload_progress, |col, pct| {
                                        col.child(
                                            v_flex()
                                                .w_full()
                                                .gap_1p5()
                                                .pt_2()
                                                .border_t_1()
                                                .border_color(cx.theme().border)
                                                .child(
                                                    h_flex()
                                                        .justify_between()
                                                        .items_center()
                                                        .text_xs()
                                                        .child(
                                                            div()
                                                                .text_color(
                                                                    cx.theme().muted_foreground,
                                                                )
                                                                .child(t!(
                                                                    "app.account_settings.uploading_avatar"
                                                                )),
                                                        )
                                                        .child(
                                                            div()
                                                                .font_features(tabular_numerals())
                                                                .text_color(
                                                                    cx.theme().muted_foreground,
                                                                )
                                                                .child(format!("{:.0}%", pct)),
                                                        ),
                                                )
                                                .child(
                                                    Progress::new("avatar-upload-progress")
                                                        .small()
                                                        .value(pct),
                                                ),
                                        )
                                    })
                                    .into_any_element()
                            }
                        })
                        .id("account-avatar")
                        .keywords([
                            t!("app.personal_settings.avatar_label").to_string(),
                            t!("app.personal_settings.upload_avatar").to_string(),
                            "avatar".to_string(),
                        ]),
                    ),
            )
            .group(
                SettingGroup::new()
                    .title(t!("app.personal_settings.group_identity").to_string())
                    .item(
                        SettingItem::new(
                            t!("app.onboarding.nickname_label").to_string(),
                            SettingField::render({
                                let store = store.clone();
                                let nickname_input = nickname_input.clone();
                                move |options, _, cx| {
                                    let size = options.size();
                                    let saving =
                                        store.read(cx).is_pending(&PendingOp::UpdateSelfNickname);
                                    h_flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            Input::new(&nickname_input)
                                                .with_size(size)
                                                .w_64()
                                                .disabled(saving),
                                        )
                                        .child(
                                            hover_button(
                                                "profile-save-nickname",
                                                HoverButtonKind::Primary,
                                                {
                                                    let store = store.clone();
                                                    let nickname_input = nickname_input.clone();
                                                    move |btn| {
                                                        btn.with_size(size)
                                                            .label(t!("app.common.save"))
                                                            .on_click(move |_, window, cx| {
                                                                let nick = nickname_input
                                                                    .read(cx)
                                                                    .value();
                                                                with_store(&store, cx, |s, cx| {
                                                                    s.update_self_nickname(
                                                                        &nick, window, cx,
                                                                    );
                                                                });
                                                            })
                                                    }
                                                },
                                            )
                                            .loading(saving),
                                        )
                                }
                            }),
                        )
                        .id("account-nickname")
                        .keywords([
                            t!("app.onboarding.nickname_label").to_string(),
                            "nickname".to_string(),
                        ]),
                    ),
            )
    }

    // Builds the per-server Privacy `SettingPage` (auto-detected activity visibility).
    fn build_privacy_page(&self) -> SettingPage {
        let store = self.store.clone();
        let privacy_options = vec![
            ("public".into(), t!("app.presence.privacy_public").into()),
            ("private".into(), t!("app.presence.privacy_private").into()),
        ];

        let privacy_title: SharedString = t!("app.presence.activity_privacy").into();
        let privacy_desc: SharedString = t!("app.account_settings.activity_visibility_desc").into();

        SettingPage::new(t!("app.account_settings.tab_privacy").to_string())
            .icon(IconName::Lock)
            .default_open(true)
            .resettable(false)
            .group(
                SettingGroup::new()
                    .title(t!("app.account_settings.group_privacy").to_string())
                    .item(
                        SettingItem::render({
                            let store = store.clone();
                            let title = privacy_title.clone();
                            let desc = privacy_desc.clone();
                            move |options, _, cx| {
                                let current: SharedString = match store.read(cx).activity_privacy()
                                {
                                    ActivityPrivacy::Public => "public".into(),
                                    ActivityPrivacy::Private => "private".into(),
                                };
                                let store = store.clone();
                                setting_item_row(
                                    title.clone(),
                                    Some(desc.clone()),
                                    false,
                                    setting_dropdown_button(
                                        "account-activity-privacy-btn",
                                        title.clone(),
                                        privacy_options.clone(),
                                        current,
                                        options.size(),
                                        move |val, cx| {
                                            let privacy = if val.as_ref() == "private" {
                                                ActivityPrivacy::Private
                                            } else {
                                                ActivityPrivacy::Public
                                            };
                                            with_store(&store, cx, |s, cx| {
                                                s.set_activity_privacy(privacy, cx);
                                            });
                                        },
                                    ),
                                    cx,
                                )
                            }
                        })
                        .id("account-activity-privacy")
                        .keywords([
                            t!("app.account_settings.tab_privacy").to_string(),
                            privacy_title.to_string(),
                            privacy_desc.to_string(),
                            "privacy".to_string(),
                            "activity".to_string(),
                        ]),
                    ),
            )
    }

    // Builds the Account Security `SettingPage` (local password update, ZephyrPass sessions, and sign out).
    fn build_security_page(
        &self,
        is_zephyrpass: bool,
        zp_issuer: Option<String>,
        cx: &gpui_kit::App,
    ) -> SettingPage {
        let store = self.store.clone();
        let old_password_input = self.old_password_input.clone();
        let new_password_input = self.new_password_input.clone();
        let confirm_password_input = self.confirm_password_input.clone();
        let zp_sessions = store.read(cx).zephyrpass_sessions().to_vec();

        let mut page = SettingPage::new(t!("app.personal_settings.tab_security").to_string())
            .icon(IconName::Shield)
            .default_open(true)
            .resettable(false);

        if !is_zephyrpass {
            page = page.group(
                SettingGroup::new()
                    .title(t!("app.personal_settings.group_password").to_string())
                    .item(
                        SettingItem::new(
                            t!("app.personal_settings.current_password").to_string(),
                            SettingField::render({
                                let store = store.clone();
                                let old_password_input = old_password_input.clone();
                                move |options, _, cx| {
                                    let busy =
                                        store.read(cx).is_pending(&PendingOp::ChangeSelfPassword)
                                            || store.read(cx).is_pending(&PendingOp::Logout);
                                    Input::new(&old_password_input)
                                        .mask_toggle()
                                        .with_size(options.size())
                                        .w_64()
                                        .disabled(busy)
                                }
                            }),
                        )
                        .id("account-current-password")
                        .keywords([
                            t!("app.personal_settings.current_password").to_string(),
                            "password".to_string(),
                        ]),
                    )
                    .item(
                        SettingItem::new(
                            t!("app.personal_settings.new_password").to_string(),
                            SettingField::render({
                                let store = store.clone();
                                let new_password_input = new_password_input.clone();
                                move |options, _, cx| {
                                    let busy =
                                        store.read(cx).is_pending(&PendingOp::ChangeSelfPassword)
                                            || store.read(cx).is_pending(&PendingOp::Logout);
                                    Input::new(&new_password_input)
                                        .mask_toggle()
                                        .with_size(options.size())
                                        .w_64()
                                        .disabled(busy)
                                }
                            }),
                        )
                        .id("account-new-password")
                        .keywords([
                            t!("app.personal_settings.new_password").to_string(),
                            "password".to_string(),
                        ]),
                    )
                    .item(
                        SettingItem::new(
                            t!("app.personal_settings.confirm_new_password").to_string(),
                            SettingField::render({
                                let store = store.clone();
                                let confirm_password_input = confirm_password_input.clone();
                                move |options, _, cx| {
                                    let busy =
                                        store.read(cx).is_pending(&PendingOp::ChangeSelfPassword)
                                            || store.read(cx).is_pending(&PendingOp::Logout);
                                    Input::new(&confirm_password_input)
                                        .mask_toggle()
                                        .with_size(options.size())
                                        .w_64()
                                        .disabled(busy)
                                }
                            }),
                        )
                        .id("account-confirm-password")
                        .keywords([
                            t!("app.personal_settings.confirm_new_password").to_string(),
                            "password".to_string(),
                        ]),
                    )
                    .item({
                        let title: SharedString =
                            t!("app.personal_settings.change_password").into();
                        let desc: SharedString =
                            t!("app.personal_settings.password_warning").into();
                        SettingItem::render({
                            let store = store.clone();
                            let old_input = old_password_input.clone();
                            let new_input = new_password_input.clone();
                            let confirm_input = confirm_password_input.clone();
                            let title = title.clone();
                            let desc = desc.clone();
                            move |options, _, cx| {
                                let changing =
                                    store.read(cx).is_pending(&PendingOp::ChangeSelfPassword);
                                let logging_out = store.read(cx).is_pending(&PendingOp::Logout);
                                setting_item_row(
                                    title.clone(),
                                    Some(desc.clone()),
                                    false,
                                    hover_button("sec-change-password", HoverButtonKind::Danger, {
                                        let store = store.clone();
                                        let old_input = old_input.clone();
                                        let new_input = new_input.clone();
                                        let confirm_input = confirm_input.clone();
                                        let size = options.size();
                                        move |btn| {
                                            btn.flex_shrink_0()
                                                .with_size(size)
                                                .label(t!("app.personal_settings.change_password"))
                                                .on_click(move |_, window, cx| {
                                                    submit_account_password_change(
                                                        &store,
                                                        &old_input,
                                                        &new_input,
                                                        &confirm_input,
                                                        window,
                                                        cx,
                                                    );
                                                })
                                        }
                                    })
                                    .loading(changing)
                                    .disabled(logging_out),
                                    cx,
                                )
                            }
                        })
                        .id("account-password-submit")
                        .keywords([
                            title.to_string(),
                            desc.to_string(),
                            "password".to_string(),
                        ])
                    }),
            );
        } else if let Some(issuer_url) = zp_issuer.clone() {
            let store_open = store.clone();
            page = page.group(
                SettingGroup::new()
                    .title(t!("app.onboarding.zephyrpass_brand").to_string())
                    .item(
                        SettingItem::new(
                            t!("app.account_settings.manage_on_zephyrpass").to_string(),
                            SettingField::render(move |options, _, _| {
                                let url = issuer_url.clone();
                                let store = store_open.clone();
                                hover_labeled_button(
                                    "sec-open-zephyrpass",
                                    HoverButtonKind::Outline,
                                    IconName::Globe,
                                    t!("app.account_settings.manage_on_zephyrpass"),
                                    options.size(),
                                    false,
                                    move |btn| {
                                        btn.on_click(move |_, window, cx| {
                                            let target = url.clone();
                                            with_store(&store, cx, |s, cx| {
                                                s.open_external_url(&target, window, cx);
                                            });
                                        })
                                    },
                                )
                            }),
                        )
                        .id("account-sec-zephyrpass-manage"),
                    ),
            );
        }

        if !zp_sessions.is_empty() {
            let mut zp_group = SettingGroup::new()
                .title(t!("app.account_settings.zephyrpass_sessions_group").to_string());
            for (idx, sess) in zp_sessions.into_iter().enumerate() {
                let store_zp = store.clone();
                let issuer_key = sess.issuer.clone();
                let label = format!("{} (@{})", sess.profile.nickname, sess.profile.username);
                let issuer_desc = sess.issuer.clone();
                zp_group = zp_group.item(
                    SettingItem::render(move |options, _, cx| {
                        let signing_out = store_zp
                            .read(cx)
                            .is_pending(&PendingOp::ZephyrPassLogout(issuer_key.clone()));
                        let iss = issuer_key.clone();
                        let store_btn = store_zp.clone();
                        setting_item_row(
                            label.clone(),
                            Some(issuer_desc.clone().into()),
                            false,
                            hover_labeled_button(
                                ("sec-zp-signout", idx),
                                HoverButtonKind::DangerOutline,
                                IconName::LogOut,
                                t!("app.account_settings.sign_out_zephyrpass"),
                                options.size(),
                                signing_out,
                                move |btn| {
                                    btn.on_click(move |_, window, cx| {
                                        let iss = iss.clone();
                                        with_store(&store_btn, cx, |s, cx| {
                                            s.logout_zephyrpass(iss, window, cx);
                                        });
                                    })
                                },
                            ),
                            cx,
                        )
                    })
                    .id(format!("account-zp-session-{idx}")),
                );
            }
            page = page.group(zp_group);
        }

        page.group(
            SettingGroup::new()
                .title(t!("app.personal_settings.group_session").to_string())
                .item(
                    SettingItem::new(
                        t!("app.server_menu.logout").to_string(),
                        SettingField::render(move |options, _, cx| {
                            let logging_out = store.read(cx).is_pending(&PendingOp::Logout);
                            let changing =
                                store.read(cx).is_pending(&PendingOp::ChangeSelfPassword);
                            hover_labeled_button(
                                "sec-sign-out",
                                HoverButtonKind::DangerOutline,
                                IconName::LogOut,
                                t!("app.server_menu.logout"),
                                options.size(),
                                logging_out,
                                {
                                    let store = store.clone();
                                    move |btn| {
                                        btn.on_click(move |_, window, cx| {
                                            with_store(&store, cx, |s, cx| s.logout(window, cx));
                                        })
                                    }
                                },
                            )
                            .disabled(changing)
                        }),
                    )
                    .id("account-sign-out")
                    .keywords([
                        t!("app.server_menu.logout").to_string(),
                        "logout".to_string(),
                    ]),
                ),
        )
    }
}

impl Render for AccountSettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_localized_placeholders(window, cx);
        self.sync_profile_inputs(window, cx);
        let requested_tab = match self.store.read(cx).active_overlay() {
            ActiveOverlay::AccountSettings(tab) => tab,
            _ => AccountSettingsTab::Profile,
        };
        let (server_name, is_zephyrpass, zp_issuer) = {
            let store_ref = self.store.read(cx);
            let srv = store_ref.active_server();
            let name = srv.map(|s| s.display_name.clone());
            let issuer = srv
                .and_then(|s| s.auth_status.zephyrpass.as_ref())
                .map(|z| z.issuer.clone());
            let is_zp = store_ref
                .snapshot()
                .is_some_and(|snap| snap.self_state.auth_source == AuthSource::ZephyrPass);
            (name, is_zp, issuer)
        };
        self.sync_selected_page(requested_tab, cx);

        let ui_scale_pct = u32::from(self.store.read(cx).ui_scale().percent());
        let (sidebar_w, sidebar_range) = scaled_settings_sidebar(cx);
        let settings = Settings::new(("server-account-settings", ui_scale_pct))
            .state(&self.settings_state)
            .with_group_variant(GroupBoxVariant::Outline)
            .sidebar_width(sidebar_w)
            .sidebar_size_range(sidebar_range)
            .section(
                SettingSection::new(t!("app.personal_settings.section_account").to_string())
                    .page(self.build_profile_page(is_zephyrpass, zp_issuer.clone()))
                    .page(self.build_privacy_page())
                    .page(self.build_security_page(is_zephyrpass, zp_issuer, cx)),
            );

        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .child(
                header_bar(cx)
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap_2()
                            .child(
                                section_heading(t!("app.account_settings.title")).flex_shrink_0(),
                            )
                            .when_some(server_name, |row, name| {
                                row.child(secondary_tag(
                                    div().max_w(ui_rem(260.)).truncate().child(name),
                                ))
                            }),
                    )
                    .child(hover_labeled_button(
                        "account-settings-close",
                        HoverButtonKind::Outline,
                        IconName::X,
                        t!("app.common.close"),
                        Size::Small,
                        false,
                        {
                            let store = self.store.clone();
                            move |btn| {
                                btn.on_click(move |_, _, cx| {
                                    with_store(&store, cx, |s, cx| {
                                        s.set_overlay(ActiveOverlay::None, cx);
                                    });
                                })
                            }
                        },
                    )),
            )
            .child(div().flex_1().min_h_0().w_full().child(settings))
    }
}

// Validates and submits the account password change form, clearing password inputs on dispatch.
fn submit_account_password_change(
    store: &Entity<AppStore>,
    old_input: &Entity<InputState>,
    new_input: &Entity<InputState>,
    confirm_input: &Entity<InputState>,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) {
    let old = old_input.read(cx).value();
    let new = new_input.read(cx).value();
    let confirm = confirm_input.read(cx).value();
    if old.is_empty() {
        window.push_notification(Notification::warning(t!("app.error.invalid_input")), cx);
        return;
    }
    let len = new.chars().count();
    let has_letter = new.chars().any(|c| c.is_ascii_alphabetic());
    let has_digit = new.chars().any(|c| c.is_ascii_digit());
    if !(8..=128).contains(&len) || !has_letter || !has_digit {
        window.push_notification(
            Notification::warning(t!("app.server_settings.members.password_requirements")),
            cx,
        );
        return;
    }
    if new != confirm {
        window.push_notification(
            Notification::warning(t!("app.server_settings.members.password_mismatch")),
            cx,
        );
        return;
    }
    old_input.update(cx, |i, cx| i.set_value(String::new(), window, cx));
    new_input.update(cx, |i, cx| i.set_value(String::new(), window, cx));
    confirm_input.update(cx, |i, cx| i.set_value(String::new(), window, cx));
    with_store(store, cx, |s, cx| {
        s.change_self_password(&old, &new, window, cx);
    });
}
