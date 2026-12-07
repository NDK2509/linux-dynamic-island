#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$SCRIPT_DIR"

BUILD_ONLY=false
NO_BUILD=false
ENABLE_AUTOSTART=false
UNINSTALL=false

usage() {
  cat <<'EOF'
Usage: build-and-install-deb.sh [OPTIONS]

Build a Debian (.deb) package for kali-dynamic-island and install it via apt.

Options:
  --build-only         Build release binary and .deb in dist/ without installing
  --no-build           Skip `cargo build --release` and package existing binary
  --enable-autostart   Copy desktop entry to ~/.config/autostart/ after install
  --uninstall          Remove installed kali-dynamic-island package via apt
  -h, --help           Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --build-only)
      BUILD_ONLY=true
      shift
      ;;
    --no-build)
      NO_BUILD=true
      shift
      ;;
    --enable-autostart)
      ENABLE_AUTOSTART=true
      shift
      ;;
    --uninstall)
      UNINSTALL=true
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Error: Unknown option '$1'" >&2
      usage >&2
      exit 1
      ;;
  esac
done

read_cargo_field() {
  local field="$1"
  awk -F'=' -v key="$field" '
    /^\[package\]/ { in_pkg = 1; next }
    /^\[/ && in_pkg { in_pkg = 0 }
    in_pkg && $1 ~ "^[[:space:]]*" key "[[:space:]]*$" {
      val = $2
      sub(/^[[:space:]]*"/, "", val)
      sub(/"[[:space:]]*$/, "", val)
      print val
      exit
    }
  ' "$REPO_ROOT/Cargo.toml"
}

PKG_NAME="$(read_cargo_field "name")"
PKG_VERSION="$(read_cargo_field "version")"
PKG_DESC="$(read_cargo_field "description")"

if [[ -z "$PKG_NAME" || -z "$PKG_VERSION" ]]; then
  echo "Error: Failed to parse package name/version from $REPO_ROOT/Cargo.toml" >&2
  exit 1
fi

if [[ "$UNINSTALL" == true ]]; then
  echo "==> Uninstalling $PKG_NAME..."
  sudo apt remove -y "$PKG_NAME"
  exit 0
fi

ARCH="$(dpkg --print-architecture)"
BIN_PATH="$REPO_ROOT/target/release/$PKG_NAME"
DIST_DIR="$REPO_ROOT/dist"
DEB_PATH="$DIST_DIR/${PKG_NAME}_${PKG_VERSION}_${ARCH}.deb"

if [[ "$NO_BUILD" == false ]]; then
  echo "==> Building release binary with cargo..."
  (cd "$REPO_ROOT" && cargo build --release)
fi

if [[ ! -x "$BIN_PATH" ]]; then
  echo "Error: Release binary not found or not executable at $BIN_PATH" >&2
  echo "Run without --no-build or run 'cargo build --release' first." >&2
  exit 1
fi

STAGE_ROOT="$(mktemp -d)"
trap 'rm -rf "$STAGE_ROOT"' EXIT

PKG_DIR="$STAGE_ROOT/${PKG_NAME}_${PKG_VERSION}_${ARCH}"
mkdir -p \
  "$PKG_DIR/DEBIAN" \
  "$PKG_DIR/usr/bin" \
  "$PKG_DIR/usr/share/applications" \
  "$PKG_DIR/usr/lib/systemd/user" \
  "$PKG_DIR/usr/share/doc/$PKG_NAME"

echo "==> Staging package files..."
install -m 0755 "$BIN_PATH" "$PKG_DIR/usr/bin/$PKG_NAME"

PANEL_PLUGIN_BUILT=false
if command -v gcc >/dev/null 2>&1 && pkg-config --exists libxfce4panel-2.0 gtk+-3.0 2>/dev/null; then
  echo "==> Compiling XFCE4 panel plugin..."
  PLUGIN_DIR="$PKG_DIR/usr/lib/x86_64-linux-gnu/xfce4/panel/plugins"
  if [[ "$ARCH" == "arm64" ]]; then
    PLUGIN_DIR="$PKG_DIR/usr/lib/aarch64-linux-gnu/xfce4/panel/plugins"
  fi
  mkdir -p "$PLUGIN_DIR" "$PKG_DIR/usr/share/xfce4/panel/plugins"
  # shellcheck disable=SC2046
  gcc -shared -fPIC -O2 -Wall -Wextra \
    -o "$STAGE_ROOT/libkali-dynamic-island-panel.so" \
    "$REPO_ROOT/panel-plugin/kali-dynamic-island-panel.c" \
    $(pkg-config --cflags --libs libxfce4panel-2.0 gtk+-3.0)
  install -m 0755 "$STAGE_ROOT/libkali-dynamic-island-panel.so" \
    "$PLUGIN_DIR/libkali-dynamic-island-panel.so"
  install -m 0644 "$REPO_ROOT/panel-plugin/kali-dynamic-island.desktop" \
    "$PKG_DIR/usr/share/xfce4/panel/plugins/kali-dynamic-island.desktop"
  PANEL_PLUGIN_BUILT=true
else
  echo "==> Skipping XFCE4 panel plugin (gcc or libxfce4panel-2.0 not found)"
fi

sed 's|^Exec=.*$|Exec=/usr/bin/kali-dynamic-island|' \
  "$REPO_ROOT/assets/kali-dynamic-island.desktop" \
  > "$STAGE_ROOT/kali-dynamic-island.desktop"
install -m 0644 "$STAGE_ROOT/kali-dynamic-island.desktop" \
  "$PKG_DIR/usr/share/applications/kali-dynamic-island.desktop"

sed 's|^ExecStart=.*$|ExecStart=/usr/bin/kali-dynamic-island --foreground|' \
  "$REPO_ROOT/packaging/kali-dynamic-island.service" \
  > "$STAGE_ROOT/kali-dynamic-island.service"
install -m 0644 "$STAGE_ROOT/kali-dynamic-island.service" \
  "$PKG_DIR/usr/lib/systemd/user/kali-dynamic-island.service"

install -m 0644 "$REPO_ROOT/README.md" \
  "$PKG_DIR/usr/share/doc/$PKG_NAME/README.md"

echo "==> Resolving shared library dependencies..."
FALLBACK_DEPS="libgtk-3-0t64 | libgtk-3-0, libcairo2, libpangocairo-1.0-0, libgdk-pixbuf-2.0-0, libglib2.0-0t64 | libglib2.0-0"
DEPENDS="$FALLBACK_DEPS"

if command -v dpkg-shlibdeps >/dev/null 2>&1; then
  mkdir -p "$STAGE_ROOT/debian"
  cat > "$STAGE_ROOT/debian/control" <<EOF
Source: $PKG_NAME
Maintainer: Kali Dynamic Island Maintainer <ndk@localhost>

Package: $PKG_NAME
Architecture: $ARCH
EOF
  if SHLIB_OUT="$(cd "$STAGE_ROOT" && dpkg-shlibdeps -O "$PKG_DIR/usr/bin/$PKG_NAME" 2>/dev/null)"; then
    PARSED_DEPS="${SHLIB_OUT#shlibs:Depends=}"
    if [[ -n "$PARSED_DEPS" && "$PARSED_DEPS" != "$SHLIB_OUT" ]]; then
      DEPENDS="$PARSED_DEPS"
    fi
  fi
fi

INSTALLED_SIZE="$(du -sk "$PKG_DIR/usr" | awk '{print $1}')"

cat > "$PKG_DIR/DEBIAN/control" <<EOF
Package: $PKG_NAME
Version: $PKG_VERSION
Section: utils
Priority: optional
Architecture: $ARCH
Installed-Size: $INSTALLED_SIZE
Depends: $DEPENDS
Recommends: xfce4-panel
Maintainer: Kali Dynamic Island Maintainer <ndk@localhost>
Description: ${PKG_DESC:-Liquid Glass Dynamic Island overlay for Kali Linux}
 Native Rust GTK3/Cairo Dynamic Island overlay with Liquid Glass visuals,
 event-driven MPRIS2 music playback controls/visualizer, and dual-mode
 Freedesktop desktop notifications.
EOF

cat > "$PKG_DIR/DEBIAN/postinst" <<'EOF'
#!/usr/bin/env bash
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database -q /usr/share/applications || true
fi
exit 0
EOF
chmod 0755 "$PKG_DIR/DEBIAN/postinst"

mkdir -p "$DIST_DIR"
echo "==> Building $DEB_PATH..."
dpkg-deb --root-owner-group --build "$PKG_DIR" "$DEB_PATH"

echo "==> Built package: $DEB_PATH"

if [[ "$BUILD_ONLY" == true ]]; then
  echo "Skipping installation (--build-only set)."
  exit 0
fi

echo "==> Installing $DEB_PATH via apt..."
sudo apt install -y --reinstall "$DEB_PATH"

if ! command -v "$PKG_NAME" >/dev/null 2>&1; then
  echo "Warning: '$PKG_NAME' not found in PATH after installation." >&2
  exit 1
fi

echo "==> Installed: $(command -v "$PKG_NAME")"

if [[ "$ENABLE_AUTOSTART" == true ]]; then
  AUTOSTART_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/autostart"
  mkdir -p "$AUTOSTART_DIR"
  cp /usr/share/applications/kali-dynamic-island.desktop "$AUTOSTART_DIR/"
  echo "==> Enabled XFCE/desktop autostart at $AUTOSTART_DIR/kali-dynamic-island.desktop"
fi

echo "==> Done! Run '$PKG_NAME' (or '$PKG_NAME --demo') to launch."
if [[ "$PANEL_PLUGIN_BUILT" == true ]]; then
  echo "==> XFCE Panel Plugin installed:"
  echo "    Right-click XFCE Panel -> Panel -> Add New Items... -> 'Kali Dynamic Island'"
  echo "    (Run 'xfce4-panel -r' if it doesn't appear immediately in the list.)"
fi
