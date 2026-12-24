# ZephyrVox DesktopNative UI Design Guide

This document defines the visual language, three-column workbench skeleton, core interaction conventions, unified settings structure, and visual acceptance criteria for ZephyrVox DesktopNative.

## Design Principles

- **Stay native to `gpui-kit`**: Build directly on `gpui-kit` semantic themes, typography scales, radii, borders, and control sizes instead of maintaining a parallel design system. Information density and voice-first ergonomics draw inspiration from HeiBox Voice's clean three-column layout.
- **Restrained interface copy**: Express meaning through layout grouping, hierarchy, field labels, live state, and action verbs. Avoid explanatory subtitles, filler descriptions, or redundant hints unless needed to disambiguate data or highlight irreversible security actions (see [AGENTS.md](AGENTS.md)).
- **First-class internationalization (i18n)**: Every user-visible string renders through `locales/` keys with strict parity between `en` (default fallback) and `zh-CN`. Layouts must accommodate both verbose English labels and compact Chinese text across `100%`–`200%` UI scale presets.
- **Explicit safety and destructive confirmations**: Always preserve clear field labels, error feedback, and explicit confirmations for high-impact actions (TLS fingerprint mismatch, password changes revoking all sessions, ownership transfer, account deletion, and one-time plaintext invite display).
- **Honest reflection of server state**: Distinguish server presence (WebSocket) from active voice ownership (UDP). Never fabricate unsynchronized remote states; speaking rings appear only while joined to the same voice channel and driven by live audio.

## Visual Foundations

### Themes, Typography, and Surface Elevation

- **Themes**: Defaults to `gpui-kit`'s Dark theme with instant switching to ZephyrVox's layered cool-slate Light palette (`ZephyrVox Light` in `src/ui/theme.rs`, pairing cool graphite inks with crisp elevated white cards and spring-green speaking rings).
- **Typography**: Uses externally distributed 2-weight `MiSans` (`MiSans-Medium.otf` and `MiSans-Bold.otf` under `<resources>/fonts/`, covering Latin, punctuation, Kana, and GB2312 Chinese) with automatic native OS font fallback (`Microsoft YaHei UI` / `Segoe UI` on Windows, `PingFang SC` on macOS, `Noto Sans CJK SC` / `Noto Sans` / `DejaVu Sans` on Linux).
- **Five semantic surface layers** (strictly via `gpui-kit` theme tokens; no hardcoded colors or static decorative drop shadows on cards/modals):
  - **L0 Window chrome & server rail**: `title_bar` + `title_bar_border`
  - **L1 Navigation sidebars (channel tree, member directory, settings sidebar)**: `sidebar` + `border` (`sidebar_accent` for hover/selected rows)
  - **L2 Primary stage canvas**: `background` (transparent when a custom full-workspace background image is active)
  - **L3 List rows & embedded cards**: `elevated_card_bg` (`secondary` in Dark, `popover` in Light) + `1px border` (voice participant cards omit resting border strokes to stay visually clean)
  - **L4 Modals, popovers, floating voice capsule, debug panel**: `popover` + `1px border` (popovers retain `gpui-kit`'s native `.popover_style(cx)` hairline ring and compact elevation shadow)
- **Custom workspace wallpaper translucency & state layers**: When a device-local background image is active (`src/app/background.rs`), all workspace chrome, sidebars, headers, cards, internal dividers, and the floating voice capsule scale their translucent glass veil inversely with the user's wallpaper opacity slider (`wallpaper_surface_alpha` in `src/ui/tokens.rs`). Interactive hover, selected, subtle, and pressed states on transparent list rows, ghost buttons, and rail tools use translucent foreground state layers (`interactive_*_bg` — white lift in Dark mode, graphite veil in Light mode) rather than opaque pre-baked grays, preserving both glass depth and contrast over arbitrary wallpapers.

### Typography Scale (`src/ui/tokens.rs`)

All text sizes derive from GPUI's `rem` scale (`1rem = Theme::font_size`, `16px` at 100%, `20px` at 125%, `24px` at 150%, `32px` at 200%). Hardcoded `text_size(px(...))` is forbidden in UI views.

| Semantic Role | Size Token | Weight | Typical Usage |
| :--- | :--- | :--- | :--- |
| `Meta / Caption` | `text_xs` (`12px`) | `font_normal` (`400`) | Secondary hints, counts, timestamps, activity subtitles, status banners (`status_banner` / `inline_notice`) |
| `Group` | `text_xs` (`12px`) | `font_medium` (`500`) | Channel group headers, member section titles, flyout section headings (`group_label`) |
| `Field` | `text_sm` (`14px`) | `font_medium` (`500`) | Stacked form field labels in onboarding and modal dialogs (`field_label`) |
| `Body / Control` | `text_sm` (`14px`) | `font_normal` (`400`) | Body copy, inputs, channel rows, setting row titles, empty states, small/medium buttons |
| `Section / Header` | `text_sm` (`14px`) | `font_semibold` (`600`) | Top bar titles, panel headings, role and member display names, overview values |
| `Large Control` | `text_base` (`16px`) | `font_normal` (`400`) | Large buttons, inputs, and `IconLabel::large()` |
| `Modal / KPI` | `text_lg` (`18px`) | `font_semibold` (`600`) | Native and custom modal headings (`modal_heading` / `modal_icon_heading`), plaintext invite reveals, KPI counters |
| `Page Hero` | `text_xl` (`20px`) | `font_semibold` (`600`) | Reserved for welcome and hero empty states (`text_2xl` `24px` for oversized empty states) |

### Spacing Density, Radii, and Standard Dimensions (`4px` Grid)

- **Four container density tiers**:
  - **Compact Row**: `px_2 py_1` (`8×4px`), `gap_1p5` (`6px`) — channel rows, group headers, menu items
  - **List Card**: `p_3` (`12px`), `gap_2` (`8px`) — member admin rows, invite rows, role/mute/ACL items
  - **Panel Card**: `p_4` (`16px`), `gap_3` (`12px`) — overview channel cards, voice participant cards, form panels, metric blocks
  - **Modal Card**: `p_6` (`24px`), `gap_4` (`16px`) — sign-in, activation, add-server, and blocking security dialogs
- **Four radius tiers**: `rounded_md` for interactive list rows; `rounded_lg` for standard cards, panels, and server icons; `rounded_xl` for modal cards, the floating voice capsule, and voice participant cards; `rounded_full` for avatars and status dots.
- **Canonical layout constants** (`client_core::model` + `src/ui/tokens.rs`, values at 100% scale):
  - Window bounds: default `1440×800`, minimum `1360×736` (accommodates the full floating voice capsule horizontally and fits three complete voice participant card rows without vertical scrollbars); device-local window size and maximized state persist across restarts and tray restores.
  - Chrome & rows: `TITLE_BAR_HEIGHT = 34px` (with a `1px` top optical offset yielding an even `32px` inner track), `HEADER_HEIGHT = 48px`, `SELF_BAR_HEIGHT = 56px`, `MEMBER_ROW_HEIGHT = 44px`.
  - Sidebars & panels: `SERVER_RAIL_WIDTH = 64px`, `CHANNEL_SIDEBAR_WIDTH = 256px`, `MEMBER_SIDEBAR_WIDTH = 272px`, `SETTINGS_SIDEBAR_WIDTH = 268px` (resizable `200..320px`, capped at higher UI scales so content panes remain usable), `DEBUG_PANEL_WIDTH = 276px`.
  - Cards & popovers: `VOICE_CARD_HEIGHT = 164px`, `VOICE_CARD_MIN_WIDTH = 210px`, `VOICE_LATENCY_BUTTON_WIDTH = 90px`, `MODAL_WIDTH_SM = 440px`, `MODAL_WIDTH_LG = 520px`, `POPOVER_WIDTH = 236px` (and `SIGNAL_FLYOUT_WIDTH = 288px` for bidirectional `↑ / ↓` voice diagnostics).

### Component and Interaction Conventions

- **Icon + text primitives**: All left-icon + right-text pairs render through `src/ui/components/` (`IconLabel`, `hover_labeled_button`, `hover_expand_button`, `hover_context_menu_button`, `signal_status_button`) with unified gap steps (`xs = 4px`, `sm/md = 6px`, `lg = 8px`) and even line-height tracks (`xs = 16px`, `sm/md = 20px`, `lg = 24px`) to prevent descender clipping and subpixel vertical drift.
- **Menus, hover flyouts, and motion**: Interactive context menu options and clickable flyout rows use `32px` height (`h_8()`), `text_xs` (`12px`, `16px` line height), and `1px` dividers between regular and destructive sections; read-only diagnostic rows sit directly on the `16px` line-height grid with `8px` (`gap_2`) row spacing. Fixed-anchor popovers and flyouts enter via `animate_popover_enter` (`150ms` directional fade/slide with cubic shadow ramp), cursor-anchored right-click context menus open with `animate_context_menu_unfold` (`175ms` geometric curtain unfold), and discrete mouse wheels are smoothed globally by the root-level `smooth_scroll` plugin (`src/ui/smooth_scroll.rs`) while leaving precision trackpads untouched.
- **Settings form parity**: All full-screen settings overlays use `gpui-kit`'s native two-column `Settings` layout (`SettingGroup` / `GroupBox::outline`, right-aligned `w_64()` controls, `setting_item_row(...)` locking secondary descriptions to `12px` `text_xs`, and `status_banner` for warnings/errors).
- **Semantic tags**: Status badges use `warning_tag` (Amber), `success_tag` (Green), `danger_tag` (Red), `accent_tag` (Blue), and `secondary_tag` built on high-contrast `Tag::color(...)`; inline role pills use `compact_role_tag` (`Tag::small()`).
- **Buttons, tabular numerals, and truncation**:
  - `Primary` is reserved for the single main CTA per section; `Secondary` for persistent non-destructive toggles; `Outline` for secondary actions; `Ghost` for icon buttons (`size_7()` / `28×28px` across top bars and modal close targets) and menu entries; `Danger` for destructive actions.
  - Live numeric readouts (RTT, jitter, bitrate, loss, member counts, metrics) use OpenType tabular numerals (`tabular_numerals()` / `tnum`).
  - Dynamic single-line text inside flex rows pairs `min_w_0()` on the container with `truncate()` on the text node and `flex_shrink_0()` on icons, badges, and buttons.

### Semantic State Colors

State colors communicate live status, network quality, or risk — never decoration:

- **Success (Green)**: `online`, active voice connection, live speaking ring, healthy link quality
- **Warning (Amber)**: `afk`, plaintext (`zephyrvox://`) transport notice, server overload/congestion
- **Danger (Red)**: `dnd`, full voice channel, active mic mute / deafen, hang up, fingerprint mismatch, destructive admin actions
- **Accent (Primary)**: selected channel, desktop audio stream badge, primary CTA
- **Muted Neutral (Gray)**: `offline`, `invisible` indicator, read-only or disabled controls

## Layout Skeleton

### Custom Title Bar and Three-Column Workbench

The desktop shell pairs a persistent custom title bar with fixed navigation sidebars and an adaptive center stage (minimum `1360×736`, default `1440×800`):

- **Custom Title Bar (`34px`, `gpui-kit` `TitleBar` with client window decorations)**:
  - Sits above all overlays and banners; supports drag-to-move, double-click maximize/restore, Linux CSD window menu, and native window controls (preserving macOS traffic-light insets).
  - Left side displays brand identity, active workspace or overlay breadcrumb, an inline non-shifting sync/reconnect indicator when needed, and a quick-jump voice pill whenever this device holds an active voice session.
- **Left Column (`64px` server rail + `256px` channel sidebar)**:
  - **Server Rail (`64px`)**: Vertical list of saved community icons with status badges (syncing, auth revoked, plaintext warning) and `+` add-server trigger at the top; ZephyrPass account menu, debug panel toggle (mock builds), light/dark theme switch, and App Settings button at the bottom.
  - **Channel Sidebar (`256px`)**:
    - Header (`48px`): community name, transport security badge, and server menu (`Account Settings`, admin-only `Server Settings`, copy ServerCard, sign out).
    - Scrollable channel tree (`8px` uniform padding, `8px` balanced spacing around group dividers): ungrouped channels at the top, collapsible groups sorted by `position ASC, id ASC`, and **all active voice members expanded directly beneath each voice channel** (showing speaking rings, desktop-audio badges, mute icons, and `count/capacity`).
    - Persistent **Self User Bar (`56px`)**: local avatar with presence dot, nickname, and live activity subtitle (clicking opens the presence status, activity, and per-server activity privacy popover).
- **Center Stage (`minmax(0, 1fr)`)**:
  - Header (`48px`): selected channel icon, name, badges (private, temporary, capacity), join/switch button when previewing another voice channel, and right-sidebar collapse toggle (`size_7()`).
  - **Joined Voice View**: Responsive `auto-fill` grid (`VOICE_CARD_MIN_WIDTH = 210px`, `VOICE_CARD_HEIGHT = 164px`) that centers partial rows and vertically centers up to three full rows without scrollbars at minimum window height; cards show centered avatars, animated speaking glow, nickname, mute badges, and pinned desktop-audio tags.
  - **Floating Voice Control Capsule**: Docked at the bottom of the center stage whenever the user holds a voice session (persists while browsing other channels or overview). Contains active room jump button, microphone, speaker/deafen, local recording, desktop audio sharing, audio processing, fixed-width signal/RTT readout (hovering opens the `288px` bidirectional `↑ up • ↓ down` diagnostics flyout), and hang-up button. When another device owns voice, shows a compact takeover bar instead.
  - **Preview, Text/Announcement, and Overview Views**: Unjoined voice channels preview participants without speaking rings; text/announcement channels display a clean unavailable placeholder (no fake chat input); clearing selection shows the community overview with quick-join voice cards.
- **Right Member Directory (`272px`, collapsible)**:
  - Searchable member list grouped into `Online` and `Offline` sections; secondary lines prioritize visible voice channel membership (clickable to focus) before public activity status. Clicking any member opens a lightweight profile and local mix card.

### Onboarding, Authentication, and Unified Full-Screen Settings

- **Standalone centered modal cards** (`MODAL_WIDTH_SM` / `MODAL_WIDTH_LG`) handle adding servers (ServerCard URL or manual configuration), security blocks (SPKI fingerprint mismatch or protocol version mismatch), first-owner activation, and sign-in/registration.
- **Three full-screen settings overlays** share the `gpui-kit` `Settings` scaffold (resizable sidebar, instant search filter, `ESC` / close button return) while strictly separating device-local, server-account, and server-admin scopes:
  - **App Settings** (client-local + ZephyrPass sync): `Appearance` (theme, UI scale, language, custom workspace background image with opacity/blur preview, close behavior, startup console, global hotkeys), `Audio` (input/output devices, desktop audio source & quick sources, VAD/PTT, Opus ptime & overload downgrade, DSP toggles), `Recording` (Opus bitrate, pre-record buffer, max duration, storage quota, directory & cleanup), `ZephyrPass` (signed-in sessions, cloud sync preferences & status), `Developer` (log level, export zip, clear logs), `About` (version, update source mirror, auto-update check/apply).
  - **Account Settings** (per-server): `Profile` (server nickname, avatar cropper/upload/removal) and `Security` (password change with all-device revocation confirmation, sign out).
  - **Server Settings** (visible only to owners/admins with matching permissions): `Overview`, `Channels & Groups` (split tree + Basic Settings & ACL with private parent `grant_parent` linkage), `Members` (paginated table), `Invites` (list, revoke, one-time plaintext reveal), `Roles & Permissions` (role hierarchy, bindings, inherited/local permission matrix, owner-only ownership transfer), `Mutes` (server/group/channel scope × voice/desktop/text kind), and `Metrics`.

## Core Interaction Rules

- **Single-click previews, double-click joins**: Single-clicking a voice channel previews it in the center stage without disturbing the current call; double-clicking joins or switches smoothly; double-clicking a full channel displays a non-blocking error while keeping the existing call intact.
- **Member context menu**: Right-clicking a voice card or member row opens local mic/desktop volume controls, local mute/unmute, profile details, and channel voice kick (when permitted by `member.kick`). Account administration lives exclusively in Server Settings.
- **Non-blocking resilience**: Reconnection and sync states appear inline in the title bar without blanking the workspace; optimistic-lock conflicts (`412 If-Match`) show an in-page refresh bar without discarding unsaved input; losing private channel access exits gracefully; session revocation (`4002`) displays a clear blocking modal returning to sign-in.

## Visual Acceptance Criteria

- **Multi-viewport stability**: Verify layout, truncation, voice card wrapping, and popover bounds at `1360×736`, `1440×800`, and `1920×1080` across `100%`–`200%` UI scales with zero horizontal overflow or clipped controls.
- **End-to-end interactive flows**: Verify server onboarding/activation/sign-in (local & ZephyrPass), multi-server switching, channel-tree expansion, single-click preview vs double-click join/switch, cross-device voice takeover, presence/activity updates, all settings overlays, and error/revocation flows.
- **Native desktop & bilingual polish**: Verify keyboard focus and `ESC` dismissal, Chinese IME composition in inputs and search bars, Dark/Light contrast, and live `en` ↔ `zh-CN` switching (including `gpui-kit` components) with zero hardcoded strings or missing keys.
