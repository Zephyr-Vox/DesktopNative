//! Right 232px collapsible member and presence directory.

use crate::app::{AppStore, MemberContextMenu, with_store};
use crate::ui::components::{
    IconLabel, SpeakingRing, avatar_with_status, compact_role_tag, format_activity_text,
};
use crate::ui::tokens::{HEADER_HEIGHT, MEMBER_ROW_HEIGHT, MEMBER_SIDEBAR_WIDTH, group_label};
use client_core::model::{ActivityPrivacy, ServerSnapshot, UserSummary};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, Size, StyledExt as _, h_flex,
    input::{Input, InputState},
    scroll::ScrollableElement as _,
    v_flex,
};
use gpui_kit::{
    App, Entity, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    Styled as _, div, prelude::FluentBuilder as _, px,
};
use rust_i18n::t;

/// Renders the fixed 232px right member directory sidebar.
pub fn render_member_directory(
    store: &Entity<AppStore>,
    snap: &ServerSnapshot,
    search_input: &Entity<InputState>,
    cx: &App,
) -> impl IntoElement {
    let query = store.read(cx).member_search_query();
    let (online, offline) = snap.partition_members(query);

    v_flex()
        .w(MEMBER_SIDEBAR_WIDTH)
        .h_full()
        .flex_shrink_0()
        .bg(cx.theme().sidebar)
        .border_l_1()
        .border_color(cx.theme().border)
        .child(
            div()
                .h(HEADER_HEIGHT)
                .px_2()
                .flex()
                .items_center()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(
                    Input::new(search_input)
                        .small()
                        .cleanable(true)
                        .prefix(Icon::new(IconName::Search).xsmall()),
                ),
        )
        .child(
            v_flex()
                .flex_1()
                .px_2()
                .py_2()
                .gap_3()
                .overflow_y_scrollbar()
                .child(render_member_section(
                    store,
                    snap,
                    format!("{} — {}", t!("app.members.online_section"), online.len()),
                    online,
                    cx,
                ))
                .child(div().w_full().h(px(1.)).bg(cx.theme().border))
                .child(render_member_section(
                    store,
                    snap,
                    format!("{} — {}", t!("app.members.offline_section"), offline.len()),
                    offline,
                    cx,
                )),
        )
}

// Renders one Online or Offline section in the right member directory.
fn render_member_section(
    store: &Entity<AppStore>,
    snap: &ServerSnapshot,
    heading: String,
    members: Vec<&UserSummary>,
    cx: &App,
) -> impl IntoElement {
    let store_ref = store.read(cx);
    v_flex()
        .gap_1()
        .child(group_label(heading, cx))
        .children(members.into_iter().map(|user| {
            let uid = user.id;
            let is_self = uid == snap.self_state.id;
            let presence = if is_self {
                &snap.self_state.presence
            } else {
                &user.presence
            };
            let is_private_act = presence
                .activity
                .as_ref()
                .is_some_and(|a| a.privacy == ActivityPrivacy::Private);
            let act_text = presence
                .activity
                .as_ref()
                .map(|a| format_activity_text(&a.activity_type, &a.name, " · "));
            let nick = user.nickname.clone();
            let primary_role = store_ref.user_primary_role(snap, uid);
            let avatar_name = if is_self {
                snap.self_state.avatar.as_deref()
            } else {
                user.avatar.as_deref()
            };
            let avatar_image = store_ref.avatar_source(avatar_name);
            let status = presence.status;

            h_flex()
                .id(("dir-member-row", uid.raw() as u64))
                .w_full()
                .min_w_0()
                .h(MEMBER_ROW_HEIGHT)
                .px_2()
                .gap_2()
                .items_center()
                .rounded_md()
                .cursor_pointer()
                .hover(|s| s.bg(cx.theme().sidebar_accent))
                .on_mouse_down(MouseButton::Left, {
                    let store = store.clone();
                    move |event, _, cx| {
                        cx.stop_propagation();
                        with_store(&store, cx, |s, cx| {
                            s.open_member_menu(
                                MemberContextMenu {
                                    user_id: uid,
                                    position: event.position,
                                    show_directory_details: true,
                                },
                                cx,
                            );
                        });
                    }
                })
                .on_mouse_down(MouseButton::Right, {
                    let store = store.clone();
                    move |event, _, cx| {
                        cx.stop_propagation();
                        with_store(&store, cx, |s, cx| {
                            s.open_member_menu(
                                MemberContextMenu {
                                    user_id: uid,
                                    position: event.position,
                                    show_directory_details: true,
                                },
                                cx,
                            );
                        });
                    }
                })
                .child(avatar_with_status(
                    &nick,
                    avatar_image,
                    Size::Small,
                    Some(status),
                    SpeakingRing::None,
                    cx,
                ))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            h_flex()
                                .w_full()
                                .min_w_0()
                                .items_center()
                                .gap_1p5()
                                .child(
                                    div()
                                        .min_w_0()
                                        .line_height(px(16.))
                                        .truncate()
                                        .text_xs()
                                        .font_medium()
                                        .text_color(cx.theme().sidebar_foreground)
                                        .child(nick),
                                )
                                .when_some(primary_role, |row, role| {
                                    row.child(
                                        compact_role_tag(&role.key, role.display_name.clone())
                                            .flex_shrink_0(),
                                    )
                                }),
                        )
                        .when_some(act_text, |col, text| {
                            if is_private_act {
                                col.child(
                                    IconLabel::new(IconName::EyeOff, text)
                                        .xsmall()
                                        .color(cx.theme().muted_foreground),
                                )
                            } else {
                                col.child(
                                    div()
                                        .line_height(px(16.))
                                        .truncate()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(text),
                                )
                            }
                        }),
                )
        }))
}
