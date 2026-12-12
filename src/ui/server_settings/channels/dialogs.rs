//! Modal dialog openers and stateful form bodies for creating channel groups and channels.

use crate::app::{AppStore, PendingOp};
use crate::ui::components::visibility_toggle_group;
use crate::ui::dialogs::{
    dialog_field, dialog_form, standard_dialog, standard_dialog_footer_loading,
};
use crate::ui::server_settings::ServerSettingsView;
use crate::ui::server_settings::channels::ManagedTarget;
use client_core::model::*;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, StyledExt as _, WindowExt as _,
    button::ButtonVariant,
    h_flex,
    input::{Input, InputState},
    radio::{Radio, RadioGroup},
    switch::Switch,
    v_flex,
};
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, SharedString,
    Styled as _, Window, div, prelude::FluentBuilder as _, px,
};
use rust_i18n::t;

const CHANNEL_MODES: [ChannelMode; 3] = [
    ChannelMode::Voice,
    ChannelMode::Text,
    ChannelMode::Announcement,
];

impl ServerSettingsView {
    // Opens the standardized native dialog to create a new channel group.
    pub(super) fn open_create_group_dialog(&self, window: &mut Window, cx: &mut Context<Self>) {
        let name_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("app.server_settings.channels.group_name_placeholder").to_string())
        });
        let position_input = cx.new(|cx| InputState::new(window, cx).default_value("10"));
        let body = cx.new(|_| CreateGroupDialogBody {
            store: self.store.clone(),
            name_input,
            position_input,
            visibility: Visibility::Public,
        });
        let view = cx.entity().clone();
        let store = self.store.clone();
        let title: SharedString = t!("app.server_settings.channels.new_group").into();

        window.open_dialog(cx, move |dialog, _, cx| {
            let loading = store.read(cx).is_pending(&PendingOp::CreateGroup);
            let body_save = body.clone();
            let store_save = store.clone();
            let view_save = view.clone();
            standard_dialog(dialog, title.clone(), None, body.clone()).footer(
                standard_dialog_footer_loading(
                    "new-group-cancel",
                    "new-group-confirm",
                    t!("app.common.create"),
                    ButtonVariant::Primary,
                    loading,
                    move |window, cx| {
                        let (name, position, visibility) = {
                            let st = body_save.read(cx);
                            let name = st.name_input.read(cx).value().trim().to_string();
                            let pos = st
                                .position_input
                                .read(cx)
                                .value()
                                .parse::<i32>()
                                .unwrap_or(10);
                            (name, pos, st.visibility)
                        };
                        let final_name = if name.is_empty() {
                            t!("app.server_settings.channels.new_group").to_string()
                        } else {
                            name
                        };
                        let view_after = view_save.clone();
                        store_save.update(cx, |s, cx| {
                            s.create_group(
                                CreateGroupInput {
                                    name: final_name,
                                    position,
                                    visibility,
                                },
                                window,
                                cx,
                                move |group, _, cx| {
                                    view_after.update(cx, |this, cx| {
                                        this.channels.selected_group = Some(group.id);
                                        this.channels.target = Some(ManagedTarget::Group(group.id));
                                        this.channels.hydrated_key.clear();
                                        cx.notify();
                                    });
                                },
                            );
                        });
                    },
                ),
            )
        });
    }

    // Opens the standardized native dialog to create a channel (including optional Temporary Voice).
    pub(super) fn open_create_channel_dialog(
        &self,
        parent_group: Option<SnowflakeId>,
        can_create_ch: bool,
        can_create_temp: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("app.server_settings.channels.name_placeholder").to_string())
        });
        let capacity_input = cx.new(|cx| InputState::new(window, cx).default_value("64"));
        let temp_only = !can_create_ch && can_create_temp;
        let body = cx.new(|_| CreateChannelDialogBody {
            store: self.store.clone(),
            name_input,
            capacity_input,
            mode: ChannelMode::Voice,
            temporary: temp_only,
            visibility: Visibility::Public,
            can_create_permanent: can_create_ch,
            can_create_temporary: can_create_temp,
        });
        let view = cx.entity().clone();
        let store = self.store.clone();
        let group_desc: Option<SharedString> =
            self.store
                .read(cx)
                .snapshot()
                .map(|snap| match parent_group {
                    Some(gid) => snap
                        .group_by_id(gid)
                        .map(|g| g.name.clone().into())
                        .unwrap_or_else(|| t!("app.common.ungrouped").into()),
                    None => t!("app.common.ungrouped").into(),
                });
        let title: SharedString = t!("app.server_settings.channels.new_channel").into();

        window.open_dialog(cx, move |dialog, _, cx| {
            let loading = store.read(cx).is_pending(&PendingOp::CreateChannel);
            let body_save = body.clone();
            let store_save = store.clone();
            let view_save = view.clone();
            standard_dialog(dialog, title.clone(), group_desc.clone(), body.clone()).footer(
                standard_dialog_footer_loading(
                    "new-ch-cancel",
                    "new-ch-confirm",
                    t!("app.common.create"),
                    ButtonVariant::Primary,
                    loading,
                    move |window, cx| {
                        let (name, mode, temporary, visibility, capacity) = {
                            let st = body_save.read(cx);
                            let name = st.name_input.read(cx).value().trim().to_string();
                            let cap = st
                                .capacity_input
                                .read(cx)
                                .value()
                                .parse::<u16>()
                                .unwrap_or(64)
                                .clamp(1, 256);
                            let temp = st.mode == ChannelMode::Voice && st.temporary;
                            (name, st.mode, temp, st.visibility, cap)
                        };
                        let final_name = if name.is_empty() {
                            t!("app.server_settings.channels.new_channel").to_string()
                        } else {
                            name
                        };
                        let view_after = view_save.clone();
                        store_save.update(cx, |s, cx| {
                            s.create_channel(
                                CreateChannelInput {
                                    group_id: parent_group,
                                    name: final_name,
                                    mode,
                                    temporary,
                                    visibility,
                                    capacity,
                                    position: 10,
                                    pinned: false,
                                },
                                window,
                                cx,
                                move |ch, _, cx| {
                                    view_after.update(cx, |this, cx| {
                                        this.channels.selected_group = ch.group_id;
                                        this.channels.target = Some(ManagedTarget::Channel(ch.id));
                                        this.channels.hydrated_key.clear();
                                        cx.notify();
                                    });
                                },
                            );
                        });
                    },
                ),
            )
        });
    }
}

// Stateful body view for the native Create Group dialog.
struct CreateGroupDialogBody {
    store: Entity<AppStore>,
    name_input: Entity<InputState>,
    position_input: Entity<InputState>,
    visibility: Visibility,
}

impl Render for CreateGroupDialogBody {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let loading = self.store.read(cx).is_pending(&PendingOp::CreateGroup);
        dialog_form()
            .child(dialog_field(
                t!("app.server_settings.channels.name"),
                Input::new(&self.name_input).disabled(loading),
            ))
            .child(dialog_field(
                t!("app.server_settings.channels.visibility"),
                visibility_toggle_group(
                    "new-grp-vis-group",
                    "new-grp-vis-pub",
                    "new-grp-vis-priv",
                    self.visibility,
                    loading,
                    cx.listener(|this, vis, _, cx| {
                        this.visibility = *vis;
                        cx.notify();
                    }),
                ),
            ))
            .child(dialog_field(
                t!("app.server_settings.channels.position"),
                Input::new(&self.position_input).disabled(loading),
            ))
    }
}

// Stateful body view for the native Create Channel dialog with integrated Temporary Voice option.
struct CreateChannelDialogBody {
    store: Entity<AppStore>,
    name_input: Entity<InputState>,
    capacity_input: Entity<InputState>,
    mode: ChannelMode,
    temporary: bool,
    visibility: Visibility,
    can_create_permanent: bool,
    can_create_temporary: bool,
}

impl Render for CreateChannelDialogBody {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mode_idx = CHANNEL_MODES.iter().position(|m| *m == self.mode);
        let is_voice = self.mode == ChannelMode::Voice;
        let loading = self.store.read(cx).is_pending(&PendingOp::CreateChannel);
        let temp_locked = !self.can_create_permanent && self.can_create_temporary;

        dialog_form()
            .child(dialog_field(
                t!("app.server_settings.channels.name"),
                Input::new(&self.name_input).disabled(loading),
            ))
            .child(dialog_field(
                t!("app.server_settings.channels.mode"),
                RadioGroup::horizontal("new-ch-mode-group")
                    .selected_index(mode_idx)
                    .disabled(temp_locked || loading)
                    .on_change(cx.listener(|this, idx, _, cx| {
                        if let Some(&mode) = CHANNEL_MODES.get(*idx) {
                            this.mode = mode;
                            if mode != ChannelMode::Voice {
                                this.temporary = false;
                            }
                            cx.notify();
                        }
                    }))
                    .children(CHANNEL_MODES.into_iter().enumerate().map(|(idx, mode)| {
                        let label = match mode {
                            ChannelMode::Voice => t!("app.channel.mode_voice"),
                            ChannelMode::Text => t!("app.channel.mode_text"),
                            ChannelMode::Announcement => t!("app.channel.mode_announcement"),
                        };
                        Radio::new(("new-ch-mode", idx)).label(label.to_string())
                    })),
            ))
            .when(is_voice && self.can_create_temporary, |col| {
                col.child(
                    h_flex()
                        .w_full()
                        .justify_between()
                        .items_center()
                        .gap_3()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_medium()
                                        .child(t!("app.server_settings.channels.temporary_voice")),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .line_height(px(16.))
                                        .text_color(cx.theme().muted_foreground)
                                        .child(t!(
                                            "app.server_settings.channels.temporary_voice_desc"
                                        )),
                                ),
                        )
                        .child(
                            Switch::new("new-ch-temp-switch")
                                .checked(self.temporary)
                                .disabled(temp_locked || loading)
                                .on_change(cx.listener(|this, val, _, cx| {
                                    this.temporary = *val;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .child(dialog_field(
                t!("app.server_settings.channels.visibility"),
                visibility_toggle_group(
                    "new-ch-vis-group",
                    "new-ch-vis-pub",
                    "new-ch-vis-priv",
                    self.visibility,
                    loading,
                    cx.listener(|this, vis, _, cx| {
                        this.visibility = *vis;
                        cx.notify();
                    }),
                ),
            ))
            .when(is_voice, |col| {
                col.child(dialog_field(
                    t!("app.server_settings.channels.capacity"),
                    Input::new(&self.capacity_input).disabled(loading),
                ))
            })
    }
}
