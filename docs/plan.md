# Kali Dynamic Island — Implementation-Ready Engineering Specification

## 1. Executive Overview & BDD Acceptance Criteria

### 1.1 Overview
**Kali Dynamic Island** (`kali-dynamic-island`) is a lightweight, native Linux desktop overlay written in Rust for Kali Linux (XFCE/X11 primary target) featuring an Apple Dynamic Island-inspired **Liquid Glass** aesthetic. It renders as an RGBA-transparent, always-on-top, click-through-padded pill anchored at the top-center of the active monitor, morphing smoothly with spring physics to display:
1. **Live MPRIS2 Media Controls & Visualizer**: Track title, artist, album art, dominant-color ambient bleed, harmonic equalizer visualizer, playback controls (`Previous`, `Play/Pause`, `Next`, seek bar if `CanSeek`, multi-player switcher), and compact/expanded states.
2. **iPhone-Style Desktop Notifications**: Urgency-accented Liquid Glass banners with app badge/icon, app name, bold summary, body, hover-pausing auto-dismiss, click/right-click dismissal, notification queue, and **SplitActivity** coexistence when music is playing and a notification arrives.
3. **Dual-Mode D-Bus Integration**: Seamlessly runs alongside `xfce4-notifyd` via `org.freedesktop.DBus.Monitoring.BecomeMonitor` (`auto` / `monitor` mode) or acts as the primary `org.freedesktop.Notifications` daemon (`server` mode).

### 1.2 BDD Acceptance Criteria

#### Feature: Overlay Geometry, Transparency & Click-Through (`ui/window`, `ui/input`)
- **Given** an X11 XFCE session with `xfwm4` compositing enabled and `xfce4-panel` docked at `y=0..34` on `eDP-1` (`1920x1080`),
- **When** `kali-dynamic-island` starts with default `top_margin`,
- **Then** an undecorated, RGBA-transparent, `keep_above`, `skip_taskbar`, `skip_pager`, `stick` window is positioned horizontally centered at the configured `top_margin` (default `6px` below panel edge or configurable `y` offset), and `input_shape_combine_region` restricts pointer hit-testing strictly to the visible pill bounding box so clicks outside the pill pass through to `xfce4-panel` and underlying windows.

#### Feature: Idle & Auto-Hide Lifecycle (`state`, `ui/layout`)
- **Given** no active MPRIS2 media player and no active notifications,
- **When** `auto_hide_when_idle = false`,
- **Then** the Island settles into the compact `Idle` pill (`124x32` px), stops its 60fps animation timer (`ControlFlow::Break`), and consumes `<0.3%` CPU.
- **When** `auto_hide_when_idle = true`,
- **Then** the Island shrinks/fades to zero-alpha, sets an empty `input_shape_combine_region`, and stops all render timers until an MPRIS or notification event arrives.

#### Feature: MPRIS2 Music Detection, Controls & Visualizer (`mpris`, `art`, `state`)
- **Given** an MPRIS2 player (e.g., `org.mpris.MediaPlayer2.chromium.*`) starts playing a track,
- **When** `PropertiesChanged` emits `PlaybackStatus = "Playing"` or `Metadata`,
- **Then** the Island transitions to `MusicCompact` (`236x36` px) showing mini album art, truncated title, and an animated multi-bar harmonic equalizer synced to playback state.
- **Given** the user clicks the `MusicCompact` pill,
- **When** the pointer release triggers toggle expansion,
- **Then** spring physics morph the pill to `MusicExpanded` (`384x152` px), revealing album art with dominant-color ambient glass bleed, title/artist, live elapsed/duration progress bar, `Previous` / `PlayPause` / `Next` buttons, interactive seek (if `CanSeek = true`), and a player cycle button if multiple MPRIS players are active.
- **When** playback changes to `Paused` or `Stopped`,
- **Then** the visualizer gracefully settles to flat/idle and the 60fps tick terminates cleanly.

#### Feature: Dual-Mode Desktop Notifications (`notifications`, `state`)
- **Given** `--notify-mode auto` and `xfce4-notifyd` already owns `org.freedesktop.Notifications`,
- **When** `kali-dynamic-island` attempts non-destructive ownership (`DoNotQueue`) and detects `NameAlreadyExists`,
- **Then** it opens a separate dedicated `zbus::Connection`, calls `org.freedesktop.DBus.Monitoring.BecomeMonitor` for `Notify` / `CloseNotification`, and captures live `notify-send` / app notifications without disrupting `xfce4-notifyd`.
- **Given** `--notify-mode server` (or no existing notification daemon),
- **When** a client invokes `org.freedesktop.Notifications.Notify`,
- **Then** `kali-dynamic-island` returns a monotonic `u32` ID, renders the notification pill (`368x86` px, or `SplitActivity` `420x96` px if music is active), pauses the auto-dismiss timer while hovered, and emits `NotificationClosed` on dismissal or timeout.

#### Feature: CLI Demo & Config Overrides (`config`, `main`)
- **Given** the user invokes `kali-dynamic-island --demo`,
- **When** the application launches,
- **Then** it cycles synthetic music + notification events (low/normal/critical urgency) so all Liquid Glass states and morph transitions can be visually verified without external media or D-Bus triggers.

---

## 2. Compatibility Matrix & System Dependencies

### 2.1 Runtime & Display Stack Matrix

| Component | Primary Target (Verified) | Fallback / Secondary Behavior | Notes |
|---|---|---|---|
| **OS / Distro** | Kali GNU/Linux Rolling 2025.4 (`kali-rolling`) | Debian 12/13, Ubuntu 24.04+, Arch, Fedora | Standard FHS + XDG Base Dir |
| **Display Server** | X11 (`XDG_SESSION_TYPE=x11`, `DISPLAY=:0.0`) | Wayland (`gtk-layer-shell-0` optional future/env-gated) | Primary target is X11/XFCE; fails fast with clear error if `` `$DISPLAY` `` & `` `$WAYLAND_DISPLAY` `` are both absent |
| **WM / Compositor** | `xfwm4` (`use_compositing = true`) | `picom` (honors `_KDE_NET_WM_BLUR_BEHIND_REGION`), non-composited X11 fallback | Non-composited fallback disables alpha shadow margin & switches to opaque dark-glass fill + crisp shape mask |
| **Desktop Panel** | `xfce4-panel` (`y=0`, `h=34px`) on `eDP-1` (`1920x1080`) | Any EWMH desktop (`monitor.workarea()`) | Default `top_margin = 6` relative to `workarea.y` (or explicit `top_margin` from screen top via config) |
| **Audio / Media** | `pipewire` + `pipewire-pulse` + `wireplumber` + MPRIS2 | Any `org.mpris.MediaPlayer2.*` player | Zero `libpipewire-0.3` dependency; 100% D-Bus MPRIS2 |
| **Notifications** | `xfce4-notifyd` active (`BecomeMonitor` verified) | Standalone `org.freedesktop.Notifications` server | `--notify-mode auto\|server\|monitor` |

### 2.2 Native Build Dependencies (Verified Installed)
All required C libraries are installed via `pkg-config`:
- `gtk+-3.0` (`3.24.52`) — `libgtk-3-dev`
- `cairo` (`1.18.4`) — `libcairo2-dev`
- `pango` (`1.58.2`) — `libpango1.0-dev`
- `gdk-pixbuf-2.0` (`2.44.5`) — `libgdk-pixbuf-2.0-dev`
- `glib-2.0` (`2.90.1`), `gio-2.0` (`2.90.1`) — `libglib2.0-dev`
- `x11` (`1.8.13`), `xcb` (`1.17.0`), `dbus-1` (`1.16.2`)
- **Explicitly Excluded**: `gtk4` and `libpipewire-0.3` are NOT installed and MUST NOT be added to `Cargo.toml`.

### 2.3 Rust Toolchain
- `rustc 1.100.0` / `cargo 1.100.0`, edition `"2021"` for maximum `gtk 0.18` macro/crate compatibility.

---

## 3. Performance Budget Table

| Metric | Target | Measurement Method |
|---|---|---|
| **Cold startup to first paint** | `< 120 ms` | `tracing` timestamp from `main()` entry to first `draw` signal completion |
| **Idle CPU usage (settled / paused)** | `< 0.3%` CPU, `0` wakeups/sec from UI timer | `pidstat -p $(pidof kali-dynamic-island) 1 10` & `strace -e poll,ppoll` verifying zero 60Hz ticks when idle |
| **Active animation / visualizer CPU** | `< 4.0%` single-core CPU on `eDP-1` | `pidstat` during `MusicCompact`/`MusicExpanded` `Playing` state at 60fps |
| **Steady-state RSS memory** | `< 38 MB` (no HTTP art) / `< 50 MB` (with cached art) | `ps -o rss= -p $(pidof kali-dynamic-island)` after runtime & notifications |
| **Animation frame pacing** | `<= 16.6 ms` (p99 draw callback `< 4 ms`) | `tracing` span duration inside `DrawingArea::connect_draw` across 300 frames |
| **D-Bus event-to-frame latency** | `< 20 ms` (local MPRIS/Notify signal to `queue_draw`) | Timestamp delta between `zbus` message arrival and GTK `queue_draw()` call |
| **Album art LRU cache cap** | `<= 16` entries, `<= 2 MiB` decoded pixels | Bounded cache storing max `128x128` RGBA buffers (`64 KiB` each) |
| **Release binary size (stripped)** | `< 12 MB` | `cargo build --release` (`lto = "thin"`, `strip = true`) + `ls -lh target/release/kali-dynamic-island` |

---

## 4. Crate & Module Architecture

### 4.1 `Cargo.toml` Dependencies (Pinned & Rationale)

```toml
[package]
name = "kali-dynamic-island"
version = "0.1.0"
edition = "2021"
license = "MIT"
description = "Liquid Glass Dynamic Island overlay for Kali Linux (XFCE/X11) with MPRIS2 & desktop notifications"

[dependencies]
# GTK3 + Cairo stack (matches installed GTK 3.24.52 / Cairo 1.18.4 / Pango 1.58.2)
gtk = "0.18"
gdk = "0.18"
cairo-rs = "0.18"
pango = "0.18"
pangocairo = "0.18"
gdk-pixbuf = "0.18"
glib = "0.18"
gio = "0.18"

# Async runtime & D-Bus (zero-polling event streams)
tokio = { version = "1", features = ["rt", "sync", "time", "fs", "macros", "signal"] }
zbus = { version = "4", default-features = false, features = ["tokio"] }
futures-util = "0.3"

# Image decoding & HTTP art fetch (pure Rust, avoids !Send Pixbuf & OpenSSL C-deps)
image = { version = "0.25", default-features = false, features = ["png", "jpeg", "webp"] }
reqwest = { version = "0.12", default-features = false, features = ["rustls-tls"] }
url = "2"

# CLI, Config & Observability
clap = { version = "4", features = ["derive"] }
serde = { version = "1", features = ["derive"] }
toml = "0.8"
dirs = "5"
thiserror = "2"
tracing = "0.1"
tracing-subscriber = { version = "0.3", features = ["env-filter"] }

# Single-instance advisory lock / UNIX signal safety
libc = "0.2"

[profile.release]
opt-level = 3
lto = "thin"
codegen-units = 1
strip = true
```

> **Architectural Note on `image` vs `gdk-pixbuf`**: In `gtk 0.18`, `gdk_pixbuf::Pixbuf` is `!Send`. Decoding local/remote album art with pure-Rust `image` on the Tokio worker thread produces a `Send` `DecodedArt` (`Vec<u8>` premultiplied ARGB32 + dominant RGB color) that transfers cleanly across threads and wraps zero-copy into `cairo::ImageSurface::create_for_data` on the GTK main thread. `gdk-pixbuf` (`0.18`) remains available on the main thread for resolving freedesktop icon-theme names (`gtk::IconTheme`) to Cairo surfaces for notification app icons.

### 4.2 Module Directory Layout

```text
kali-dynamic-island/
├── Cargo.toml
├── README.md
├── docs/
│   └── plan.md
├── assets/
│   └── kali-dynamic-island.desktop
├── packaging/
│   └── kali-dynamic-island.service
└── src/
    ├── main.rs            # CLI parsing, single-instance lock, Tokio thread + GTK3 main loop bootstrap, signal shutdown
    ├── config.rs          # XDG config (~/.config/kali-dynamic-island/config.toml), CLI overrides, validation
    ├── state.rs           # Pure domain state machine, spring physics solver, IslandMode, NotificationQueue, hit-test model
    ├── mpris.rs           # Event-driven MPRIS2 D-Bus monitor & command dispatcher (Previous/PlayPause/Next/Seek)
    ├── notifications.rs   # Dual-mode Freedesktop Notifications (server #[interface] + dedicated BecomeMonitor stream)
    ├── art.rs             # Async file:// & bounded HTTP album art fetcher, <=16 LRU cache, dominant accent color extractor
    └── ui/
        ├── mod.rs         # UI controller bridging Tokio->GLib wakeup channel, 60Hz tick gate, and DrawingArea
        ├── window.rs      # GTK3 RGBA transparent overlay setup, workarea/monitor placement, _KDE_NET_WM_BLUR_BEHIND_REGION
        ├── glass.rs       # Multi-layer Liquid Glass Cairo/Pango renderer, visualizer bars, album art, controls, notifications
        ├── layout.rs      # Target pill geometry per IslandMode, interactive hit-box rects (buttons, seekbar, dismiss)
        └── input.rs       # input_shape_combine_region updates, pointer hover/motion sheen tracking, click/right-click dispatch
```

### 4.3 Event-Driven Data Flow & Concurrency Model

```text
+-------------------------------------------------------------------------+
| Background Thread: tokio::runtime::Builder::new_current_thread()        |
|                                                                         |
|  [mpris.rs]                                                             |
|    zbus NameOwnerChanged + PropertiesChanged stream                     |
|    --> sends BackendEvent::MprisSnapshot / MprisRemoved                 |
|                                                                         |
|  [notifications.rs]                                                     |
|    server mode: zbus #[interface(org.freedesktop.Notifications)]        |
|    monitor mode: separate zbus::Connection + BecomeMonitor stream       |
|    --> sends BackendEvent::NotificationReceived / NotificationClosed    |
|                                                                         |
|  [art.rs]                                                               |
|    tokio::sync::mpsc::Receiver<ArtRequest> (bounded 16)                 |
|    file:// or reqwest (3s timeout, 4MiB cap) -> image decode + LRU(16)  |
|    --> sends BackendEvent::ArtLoaded(ArtKey, DecodedArt)                |
|                                                                         |
|  [Command Channel]                                                      |
|    tokio::sync::mpsc::Receiver<UiCommand> (bounded 32)                  |
|    PlayPause / Next / Prev / Seek / CyclePlayer / CloseNotification     |
+------------------------------+------------------------------------------+
                               |
         std::sync::mpsc::SyncSender<BackendEvent> (bounded 64)
         + glib::MainContext::invoke(...) wakeup (zero polling!)
                               v
+-------------------------------------------------------------------------+
| Main Thread: GLib / GTK 3.24 MainLoop                                   |
|                                                                         |
|  [ui/mod.rs] drains BackendEvent queue -> mutates [state.rs] IslandState|
|  Evaluates `needs_animation()`:                                         |
|    - Spring physics settling?                                           |
|    - Music Playing (visualizer active)?                                 |
|    - Hover sheen transitioning?                                         |
|    -> Arms `glib::timeout_add_local(16ms)` ONLY when true;              |
|       returns `ControlFlow::Break` immediately when settled/paused!     |
|                                                                         |
|  [ui/input.rs] updates `input_shape_combine_region` if rect delta > 0.5 |
|  [ui/glass.rs] draws Liquid Glass pill on `DrawingArea::connect_draw`   |
+-------------------------------------------------------------------------+
```

### 4.4 Core Domain State Machine & Spring Physics (`src/state.rs`)

#### Island Modes
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IslandMode {
    Hidden,         // auto_hide_when_idle = true & nothing active
    Idle,           // compact dark-glass pill (124x32 px)
    MusicCompact,   // mini art + truncated title + animated EQ (236x36 px)
    MusicExpanded,  // full player: art + title/artist + seekbar + controls (384x152 px)
    Notification,   // active notification banner (368x86 px)
    SplitActivity,  // music playing + incoming notification side-by-side/stacked (420x96 px)
}
```
#### State Transition Rules
1. **Priority**:
   - Active non-dismissed notification + active music (`Playing`/`Paused` and user not currently locking `MusicExpanded`) -> `SplitActivity` (or `Notification` if no music).
   - User clicks `MusicCompact` or `SplitActivity` music region -> toggles `MusicExpanded` (user-expanded overrides auto-collapse until dismissed or user clicks outside/collapses).
   - Notification auto-dismiss timer (`notification_timeout_ms`, default `5000 ms`; `0` = persistent until clicked for `Critical` urgency if configured, or capped at `15000 ms` unless `expire_timeout == 0`) **pauses while `is_hovered == true`**.
   - On notification close/expire -> pops next queued notification (FIFO, max queue `8` deduplicated by `replaces_id`) or transitions back to `MusicCompact` / `Idle` / `Hidden`.
2. **Critically/Underdamped Spring Solver (2nd-order semi-implicit Euler, clamped `dt <= 32 ms`)**:
   - Tracked animated scalars: `width`, `height`, `corner_radius`, `content_alpha`, `hover_progress`, `ambient_r/g/b` (smooth color crossfade on album change).
   - Parameters: `stiffness = 280.0`, `damping = 26.0` (snappy iOS-like subtle overshoot for pill expansion/collapse); `settling` epsilon `|x - target| < 0.25 && |v| < 0.5` snaps cleanly to exact target so the 60Hz timer halts deterministically.

### 4.5 Liquid Glass Cairo Rendering Stack (`src/ui/glass.rs`)
1. **Window Margin**: Allocate `DrawingArea` canvas slightly larger than max pill (`460 x 200` logical px) so `24 px` ambient drop shadow never clips at window edges.
2. **Composited Multi-Layer Pill Pipeline** (inside `draw` callback):
   - **Layer 1 (Ambient Shadow)**: 3 concentric soft rounded-rect shadows (`rgba(0,0,0, 0.18 / 0.12 / 0.06)`), offset `y + 6px`, skipped in non-composited X11 fallback.
   - **Layer 2 (Smoked Glass Base + Refractive Gradient)**: Clip to pill rounded rect (`arc` path with `corner_radius`). Fill vertical `LinearGradient`: top `rgba(26, 28, 36, alpha * 0.88)` -> mid `rgba(14, 16, 22, alpha * 0.92)` -> bottom `rgba(20, 22, 30, alpha * 0.86)`.
   - **Layer 3 (Dynamic Album-Art Ambient Bleed)**: Soft `RadialGradient` anchored near the album art (`cx, cy`) using `ambient_rgb` at `0.24` alpha fading to `0.0` across `55%` of pill width.
   - **Layer 4 (Pointer-Reactive Hover Specular Sheen)**: When `hover_progress > 0.01`, draw a radial specular glow centered at `(pointer_x, pointer_y)` with `rgba(255, 255, 255, 0.11 * hover_progress)`.
   - **Layer 5 (Fresnel Top Arc & Iridescent 1px Inner Rim)**:
     - Top inner crescent highlight (`y + 1.0`, curved top edge) using horizontal `LinearGradient`: transparent -> `rgba(255,255,255, 0.28)` -> transparent.
     - 1px inner border stroke (`stroke_width = 1.0`) with subtle chromatic/iridescent vertical gradient (`rgba(200, 225, 255, 0.30)` top -> `rgba(180, 140, 255, 0.14)` mid -> `rgba(255, 255, 255, 0.12)` bottom), tinted to urgency accent (`#ff453a` critical / `#0a84ff` normal / `#30d158` active media) when in `Notification` mode.
   - **Layer 6 (Bottom Bounce Reflection)**: Thin soft white reflection arc (`rgba(255,255,255,0.08)`) along the lower inner rim.
   - **Layer 7 (Foreground Content via Pango + Cairo)**:
     - Rounded-clipped album art (`ImageSurface`), icon-theme/decoded app icon, Pango `EllipsizeMode::End` crisp typography (`Sans Bold` summary/title, `Sans` artist/body), 5-bar harmonic EQ visualizer (phase-modulated multi-frequency wave active only when `PlaybackStatus == Playing`), interactive button hover pills & progress/seek bar.
3. **Optional Compositor Blur Hint**: On widget `realize`, set `_KDE_NET_WM_BLUR_BEHIND_REGION` (type `CARDINAL`, format `32`) via `gdk::property_change` matching the pill geometry when composited, enabling real backdrop blur under `picom` while remaining crisp under `xfwm4`.

---

## 5. Edge Cases & Fallback Strategy

| Category | Failure / Edge Case | Mitigation & Deterministic Fallback |
|---|---|---|
| **X11 Non-Composited** | `screen.is_composited() == false` or `screen.rgba_visual()` is `None` | Switch `glass.rs` to `composited = false` mode: use `window.shape_combine_region` to clip the X11 window outline directly to the pill rounded rectangle (no black transparent margin), omit external drop shadow, and render a rich opaque dark-slate gradient (`#161820`). |
| **XFCE Panel Overlap** | `xfce4-panel` at `y=0..34` on `eDP-1` | Default `placement = "below_panel"` positions window at `workarea.y + config.top_margin` (i.e. `34 + 6 = 40px` so it never covers panel icons/clock). Config also supports `placement = "screen_top"` (`geometry.y + top_margin`) for users who want notch-style overlap over the panel. |
| **Multi-Monitor & Hotplug** | Secondary HDMI/DP plugged/unplugged or `monitor_index` out of range | Subscribe to `gdk::Display::connect_monitor_added` / `connect_monitor_removed` / `screen.connect_monitors_changed`; clamp `monitor_index` to `0..n_monitors-1` (fallback to primary monitor) and re-center `window.move(...)`. |
| **Notification Daemon Conflict** | `xfce4-notifyd` already owns `org.freedesktop.Notifications` | `--notify-mode auto` tries `RequestName` with `DoNotQueue` (never steals ownership). On `AlreadyOwner`/`Exists`, spawns dedicated `BecomeMonitor` connection so `xfce4-notifyd` keeps running undisturbed. If `BecomeMonitor` fails (restricted bus policy), logs warning and disables notification capture gracefully while keeping MPRIS active. |
| **D-Bus / Player Restarts** | Chromium/Spotify closes mid-playback or D-Bus restarts | `mpris.rs` listens to `NameOwnerChanged`; removes closed bus names, promotes next `Playing` -> `Paused` player, or clears state to `Idle`/`Hidden`. `zbus` errors log and back off cleanly without panicking. |
| **Slow / Malicious Art URLs** | Unreachable `http://` art URL or 50MB image | `art.rs` enforces `enable_http_art` flag, `3s` HTTP timeout, `4 MiB` body cap, MIME/header validation via `image`, `128x128` downscale, and `<=16` LRU cache; failures fall back to stylized music-note glyph + default accent color. |
| **Duplicate Instances** | User launches `kali-dynamic-island` twice | Acquire non-blocking `flock(LOCK_EX | LOCK_NB)` on `` `$XDG_RUNTIME_DIR/kali-dynamic-island.lock` `` (fallback `/tmp/...`); second instance logs clear message and exits cleanly. |
| **Clean Shutdown** | `SIGINT`, `SIGTERM`, or `SIGHUP` | `glib::unix_signal_add_local` / `tokio::signal` triggers clean loop quit, drops `zbus` connections (releasing `org.freedesktop.Notifications` if owned), and unlinks/releases lock file. |

---

## 6. Sequenced Engineering Subtasks (`SUBTASK-1` .. `SUBTASK-8`)

### `SUBTASK-1`: Workspace Scaffold, Configuration & CLI Contract
- **Target Files**: `Cargo.toml`, `src/config.rs`, `src/main.rs` (skeleton)
- **Interfaces & Contracts**:
  - `CliArgs` (`clap::Parser`): `--notify-mode <auto|server|monitor>`, `--top-margin <i32>`, `--config <PathBuf>`, `--demo`, `--log-level <String>`.
  - `NotifyMode { Auto, Server, Monitor }` (`serde` + `clap::ValueEnum`).
  - `PlacementMode { BelowPanel, ScreenTop }` (`serde`, default `BelowPanel`).
  - `AppConfig`: `top_margin: i32` (default `6`), `placement: PlacementMode`, `auto_hide_when_idle: bool` (default `false`), `notify_mode: NotifyMode` (default `Auto`), `notification_timeout_ms: u64` (default `5000`), `opacity: f64` (default `0.92`, clamped `0.4..=1.0`), `enable_http_art: bool` (default `true`), `monitor_index: usize` (default `0`).
  - XDG loader reading `` `$XDG_CONFIG_HOME/kali-dynamic-island/config.toml` `` (falling back cleanly to defaults if missing; returning structured warning on malformed TOML without crashing).
  - Single-instance `flock` guard in `` `$XDG_RUNTIME_DIR/kali-dynamic-island.lock` ``.
- **Dependencies**: None.
- **Verification**: `cargo check`, `cargo test config::tests` (defaults, clamping, CLI override precedence, malformed TOML fallback).

### `SUBTASK-2`: Domain State Machine, Spring Physics & Layout Hit-Test Model
- **Target Files**: `src/state.rs`, `src/ui/layout.rs`
- **Interfaces & Contracts**:
  - Pure Rust (zero GTK/D-Bus types) `IslandState`, `IslandMode`, `TrackInfo`, `NotificationItem`, `Urgency`, `SpringScalar` (with `step(dt_secs)`), `BackendEvent`, `UiCommand`.
  - `IslandState::apply_event(BackendEvent, Instant)`, `IslandState::tick(dt_secs, Instant) -> TickResult { needs_redraw: bool, keep_animating: bool }`.
  - `layout::compute_layout(mode, current_w, current_h, state) -> PillLayout` returning exact `pill_rect` inside canvas, `artwork_rect`, `buttons: Vec<(HitTarget, Rect)>` (`ToggleExpand`, `Prev`, `PlayPause`, `Next`, `SeekBar`, `CyclePlayer`, `DismissNotification`, `OpenNotification`).
  - Deterministic harmonic visualizer amplitude helper `visualizer_bar_heights(phase: f64, playing: bool) -> [f64; 5]`.
- **Dependencies**: `SUBTASK-1`.
- **Verification**: `cargo test state::tests layout::tests` covering state transitions (`Idle -> MusicCompact -> MusicExpanded`, `SplitActivity` on concurrent notification, hover-pausing timeout, notification queue FIFO & `replaces_id`, spring settling to exact target within `< 1.0s`, zero animation once settled/paused).

### `SUBTASK-3`: Async Album Art Fetcher, LRU Cache & Dominant Accent Extractor
- **Target Files**: `src/art.rs`
- **Interfaces & Contracts**:
  - `DecodedArt { width: i32, height: i32, stride: i32, argb32: Vec<u8>, accent_rgb: (f64, f64, f64) }` (premultiplied Cairo `Format::ARgb32` bytes).
  - `ArtService`: `tokio` task consuming `ArtRequest { key: String, url: String }`, bounded `<= 16` LRU cache, supports `file://` (percent-decoded via `url::Url`) and `http://`/`https://` (when `enable_http_art = true`, `reqwest` `3s` timeout, `4 MiB` max bytes).
  - `extract_dominant_accent(img: &image::RgbaImage) -> (f64, f64, f64)` weighting HSV saturation & luminance to avoid muddy gray/black backgrounds.
- **Dependencies**: `SUBTASK-1`, `SUBTASK-2`.
- **Verification**: `cargo test art::tests` testing synthetic PNG/JPEG decoding, premultiplied ARGB32 byte layout, dominant color extraction, LRU eviction at capacity 16, and invalid/oversized URL fallback.

### `SUBTASK-4`: Event-Driven MPRIS2 D-Bus Client
- **Target Files**: `src/mpris.rs`
- **Interfaces & Contracts**:
  - `spawn_mpris_task(event_tx, cmd_rx)`: connects to session `zbus::Connection`.
  - Discovers existing `org.mpris.MediaPlayer2.*` names via `ListNames`, fetches `PlaybackStatus`, `Metadata` (`xesam:title`, `xesam:artist`, `xesam:album`, `mpris:artUrl`, `mpris:length`), `Position`, `CanGoNext`, `CanGoPrevious`, `CanPlay`, `CanPause`, `CanSeek`.
  - Subscribes via D-Bus match rules to `NameOwnerChanged` and `org.freedesktop.DBus.Properties.PropertiesChanged` on `/org/mpris/MediaPlayer2` (zero polling!).
  - Prioritizes `Playing` players over `Paused`, supports cycling across `available_players`, and executes `UiCommand::{PlayPause, Next, Previous, Seek(i64), SetPosition(i64)}` cleanly.
- **Dependencies**: `SUBTASK-2`.
- **Verification**: `cargo test mpris::tests` (metadata parsing, player prioritization logic) + live integration verification against running `org.mpris.MediaPlayer2.chromium.*` on the Kali session bus.

### `SUBTASK-5`: Dual-Mode Freedesktop Notifications (`server` & `BecomeMonitor`)
- **Target Files**: `src/notifications.rs`
- **Interfaces & Contracts**:
  - `spawn_notification_task(mode: NotifyMode, event_tx, cmd_rx)`:
    - `Auto`: checks/requests `org.freedesktop.Notifications` with `DoNotQueue`; if owned, switches to `Monitor`.
    - `Server`: registers `#[interface(name = "org.freedesktop.Notifications")]` at `/org/freedesktop/Notifications` implementing `GetCapabilities`, `Notify`, `CloseNotification`, `GetServerInformation`, emitting `NotificationClosed` & `ActionInvoked`.
    - `Monitor`: opens **separate dedicated** `zbus::Connection::session()`, calls `org.freedesktop.DBus.Monitoring.BecomeMonitor(&["type='method_call',interface='org.freedesktop.Notifications',member='Notify'", "type='method_call',interface='org.freedesktop.Notifications',member='CloseNotification'"], 0u32)`, reads `zbus::MessageStream`, extracts `(app_name, replaces_id, app_icon, summary, body, actions, hints, expire_timeout)` including `urgency` hint (`0=Low, 1=Normal, 2=Critical`).
- **Dependencies**: `SUBTASK-2`.
- **Verification**: `cargo test notifications::tests` (message/hint parsing, urgency extraction) + live verification running with `xfce4-notifyd` active and triggering `notify-send`.

### `SUBTASK-6`: GTK3 Overlay Window, Multi-Monitor & Input Shape
- **Target Files**: `src/ui/window.rs`, `src/ui/input.rs`
- **Interfaces & Contracts**:
  - Configures `gtk::Window` (`WindowType::Toplevel`, `set_decorated(false)`, `set_type_hint(WindowTypeHint::Dock)`, `set_accept_focus(false)`, `set_skip_taskbar_hint(true)`, `set_skip_pager_hint(true)`, `set_keep_above(true)`, `stick()`).
  - Applies `screen.rgba_visual()`, `set_app_paintable(true)`, detects `composited = screen.is_composited() && rgba_visual.is_some()`.
  - Computes centered X and Y from `monitor.workarea()` / `monitor.geometry()`, subscribes to monitor hotplug signals.
  - Updates `window.input_shape_combine_region(Some(&region))` (and `shape_combine_region` in non-composited fallback) whenever rounded pill geometry changes by `>= 0.5 px`, plus `_KDE_NET_WM_BLUR_BEHIND_REGION` property update on realize/resize.
  - Connects pointer `motion-notify-event`, `leave-notify-event`, `button-press-event`, `button-release-event` (left click hit-test dispatch, right-click notification dismiss).
- **Dependencies**: `SUBTASK-1`, `SUBTASK-2`.
- **Verification**: `cargo check` + live X11 inspection confirming RGBA visual, `input_shape` click-through outside pill, and zero interference with `xfce4-panel`.

### `SUBTASK-7`: Liquid Glass Cairo/Pango Custom Renderer & Event Loop Integration
- **Target Files**: `src/ui/glass.rs`, `src/ui/mod.rs`, `src/main.rs`
- **Interfaces & Contracts**:
  - Implements the 7-layer Liquid Glass rendering pipeline in `glass::render(...)` using `cairo-rs` + `pangocairo`.
  - Connects Tokio background thread (`current_thread` runtime) to GTK main thread via bounded `SyncSender<BackendEvent>` + `glib::MainContext::invoke` wakeup.
  - Implements strict on-demand `glib::timeout_add_local(Duration::from_millis(16), ...)` tick gate that automatically breaks (`ControlFlow::Break`) whenever `!state.needs_animation()`.
  - Implements `--demo` mode scheduler emitting realistic music + notification sequences, plus `SIGINT`/`SIGTERM` clean shutdown.
- **Dependencies**: `SUBTASK-3`, `SUBTASK-4`, `SUBTASK-5`, `SUBTASK-6`.
- **Verification**: `cargo clippy --all-targets -- -D warnings`, `cargo test`, `cargo build --release`, live visual verification in `--demo` and real MPRIS/`notify-send` flows, and idle-CPU verification (`< 0.3%` idle).

### `SUBTASK-8`: Desktop Assets, Systemd User Unit & Documentation
- **Target Files**: `assets/kali-dynamic-island.desktop`, `packaging/kali-dynamic-island.service`, `README.md`
- **Interfaces & Contracts**:
  - `.desktop` entry for XFCE Application Menu & autostart (`Type=Application`, `Exec=kali-dynamic-island`).
  - `systemd` user service (`After=graphical-session.target dbus.service`, `Restart=on-failure`).
  - `README.md` documenting Kali/Debian build deps, `cargo build --release`, CLI flags, `config.toml` schema, dual notification modes (`auto` / `monitor` / `server`), and troubleshooting.
- **Dependencies**: `SUBTASK-7`.
- **Verification**: Desktop entry & systemd unit syntax checks, and full end-to-end build & run smoke test.
