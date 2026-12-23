# ZephyrVox Desktop

A fast, lightweight native desktop client for ZephyrVox voice communities.

Built with Rust and GPU-accelerated rendering, ZephyrVox is designed to stay out of your way while you talk, game, or hang out — crisp voice audio, low background overhead, and a clean desktop layout that feels right at home.

## Highlights

- **Clear voice & desktop audio sharing** — Jump into a voice room with a double-click, share game or system audio alongside your microphone, fine-tune per-person volume levels, and save voice clips locally when you need them.
- **Built to stay in the flow** — Lightweight footprint, system tray support, global push-to-talk and mute hotkeys, automatic game and music activity status, and remembered window sizing.
- **All your communities in one place** — Keep multiple servers side by side, sign in locally or with ZephyrPass, optionally sync your preferences and server list across devices, and manage channels, roles, and members when you run a community.
- **Comfortable on any desk** — Light and dark themes, scalable UI (`100%`–`200%`), automatic updates, and instant switching between English and Simplified Chinese.

## Running from Source

Requires Rust `1.96` or newer (stable toolchain). On Linux, install the system graphics, windowing, and audio libraries first (for example, `fontconfig`, `libxkbcommon`, `libxkbcommon-x11`, `libxcb`, `wayland`, `vulkan-icd-loader`, and your distribution's ALSA/PulseAudio development packages).

```sh
cargo run
```

To explore the interface offline without connecting to a server, run the built-in mock mode:

```sh
cargo run --features mock-runtime -- --mock
```

## Documentation

| Topic | Document |
| :--- | :--- |
| UI & Visual Design | [Desktop UI Design Guide](DESIGN.md) |
| Behavioral Specifications | [Spec Index](spec/README.md) · [Client Overview Spec](spec/overview.md) |
| Technical Architecture | [Architecture Index](architecture/README.md) · [Runtime & Audio Pipeline](architecture/runtime-and-audio-pipeline.md) |
| Contributor Guidelines | [Repository Guide](AGENTS.md) |
