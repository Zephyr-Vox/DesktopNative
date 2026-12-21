//! Unified full-screen Server Settings overlay built on `gpui-kit`'s native `Settings` component,
//! consolidating all community administration modules behind permission-gated pages.

pub mod channels;
pub mod members;
pub mod mutes;
pub mod rbac;

use crate::app::{ActiveOverlay, AppStore, PendingOp, ServerSettingsTab, with_store};
use crate::i18n::AppLocale;
use crate::ui::components::{
    BannerTone, HoverButtonKind, IconLabel, hover_button, hover_labeled_button,
    localized_auth_mode, localized_feature_name, render_resource_error, secondary_tag,
    server_icon_view, server_transport_badge, status_banner, success_tag, warning_tag,
};
use crate::ui::server_settings::channels::ChannelsTabState;
use crate::ui::server_settings::members::MembersInvitesState;
use crate::ui::server_settings::mutes::MutesTabState;
use crate::ui::server_settings::rbac::RbacTabState;
use crate::ui::tokens::{
    compact_card, header_bar, meta_text, modal_heading, scaled_settings_sidebar, section_heading,
    setting_item_row, tabular_numerals, ui_px, ui_rem,
};
use client_core::model::{Permission, ServerProfile, ServerSnapshot};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, Size, StyledExt as _,
    group_box::GroupBoxVariant,
    h_flex,
    input::{Input, InputEvent, InputState},
    progress::Progress,
    setting::{
        SelectIndex, SettingField, SettingGroup, SettingItem, SettingPage, SettingSection,
        Settings, SettingsState,
    },
    skeleton::Skeleton,
    v_flex,
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, SharedString,
    StyleRefinement, Styled as _, Subscription, Window, div, prelude::FluentBuilder as _,
};
use rust_i18n::t;

/// Full-screen unified Server Settings overlay view backed by `gpui-kit`'s [`Settings`].
pub struct ServerSettingsView {
    pub(crate) store: Entity<AppStore>,
    settings_state: Entity<SettingsState>,
    server_name_input: Entity<InputState>,
    synced_server_name_key: String,
    pub(crate) channels: ChannelsTabState,
    pub(crate) members: MembersInvitesState,
    pub(crate) rbac: RbacTabState,
    pub(crate) mutes: MutesTabState,
    last_synced_tab: Option<ServerSettingsTab>,
    last_visible_tabs: Vec<ServerSettingsTab>,
    last_locale: AppLocale,
    _subscriptions: Vec<Subscription>,
}

impl ServerSettingsView {
    /// Creates a new [`ServerSettingsView`] bound to `store`.
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let locale = store.read(cx).locale();
        let settings_state = cx.new(|cx| SettingsState::new(window, cx));
        let settings_sub = cx.observe(&settings_state, |_, _, cx| cx.notify());
        let store_sub = cx.observe(&store, |this, store, cx| {
            if !matches!(
                store.read(cx).active_overlay(),
                ActiveOverlay::ServerSettings(_)
            ) {
                this.last_synced_tab = None;
            }
            cx.notify();
        });

        let server_name_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("app.server_settings.overview.server_name_placeholder").to_string())
        });
        let name_sub = cx.subscribe_in(
            &server_name_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. })
                    && !this
                        .store
                        .read(cx)
                        .is_pending(&PendingOp::UpdateServerProfile)
                {
                    let etag = this
                        .store
                        .read(cx)
                        .snapshot()
                        .map(|s| s.server_etag.clone())
                        .unwrap_or_default();
                    let name = this.server_name_input.read(cx).value();
                    let store = this.store.clone();
                    with_store(&store, cx, |s, cx| {
                        s.update_server_profile(etag, &name, window, cx);
                    });
                }
            },
        );

        Self {
            store,
            settings_state,
            server_name_input,
            synced_server_name_key: String::new(),
            channels: ChannelsTabState::new(window, cx),
            members: MembersInvitesState::new(window, cx),
            rbac: RbacTabState::new(window, cx),
            mutes: MutesTabState::new(window, cx),
            last_synced_tab: None,
            last_visible_tabs: Vec::new(),
            last_locale: locale,
            _subscriptions: vec![settings_sub, store_sub, name_sub],
        }
    }

    // Updates localized input placeholders across all child settings tabs on locale change.
    fn sync_localized_placeholders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let locale = self.store.read(cx).locale();
        if locale == self.last_locale {
            return;
        }
        self.last_locale = locale;
        self.server_name_input.update(cx, |input, cx| {
            input.set_placeholder(
                t!("app.server_settings.overview.server_name_placeholder").to_string(),
                window,
                cx,
            );
        });
        self.channels.sync_placeholders(window, cx);
        self.members.sync_placeholders(window, cx);
    }

    // Keeps the editable server name input synced whenever the active server or snapshot name changes.
    fn sync_server_name_input(
        &mut self,
        server_id: &str,
        server_name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = format!("{server_id}:{server_name}");
        if self.synced_server_name_key != key {
            self.synced_server_name_key = key;
            let value = server_name.to_owned();
            self.server_name_input
                .update(cx, |input, cx| input.set_value(value, window, cx));
        }
    }

    // Synchronizes externally requested server settings tabs and dynamic RBAC tab visibility.
    fn sync_selected_page(
        &mut self,
        requested_tab: ServerSettingsTab,
        visible_tabs: &[ServerSettingsTab],
        cx: &mut Context<Self>,
    ) {
        if self.last_synced_tab == Some(requested_tab)
            && self.last_visible_tabs.as_slice() == visible_tabs
        {
            return;
        }
        self.last_synced_tab = Some(requested_tab);
        self.last_visible_tabs = visible_tabs.to_vec();

        let page_ix = visible_tabs
            .iter()
            .position(|tab| *tab == requested_tab)
            .unwrap_or(0);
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

    // Builds the Overview `SettingPage` (server icon/name, auth policy, security, ServerCard copy).
    fn build_overview_page(&self, profile: &ServerProfile, snap: &ServerSnapshot) -> SettingPage {
        let store = self.store.clone();
        let name_input = self.server_name_input.clone();
        let can_manage = snap.has_server_perm(Permission::ServerManage);
        let card = profile.card.clone();
        let card_url = profile.card.without_invite().to_canonical_url();
        let server_name = snap.server_name.clone();
        let server_etag = snap.server_etag.clone();
        let server_version = snap.server_version.clone();
        let protocol_version = format!("v{}", profile.metadata.protocol_version);
        let features = profile.metadata.features.clone();
        let auth_mode = profile.auth_status.mode;
        let zp_issuer = profile
            .auth_status
            .zephyrpass
            .as_ref()
            .map(|z| z.issuer.clone());
        let is_tls = profile.card.tls;
        let full_fingerprint = profile.card.fingerprint.clone();
        let display_fingerprint = full_fingerprint
            .as_deref()
            .map(format_middle_ellipsized_fingerprint);

        let mut info_group =
            SettingGroup::new().title(t!("app.server_settings.group_server_info").to_string());

        if !is_tls {
            info_group = info_group.item(
                SettingItem::render(|_, _, cx| {
                    status_banner(
                        "overview-plain-warn",
                        BannerTone::Warning,
                        t!("app.banner.plaintext_mode"),
                        cx,
                    )
                })
                .id("overview-plaintext-alert")
                .keywords([t!("app.server_menu.plaintext_badge").to_string()]),
            );
        }

        info_group = info_group
            .item(
                SettingItem::render({
                    let store = store.clone();
                    move |options, _, cx| {
                        let store_ref = store.read(cx);
                        let Some(snap) = store_ref.snapshot().cloned() else {
                            return div().into_any_element();
                        };
                        let has_icon = snap.server_icon.is_some();
                        let icon_image =
                            store_ref.avatar_source(snap.server_icon.as_deref());
                        let uploading = store_ref.is_pending(&PendingOp::UploadServerIcon);
                        let deleting = store_ref.is_pending(&PendingOp::DeleteServerIcon);
                        let upload_progress = store_ref.server_icon_upload_progress();
                        let size = options.size();

                        v_flex()
                            .w_full()
                            .gap_3()
                            .child(setting_item_row(
                                t!("app.server_settings.overview.server_icon"),
                                can_manage
                                    .then(|| t!("app.personal_settings.avatar_constraints").into()),
                                true,
                                h_flex()
                                    .flex_shrink_0()
                                    .items_center()
                                    .gap_3()
                                    .child(server_icon_view(
                                        &snap.server_name,
                                        icon_image,
                                        ui_px(40., cx),
                                        cx.theme().secondary,
                                        cx.theme().secondary_foreground,
                                    ))
                                    .when(can_manage, |row| {
                                        let store_up = store.clone();
                                        let store_del = store.clone();
                                        row.child(
                                            hover_button(
                                                "overview-upload-icon",
                                                HoverButtonKind::Primary,
                                                move |btn| {
                                                    btn.with_size(size)
                                                        .label(t!(
                                                            "app.server_settings.overview.upload_icon"
                                                        ))
                                                        .on_click(move |_, window, cx| {
                                                            with_store(&store_up, cx, |s, cx| {
                                                                s.pick_and_upload_server_icon(
                                                                    window, cx,
                                                                );
                                                            });
                                                        })
                                                },
                                            )
                                            .loading(uploading)
                                            .disabled(deleting),
                                        )
                                        .when(has_icon, |row| {
                                            row.child(
                                                hover_button(
                                                    "overview-delete-icon",
                                                    HoverButtonKind::DangerOutline,
                                                    move |btn| {
                                                        btn.with_size(size)
                                                            .label(t!(
                                                                "app.server_settings.overview.delete_icon"
                                                            ))
                                                            .on_click(move |_, window, cx| {
                                                                with_store(
                                                                    &store_del,
                                                                    cx,
                                                                    |s, cx| {
                                                                        s.set_server_icon(
                                                                            None, window, cx,
                                                                        );
                                                                    },
                                                                );
                                                            })
                                                    },
                                                )
                                                .loading(deleting)
                                                .disabled(uploading),
                                            )
                                        })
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
                                                        .text_color(cx.theme().muted_foreground)
                                                        .child(t!(
                                                            "app.server_settings.overview.uploading_icon"
                                                        )),
                                                )
                                                .child(
                                                    div()
                                                        .font_features(tabular_numerals())
                                                        .text_color(cx.theme().muted_foreground)
                                                        .child(format!("{:.0}%", pct)),
                                                ),
                                        )
                                        .child(
                                            Progress::new("server-icon-upload-progress")
                                                .small()
                                                .value(pct),
                                        ),
                                )
                            })
                            .into_any_element()
                    }
                })
                .id("overview-server-icon")
                .keywords([
                    t!("app.server_settings.overview.server_icon").to_string(),
                    "icon".to_string(),
                ]),
            )
            .item(
                SettingItem::new(
                    t!("app.server_settings.overview.server_name").to_string(),
                    SettingField::render({
                        let store = store.clone();
                        let name_input = name_input.clone();
                        move |options, _, cx| {
                            if !can_manage {
                                return div()
                                    .max_w_64()
                                    .line_height(ui_rem(20.))
                                    .truncate()
                                    .text_sm()
                                    .font_semibold()
                                    .child(server_name.clone())
                                    .into_any_element();
                            }
                            let size = options.size();
                            let saving = store
                                .read(cx)
                                .is_pending(&PendingOp::UpdateServerProfile);
                            let etag = server_etag.clone();
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    Input::new(&name_input)
                                        .with_size(size)
                                        .w_64()
                                        .disabled(saving),
                                )
                                .child(
                                    hover_button(
                                        "overview-save-server-name",
                                        HoverButtonKind::Primary,
                                        {
                                            let store = store.clone();
                                            let name_input = name_input.clone();
                                            move |btn| {
                                                btn.with_size(size)
                                                    .label(t!("app.common.save"))
                                                    .on_click(move |_, window, cx| {
                                                        let name = name_input.read(cx).value();
                                                        let if_match = etag.clone();
                                                        with_store(&store, cx, |s, cx| {
                                                            s.update_server_profile(
                                                                if_match, &name, window, cx,
                                                            );
                                                        });
                                                    })
                                            }
                                        },
                                    )
                                    .loading(saving),
                                )
                                .into_any_element()
                        }
                    }),
                )
                .id("overview-server-name"),
            )
            .item(
                SettingItem::new(
                    t!("app.server_settings.overview.server_version").to_string(),
                    SettingField::render(move |_, _, _| {
                        div()
                            .text_sm()
                            .font_semibold()
                            .child(server_version.clone())
                    }),
                )
                .id("overview-server-version"),
            )
            .item(
                SettingItem::new(
                    t!("app.server_settings.overview.protocol_version").to_string(),
                    SettingField::render(move |_, _, _| {
                        div()
                            .text_sm()
                            .font_semibold()
                            .child(protocol_version.clone())
                    }),
                )
                .id("overview-protocol-version"),
            )
            .item(
                SettingItem::new(
                    t!("app.server_settings.overview.auth_mode").to_string(),
                    SettingField::render(move |_, _, cx| {
                        h_flex()
                            .flex_wrap()
                            .items_center()
                            .gap_1p5()
                            .child(secondary_tag(localized_auth_mode(auth_mode)))
                            .when_some(zp_issuer.clone(), |row, issuer| {
                                row.child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(issuer),
                                )
                            })
                    }),
                )
                .id("overview-auth-mode"),
            )
            .item(
                SettingItem::new(
                    t!("app.server_settings.overview.features").to_string(),
                    SettingField::render(move |_, _, _| {
                        h_flex().flex_wrap().gap_1p5().children(
                            features
                                .iter()
                                .map(|feat| secondary_tag(localized_feature_name(feat))),
                        )
                    }),
                )
                .id("overview-features"),
            )
            .item(
                SettingItem::new(
                    t!("app.server_settings.overview.transport_security").to_string(),
                    SettingField::render(move |_, _, _| {
                        if is_tls {
                            let full_fp = full_fingerprint.clone();
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(server_transport_badge(&card))
                                .when_some(display_fingerprint.clone(), |row, fp_short| {
                                    row.child(
                                        div()
                                            .text_sm()
                                            .font_semibold()
                                            .font_features(tabular_numerals())
                                            .child(fp_short),
                                    )
                                })
                                .when_some(full_fp, |row, fp| {
                                    row.child(hover_button(
                                        "overview-copy-fp",
                                        HoverButtonKind::Ghost,
                                        move |btn| {
                                            btn.small()
                                                .icon(Icon::new(IconName::Copy))
                                                .tooltip(t!("app.common.copy"))
                                                .on_click(move |_, window, cx| {
                                                    AppStore::copy_text(fp.clone(), window, cx);
                                                })
                                        },
                                    ))
                                })
                                .into_any_element()
                        } else {
                            server_transport_badge(&card).into_any_element()
                        }
                    }),
                )
                .id("overview-transport-security"),
            );

        SettingPage::new(t!("app.server_settings.tab_overview").to_string())
            .icon(IconName::Server)
            .default_open(true)
            .resettable(false)
            .group(info_group)
            .group(
                SettingGroup::new()
                    .title(t!("app.server_settings.group_share").to_string())
                    .item(
                        SettingItem::new(
                            t!("app.server_menu.copy_card").to_string(),
                            SettingField::render(move |options, _, _| {
                                let url = card_url.clone();
                                hover_labeled_button(
                                    "overview-copy-card",
                                    HoverButtonKind::Primary,
                                    IconName::Copy,
                                    t!("app.server_menu.copy_card"),
                                    options.size(),
                                    false,
                                    move |btn| {
                                        btn.on_click(move |_, window, cx| {
                                            AppStore::copy_text(url.clone(), window, cx);
                                        })
                                    },
                                )
                            }),
                        )
                        .id("overview-copy-card-item")
                        .keywords(["ServerCard".to_string(), "URL".to_string()]),
                    ),
            )
    }

    // Builds the Channels & Groups `SettingPage` wrapping the two-pane tree + Basic/ACL workspace.
    fn build_channels_page(&self, view: Entity<Self>) -> SettingPage {
        SettingPage::new(t!("app.server_settings.tab_channels").to_string())
            .icon(IconName::Volume2)
            .resettable(false)
            .group(
                SettingGroup::new().variant(GroupBoxVariant::Normal).item(
                    SettingItem::render(move |_, window, cx| {
                        view.update(cx, |this, cx| {
                            let Some(snap) = this.store.read(cx).snapshot().cloned() else {
                                return div().into_any_element();
                            };
                            this.render_channels_tab(&snap, window, cx)
                                .into_any_element()
                        })
                    })
                    .id("srv-channels-workspace")
                    .keywords([
                        t!("app.server_settings.tab_channels").to_string(),
                        t!("app.server_settings.channels.tab_basic").to_string(),
                        t!("app.server_settings.channels.tab_acl").to_string(),
                        "ACL".to_string(),
                    ]),
                ),
            )
    }

    // Builds the Members management `SettingPage`.
    fn build_members_page(&self, view: Entity<Self>) -> SettingPage {
        SettingPage::new(t!("app.server_settings.tab_members").to_string())
            .icon(IconName::Users)
            .resettable(false)
            .group(
                SettingGroup::new().variant(GroupBoxVariant::Normal).item(
                    SettingItem::render(move |_, window, cx| {
                        view.update(cx, |this, cx| {
                            let Some(snap) = this.store.read(cx).snapshot().cloned() else {
                                return div().into_any_element();
                            };
                            this.render_members_tab(&snap, window, cx)
                                .into_any_element()
                        })
                    })
                    .id("srv-members-workspace")
                    .keywords([
                        t!("app.server_settings.tab_members").to_string(),
                        t!("app.server_settings.members.ban").to_string(),
                        t!("app.server_settings.mutes.sub_muted").to_string(),
                        t!("app.server_settings.tab_mutes").to_string(),
                    ]),
                ),
            )
    }

    // Builds the Invites management `SettingPage`.
    fn build_invites_page(&self, view: Entity<Self>) -> SettingPage {
        SettingPage::new(t!("app.server_settings.tab_invites").to_string())
            .icon(IconName::KeyRound)
            .resettable(false)
            .group(
                SettingGroup::new().variant(GroupBoxVariant::Normal).item(
                    SettingItem::render(move |_, window, cx| {
                        view.update(cx, |this, cx| {
                            let Some(profile) = this.store.read(cx).active_server().cloned() else {
                                return div().into_any_element();
                            };
                            let Some(snap) = this.store.read(cx).snapshot().cloned() else {
                                return div().into_any_element();
                            };
                            this.render_invites_tab(&profile, &snap, window, cx)
                                .into_any_element()
                        })
                    })
                    .id("srv-invites-workspace")
                    .keywords([
                        t!("app.server_settings.tab_invites").to_string(),
                        t!("app.server_settings.invites.create_invite").to_string(),
                    ]),
                ),
            )
    }

    // Builds the Roles, Bindings, Permission Matrix, and Owner Transfer `SettingPage`.
    fn build_rbac_page(&self, view: Entity<Self>) -> SettingPage {
        SettingPage::new(t!("app.server_settings.tab_rbac").to_string())
            .icon(IconName::Shield)
            .resettable(false)
            .group(
                SettingGroup::new().variant(GroupBoxVariant::Normal).item(
                    SettingItem::render(move |_, window, cx| {
                        view.update(cx, |this, cx| {
                            let Some(snap) = this.store.read(cx).snapshot().cloned() else {
                                return div().into_any_element();
                            };
                            this.render_rbac_tab(&snap, window, cx).into_any_element()
                        })
                    })
                    .id("srv-rbac-workspace")
                    .keywords([
                        t!("app.server_settings.tab_rbac").to_string(),
                        t!("app.server_settings.rbac.sub_roles").to_string(),
                        t!("app.server_settings.rbac.sub_bindings").to_string(),
                        t!("app.server_settings.rbac.sub_config").to_string(),
                        t!("app.server_settings.rbac.sub_transfer").to_string(),
                        "RBAC".to_string(),
                    ]),
                ),
            )
    }

    // Builds the Server Runtime Metrics `SettingPage` (`server.metrics`).
    fn build_metrics_page(&self, cx: &App) -> SettingPage {
        let store = self.store.clone();
        let header_style = StyleRefinement::default().h(ui_rem(56.)).justify_center();

        let page = SettingPage::new(t!("app.server_settings.tab_metrics").to_string())
            .icon(IconName::Activity)
            .default_open(true)
            .resettable(false)
            .header_style(&header_style);

        let metrics_res = store.read(cx).metrics_resource();
        if let Some(err) = metrics_res.error().cloned()
            && metrics_res.data().is_none()
        {
            return page.group(
                SettingGroup::new().item(
                    SettingItem::render(move |_, _, cx| {
                        let retry_store = store.clone();
                        render_resource_error(
                            "metrics-load-error",
                            &err,
                            move |_, cx| {
                                with_store(&retry_store, cx, |s, cx| s.retry_metrics(cx));
                            },
                            cx,
                        )
                    })
                    .id("metrics-load-error-item"),
                ),
            );
        }

        page
            .group(
                SettingGroup::new()
                    .title(t!("app.server_settings.group_connections").to_string())
                    .item(
                        SettingItem::render({
                            let store = store.clone();
                            move |_, _, cx| {
                                let Some(metrics) =
                                    store.read(cx).metrics_resource().data().cloned()
                                else {
                                    return h_flex()
                                        .w_full()
                                        .flex_wrap()
                                        .gap_3()
                                        .children((0..5).map(|_| metric_kpi_skeleton(cx)))
                                        .into_any_element();
                                };
                                h_flex()
                                    .w_full()
                                    .flex_wrap()
                                    .gap_3()
                                    .child(metric_kpi(
                                        t!("app.server_settings.metrics.http_conns").into(),
                                        metrics.http_connections.to_string(),
                                        cx,
                                    ))
                                    .child(metric_kpi(
                                        t!("app.server_settings.metrics.ws_conns").into(),
                                        metrics.websocket_connections.to_string(),
                                        cx,
                                    ))
                                    .child(metric_kpi(
                                        t!("app.server_settings.metrics.udp_sessions").into(),
                                        metrics.udp_sessions.to_string(),
                                        cx,
                                    ))
                                    .child(metric_kpi(
                                        t!("app.server_settings.metrics.relay_pps").into(),
                                        format!("{:.0}", metrics.relay_packets_per_second),
                                        cx,
                                    ))
                                    .child(metric_kpi(
                                        t!("app.server_settings.metrics.relay_drop").into(),
                                        format!("{:.2}%", metrics.relay_drop_ratio * 100.0),
                                        cx,
                                    ))
                                    .into_any_element()
                            }
                        })
                        .id("metrics-connections")
                        .keywords([
                            t!("app.server_settings.metrics.http_conns").to_string(),
                            t!("app.server_settings.metrics.ws_conns").to_string(),
                            t!("app.server_settings.metrics.udp_sessions").to_string(),
                        ]),
                    ),
            )
            .group(
                SettingGroup::new()
                    .title(t!("app.server_settings.metrics.load_status").to_string())
                    .item(
                        SettingItem::new(
                            t!("app.server_settings.metrics.load_status").to_string(),
                            SettingField::render({
                                let store = store.clone();
                                move |_, _, cx| {
                                    let Some(metrics) =
                                        store.read(cx).metrics_resource().data().cloned()
                                    else {
                                        return Skeleton::new()
                                            .w(ui_rem(72.))
                                            .h(ui_rem(22.))
                                            .rounded_md()
                                            .into_any_element();
                                    };
                                    if metrics.load.overloaded {
                                        warning_tag(t!("app.voice.congestion_overloaded"))
                                            .into_any_element()
                                    } else {
                                        success_tag(t!("app.voice.congestion_normal"))
                                            .into_any_element()
                                    }
                                }
                            }),
                        )
                        .id("metrics-load-state"),
                    )
                    .item(
                        SettingItem::new(
                            t!("app.server_settings.metrics.soft_hard_limits").to_string(),
                            SettingField::render({
                                let store = store.clone();
                                move |_, _, cx| {
                                    let Some(metrics) =
                                        store.read(cx).metrics_resource().data().cloned()
                                    else {
                                        return Skeleton::new()
                                            .w(ui_rem(220.))
                                            .h(ui_rem(16.))
                                            .rounded_sm()
                                            .into_any_element();
                                    };
                                    div()
                                        .text_sm()
                                        .font_semibold()
                                        .font_features(tabular_numerals())
                                        .child(format!(
                                            "{} {}/{} pps · {} {}/{} pps",
                                            t!("app.server_settings.metrics.global_limit"),
                                            metrics.load.soft_global_pps,
                                            metrics.load.hard_global_pps,
                                            t!("app.server_settings.metrics.session_limit"),
                                            metrics.load.soft_session_pps,
                                            metrics.load.hard_session_pps
                                        ))
                                        .into_any_element()
                                }
                            }),
                        )
                        .id("metrics-load-limits"),
                    ),
            )
            .group(
                SettingGroup::new()
                    .title(t!("app.server_settings.metrics.queue_utilization").to_string())
                    .item(
                        SettingItem::render({
                            let store = store.clone();
                            move |_, _, cx| {
                                let Some(metrics) =
                                    store.read(cx).metrics_resource().data().cloned()
                                else {
                                    return v_flex()
                                        .w_full()
                                        .gap_3()
                                        .child(
                                            h_flex()
                                                .justify_between()
                                                .child(
                                                    Skeleton::new()
                                                        .secondary()
                                                        .w(ui_rem(120.))
                                                        .h(ui_rem(12.))
                                                        .rounded_sm(),
                                                )
                                                .child(
                                                    Skeleton::new()
                                                        .secondary()
                                                        .w(ui_rem(88.))
                                                        .h(ui_rem(12.))
                                                        .rounded_sm(),
                                                ),
                                        )
                                        .child(
                                            Skeleton::new()
                                                .w_full()
                                                .h(ui_rem(8.))
                                                .rounded_full(),
                                        )
                                        .child(
                                            div()
                                                .w_full()
                                                .pt_2()
                                                .border_t_1()
                                                .border_color(cx.theme().border)
                                                .grid()
                                                .grid_cols(4)
                                                .gap_x_4()
                                                .gap_y_3()
                                                .children((0..8).map(|_| {
                                                    v_flex()
                                                        .w_full()
                                                        .gap_1p5()
                                                        .child(
                                                            h_flex()
                                                                .justify_between()
                                                                .child(
                                                                    Skeleton::new()
                                                                        .secondary()
                                                                        .w(ui_rem(48.))
                                                                        .h(ui_rem(12.))
                                                                        .rounded_sm(),
                                                                )
                                                                .child(
                                                                    Skeleton::new()
                                                                        .secondary()
                                                                        .w(ui_rem(28.))
                                                                        .h(ui_rem(12.))
                                                                        .rounded_sm(),
                                                                ),
                                                        )
                                                        .child(
                                                            Skeleton::new()
                                                                .w_full()
                                                                .h(ui_rem(4.))
                                                                .rounded_full(),
                                                        )
                                                })),
                                        )
                                        .into_any_element();
                                };
                                v_flex()
                                    .w_full()
                                    .gap_3()
                                    .child(
                                        h_flex()
                                            .justify_between()
                                            .items_center()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_medium()
                                                    .text_color(cx.theme().muted_foreground)
                                                    .child(t!(
                                                        "app.server_settings.metrics.queue_total_shards"
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_features(tabular_numerals())
                                                    .child(format!(
                                                        "{}/{} ({:.0}%)",
                                                        metrics.queue.items,
                                                        metrics.queue.item_capacity,
                                                        metrics.queue.utilization * 100.0
                                                    )),
                                            ),
                                    )
                                    .child(
                                        Progress::new("queue-total-bar")
                                            .value((metrics.queue.utilization * 100.0) as f32)
                                            .color(if metrics.queue.utilization >= 0.75 {
                                                cx.theme().warning
                                            } else {
                                                cx.theme().primary
                                            }),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .pt_2()
                                            .border_t_1()
                                            .border_color(cx.theme().border)
                                            .grid()
                                            .grid_cols(4)
                                            .gap_x_4()
                                            .gap_y_3()
                                            .children(
                                                metrics
                                                    .queue
                                                    .shard_utilization
                                                    .iter()
                                                    .enumerate()
                                                    .map(|(idx, util)| {
                                                        v_flex()
                                                            .w_full()
                                                            .min_w_0()
                                                            .gap_1p5()
                                                            .child(
                                                                h_flex()
                                                                    .justify_between()
                                                                    .text_xs()
                                                                    .child(
                                                                        div()
                                                                            .text_color(
                                                                                cx.theme()
                                                                                    .muted_foreground,
                                                                            )
                                                                            .child(format!(
                                                                                "{} {idx}",
                                                                                t!(
                                                                                    "app.server_settings.metrics.shard"
                                                                                )
                                                                            )),
                                                                    )
                                                                    .child(
                                                                        div()
                                                                            .font_features(
                                                                                tabular_numerals(),
                                                                            )
                                                                            .child(format!(
                                                                                "{:.0}%",
                                                                                util * 100.0
                                                                            )),
                                                                    ),
                                                            )
                                                            .child(
                                                                Progress::new(("shard-bar", idx))
                                                                    .xsmall()
                                                                    .value((*util * 100.0) as f32),
                                                            )
                                                    }),
                                            ),
                                    )
                                    .into_any_element()
                            }
                        })
                        .id("metrics-queue")
                        .keywords([
                            t!("app.server_settings.metrics.queue_utilization").to_string(),
                            t!("app.server_settings.metrics.shard").to_string(),
                        ]),
                    ),
            )
            .group(
                SettingGroup::new()
                    .title(t!("app.server_settings.group_latency").to_string())
                    .item(
                        SettingItem::render(move |_, _, cx| {
                            let Some(metrics) = store.read(cx).metrics_resource().data().cloned()
                            else {
                                return h_flex()
                                    .w_full()
                                    .flex_wrap()
                                    .gap_3()
                                    .children((0..3).map(|_| metric_kpi_skeleton(cx)))
                                    .into_any_element();
                            };
                            h_flex()
                                .w_full()
                                .flex_wrap()
                                .gap_3()
                                .child(metric_kpi(
                                    t!("app.server_settings.metrics.relay_p95").into(),
                                    format!("{} ms", metrics.relay_p95_latency_ms),
                                    cx,
                                ))
                                .child(metric_kpi(
                                    t!("app.server_settings.metrics.pub_latency").into(),
                                    format!("{} ms", metrics.state_publication_latency_ms),
                                    cx,
                                ))
                                .child(metric_kpi(
                                    t!("app.server_settings.metrics.snapshot_latency").into(),
                                    format!("{} ms", metrics.snapshot_latency_ms),
                                    cx,
                                ))
                                .into_any_element()
                        })
                        .id("metrics-latency")
                        .keywords([
                            t!("app.server_settings.metrics.relay_p95").to_string(),
                            t!("app.server_settings.metrics.pub_latency").to_string(),
                        ]),
                    ),
            )
    }
}

impl Render for ServerSettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_localized_placeholders(window, cx);
        let Some(profile) = self.store.read(cx).active_server().cloned() else {
            return div().into_any_element();
        };
        let Some(snap) = self.store.read(cx).snapshot().cloned() else {
            return div().into_any_element();
        };
        self.sync_server_name_input(&profile.id, &snap.server_name, window, cx);
        let requested_tab = match self.store.read(cx).active_overlay() {
            ActiveOverlay::ServerSettings(tab) => tab,
            _ => ServerSettingsTab::Overview,
        };
        let conflict = self.store.read(cx).precondition_conflict();
        let view = cx.entity().clone();

        // Collect permission-gated sections and matching ordered tab list.
        let mut visible_tabs = Vec::new();
        let mut general_section =
            SettingSection::new(t!("app.server_settings.section_general").to_string())
                .page(self.build_overview_page(&profile, &snap));
        visible_tabs.push(ServerSettingsTab::Overview);

        if snap.can_open_channel_management() {
            general_section = general_section.page(self.build_channels_page(view.clone()));
            visible_tabs.push(ServerSettingsTab::Channels);
        }

        let mut community_pages = Vec::new();
        if snap.has_server_perm(Permission::UserRead)
            || snap.has_perm_anywhere(Permission::MemberMute)
        {
            community_pages.push(self.build_members_page(view.clone()));
            visible_tabs.push(ServerSettingsTab::Members);
        }
        if snap.has_server_perm(Permission::InviteManage) {
            community_pages.push(self.build_invites_page(view.clone()));
            visible_tabs.push(ServerSettingsTab::Invites);
        }
        if snap.has_server_perm(Permission::RoleManage) || snap.is_owner() {
            community_pages.push(self.build_rbac_page(view.clone()));
            visible_tabs.push(ServerSettingsTab::Rbac);
        }

        let show_metrics = snap.has_server_perm(Permission::ServerMetrics);
        if show_metrics {
            visible_tabs.push(ServerSettingsTab::Metrics);
        }

        self.sync_selected_page(requested_tab, &visible_tabs, cx);

        let ui_scale_pct = u32::from(self.store.read(cx).ui_scale().percent());
        let (sidebar_w, sidebar_range) = scaled_settings_sidebar(cx);
        let mut settings = Settings::new(("server-admin-settings", ui_scale_pct))
            .state(&self.settings_state)
            .with_group_variant(GroupBoxVariant::Outline)
            .sidebar_width(sidebar_w)
            .sidebar_size_range(sidebar_range)
            .section(general_section);

        if !community_pages.is_empty() {
            settings = settings.section(
                SettingSection::new(t!("app.server_settings.section_community").to_string())
                    .pages(community_pages),
            );
        }

        if show_metrics {
            settings = settings.section(
                SettingSection::new(t!("app.server_settings.section_diagnostics").to_string())
                    .page(self.build_metrics_page(cx)),
            );
        }

        let active_page_ix = self.settings_state.read(cx).selected_index().page_ix;
        let is_metrics_active =
            visible_tabs.get(active_page_ix) == Some(&ServerSettingsTab::Metrics);
        if is_metrics_active {
            self.store.update(cx, |s, cx| s.ensure_metrics(cx));
        }
        let metrics_busy = self.store.read(cx).metrics_resource().is_busy();
        let reloading_conflict = self.store.read(cx).is_pending(&PendingOp::ReloadConflict);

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
                            .child(section_heading(t!("app.server_settings.title")).flex_shrink_0())
                            .child(secondary_tag(
                                div()
                                    .max_w(ui_rem(260.))
                                    .truncate()
                                    .child(snap.server_name.clone()),
                            )),
                    )
                    .child(hover_labeled_button(
                        "srv-settings-close",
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
            .when(conflict, |col| {
                col.child(
                    h_flex()
                        .px_4()
                        .py_2()
                        .gap_3()
                        .flex_shrink_0()
                        .items_center()
                        .justify_between()
                        .bg(cx.theme().secondary)
                        .border_b_1()
                        .border_color(cx.theme().warning)
                        .child(
                            IconLabel::new(
                                IconName::TriangleAlert,
                                t!("app.banner.precondition_failed"),
                            )
                            .xsmall()
                            .color(cx.theme().warning),
                        )
                        .child({
                            let on_reload = cx.listener(|this, _, window, cx| {
                                this.channels.hydrated_key.clear();
                                this.rbac.config_hydrated_key.clear();
                                let store = this.store.clone();
                                with_store(&store, cx, |s, cx| {
                                    s.reload_after_conflict(window, cx);
                                });
                            });
                            hover_button(
                                "conflict-reload-btn",
                                HoverButtonKind::Primary,
                                move |btn| {
                                    btn.small()
                                        .label(t!("app.common.reload_latest"))
                                        .on_click(on_reload)
                                },
                            )
                            .loading(reloading_conflict)
                        }),
                )
            })
            .child(
                // Anchor the Metrics refresh action against the full settings pane rather than
                // `SettingPage::title_suffix`, because Taffy scopes absolute children to the
                // shrink-wrapped title flex box rather than the full-width page header.
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(settings)
                    .when(is_metrics_active, |pane| {
                        let store = self.store.clone();
                        pane.child(
                            div()
                                .absolute()
                                .top_0()
                                .right_4()
                                .h(ui_rem(56.))
                                .flex()
                                .items_center()
                                .child(hover_labeled_button(
                                    "metrics-refresh",
                                    HoverButtonKind::Outline,
                                    IconName::RefreshCw,
                                    t!("app.common.refresh"),
                                    Size::Small,
                                    metrics_busy,
                                    move |btn| {
                                        btn.on_click(move |_, _, cx| {
                                            with_store(&store, cx, |s, cx| s.refresh_metrics(cx));
                                        })
                                    },
                                )),
                        )
                    }),
            )
            .into_any_element()
    }
}

// Formats an SPKI SHA-256 fingerprint as plain text with middle ellipsis when longer than 30 chars.
fn format_middle_ellipsized_fingerprint(fp: &str) -> String {
    let chars: Vec<char> = fp.chars().collect();
    if chars.len() <= 30 {
        return fp.to_string();
    }
    let head: String = chars.iter().take(14).collect();
    let tail: String = chars.iter().skip(chars.len() - 14).collect();
    format!("{head}…{tail}")
}

// Renders a responsive metrics KPI box that stretches evenly across available row width.
fn metric_kpi(label: SharedString, value: String, cx: &App) -> impl IntoElement {
    compact_card(cx)
        .flex_1()
        .min_w(ui_rem(136.))
        .gap_1()
        .child(meta_text(label, cx))
        .child(modal_heading(value).font_features(tabular_numerals()))
}

// Renders an animated skeleton placeholder matching `metric_kpi` geometry during initial fetch.
fn metric_kpi_skeleton(cx: &App) -> impl IntoElement {
    compact_card(cx)
        .flex_1()
        .min_w(ui_rem(136.))
        .gap_2()
        .child(
            Skeleton::new()
                .secondary()
                .w(ui_rem(84.))
                .h(ui_rem(12.))
                .rounded_sm(),
        )
        .child(Skeleton::new().w(ui_rem(54.)).h(ui_rem(22.)).rounded_sm())
}
