//! Active moderation mutes list (`voice`, `desktop_audio`, `text`) with searchable scope
//! filtering, segmented type filtering, and unmute controls. Creating new mutes is handled via
//! the right-click member context menu dialog.

use crate::app::{PendingOp, with_store};
use crate::ui::components::{
    HoverButtonKind, format_relative_expiry, hover_button, hover_labeled_button,
    render_list_skeleton, render_resource_error, secondary_tag, setting_divided_row,
    setting_select_row, warning_tag,
};
use crate::ui::dialogs::{open_create_mute_dialog, open_edit_mute_dialog};
use crate::ui::select_items::{ScopeOption, build_scope_groups, scope_sync_key};
use crate::ui::server_settings::ServerSettingsView;
use crate::ui::tokens::ui_rem;
use client_core::model::*;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, Size, StyledExt as _,
    button::{Toggle, ToggleGroup, ToggleVariants as _},
    group_box::{GroupBox, GroupBoxVariants as _},
    h_flex,
    select::{SearchableVec, SelectEvent, SelectGroup, SelectState},
    spinner::Spinner,
    v_flex,
};
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, SharedString, Styled as _,
    Subscription, Window, div, prelude::FluentBuilder as _,
};
use rust_i18n::t;

/// Filter state for the Muted Members list inside the Members management page.
pub struct MutesTabState {
    /// Active queried scope.
    pub scope: ScopeRef,
    /// Searchable scope dropdown state.
    pub scope_select: Entity<SelectState<SearchableVec<SelectGroup<ScopeOption>>>>,
    /// Last synced topology/locale key for `scope_select`.
    scope_sync_key: String,
    /// Optional mute kind filter (`None` means All).
    pub kind_filter: Option<MuteKind>,
    _sub: Subscription,
}

impl MutesTabState {
    /// Initializes default server-wide mute list filters and scope dropdown state.
    pub fn new(window: &mut Window, cx: &mut Context<ServerSettingsView>) -> Self {
        let scope_select = cx.new(|cx| {
            SelectState::new(SearchableVec::new(Vec::new()), None, window, cx).searchable(true)
        });
        let sub = cx.subscribe_in(
            &scope_select,
            window,
            |this, _, event: &SelectEvent<SearchableVec<SelectGroup<ScopeOption>>>, _, cx| {
                if let SelectEvent::Confirm(Some(scope)) = event {
                    this.mutes.scope = *scope;
                    cx.notify();
                }
            },
        );
        Self {
            scope: ScopeRef::server(),
            scope_select,
            scope_sync_key: String::new(),
            kind_filter: None,
            _sub: sub,
        }
    }

    // Rebuilds dropdown items only when server topology or locale changes.
    fn sync_scope_options(
        &mut self,
        snap: &ServerSnapshot,
        locale_tag: &str,
        window: &mut Window,
        cx: &mut Context<ServerSettingsView>,
    ) {
        let key = scope_sync_key(snap, locale_tag);
        if self.scope_sync_key == key {
            return;
        }
        self.scope_sync_key = key;
        let groups = build_scope_groups(snap);
        let selected = self.scope;
        self.scope_select.update(cx, |state, cx| {
            state.set_items(groups, window, cx);
            state.set_selected_value(&selected, window, cx);
        });
    }
}

const FILTER_OPTIONS: [Option<MuteKind>; 4] = [
    None,
    Some(MuteKind::Voice),
    Some(MuteKind::DesktopAudio),
    Some(MuteKind::Text),
];

impl ServerSettingsView {
    /// Renders the active moderation mutes list (`member.mute`) with searchable scope filtering,
    /// segmented mute-kind filtering, and unmute / make-permanent controls.
    pub(crate) fn render_mutes_tab(
        &mut self,
        snap: &ServerSnapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let store = self.store.clone();
        let locale_tag = store.read(cx).locale().code();
        self.mutes.sync_scope_options(snap, locale_tag, window, cx);

        let scope = self.mutes.scope;
        let filter = self.mutes.kind_filter;
        store.update(cx, |s, cx| s.ensure_mutes(scope, filter, cx));
        let mutes_res = store.read(cx).mutes_resource(scope, filter).cloned();
        let mutes = mutes_res.as_ref().and_then(|res| res.data().cloned());
        let mutes_err = mutes_res.as_ref().and_then(|res| res.error().cloned());
        let users_by_id = snap.user_index();

        v_flex()
            .w_full()
            .gap_4()
            .child(
                GroupBox::new().id("mutes-filter-box").outline().child(
                    v_flex()
                        .w_full()
                        .gap_3()
                        .child(setting_select_row(
                            t!("app.server_settings.rbac.scope_type"),
                            &self.mutes.scope_select,
                            false,
                            t!("app.common.search_scope"),
                            false,
                            cx,
                        ))
                        .child(setting_divided_row(
                            t!("app.server_settings.mutes.kind"),
                            ToggleGroup::new("mute-filter-kind-group")
                                .outline()
                                .segmented()
                                .single()
                                .children(FILTER_OPTIONS.into_iter().enumerate().map(
                                    |(idx, opt)| {
                                        let label: SharedString = match opt {
                                            None => t!("app.common.all").into(),
                                            Some(kind) => mute_kind_label(kind),
                                        };
                                        Toggle::new(("mute-filter-opt", idx))
                                            .px_2p5()
                                            .label(label)
                                            .checked(filter == opt)
                                    },
                                ))
                                .on_click(cx.listener(|this, checks: &Vec<bool>, _, cx| {
                                    if let Some(idx) = checks.iter().position(|&c| c)
                                        && let Some(&next) = FILTER_OPTIONS.get(idx)
                                    {
                                        this.mutes.kind_filter = next;
                                        cx.notify();
                                    }
                                })),
                            cx,
                        ))
                        .child(
                            h_flex()
                                .w_full()
                                .justify_end()
                                .pt_3()
                                .border_t_1()
                                .border_color(cx.theme().border)
                                .child(hover_labeled_button(
                                    "mutes-create-btn",
                                    HoverButtonKind::Primary,
                                    IconName::Plus,
                                    t!("app.server_settings.mutes.create_mute"),
                                    Size::Small,
                                    false,
                                    {
                                        let store = store.clone();
                                        move |btn| {
                                            btn.on_click(move |_, window, cx| {
                                                open_create_mute_dialog(
                                                    store.clone(),
                                                    scope,
                                                    window,
                                                    cx,
                                                );
                                            })
                                        }
                                    },
                                )),
                        ),
                ),
            )
            .child(
                GroupBox::new()
                    .id("mutes-list-box")
                    .outline()
                    .child(match (mutes, mutes_err) {
                        (None, Some(err)) => {
                            let retry_store = store.clone();
                            render_resource_error(
                                "mutes-load-error",
                                &err,
                                move |_, cx| {
                                    with_store(&retry_store, cx, |s, cx| {
                                        s.retry_mutes(scope, filter, cx);
                                    });
                                },
                                cx,
                            )
                            .into_any_element()
                        }
                        (None, None) => render_list_skeleton(3, false, cx).into_any_element(),
                        (Some(mutes), _) => v_flex()
                            .w_full()
                            .when(mutes.is_empty(), |box_el| {
                                box_el.child(
                                    div()
                                        .text_sm()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(t!("app.server_settings.mutes.empty")),
                                )
                            })
                            .children(mutes.into_iter().enumerate().map(|(idx, mute)| {
                                let mid = mute.id;
                                let etag = mute.etag();
                                let nick = users_by_id
                                    .get(&mute.user_id)
                                    .map(|u| u.nickname.clone())
                                    .unwrap_or_else(|| mute.user_id.to_string());
                                let expiry_label = format_relative_expiry(
                                    mute.expires_at,
                                    t!("app.common.permanent").into(),
                                );
                                let row_busy =
                                    store.read(cx).is_pending(&PendingOp::MuteMutate(mid));
                                let mute_for_edit = mute.clone();
                                let nick_for_edit = nick.clone();

                                h_flex()
                                    .w_full()
                                    .gap_4()
                                    .justify_between()
                                    .items_center()
                                    .when(idx > 0, |row| {
                                        row.mt_3()
                                            .pt_3()
                                            .border_t_1()
                                            .border_color(cx.theme().border)
                                    })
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
                                                    .child(nick),
                                            )
                                            .when(!mute.reason.is_empty(), |col| {
                                                col.child(
                                                    div()
                                                        .w_full()
                                                        .line_height(ui_rem(16.))
                                                        .truncate()
                                                        .text_xs()
                                                        .text_color(cx.theme().muted_foreground)
                                                        .child(mute.reason.clone()),
                                                )
                                            }),
                                    )
                                    .child(
                                        h_flex()
                                            .w(ui_rem(216.))
                                            .flex_shrink_0()
                                            .items_center()
                                            .gap_1p5()
                                            .child(warning_tag(mute_kind_label(mute.kind)))
                                            .child(secondary_tag(expiry_label)),
                                    )
                                    .child(
                                        h_flex()
                                            .flex_shrink_0()
                                            .justify_end()
                                            .items_center()
                                            .gap_2()
                                            .when(row_busy, |row| {
                                                row.child(
                                                    Spinner::new()
                                                        .xsmall()
                                                        .color(cx.theme().primary),
                                                )
                                            })
                                            .child(
                                                hover_button(
                                                    ("mute-edit", mid.raw() as u64),
                                                    HoverButtonKind::Outline,
                                                    {
                                                        let store = store.clone();
                                                        move |btn| {
                                                            btn.small()
                                                                .label(t!("app.common.edit"))
                                                                .on_click(move |_, window, cx| {
                                                                    open_edit_mute_dialog(
                                                                        store.clone(),
                                                                        mute_for_edit.clone(),
                                                                        nick_for_edit.clone(),
                                                                        window,
                                                                        cx,
                                                                    );
                                                                })
                                                        }
                                                    },
                                                )
                                                .disabled(row_busy),
                                            )
                                            .child(
                                                hover_labeled_button(
                                                    ("mute-del", mid.raw() as u64),
                                                    HoverButtonKind::DangerOutline,
                                                    IconName::Mic,
                                                    t!("app.server_settings.mutes.unmute"),
                                                    Size::Small,
                                                    false,
                                                    {
                                                        let store = store.clone();
                                                        let etag = etag.clone();
                                                        move |btn| {
                                                            btn.on_click(move |_, window, cx| {
                                                                with_store(&store, cx, |s, cx| {
                                                                    s.delete_mute(
                                                                        mid, &etag, window, cx,
                                                                    );
                                                                });
                                                            })
                                                        }
                                                    },
                                                )
                                                .disabled(row_busy),
                                            ),
                                    )
                            }))
                            .into_any_element(),
                    }),
            )
    }
}

/// Maps a [`MuteKind`] to its localized short label.
pub(crate) fn mute_kind_label(kind: MuteKind) -> SharedString {
    match kind {
        MuteKind::Voice => t!("app.server_settings.mutes.kind_voice").into(),
        MuteKind::DesktopAudio => t!("app.server_settings.mutes.kind_desktop_audio").into(),
        MuteKind::Text => t!("app.server_settings.mutes.kind_text").into(),
    }
}
