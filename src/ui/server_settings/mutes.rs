//! Active moderation mutes list (`voice`, `desktop_audio`, `text`) with searchable scope
//! filtering, segmented type filtering, and unmute controls. Creating new mutes is handled via
//! the right-click member context menu dialog.

use crate::app::{PendingOp, with_store};
use crate::model::*;
use crate::ui::common::{labeled_button_loading, render_list_skeleton, secondary_tag, warning_tag};
use crate::ui::select_items::{ScopeOption, build_scope_groups, scope_sync_key};
use crate::ui::server_settings::ServerSettingsView;
use crate::ui::tokens::SETTINGS_SELECT_MENU_MAX_HEIGHT;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, Size, StyledExt as _,
    button::{Button, ButtonVariants as _, Toggle, ToggleGroup, ToggleVariants as _},
    group_box::{GroupBox, GroupBoxVariants as _},
    h_flex,
    select::{SearchableVec, Select, SelectEvent, SelectGroup, SelectState},
    spinner::Spinner,
    v_flex,
};
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, SharedString, Styled as _,
    Subscription, Window, div, prelude::FluentBuilder as _, px,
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
        let mutes = store
            .read(cx)
            .mutes_resource(scope, filter)
            .and_then(|res| res.data().cloned());
        let has_timed = mutes
            .as_ref()
            .is_some_and(|list| list.iter().any(|m| m.expires_at.is_some()));

        v_flex()
            .w_full()
            .gap_4()
            .child(
                GroupBox::new().id("mutes-filter-box").outline().child(
                    v_flex()
                        .w_full()
                        .gap_3()
                        .child(
                            h_flex()
                                .w_full()
                                .justify_between()
                                .items_center()
                                .gap_4()
                                .child(
                                    div()
                                        .text_sm()
                                        .line_height(px(20.))
                                        .flex_shrink_0()
                                        .child(t!("app.server_settings.rbac.scope_type")),
                                )
                                .child(
                                    div().w_64().flex_shrink_0().child(
                                        Select::new(&self.mutes.scope_select)
                                            .w_full()
                                            .menu_max_h(SETTINGS_SELECT_MENU_MAX_HEIGHT)
                                            .highlight_matches(true)
                                            .search_placeholder(
                                                t!("app.common.search_scope").to_string(),
                                            ),
                                    ),
                                ),
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .justify_between()
                                .items_center()
                                .gap_4()
                                .pt_3()
                                .border_t_1()
                                .border_color(cx.theme().border)
                                .child(
                                    div()
                                        .text_sm()
                                        .line_height(px(20.))
                                        .flex_shrink_0()
                                        .child(t!("app.server_settings.mutes.kind")),
                                )
                                .child(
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
                                        .on_click(cx.listener(
                                            |this, checks: &Vec<bool>, _, cx| {
                                                if let Some(idx) = checks.iter().position(|&c| c)
                                                    && let Some(&next) = FILTER_OPTIONS.get(idx)
                                                {
                                                    this.mutes.kind_filter = next;
                                                    cx.notify();
                                                }
                                            },
                                        )),
                                ),
                        ),
                ),
            )
            .child(
                GroupBox::new()
                    .id("mutes-list-box")
                    .outline()
                    .child(match mutes {
                        None => render_list_skeleton(3, false, cx).into_any_element(),
                        Some(mutes) => v_flex()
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
                                let nick = snap
                                    .user_by_id(mute.user_id)
                                    .map(|u| u.nickname.clone())
                                    .unwrap_or_else(|| mute.user_id.to_string());
                                let is_permanent = mute.expires_at.is_none();
                                let reason_clone = mute.reason.clone();
                                let row_busy =
                                    store.read(cx).is_pending(&PendingOp::MuteMutate(mid));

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
                                                    .line_height(px(20.))
                                                    .truncate()
                                                    .text_sm()
                                                    .font_semibold()
                                                    .child(nick),
                                            )
                                            .when(!mute.reason.is_empty(), |col| {
                                                col.child(
                                                    div()
                                                        .w_full()
                                                        .line_height(px(16.))
                                                        .truncate()
                                                        .text_xs()
                                                        .text_color(cx.theme().muted_foreground)
                                                        .child(mute.reason.clone()),
                                                )
                                            }),
                                    )
                                    .child(
                                        h_flex()
                                            .w(px(188.))
                                            .flex_shrink_0()
                                            .items_center()
                                            .gap_1p5()
                                            .child(warning_tag(mute_kind_label(mute.kind)))
                                            .child(secondary_tag(if is_permanent {
                                                t!("app.common.permanent").to_string()
                                            } else {
                                                t!("app.server_settings.mutes.timed").to_string()
                                            })),
                                    )
                                    .child(
                                        h_flex()
                                            .when(has_timed, |row| row.w(px(204.)))
                                            .flex_shrink_0()
                                            .justify_end()
                                            .items_center()
                                            .gap_2()
                                            .when(!is_permanent && row_busy, |row| {
                                                row.child(
                                                    Spinner::new()
                                                        .xsmall()
                                                        .color(cx.theme().primary),
                                                )
                                            })
                                            .when(!is_permanent, |row| {
                                                row.child(
                                                    Button::new(("mute-perm", mid.raw() as u64))
                                                        .outline()
                                                        .small()
                                                        .disabled(row_busy)
                                                        .label(t!("app.common.permanent"))
                                                        .on_click({
                                                            let store = store.clone();
                                                            let etag = etag.clone();
                                                            let reason = reason_clone.clone();
                                                            move |_, window, cx| {
                                                                with_store(&store, cx, |s, cx| {
                                                                    s.update_mute(
                                                                        mid, &etag, None, &reason,
                                                                        window, cx,
                                                                    );
                                                                });
                                                            }
                                                        }),
                                                )
                                            })
                                            .child(
                                                labeled_button_loading(
                                                    ("mute-del", mid.raw() as u64),
                                                    IconName::Mic,
                                                    t!("app.server_settings.mutes.unmute"),
                                                    Size::Small,
                                                    is_permanent && row_busy,
                                                )
                                                .danger()
                                                .outline()
                                                .disabled(!is_permanent && row_busy)
                                                .on_click({
                                                    let store = store.clone();
                                                    let etag = etag.clone();
                                                    move |_, window, cx| {
                                                        with_store(&store, cx, |s, cx| {
                                                            s.delete_mute(mid, &etag, window, cx);
                                                        });
                                                    }
                                                }),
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
