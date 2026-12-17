//! Interactive global-hotkey recorder component rendering keycap badges (`Kbd`) and capturing
//! key chords (`KeyDownEvent` / `ModifiersChangedEvent`) instead of plain text entry.

use crate::ui::components::hover::{HoverButtonKind, hover_button, hover_surface, lerp_oklab};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, Size, StyleSized as _, h_flex,
    kbd::Kbd,
    setting::{RenderOptions, SettingField},
};
use gpui_kit::{
    App, Axis, Context, ElementId, EntityId, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, Keystroke, Modifiers, ModifiersChangedEvent, MouseButton, ParentElement as _,
    Render, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _,
};
use rust_i18n::t;
use std::rc::Rc;

/// Callback invoked when a shortcut value is recorded or cleared.
pub type HotkeyChangeCallback = Rc<dyn Fn(String, &mut App)>;

/// Callback invoked when a hotkey recorder starts or stops capturing keystrokes.
pub type HotkeyRecordingCallback = Rc<dyn Fn(bool, EntityId, &mut App)>;

type HotkeyReadCallback = Rc<dyn Fn(&App) -> SharedString>;

/// Outcome of interpreting one `KeyDownEvent` while hotkey recording is active.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyCaptureOutcome {
    /// Bare `Escape` canceled recording without modifying the saved shortcut.
    Cancel,
    /// A valid shortcut expression compatible with platform parsers was recorded.
    Captured(String),
    /// The pressed key cannot be represented as a global hotkey in this client.
    Unsupported,
}

/// Splits a saved shortcut expression (e.g. `"Ctrl+Shift+M"`) into individual non-empty tokens
/// suitable for rendering compact `<Kbd>` keycaps.
pub fn parse_hotkey_tokens(binding: &str) -> Vec<&str> {
    binding
        .split('+')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect()
}

/// Returns the ordered modifier labels (`Ctrl`, `Alt`, `Shift`, `Win`) held in `modifiers`.
pub fn active_modifier_tokens(modifiers: Modifiers) -> Vec<&'static str> {
    let mut parts = Vec::with_capacity(4);
    if modifiers.control {
        parts.push("Ctrl");
    }
    if modifiers.alt {
        parts.push("Alt");
    }
    if modifiers.shift {
        parts.push("Shift");
    }
    if modifiers.platform {
        parts.push("Win");
    }
    parts
}

/// Formats `modifiers` plus an already canonicalized `primary` key token into `"Ctrl+Shift+M"`.
pub fn format_modifiers_with_primary(modifiers: Modifiers, primary: &str) -> String {
    let mut parts: Vec<&str> = active_modifier_tokens(modifiers);
    parts.push(primary);
    parts.join("+")
}

/// Formats a standalone modifier tap (`Ctrl` / `Alt` / `Shift` / `Win`) when exactly one modifier
/// key was held and released alone (used for Push-to-Talk triggers).
pub fn format_standalone_modifier_hotkey(modifiers: Modifiers) -> Option<String> {
    let tokens = active_modifier_tokens(modifiers);
    (tokens.len() == 1).then(|| tokens[0].to_string())
}

// Maps GPUI's lone-modifier release keystroke token (emitted when a single modifier is tapped and
// released without a primary key) to a platform hotkey token.
fn standalone_modifier_token(raw_key: &str) -> Option<&'static str> {
    match raw_key.to_ascii_lowercase().as_str() {
        "control" | "ctrl" => Some("Ctrl"),
        "alt" => Some("Alt"),
        "shift" => Some("Shift"),
        "platform" | "win" | "cmd" | "super" | "meta" => Some("Win"),
        _ => None,
    }
}

// Normalizes Windows-style shifted symbol keystrokes (where GPUI folds `Shift` into the symbol)
// back to `(implied_shift, canonical_primary_token)`.
fn normalize_primary_key_token(raw_key: &str) -> Option<(bool, String)> {
    let unshifted_symbol = match raw_key {
        "!" => Some("1"),
        "@" => Some("2"),
        "#" => Some("3"),
        "$" => Some("4"),
        "%" => Some("5"),
        "^" => Some("6"),
        "&" => Some("7"),
        "*" => Some("8"),
        "(" => Some("9"),
        ")" => Some("0"),
        "~" => Some("`"),
        "_" => Some("-"),
        "+" => Some("="),
        "{" => Some("["),
        "}" => Some("]"),
        "|" => Some("\\"),
        ":" => Some(";"),
        "\"" => Some("'"),
        "<" => Some(","),
        ">" => Some("."),
        "?" => Some("/"),
        _ => None,
    };
    if let Some(base) = unshifted_symbol {
        return Some((true, base.to_string()));
    }

    if raw_key.len() == 1 {
        let ch = raw_key.chars().next()?;
        if ch.is_ascii_alphabetic() {
            return Some((false, ch.to_ascii_uppercase().to_string()));
        }
        if ch.is_ascii_digit()
            || matches!(
                ch,
                '`' | '-' | '=' | '[' | ']' | '\\' | ';' | '\'' | ',' | '.' | '/'
            )
        {
            return Some((false, ch.to_string()));
        }
    }

    let lower = raw_key.to_ascii_lowercase();
    if let Some(num_str) = lower.strip_prefix('f')
        && let Ok(num) = num_str.parse::<u16>()
        && (1..=24).contains(&num)
    {
        return Some((false, format!("F{num}")));
    }

    if let Some(num_str) = lower.strip_prefix("numpad")
        && let Ok(num) = num_str.parse::<u16>()
        && num <= 9
    {
        return Some((false, format!("Numpad{num}")));
    }

    let named = match lower.as_str() {
        " " | "space" | "spacebar" => Some("Space"),
        "tab" => Some("Tab"),
        "enter" | "return" => Some("Enter"),
        "backspace" | "back" => Some("Backspace"),
        "insert" | "ins" => Some("Insert"),
        "delete" | "del" => Some("Delete"),
        "home" => Some("Home"),
        "end" => Some("End"),
        "pageup" | "pgup" => Some("PageUp"),
        "pagedown" | "pgdn" => Some("PageDown"),
        "up" | "arrowup" => Some("Up"),
        "down" | "arrowdown" => Some("Down"),
        "left" | "arrowleft" => Some("Left"),
        "right" | "arrowright" => Some("Right"),
        "capslock" | "caps" => Some("CapsLock"),
        "pause" => Some("Pause"),
        "scrolllock" => Some("ScrollLock"),
        "printscreen" | "prtsc" => Some("PrintScreen"),
        _ => None,
    }?;

    Some((false, named.to_string()))
}

/// Converts a GPUI `KeyDownEvent` [`Keystroke`] into a recording action (`Cancel`, `Captured`, or
/// `Unsupported`) guaranteed to parse cleanly across native platform hotkey backends.
pub fn capture_key_down(keystroke: &Keystroke) -> KeyCaptureOutcome {
    if keystroke.key.eq_ignore_ascii_case("escape") {
        let no_mods = !keystroke.modifiers.control
            && !keystroke.modifiers.alt
            && !keystroke.modifiers.shift
            && !keystroke.modifiers.platform;
        return if no_mods {
            KeyCaptureOutcome::Cancel
        } else {
            KeyCaptureOutcome::Unsupported
        };
    }

    let Some((implied_shift, primary)) = normalize_primary_key_token(&keystroke.key) else {
        return KeyCaptureOutcome::Unsupported;
    };

    let mut modifiers = keystroke.modifiers;
    modifiers.shift |= implied_shift;
    KeyCaptureOutcome::Captured(format_modifiers_with_primary(modifiers, &primary))
}

/// Interactive shortcut recorder state backing [`hotkey_setting_field`].
pub struct HotkeyInputState {
    id: ElementId,
    focus_handle: FocusHandle,
    value: SharedString,
    allow_standalone_modifier: bool,
    disabled: bool,
    size: Size,
    layout: Axis,
    recording: bool,
    pending_modifiers: Modifiers,
    lone_modifier_candidate: Option<Modifiers>,
    unsupported_flash: bool,
    on_change: HotkeyChangeCallback,
    on_recording_change: HotkeyRecordingCallback,
    _subscriptions: Vec<Subscription>,
}

impl HotkeyInputState {
    /// Creates a new [`HotkeyInputState`] hooked up to GPUI focus blur and keystroke interception.
    pub fn new(
        id: ElementId,
        initial_value: SharedString,
        allow_standalone_modifier: bool,
        on_change: HotkeyChangeCallback,
        on_recording_change: HotkeyRecordingCallback,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();

        let blur_sub = cx.on_blur(&focus_handle, window, |this, _window, cx| {
            this.cancel_recording(cx);
        });

        let weak = cx.entity().downgrade();
        let intercept_focus = focus_handle.clone();
        let intercept_sub = cx.intercept_keystrokes(move |event, window, cx| {
            let Some(entity) = weak.upgrade() else {
                return;
            };
            let capturing = entity.read(cx).recording && intercept_focus.is_focused(window);
            if !capturing {
                return;
            }
            entity.update(cx, |this, cx| {
                this.handle_intercepted_keystroke(&event.keystroke, cx);
            });
            cx.stop_propagation();
        });

        Self {
            id,
            focus_handle,
            value: initial_value,
            allow_standalone_modifier,
            disabled: false,
            size: Size::Medium,
            layout: Axis::Horizontal,
            recording: false,
            pending_modifiers: Modifiers::none(),
            lone_modifier_candidate: None,
            unsupported_flash: false,
            on_change,
            on_recording_change,
            _subscriptions: vec![blur_sub, intercept_sub],
        }
    }

    // Synchronizes external store/layout props without clobbering active recording state.
    fn sync_props(&mut self, value: SharedString, disabled: bool, size: Size, layout: Axis) {
        self.value = value;
        self.disabled = disabled;
        self.size = size;
        self.layout = layout;
        self.focus_handle = self.focus_handle.clone().tab_stop(!disabled);
    }

    fn set_recording(&mut self, recording: bool, cx: &mut Context<Self>) {
        if self.recording != recording {
            self.recording = recording;
            (self.on_recording_change)(recording, cx.entity_id(), cx);
        }
        if !recording {
            self.pending_modifiers = Modifiers::none();
            self.lone_modifier_candidate = None;
            self.unsupported_flash = false;
        }
    }

    fn start_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        window.focus(&self.focus_handle, cx);
        self.pending_modifiers = window.modifiers();
        self.lone_modifier_candidate = None;
        self.unsupported_flash = false;
        self.set_recording(true, cx);
        cx.notify();
    }

    fn cancel_recording(&mut self, cx: &mut Context<Self>) {
        if self.recording {
            self.set_recording(false, cx);
            cx.notify();
        }
    }

    fn commit_value(&mut self, next: String, cx: &mut Context<Self>) {
        self.set_recording(false, cx);
        self.value = next.clone().into();
        (self.on_change)(next, cx);
        cx.notify();
    }

    fn handle_intercepted_keystroke(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) {
        if !self.recording {
            return;
        }
        if let Some(mod_label) = standalone_modifier_token(&keystroke.key) {
            self.pending_modifiers = Modifiers::none();
            self.lone_modifier_candidate = None;
            if self.allow_standalone_modifier {
                self.commit_value(mod_label.to_string(), cx);
            } else {
                self.unsupported_flash = false;
                cx.notify();
            }
            return;
        }

        self.lone_modifier_candidate = None;
        match capture_key_down(keystroke) {
            KeyCaptureOutcome::Cancel => self.cancel_recording(cx),
            KeyCaptureOutcome::Captured(formatted) => self.commit_value(formatted, cx),
            KeyCaptureOutcome::Unsupported => {
                self.unsupported_flash = true;
                cx.notify();
            }
        }
    }

    fn handle_modifiers_changed(
        &mut self,
        event: &ModifiersChangedEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.recording {
            return;
        }
        cx.stop_propagation();

        // On Windows GPUI, `VK_CAPITAL` (`CapsLock`) arrives solely as `ModifiersChangedEvent`
        // with unchanged modifier bitflags.
        if event.modifiers == self.pending_modifiers {
            let formatted = format_modifiers_with_primary(event.modifiers, "CapsLock");
            self.commit_value(formatted, cx);
            return;
        }

        let prev = self.pending_modifiers;
        let next = event.modifiers;

        if prev == Modifiers::none() && next.number_of_modifiers() == 1 {
            self.lone_modifier_candidate = Some(next);
        } else if next.number_of_modifiers() > 1 {
            self.lone_modifier_candidate = None;
        } else if next == Modifiers::none()
            && self.allow_standalone_modifier
            && let Some(solo) = self.lone_modifier_candidate.take()
            && let Some(formatted) = format_standalone_modifier_hotkey(solo)
        {
            self.pending_modifiers = next;
            self.commit_value(formatted, cx);
            return;
        }

        self.pending_modifiers = next;
        self.unsupported_flash = false;
        cx.notify();
    }
}

impl Focusable for HotkeyInputState {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for HotkeyInputState {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = !self.disabled && self.focus_handle.is_focused(window);
        let tokens = parse_hotkey_tokens(self.value.as_ref());
        let has_value = !tokens.is_empty();
        let active_mods = active_modifier_tokens(self.pending_modifiers);

        let bg = if self.disabled {
            cx.theme().input_background().opacity(0.5)
        } else if self.recording {
            cx.theme().accent.opacity(0.2)
        } else {
            cx.theme().input_background()
        };

        let border_color = if self.disabled {
            cx.theme().input
        } else if self.recording && self.unsupported_flash {
            cx.theme().danger
        } else if self.recording || focused {
            cx.theme().primary
        } else {
            cx.theme().input
        };

        let id = self.id.clone();
        let focus_handle = self.focus_handle.clone();
        let size = self.size;
        let layout = self.layout;
        let disabled = self.disabled;
        let recording = self.recording;
        let click_listener = cx.listener(|this, _, window, cx| {
            if this.recording {
                this.cancel_recording(cx);
            } else {
                this.start_recording(window, cx);
            }
        });
        let mod_listener = cx.listener(Self::handle_modifiers_changed);

        let left_row = h_flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_1()
            .overflow_hidden()
            .map(|row| {
                if self.recording {
                    let row = if active_mods.is_empty() {
                        row
                    } else {
                        render_keycap_chain(row, &active_mods, cx).child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child("+"),
                        )
                    };
                    let (prompt, color) = if self.unsupported_flash {
                        (
                            t!("app.personal_settings.hotkey_unsupported").to_string(),
                            cx.theme().danger,
                        )
                    } else if active_mods.is_empty() {
                        (
                            t!("app.personal_settings.hotkey_recording").to_string(),
                            cx.theme().primary,
                        )
                    } else {
                        ("…".to_string(), cx.theme().muted_foreground)
                    };
                    row.child(div().text_xs().text_color(color).truncate().child(prompt))
                } else if has_value {
                    render_keycap_chain(row, &tokens, cx)
                } else {
                    row.child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .truncate()
                            .child(t!("app.personal_settings.hotkey_unbound").to_string()),
                    )
                }
            });

        let right_row = h_flex()
            .flex_shrink_0()
            .items_center()
            .gap_1()
            .when(!self.disabled && self.recording, |this| {
                this.child(Kbd::label("Esc"))
            })
            .when(!self.disabled && !self.recording && has_value, |this| {
                let clear_listener = cx.listener(|this, _, _window, cx| {
                    cx.stop_propagation();
                    this.commit_value(String::new(), cx);
                });
                this.child(
                    div()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(hover_button(
                            (self.id.clone(), "clear"),
                            HoverButtonKind::Ghost,
                            move |btn| {
                                btn.icon(IconName::X)
                                    .xsmall()
                                    .tab_stop(false)
                                    .accessibility_label(
                                        t!("app.personal_settings.hotkey_clear").to_string(),
                                    )
                                    .on_click(clear_listener)
                            },
                        )),
                )
            })
            .child(
                Icon::new(IconName::Keyboard)
                    .xsmall()
                    .text_color(if self.recording {
                        cx.theme().primary
                    } else {
                        cx.theme().muted_foreground
                    }),
            );

        hover_surface(id.clone(), move |t, cx| {
            let resolved_border = if !disabled && !recording {
                lerp_oklab(border_color, cx.theme().ring, t)
            } else {
                border_color
            };
            h_flex()
                .id(id)
                .track_focus(&focus_handle)
                .justify_between()
                .items_center()
                .gap_2()
                .input_h(size)
                .input_px(size)
                .map(|this| {
                    if matches!(layout, Axis::Horizontal) {
                        this.w_64()
                    } else {
                        this.w_full()
                    }
                })
                .rounded(cx.theme().radius)
                .border_1()
                .border_color(resolved_border)
                .bg(bg)
                .when(disabled, |this| this.opacity(0.6).cursor_default())
                .when(!disabled, |this| {
                    this.cursor_pointer()
                        .on_click(click_listener)
                        .on_modifiers_changed(mod_listener)
                })
                .child(left_row)
                .child(right_row)
        })
        .enabled(!disabled && !recording)
    }
}

fn render_keycap_chain(mut row: gpui_kit::Div, tokens: &[&str], cx: &App) -> gpui_kit::Div {
    for (ix, token) in tokens.iter().enumerate() {
        if ix > 0 {
            row = row.child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("+"),
            );
        }
        row = row.child(Kbd::label(token.to_string()).outline());
    }
    row
}

/// Builds a native [`SettingField`] backed by [`HotkeyInputState`] with page-reset integration.
pub fn hotkey_setting_field(
    id: &'static str,
    allow_standalone_modifier: bool,
    default_value: impl Into<String>,
    value: impl Fn(&App) -> SharedString + 'static,
    on_change: impl Fn(String, &mut App) + 'static,
    on_recording_change: impl Fn(bool, EntityId, &mut App) + 'static,
) -> SettingField<SharedString> {
    let default_value = default_value.into();
    let value: HotkeyReadCallback = Rc::new(value);
    let on_change: HotkeyChangeCallback = Rc::new(on_change);
    let on_recording_change: HotkeyRecordingCallback = Rc::new(on_recording_change);

    let render_value = Rc::clone(&value);
    let render_change = Rc::clone(&on_change);
    let dirty_value = Rc::clone(&value);
    let dirty_default = default_value.clone();
    let reset_change = Rc::clone(&on_change);
    let reset_default = default_value;

    SettingField::render(move |options: &RenderOptions, window, cx| {
        let current = render_value(cx);
        let state_entity =
            window.use_keyed_state(SharedString::from(format!("hotkey-input-{id}")), cx, {
                let initial = current.clone();
                let on_change = Rc::clone(&render_change);
                let on_recording_change = Rc::clone(&on_recording_change);
                move |window, cx| {
                    HotkeyInputState::new(
                        ElementId::Name(id.into()),
                        initial,
                        allow_standalone_modifier,
                        on_change,
                        on_recording_change,
                        window,
                        cx,
                    )
                }
            });

        let disabled = options.is_disabled();
        let size = options.size();
        let layout = options.layout();
        state_entity.update(cx, |state, _| {
            state.sync_props(current, disabled, size, layout);
        });
        state_entity.into_any_element()
    })
    .on_reset(
        move |cx| dirty_value(cx).as_ref() != dirty_default.as_str(),
        move |window, cx| {
            reset_change(reset_default.clone(), cx);
            window.refresh();
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ks(modifiers: Modifiers, key: &str) -> Keystroke {
        Keystroke {
            modifiers,
            key: key.to_string(),
            key_char: None,
        }
    }

    #[test]
    fn capture_key_down_normalizes_letters_combos_and_shifted_symbols() {
        assert_eq!(
            capture_key_down(&ks(Modifiers::none(), "v")),
            KeyCaptureOutcome::Captured("V".to_string())
        );
        assert_eq!(
            capture_key_down(&ks(Modifiers::control_shift(), "m")),
            KeyCaptureOutcome::Captured("Ctrl+Shift+M".to_string())
        );
        // Windows GPUI folds Shift into `#` and clears `modifiers.shift`.
        assert_eq!(
            capture_key_down(&ks(Modifiers::control(), "#")),
            KeyCaptureOutcome::Captured("Ctrl+Shift+3".to_string())
        );
        assert_eq!(
            capture_key_down(&ks(Modifiers::none(), "f12")),
            KeyCaptureOutcome::Captured("F12".to_string())
        );
        assert_eq!(
            capture_key_down(&ks(Modifiers::alt(), "space")),
            KeyCaptureOutcome::Captured("Alt+Space".to_string())
        );
    }

    #[test]
    fn capture_key_down_cancels_on_escape_and_rejects_unsupported() {
        assert_eq!(
            capture_key_down(&ks(Modifiers::none(), "escape")),
            KeyCaptureOutcome::Cancel
        );
        assert_eq!(
            capture_key_down(&ks(Modifiers::control(), "escape")),
            KeyCaptureOutcome::Unsupported
        );
        assert_eq!(
            capture_key_down(&ks(Modifiers::none(), "forward")),
            KeyCaptureOutcome::Unsupported
        );
    }

    #[test]
    fn standalone_modifier_formatting_accepts_single_modifier_only() {
        assert_eq!(
            format_standalone_modifier_hotkey(Modifiers::control()),
            Some("Ctrl".to_string())
        );
        assert_eq!(
            format_standalone_modifier_hotkey(Modifiers::control_shift()),
            None
        );
        assert_eq!(format_standalone_modifier_hotkey(Modifiers::none()), None);
        assert_eq!(standalone_modifier_token("control"), Some("Ctrl"));
        assert_eq!(standalone_modifier_token("platform"), Some("Win"));
        assert_eq!(standalone_modifier_token("space"), None);
        assert_eq!(
            parse_hotkey_tokens("Ctrl+Shift+M"),
            vec!["Ctrl", "Shift", "M"]
        );
        assert!(parse_hotkey_tokens("   ").is_empty());
    }
}
