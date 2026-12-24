//! Right collapsible member and presence directory (`MEMBER_SIDEBAR_WIDTH`).

use crate::app::{AppStore, MemberContextMenu, with_store};
use crate::ui::components::{
    IconLabel, SpeakingRing, avatar_with_status, compact_role_tag, format_activity_text,
    hover_surface, lerp_oklab,
};
use crate::ui::tokens::{
    HEADER_HEIGHT, MEMBER_ROW_HEIGHT, MEMBER_SIDEBAR_WIDTH, group_label, interactive_hover_bg,
    sidebar_surface_bg, ui_rem, workspace_divider_border,
};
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

/// Renders the right member directory sidebar (`MEMBER_SIDEBAR_WIDTH`).
pub fn render_member_directory(
    store: &Entity<AppStore>,
    snap: &ServerSnapshot,
    search_input: &Entity<InputState>,
    cx: &App,
) -> impl IntoElement {
    let query = store.read(cx).member_search_query();
    let wallpaper_opacity = store.read(cx).workspace_background_opacity();
    let (online, offline) = snap.partition_members(query);

    v_flex()
        .w(MEMBER_SIDEBAR_WIDTH)
        .h_full()
        .flex_shrink_0()
        .bg(sidebar_surface_bg(wallpaper_opacity, cx))
        .border_l_1()
        .border_color(workspace_divider_border(wallpaper_opacity, cx))
        .child(
            div()
                .h(HEADER_HEIGHT)
                .px_2()
                .flex()
                .items_center()
                .border_b_1()
                .border_color(workspace_divider_border(wallpaper_opacity, cx))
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
                .child(
                    div()
                        .w_full()
                        .h(px(1.))
                        .bg(workspace_divider_border(wallpaper_opacity, cx)),
                )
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
    let has_wallpaper = store_ref.has_workspace_background();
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
            let primary_role = snap
                .user_primary_role_for(user)
                .map(|role| (role.key.clone(), role.display_name.clone()));
            let avatar_name = if is_self {
                snap.self_state.avatar.as_deref()
            } else {
                user.avatar.as_deref()
            };
            let avatar_image = store_ref.avatar_source(avatar_name);
            let status = presence.status;

            let row_id = ("dir-member-row", uid.raw() as u64);
            let store_left = store.clone();
            let store_right = store.clone();
            hover_surface(row_id, move |t, cx| {
                h_flex()
                    .id(row_id)
                    .w_full()
                    .min_w_0()
                    .h(MEMBER_ROW_HEIGHT)
                    .px_2()
                    .gap_2()
                    .items_center()
                    .rounded_md()
                    .cursor_pointer()
                    .bg(lerp_oklab(
                        cx.theme().transparent,
                        interactive_hover_bg(has_wallpaper, cx),
                        t,
                    ))
                    .on_mouse_down(MouseButton::Left, move |event, _, cx| {
                        cx.stop_propagation();
                        with_store(&store_left, cx, |s, cx| {
                            s.open_member_menu(
                                MemberContextMenu {
                                    user_id: uid,
                                    position: event.position,
                                    show_directory_details: true,
                                },
                                cx,
                            );
                        });
                    })
                    .on_mouse_down(MouseButton::Right, move |event, _, cx| {
                        cx.stop_propagation();
                        with_store(&store_right, cx, |s, cx| {
                            s.open_member_menu(
                                MemberContextMenu {
                                    user_id: uid,
                                    position: event.position,
                                    show_directory_details: true,
                                },
                                cx,
                            );
                        });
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
                                            .line_height(ui_rem(16.))
                                            .truncate()
                                            .text_xs()
                                            .font_medium()
                                            .text_color(cx.theme().sidebar_foreground)
                                            .child(nick),
                                    )
                                    .when_some(primary_role, |row, (role_key, role_name)| {
                                        row.child(
                                            compact_role_tag(&role_key, role_name).flex_shrink_0(),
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
                                            .line_height(ui_rem(16.))
                                            .truncate()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(text),
                                    )
                                }
                            }),
                    )
            })
        }))
}
