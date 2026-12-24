//! Animated loading skeletons mirroring administrative lists and the full 3-column workspace.

use crate::app::error_message;
use crate::ui::components::{BannerTone, HoverButtonKind, hover_labeled_button, status_banner};
use crate::ui::tokens::{
    CHANNEL_SIDEBAR_WIDTH, HEADER_HEIGHT, MEMBER_SIDEBAR_WIDTH, SELF_BAR_HEIGHT, panel_card,
    sidebar_surface_bg, stage_header_bg, stage_surface_bg, ui_rem, workspace_card_bg,
};
use client_core::model::AppError;
use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Size, h_flex, skeleton::Skeleton, v_flex};
use gpui_kit::{
    AnyElement, App, IntoElement, ParentElement as _, SharedString, Styled as _, Window, div,
    prelude::FluentBuilder as _,
};
use rust_i18n::t;

/// Renders a non-looping inline error alert with an explicit manual Retry button when an
/// asynchronous administrative resource fails to load.
pub fn render_resource_error(
    id: impl Into<SharedString>,
    err: &AppError,
    on_retry: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let id = id.into();
    let retry_id: SharedString = format!("{id}-retry").into();
    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_3()
        .child(div().flex_1().min_w_0().child(status_banner(
            id,
            BannerTone::Danger,
            error_message(err),
            cx,
        )))
        .child(hover_labeled_button(
            retry_id,
            HoverButtonKind::Outline,
            IconName::RefreshCw,
            t!("app.common.retry"),
            Size::Small,
            false,
            move |btn| {
                btn.flex_shrink_0()
                    .on_click(move |_, window, cx| on_retry(window, cx))
            },
        ))
        .into_any_element()
}

/// Renders `rows` animated skeleton placeholders matching standard administrative list tables
/// (optional circular avatar, primary + secondary text lines, badge pill, and trailing action).
pub fn render_list_skeleton(rows: usize, with_avatar: bool, cx: &App) -> impl IntoElement {
    const PRIMARY_WIDTHS: [f32; 3] = [148.0, 184.0, 128.0];
    const SECONDARY_WIDTHS: [f32; 3] = [96.0, 124.0, 84.0];

    v_flex().w_full().children((0..rows).map(|idx| {
        let primary_w = PRIMARY_WIDTHS[idx % PRIMARY_WIDTHS.len()];
        let secondary_w = SECONDARY_WIDTHS[idx % SECONDARY_WIDTHS.len()];

        h_flex()
            .w_full()
            .gap_4()
            .items_center()
            .justify_between()
            .when(idx > 0, |row| {
                row.mt_3()
                    .pt_3()
                    .border_t_1()
                    .border_color(cx.theme().border)
            })
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap_3()
                    .when(with_avatar, |row| {
                        row.child(
                            Skeleton::new()
                                .size(ui_rem(32.))
                                .rounded_full()
                                .flex_shrink_0(),
                        )
                    })
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1p5()
                            .child(
                                Skeleton::new()
                                    .w(ui_rem(primary_w))
                                    .h(ui_rem(14.))
                                    .rounded_sm(),
                            )
                            .child(
                                Skeleton::new()
                                    .secondary()
                                    .w(ui_rem(secondary_w))
                                    .h(ui_rem(12.))
                                    .rounded_sm(),
                            ),
                    ),
            )
            .child(
                Skeleton::new()
                    .secondary()
                    .w(ui_rem(64.))
                    .h(ui_rem(20.))
                    .rounded_md()
                    .flex_shrink_0(),
            )
            .child(
                Skeleton::new()
                    .w(ui_rem(76.))
                    .h(ui_rem(26.))
                    .rounded_md()
                    .flex_shrink_0(),
            )
    }))
}

/// Renders the full 3-column workspace skeleton mirroring the channel tree, center stage,
/// and optional right member directory during initial server sync or server switches.
pub fn render_workspace_skeleton(
    right_open: bool,
    wallpaper_opacity: Option<f32>,
    cx: &App,
) -> impl IntoElement {
    const CHANNEL_WIDTHS: [f32; 4] = [116.0, 140.0, 98.0, 128.0];
    const MEMBER_WIDTHS: [f32; 4] = [104.0, 128.0, 92.0, 118.0];

    let channel_sidebar = v_flex()
        .w(CHANNEL_SIDEBAR_WIDTH)
        .h_full()
        .flex_shrink_0()
        .bg(sidebar_surface_bg(wallpaper_opacity, cx))
        .border_r_1()
        .border_color(cx.theme().border)
        .child(
            h_flex()
                .h(HEADER_HEIGHT)
                .px_3()
                .gap_2()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(Skeleton::new().w(ui_rem(120.)).h(ui_rem(16.)).rounded_sm())
                .child(
                    Skeleton::new()
                        .secondary()
                        .w(ui_rem(36.))
                        .h(ui_rem(18.))
                        .rounded_md(),
                ),
        )
        .child(
            v_flex()
                .flex_1()
                .w_full()
                .px_3()
                .py_3()
                .gap_4()
                .children((0..2).map(|group_idx| {
                    v_flex()
                        .w_full()
                        .gap_2()
                        .when(group_idx > 0, |col| {
                            col.pt_3().border_t_1().border_color(cx.theme().border)
                        })
                        .child(
                            Skeleton::new()
                                .secondary()
                                .w(ui_rem(82.))
                                .h(ui_rem(12.))
                                .rounded_sm(),
                        )
                        .children((0..3).map(|row_idx| {
                            let label_w = CHANNEL_WIDTHS[(group_idx * 3 + row_idx) % 4];
                            h_flex()
                                .w_full()
                                .h(ui_rem(28.))
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            Skeleton::new()
                                                .secondary()
                                                .size(ui_rem(14.))
                                                .rounded_sm()
                                                .flex_shrink_0(),
                                        )
                                        .child(
                                            Skeleton::new()
                                                .w(ui_rem(label_w))
                                                .h(ui_rem(14.))
                                                .rounded_sm(),
                                        ),
                                )
                                .child(
                                    Skeleton::new()
                                        .secondary()
                                        .w(ui_rem(28.))
                                        .h(ui_rem(12.))
                                        .rounded_sm(),
                                )
                        }))
                })),
        )
        .child(
            h_flex()
                .h(SELF_BAR_HEIGHT)
                .w_full()
                .px_3()
                .gap_2p5()
                .items_center()
                .border_t_1()
                .border_color(cx.theme().border)
                .child(
                    Skeleton::new()
                        .size(ui_rem(32.))
                        .rounded_full()
                        .flex_shrink_0(),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .gap_1p5()
                        .child(Skeleton::new().w(ui_rem(96.)).h(ui_rem(14.)).rounded_sm())
                        .child(
                            Skeleton::new()
                                .secondary()
                                .w(ui_rem(64.))
                                .h(ui_rem(10.))
                                .rounded_sm(),
                        ),
                ),
        );

    let center_stage =
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(stage_surface_bg(wallpaper_opacity, cx))
            .child(
                h_flex()
                    .h(HEADER_HEIGHT)
                    .px_4()
                    .items_center()
                    .justify_between()
                    .bg(stage_header_bg(wallpaper_opacity, cx))
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(Skeleton::new().w(ui_rem(144.)).h(ui_rem(16.)).rounded_sm())
                            .child(
                                Skeleton::new()
                                    .secondary()
                                    .w(ui_rem(48.))
                                    .h(ui_rem(18.))
                                    .rounded_md(),
                            ),
                    )
                    .child(Skeleton::new().size(ui_rem(28.)).rounded_md()),
            )
            .child(
                v_flex()
                    .flex_1()
                    .w_full()
                    .p_6()
                    .gap_6()
                    .child(
                        div()
                            .grid()
                            .grid_cols(3)
                            .w_full()
                            .gap_3()
                            .children((0..3).map(|_| {
                                panel_card(cx)
                                    .bg(workspace_card_bg(wallpaper_opacity, cx))
                                    .w_full()
                                    .gap_2()
                                    .child(
                                        Skeleton::new()
                                            .secondary()
                                            .w(ui_rem(88.))
                                            .h(ui_rem(12.))
                                            .rounded_sm(),
                                    )
                                    .child(
                                        Skeleton::new().w(ui_rem(56.)).h(ui_rem(22.)).rounded_sm(),
                                    )
                            })),
                    )
                    .child(
                        v_flex()
                            .w_full()
                            .gap_3()
                            .child(Skeleton::new().w(ui_rem(156.)).h(ui_rem(16.)).rounded_sm())
                            .child(div().grid().grid_cols(2).w_full().gap_3().children(
                                (0..4).map(|_| {
                                    panel_card(cx)
                                        .bg(workspace_card_bg(wallpaper_opacity, cx))
                                        .w_full()
                                        .gap_4()
                                        .child(
                                            h_flex()
                                                .justify_between()
                                                .items_center()
                                                .child(
                                                    Skeleton::new()
                                                        .w(ui_rem(136.))
                                                        .h(ui_rem(16.))
                                                        .rounded_sm(),
                                                )
                                                .child(
                                                    Skeleton::new()
                                                        .secondary()
                                                        .w(ui_rem(40.))
                                                        .h(ui_rem(18.))
                                                        .rounded_md(),
                                                ),
                                        )
                                        .child(
                                            h_flex()
                                                .justify_between()
                                                .items_center()
                                                .child(
                                                    Skeleton::new()
                                                        .secondary()
                                                        .w(ui_rem(110.))
                                                        .h(ui_rem(12.))
                                                        .rounded_sm(),
                                                )
                                                .child(
                                                    Skeleton::new()
                                                        .w(ui_rem(72.))
                                                        .h(ui_rem(28.))
                                                        .rounded_md(),
                                                ),
                                        )
                                }),
                            )),
                    ),
            );

    let member_sidebar = v_flex()
        .w(MEMBER_SIDEBAR_WIDTH)
        .h_full()
        .flex_shrink_0()
        .bg(sidebar_surface_bg(wallpaper_opacity, cx))
        .border_l_1()
        .border_color(cx.theme().border)
        .child(
            h_flex()
                .h(HEADER_HEIGHT)
                .px_3()
                .items_center()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(Skeleton::new().w_full().h(ui_rem(30.)).rounded_md()),
        )
        .child(
            v_flex()
                .flex_1()
                .w_full()
                .px_3()
                .py_3()
                .gap_3()
                .child(
                    Skeleton::new()
                        .secondary()
                        .w(ui_rem(72.))
                        .h(ui_rem(12.))
                        .rounded_sm(),
                )
                .children((0..5).map(|idx| {
                    h_flex()
                        .items_center()
                        .gap_2p5()
                        .child(
                            Skeleton::new()
                                .size(ui_rem(28.))
                                .rounded_full()
                                .flex_shrink_0(),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .gap_1()
                                .child(
                                    Skeleton::new()
                                        .w(ui_rem(MEMBER_WIDTHS[idx % 4]))
                                        .h(ui_rem(13.))
                                        .rounded_sm(),
                                )
                                .child(
                                    Skeleton::new()
                                        .secondary()
                                        .w(ui_rem(64.))
                                        .h(ui_rem(10.))
                                        .rounded_sm(),
                                ),
                        )
                }))
                .child(
                    div()
                        .pt_3()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .child(
                            Skeleton::new()
                                .secondary()
                                .w(ui_rem(68.))
                                .h(ui_rem(12.))
                                .rounded_sm(),
                        ),
                )
                .children((0..3).map(|idx| {
                    h_flex()
                        .items_center()
                        .gap_2p5()
                        .child(
                            Skeleton::new()
                                .secondary()
                                .size(ui_rem(28.))
                                .rounded_full()
                                .flex_shrink_0(),
                        )
                        .child(
                            Skeleton::new()
                                .secondary()
                                .w(ui_rem(MEMBER_WIDTHS[(idx + 2) % 4]))
                                .h(ui_rem(13.))
                                .rounded_sm(),
                        )
                })),
        );

    h_flex()
        .flex_1()
        .min_w_0()
        .h_full()
        .child(channel_sidebar)
        .child(center_stage)
        .when(right_open, |row| row.child(member_sidebar))
}
