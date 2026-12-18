#!/usr/bin/env bash
set -euo pipefail

# Builds an AppImage for Stickly.
# Compatibility note: Dynamically links against the host Ubuntu system's GTK4 /
# Wayland / Mesa stack (Ubuntu 24.04 LTS+, libgtk-4-1 >= 4.10) to prevent EGL/Wayland
# driver mismatches while bundling Stickly, its desktop file, and SVG icon.

PROJECT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$PROJECT_DIR"

CARGO_VERSION="$(grep -m1 '^version =' Cargo.toml | cut -d'"' -f2)"
VERSION="${STICKLY_VERSION:-$CARGO_VERSION}"
ARCH="$(uname -m)"
APPDIR="$PROJECT_DIR/target/Stickly.AppDir"
DIST_DIR="$PROJECT_DIR/dist"
OUT_APPIMAGE="$DIST_DIR/Stickly-${VERSION}-${ARCH}.AppImage"

if ! command -v appimagetool >/dev/null 2>&1; then
  echo "Error: appimagetool not found in PATH."
  echo "Download appimagetool from https://github.com/AppImage/appimagetool/releases"
  echo "and place it in PATH (or /usr/local/bin/appimagetool), then re-run this script."
  exit 1
fi

CARGO_FLAGS=(--release)
if [[ "${STICKLY_WITH_X11:-0}" == "1" ]]; then
  CARGO_FLAGS+=(--features x11)
fi

echo "Building Stickly release binary..."
cargo build "${CARGO_FLAGS[@]}"

rm -rf "$APPDIR"
mkdir -p \
  "$APPDIR/usr/bin" \
  "$APPDIR/usr/share/applications" \
  "$APPDIR/usr/share/icons/hicolor/scalable/apps" \
  "$DIST_DIR"

install -m 755 "$PROJECT_DIR/target/release/stickly" "$APPDIR/usr/bin/stickly"
install -m 644 "$PROJECT_DIR/packaging/ubuntu/io.github.stickly.desktop" \
  "$APPDIR/io.github.stickly.desktop"
install -m 644 "$PROJECT_DIR/packaging/ubuntu/io.github.stickly.desktop" \
  "$APPDIR/usr/share/applications/io.github.stickly.desktop"
install -m 644 "$PROJECT_DIR/assets/icons/io.github.stickly.svg" \
  "$APPDIR/io.github.stickly.svg"
install -m 644 "$PROJECT_DIR/assets/icons/io.github.stickly.svg" \
  "$APPDIR/.DirIcon"
install -m 644 "$PROJECT_DIR/assets/icons/io.github.stickly.svg" \
  "$APPDIR/usr/share/icons/hicolor/scalable/apps/io.github.stickly.svg"

cat > "$APPDIR/AppRun" <<'EOF'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
export XDG_DATA_DIRS="${HERE}/usr/share:${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"
exec "${HERE}/usr/bin/stickly" "$@"
EOF
chmod 755 "$APPDIR/AppRun"

ARCH="$ARCH" appimagetool "$APPDIR" "$OUT_APPIMAGE"
chmod 755 "$OUT_APPIMAGE"
echo "Created AppImage: $OUT_APPIMAGE"
