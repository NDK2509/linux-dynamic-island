# Linux App Report: Kali Dynamic Island

- **Date**: 2026-12-07
- **Target Environment**: Kali GNU/Linux Rolling 2025.4 (`kali-rolling`), X11 / XFCE (`xfwm4` compositing enabled, `xfce4-panel` at `y=0..34`), PipeWire + WirePlumber, `xfce4-notifyd`
- **Status**: Completed & Verified
- **Agents Involved**: `linux-app-planner`, `rust-linux-developer`, `performance-reviewer`

## 1. Overview & Acceptance Criteria
**Kali Dynamic Island** (`kali-dynamic-island`) is an iPhone-inspired Dynamic Island overlay built in Rust with a multi-layered **Liquid Glass** Cairo/Pango aesthetic for Kali Linux (XFCE/X11), integrating live MPRIS2 media playback controls/visualizer and Freedesktop desktop notifications.

### Acceptance Criteria
- [x] RGBA-transparent undecorated always-on-top overlay anchored centered below `xfce4-panel` (`workarea.y + top_margin`), with dynamic `input_shape_combine_region` click-through outside the visible pill and non-composited X11 fallback.
- [x] Spring-physics morphing across `Hidden`, `Idle`, `MusicCompact`, `MusicExpanded`, `Notification`, and `SplitActivity` (music + notification coexistence), stopping the 60 Hz timer cleanly (`ControlFlow::Break`) when settled/idle.
- [x] Event-driven MPRIS2 music integration (`zbus`) with active player prioritization (`Playing > Paused`), multi-player cycling, album art loading (`file://` + optional bounded `reqwest` HTTP) + dominant accent color bleed, 5-bar harmonic equalizer, and interactive `Previous` / `PlayPause` / `Next` / seek controls.
- [x] Dual-mode Freedesktop Notifications (`--notify-mode auto|server|monitor`): runs seamlessly alongside `xfce4-notifyd` via a dedicated `org.freedesktop.DBus.Monitoring.BecomeMonitor` connection or acts as standalone `org.freedesktop.Notifications` server, with hover-pausing auto-dismiss, queue management, and urgency-tinted rims.
- [x] XDG config (`~/.config/kali-dynamic-island/config.toml`), `clap` CLI (`--notify-mode`, `--top-margin`, `--config`, `--demo`, `--log-level`), single-instance `flock`, and clean `SIGINT`/`SIGTERM` shutdown.

## 2. Architecture & Compatibility Summary
- **Workspace / Crate Layout**: Single Rust crate (`edition = "2021"`, `rustc 1.100.0`) organized into `config`, `state`, `mpris`, `notifications`, `art`, `main`, and `ui/{mod,window,glass,layout,input}`.
- **Display & System Stack**: GTK 3.24 (`gtk` / `gdk` / `cairo-rs` / `pango` / `pangocairo` / `gdk-pixbuf` / `glib` / `gio` `0.18`), `tokio` (`current_thread`), `zbus` `4`, `image` `0.25`, `reqwest` `0.12` (`rustls-tls`, lazily initialized), `clap` `4`, `serde`/`toml`, `tracing`, `libc`.
- **System Dependencies**: `gtk+-3.0` (`3.24.52`), `cairo` (`1.18.4`), `pango` (`1.58.2`), `gdk-pixbuf-2.0` (`2.44.5`), `glib-2.0` (`2.90.1`), `gio-2.0` (`2.90.1`), `x11` (`1.8.13`), `xcb` (`1.17.0`), `dbus-1` (`1.16.2`).

## 3. Files Added or Modified
| File Path | Action | Description |
| :--- | :--- | :--- |
| `Cargo.toml` | Added | Dependencies (`0.18` `gtk-rs`, `tokio`, `zbus`, `image`, `reqwest`, `clap`) and release profile (`lto = "thin"`, `strip = true`, `panic = "abort"`) |
| `Cargo.lock` | Added | Locked dependency graph |
| `.gitignore` | Added | Ignores `/target/`, profiling outputs, `.env*`, editor/OS metadata |
| `docs/plan.md` | Added | Full architecture specification, compatibility matrix, performance budget, and subtasks |
| `src/main.rs` | Added | CLI parsing, single-instance `flock`, Tokio `current_thread` + GLib wakeup bridge, `--demo` scheduler, `SIGINT`/`SIGTERM` shutdown |
| `src/config.rs` | Added | XDG TOML config loader, validation/clamping, CLI override merging |
| `src/state.rs` | Added | Pure Rust domain state machine, 2nd-order spring physics, FIFO notification queue, hover-pause timer |
| `src/mpris.rs` | Added | Event-driven MPRIS2 D-Bus monitor, direct `zvariant::Dict` metadata parsing, player selection & commands |
| `src/notifications.rs` | Added | Dual-mode Freedesktop Notifications (`Server` `#[interface]` + dedicated `BecomeMonitor` stream) & single-pass text cleaner |
| `src/art.rs` | Added | Async `file://` & lazy bounded `reqwest` art fetcher, `<= 16` LRU cache, `128x128` premultiplied `ARGB32` & HSV-weighted accent extractor |
| `src/ui/mod.rs` | Added | UI controller, on-demand 16 ms animation timer (`ControlFlow::Break` when idle), dirty-rect `queue_draw_area` invalidation |
| `src/ui/window.rs` | Added | Undecorated `WindowTypeHint::Dock` RGBA overlay, non-composited fallback, monitor hotplug, `input_shape_combine_region`, `_KDE_NET_WM_BLUR_BEHIND_REGION` |
| `src/ui/glass.rs` | Added | 7-layer Liquid Glass Cairo/Pango renderer, `SettledPillKey` offscreen `ImageSurface` cache, 32-entry `PangoLayout` LRU, 8-entry icon LRU, 5-bar EQ |
| `src/ui/layout.rs` | Added | Mode geometry, interactive hit targets (`ToggleExpand`, `Prev`, `PlayPause`, `Next`, `SeekBar`, `CyclePlayer`, `DismissNotification`, `OpenNotification`), EQ bar heights |
| `src/ui/input.rs` | Added | Pointer hover sheen tracking, left-click hit dispatch, right-click notification dismiss, seekbar interaction |
| `assets/kali-dynamic-island.desktop` | Added | Desktop entry for XFCE Application Menu / autostart |
| `packaging/kali-dynamic-island.service` | Added | Systemd user service unit |
| `README.md` | Added | Build, CLI, config, notification mode, and troubleshooting documentation |

## 4. Subtasks Completed
- [x] **SUBTASK-1**: Workspace scaffold, `Cargo.toml`, XDG config, CLI contract, and single-instance `flock`.
- [x] **SUBTASK-2**: Pure domain state machine, 2nd-order spring physics solver, and hit-test layout geometry.
- [x] **SUBTASK-3**: Async album art fetcher (`file://` + lazy HTTP), 16-entry LRU cache, and dominant accent extractor.
- [x] **SUBTASK-4**: Event-driven MPRIS2 D-Bus client (`NameOwnerChanged`, `PropertiesChanged`, `Seeked`) and media command dispatcher.
- [x] **SUBTASK-5**: Dual-mode Freedesktop Notifications (`auto` / `server` / dedicated `BecomeMonitor`).
- [x] **SUBTASK-6**: GTK3 RGBA overlay window, multi-monitor workarea placement, dynamic `input_shape_combine_region`, and pointer input handling.
- [x] **SUBTASK-7**: 7-layer Liquid Glass Cairo/Pango renderer, offscreen surface & PangoLayout LRU caching, dirty-rect invalidation, and `--demo` mode.
- [x] **SUBTASK-8**: Desktop entry, systemd user service unit, `README.md`, and performance audit sign-off.

## 5. Performance Audit & Budget Sign-off
- **Reviewer Verdict**: `APPROVED`
- **Performance Score**: `9.5/10`

| Metric | Target Budget | Measured / Observed | Status |
| :--- | :--- | :--- | :--- |
| Cold Startup to First Paint | `< 120 ms` | `52.10 ms` (live MPRIS) / `59.41 ms` (`--demo`) | PASS |
| Idle CPU / Wakeups (settled) | `< 0.3%` CPU, `0` wakeups/sec | `0.00%` CPU (`se.sum_exec_runtime` delta `0.000 ms` over `5.0 s`), `0` context switches | PASS |
| Active Animation / Visualizer CPU | `< 4.0%` single-core CPU | `1.92%` (live Chromium MPRIS `Playing`) / `1.94%` (`--demo`) | PASS |
| Steady-State RSS Memory | `< 38 MB` (no HTTP art) / `< 50 MB` (with cached art) | `35.86 MB` (pure idle) / `37.52 MB` (`--demo`) / `41.87 MB` (live Chromium local art + CJK/emoji) | PASS |
| Animation Frame Pacing | `<= 16.6 ms` (p99 draw `< 4 ms`) | `358` live frames: `p50 = 0.083 ms`, `p95 = 0.742 ms`, `p99 = 3.250 ms`, `max = 8.512 ms` | PASS |
| D-Bus Event-to-Frame Latency | `< 20 ms` | `11.17 ms` (live MPRIS) / `0.11–16.23 ms` (`--demo`) | PASS |
| Album Art LRU Cache Cap | `<= 16` entries, `<= 2 MiB` | `16` entries max, `128x128` ARGB32 (`1.0 MiB` max) | PASS |
| Release Binary Size (stripped) | `< 12 MB` | `6.5 MB` | PASS |

## 6. Build, Test & Runtime Verification Notes
- `cargo fmt --check`: `PASS` (exit 0)
- `cargo clippy --all-targets -- -D warnings`: `PASS` (exit 0, 0 warnings)
- `cargo test --release`: `PASS` (`28 passed; 0 failed; 0 ignored`)
- `cargo build --release`: `PASS` (`target/release/kali-dynamic-island`, `6.5 MB` stripped)
- Live runtime verification under `DISPLAY=:0.0` (`--notify-mode monitor` and `--notify-mode auto` with `--demo` and live Chromium MPRIS2 players): initialized cleanly, rendered without panics, left `xfce4-notifyd` running undisturbed, and exited cleanly on `SIGTERM`.
