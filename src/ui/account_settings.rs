//! Full-screen per-server Account Settings overlay built on `gpui-kit`'s native `Settings` component.
//!
//! Each self-hosted community server owns an independent account directory, so profile
//! details, avatar uploads, password updates, and sign-out actions are scoped to the
//! currently active server rather than global client preferences.

use crate::app::{AccountSettingsTab, ActiveOverlay, AppStore, with_store};
use crate::i18n::AppLocale;
use crate::model::ActivityPrivacy;
use crate::ui::common::{labeled_button, user_avatar};
use crate::ui::tokens::{SETTINGS_SIDEBAR_WIDTH, header_bar, section_heading};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    group_box::GroupBoxVariant,
    h_flex,
    input::{Input, InputState},
    setting::{
        SelectIndex, SettingField, SettingGroup, SettingItem, SettingPage, SettingSection,
        Settings, SettingsState,
    },
    tag::Tag,
    v_flex,
};
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
    Subscription, Window, div, prelude::FluentBuilder as _, px,
};
use rust_i18n::t;

/// Full-screen overlay view for per-server self profile and account security settings.
pub struct AccountSettingsView {
    store: Entity<AppStore>,
    settings_state: Entity<SettingsState>,
    nickname_input: Entity<InputState>,
    old_password_input: Entity<InputState>,
    new_password_input: Entity<InputState>,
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

        Self {
            store,
            settings_state,
            nickname_input: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(t!("app.personal_settings.nickname_placeholder").to_string())
            }),
            old_password_input: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(
                        t!("app.personal_settings.current_password_placeholder").to_string(),
                    )
                    .masked(true)
            }),
            new_password_input: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(t!("app.personal_settings.new_password_placeholder").to_string())
                    .masked(true)
            }),
            synced_user_key: String::new(),
            last_synced_tab: None,
            last_locale: locale,
            _subscriptions: vec![settings_sub],
        }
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
    }

    // Refreshes the nickname input when switching active server or persona.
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

    // Builds the Profile `SettingPage` (avatar controls and nickname update).
    fn build_profile_page(&self) -> SettingPage {
        let store = self.store.clone();
        let nickname_input = self.nickname_input.clone();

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
                                let Some(snap) = store.read(cx).snapshot().cloned() else {
                                    return div().into_any_element();
                                };
                                let has_avatar = snap.self_state.avatar.is_some();
                                let uid = snap.self_state.id;
                                let size = options.size();

                                // Mirror `SettingItem::new`'s two-column layout without its
                                // `max_w_3_5` cap so the format/size constraint stays on one line.
                                h_flex()
                                    .w_full()
                                    .justify_between()
                                    .items_center()
                                    .gap_4()
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap_0p5()
                                            .child(
                                                div().text_sm().line_height(px(20.)).child(t!(
                                                    "app.personal_settings.avatar_label"
                                                )),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .line_height(px(16.))
                                                    .whitespace_nowrap()
                                                    .truncate()
                                                    .text_color(cx.theme().muted_foreground)
                                                    .child(t!(
                                                        "app.personal_settings.avatar_constraints"
                                                    )),
                                            ),
                                    )
                                    .child(
                                        h_flex()
                                            .flex_shrink_0()
                                            .items_center()
                                            .gap_3()
                                            .child(user_avatar(
                                                &snap.self_state.nickname,
                                                Size::Size(px(40.)),
                                                cx,
                                            ))
                                            .child(
                                                Button::new("profile-upload-avatar")
                                                    .primary()
                                                    .with_size(size)
                                                    .label(t!(
                                                        "app.personal_settings.upload_avatar"
                                                    ))
                                                    .on_click({
                                                        let store = store.clone();
                                                        move |_, window, cx| {
                                                            with_store(&store, cx, |s, cx| {
                                                                s.set_self_avatar(
                                                                    Some(format!("{uid}.jpg")),
                                                                    window,
                                                                    cx,
                                                                );
                                                            });
                                                        }
                                                    }),
                                            )
                                            .when(has_avatar, |row| {
                                                row.child(
                                                    Button::new("profile-delete-avatar")
                                                        .danger()
                                                        .outline()
                                                        .with_size(size)
                                                        .label(t!(
                                                            "app.personal_settings.delete_avatar"
                                                        ))
                                                        .on_click({
                                                            let store = store.clone();
                                                            move |_, window, cx| {
                                                                with_store(&store, cx, |s, cx| {
                                                                    s.set_self_avatar(
                                                                        None, window, cx,
                                                                    );
                                                                });
                                                            }
                                                        }),
                                                )
                                            }),
                                    )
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
                                move |options, _, _| {
                                    let size = options.size();
                                    h_flex()
                                        .items_center()
                                        .gap_2()
                                        .child(Input::new(&nickname_input).with_size(size).w_64())
                                        .child(
                                            Button::new("profile-save-nickname")
                                                .primary()
                                                .with_size(size)
                                                .label(t!("app.common.save"))
                                                .on_click({
                                                    let store = store.clone();
                                                    let nickname_input = nickname_input.clone();
                                                    move |_, window, cx| {
                                                        let nick = nickname_input.read(cx).value();
                                                        with_store(&store, cx, |s, cx| {
                                                            s.update_self_nickname(
                                                                &nick, window, cx,
                                                            );
                                                        });
                                                    }
                                                }),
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

        SettingPage::new(t!("app.account_settings.tab_privacy").to_string())
            .icon(IconName::Lock)
            .default_open(true)
            .resettable(false)
            .group(
                SettingGroup::new()
                    .title(t!("app.account_settings.group_privacy").to_string())
                    .item(
                        SettingItem::new(
                            t!("app.presence.activity_privacy").to_string(),
                            SettingField::dropdown(
                                privacy_options,
                                {
                                    let store = store.clone();
                                    move |cx| match store.read(cx).activity_privacy() {
                                        ActivityPrivacy::Public => "public".into(),
                                        ActivityPrivacy::Private => "private".into(),
                                    }
                                },
                                {
                                    let store = store.clone();
                                    move |val, cx| {
                                        let privacy = if val.as_ref() == "private" {
                                            ActivityPrivacy::Private
                                        } else {
                                            ActivityPrivacy::Public
                                        };
                                        with_store(&store, cx, |s, cx| {
                                            s.set_activity_privacy(privacy, cx);
                                        });
                                    }
                                },
                            )
                            .default_value("public"),
                        )
                        .description(
                            t!("app.account_settings.activity_visibility_desc").to_string(),
                        )
                        .id("account-activity-privacy")
                        .keywords([
                            t!("app.account_settings.tab_privacy").to_string(),
                            t!("app.presence.activity_privacy").to_string(),
                            "privacy".to_string(),
                            "activity".to_string(),
                        ]),
                    ),
            )
    }

    // Builds the Account Security `SettingPage` (password update and sign out).
    fn build_security_page(&self) -> SettingPage {
        let store = self.store.clone();
        let old_password_input = self.old_password_input.clone();
        let new_password_input = self.new_password_input.clone();

        SettingPage::new(t!("app.personal_settings.tab_security").to_string())
            .icon(IconName::Shield)
            .default_open(true)
            .resettable(false)
            .group(
                SettingGroup::new()
                    .title(t!("app.personal_settings.group_password").to_string())
                    .item(
                        SettingItem::new(
                            t!("app.personal_settings.current_password").to_string(),
                            SettingField::render({
                                let old_password_input = old_password_input.clone();
                                move |options, _, _| {
                                    Input::new(&old_password_input)
                                        .mask_toggle()
                                        .with_size(options.size())
                                        .w_64()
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
                                let new_password_input = new_password_input.clone();
                                move |options, _, _| {
                                    Input::new(&new_password_input)
                                        .mask_toggle()
                                        .with_size(options.size())
                                        .w_64()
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
                            t!("app.personal_settings.change_password").to_string(),
                            SettingField::render({
                                let store = store.clone();
                                move |options, _, _| {
                                    Button::new("sec-change-password")
                                        .danger()
                                        .with_size(options.size())
                                        .label(t!("app.personal_settings.change_password"))
                                        .on_click({
                                            let store = store.clone();
                                            let old_input = old_password_input.clone();
                                            let new_input = new_password_input.clone();
                                            move |_, window, cx| {
                                                let old = old_input.read(cx).value();
                                                let new = new_input.read(cx).value();
                                                with_store(&store, cx, |s, cx| {
                                                    s.change_self_password(&old, &new, window, cx);
                                                });
                                            }
                                        })
                                }
                            }),
                        )
                        .description(t!("app.personal_settings.password_warning").to_string())
                        .id("account-password-submit")
                        .keywords([
                            t!("app.personal_settings.change_password").to_string(),
                            "password".to_string(),
                        ]),
                    ),
            )
            .group(
                SettingGroup::new()
                    .title(t!("app.personal_settings.group_session").to_string())
                    .item(
                        SettingItem::new(
                            t!("app.server_menu.logout").to_string(),
                            SettingField::render(move |options, _, _| {
                                labeled_button(
                                    "sec-sign-out",
                                    IconName::LogOut,
                                    t!("app.server_menu.logout"),
                                    options.size(),
                                )
                                .outline()
                                .danger()
                                .on_click({
                                    let store = store.clone();
                                    move |_, window, cx| {
                                        with_store(&store, cx, |s, cx| s.logout(window, cx));
                                    }
                                })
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
        let server_name = self
            .store
            .read(cx)
            .active_server()
            .map(|srv| srv.display_name.clone());
        self.sync_selected_page(requested_tab, cx);

        let settings = Settings::new("server-account-settings")
            .state(&self.settings_state)
            .with_group_variant(GroupBoxVariant::Outline)
            .sidebar_width(SETTINGS_SIDEBAR_WIDTH)
            .section(
                SettingSection::new(t!("app.personal_settings.section_account").to_string())
                    .page(self.build_profile_page())
                    .page(self.build_privacy_page())
                    .page(self.build_security_page()),
            );

        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .child(
                header_bar(cx)
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(section_heading(t!("app.account_settings.title")))
                            .when_some(server_name, |row, name| {
                                row.child(Tag::secondary().text_xs().px_2().py_0p5().child(name))
                            }),
                    )
                    .child(
                        labeled_button(
                            "account-settings-close",
                            IconName::X,
                            t!("app.common.close"),
                            Size::Small,
                        )
                        .outline()
                        .on_click({
                            let store = self.store.clone();
                            move |_, _, cx| {
                                with_store(&store, cx, |s, cx| {
                                    s.set_overlay(ActiveOverlay::None, cx);
                                });
                            }
                        }),
                    ),
            )
            .child(div().flex_1().min_h_0().w_full().child(settings))
    }
}
