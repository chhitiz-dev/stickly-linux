#!/usr/bin/env bash
set -euo pipefail

PROJECT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$PROJECT_DIR"

CARGO_VERSION="$(grep -m1 '^version =' Cargo.toml | cut -d'"' -f2)"
VERSION="${STICKLY_VERSION:-$CARGO_VERSION}"
ARCH="$(dpkg --print-architecture 2>/dev/null || echo amd64)"
PKG_NAME="stickly"
BUILD_ROOT="$PROJECT_DIR/target/deb-pkg"
DIST_DIR="$PROJECT_DIR/dist"
DEB_PATH="$DIST_DIR/${PKG_NAME}_${VERSION}_${ARCH}.deb"

CARGO_FLAGS=(--release)
if [[ "${STICKLY_WITH_X11:-0}" == "1" ]]; then
  CARGO_FLAGS+=(--features x11)
fi

echo "Building Stickly release binary..."
cargo build "${CARGO_FLAGS[@]}"

rm -rf "$BUILD_ROOT"
mkdir -p \
  "$BUILD_ROOT/DEBIAN" \
  "$BUILD_ROOT/usr/bin" \
  "$BUILD_ROOT/usr/share/applications" \
  "$BUILD_ROOT/usr/share/icons/hicolor/scalable/apps" \
  "$BUILD_ROOT/usr/share/doc/${PKG_NAME}" \
  "$DIST_DIR"

install -m 755 "$PROJECT_DIR/target/release/stickly" "$BUILD_ROOT/usr/bin/stickly"
install -m 644 "$PROJECT_DIR/packaging/ubuntu/io.github.stickly.desktop" \
  "$BUILD_ROOT/usr/share/applications/io.github.stickly.desktop"
install -m 644 "$PROJECT_DIR/assets/icons/io.github.stickly.svg" \
  "$BUILD_ROOT/usr/share/icons/hicolor/scalable/apps/io.github.stickly.svg"
install -m 644 "$PROJECT_DIR/LICENSE" \
  "$BUILD_ROOT/usr/share/doc/${PKG_NAME}/copyright"

cat > "$BUILD_ROOT/DEBIAN/control" <<EOF
Package: ${PKG_NAME}
Version: ${VERSION}
Section: utils
Priority: optional
Architecture: ${ARCH}
Depends: libgtk-4-1 (>= 4.10), libdbus-1-3, libc6
Recommends: gnome-shell-extension-appindicator, libsecret-tools, gnome-keyring, curl
Maintainer: Stickly Contributors
Description: Lightweight native Ubuntu sticky notes application
 A minimal, fast sticky notes application built with Rust, GTK4, and SQLite.
 Supports text notes, lists, checklists, local calendar schedules, and optional
 Google/Outlook calendar sync using Linux Secret Service (GNOME Keyring).
EOF

cat > "$BUILD_ROOT/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi
exit 0
EOF

cat > "$BUILD_ROOT/DEBIAN/postrm" <<'EOF'
#!/bin/sh
set -e
# Intentionally preserves user notes in ~/.local/share/stickly/ on uninstall.
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi
exit 0
EOF

chmod 755 "$BUILD_ROOT/DEBIAN/postinst" "$BUILD_ROOT/DEBIAN/postrm"

dpkg-deb --build --root-owner-group "$BUILD_ROOT" "$DEB_PATH"
echo "Created DEB package: $DEB_PATH"
