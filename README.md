# Kali Dynamic Island

A native, event-driven Linux X11 desktop Dynamic Island overlay built in Rust with GTK3, Cairo/Pango Liquid Glass rendering, MPRIS2 media controls, and dual-mode Freedesktop notifications.

## Features

- **7-Layer Liquid Glass Rendering**: Ambient drop shadow, smoked refractive gradient, dynamic album-art dominant color bleed, pointer-reactive hover specular sheen, Fresnel top arc + urgency/iridescent inner rim, bottom bounce reflection, and crisp Pango typography.
- **Spring Physics & Zero-Idle-Wakeup Loop**: 2nd-order damped spring physics (`stiffness = 280.0`, `damping = 26.0`) driving smooth transitions across `Hidden`, `Idle`, `MusicCompact`, `MusicExpanded`, `Notification`, and `SplitActivity`. The 60 Hz frame timer halts deterministically when settled.
- **Event-Driven MPRIS2 Integration**: Zero-polling D-Bus monitoring (`NameOwnerChanged`, `PropertiesChanged`, `Seeked`) across all `org.mpris.MediaPlayer2.*` players with `Playing > Paused` prioritization, multi-player cycling, interactive seekbar, and async `128x128` album artwork fetching + LRU caching.
- **Dual-Mode Freedesktop Notifications**:
  - `auto`: Acquires `org.freedesktop.Notifications` if unowned, or switches non-destructively to passive D-Bus `BecomeMonitor` mode if `xfce4-notifyd` (or another daemon) is already running.
  - `server`: Acts as the primary `org.freedesktop.Notifications` server.
  - `monitor`: Uses a dedicated D-Bus connection with `org.freedesktop.DBus.Monitoring.BecomeMonitor` without disturbing existing notification daemons.
- **X11 Precision Overlay**: `Popup` RGBA-transparent overlay (zero `xfwm4` rectangular dock shadow), non-composited `shape_combine_region` fallback, dynamic `input_shape_combine_region` click-through outside the pill, `_KDE_NET_WM_BLUR_BEHIND_REGION` hint, multi-monitor positioning, and single-instance `flock` locking.
- **Drag-to-Reposition & Pin**: Right-click the pill → **Unlock Move & Resize** (or hold `Alt` + drag directly), snap to center/panel edges (hold `Shift` for free placement), and click the **Pin** badge (or **Pin Position & Size** in the menu) to save coordinates and scale to `config.toml`.
- **Drag-to-Resize & Adjustable Size (`70%–160%`)**: When unlocked, drag the edge grip on the compact pill or the bottom-right corner grip on the expanded card to resize smoothly with live visual feedback; or hold `Ctrl` + scroll wheel over the pill (or scroll while unlocked), use the right-click **Size** submenu (`80%`–`150%` or `±5%`), or pass `--scale <f64>`. All Cairo/Pango layers scale crisply as vectors and persist to `config.toml`.
- **Click App Icon to Open App**: Clicking a notification's app icon (or notification card) or the expanded music player's album art raises/focuses the existing app window (`xdotool` / MPRIS `Raise`) or launches its `.desktop` app via `gio launch`.
- **Native XFCE4 Panel Plugin**: Ships `libkali-dynamic-island-panel.so` (`panel-plugin/`) so you can embed Kali Dynamic Island directly inside `xfce4-panel` (**Panel -> Add New Items... -> Kali Dynamic Island**), expanding smoothly downward on hover/click/notification.

## Build & Install (.deb Recommended)

```bash
# Build release binary + XFCE4 panel plugin into dist/*.deb and install via apt
./build-and-install-deb.sh

# Or build & install and enable XFCE login autostart
./build-and-install-deb.sh --enable-autostart
```

Manual Cargo install:

```bash
cargo build --release
install -Dm755 target/release/kali-dynamic-island ~/.local/bin/kali-dynamic-island
install -Dm644 assets/kali-dynamic-island.desktop ~/.local/share/applications/kali-dynamic-island.desktop
install -Dm644 packaging/kali-dynamic-island.service ~/.config/systemd/user/kali-dynamic-island.service
```

## CLI Usage

```bash
kali-dynamic-island [OPTIONS]
  --notify-mode <auto|server|monitor>   Notification backend mode
  --top-margin <i32>                    Top margin in logical pixels
  --config <PATH>                       Custom config.toml path
  --demo                                Run an interactive demo sequence
  --panel-dock                          Start in XFCE panel-dock-ready mode
  --scale <FACTOR>                      UI scale factor (0.70 to 1.60)
  --log-level <LEVEL>                   Tracing filter (default: info)
  -f, --foreground                      Run in foreground (default detaches to background)
  --backend <auto|x11|wayland>          Display backend preference (default: auto)
```

## Configuration (`~/.config/kali-dynamic-island/config.toml`)

```toml
top_margin = 6
placement = "below_panel" # or "screen_top"
auto_hide_when_idle = false
notify_mode = "auto"      # "auto", "server", or "monitor"
notification_timeout_ms = 5000
opacity = 0.92            # clamped to 0.4..=1.0
scale = 1.0               # clamped to 0.70..=1.60
enable_http_art = true
monitor_index = 0
pinned = true
# custom_x = 960
# custom_y = 2
panel_mode = false
```

## Verification

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```
