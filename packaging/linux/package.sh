#!/usr/bin/env bash
# Build the Linux package spike: AppDir, .deb and (when appimagetool is available) AppImage.
# Outputs under dist/linux:
#   Vigil.AppDir/
#   vigil_<version>_<arch>.deb
#   vigil-<version>-linux-x86_64.AppImage (when appimagetool is found)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=../common.sh
source "$ROOT/packaging/common.sh"

VERSION="${VIGIL_VERSION:-$(vigil_workspace_version "$ROOT")}"
ARCH="$(dpkg --print-architecture 2>/dev/null || echo amd64)"
DIST="$ROOT/dist/linux"
APPDIR="$DIST/Vigil.AppDir"

if [[ "${VIGIL_SKIP_BUILD:-0}" != "1" ]]; then
  echo "==> Building release binaries (locked)"
  (cd "$ROOT" && cargo build --release --locked -p vigil -p vigil-backtest)
fi

TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
BIN="$TARGET_DIR/release/vigil"
CLI="$TARGET_DIR/release/vigil-backtest"
if [[ ! -x "$BIN" || ! -x "$CLI" ]]; then
  echo "missing release binaries under $TARGET_DIR/release" >&2
  exit 1
fi

echo "==> Staging AppDir"
rm -rf "$APPDIR"
mkdir -p "$APPDIR/usr/bin" \
  "$APPDIR/usr/share/applications" \
  "$APPDIR/usr/share/metainfo" \
  "$APPDIR/usr/share/vigil/icons"

install -m 0755 "$BIN" "$APPDIR/usr/bin/vigil"
install -m 0755 "$CLI" "$APPDIR/usr/bin/vigil-backtest"
install -m 0755 "$ROOT/packaging/linux/AppRun" "$APPDIR/AppRun"
install -m 0644 "$ROOT/packaging/linux/vigil.desktop" "$APPDIR/vigil.desktop"
install -m 0644 "$ROOT/packaging/linux/vigil.desktop" "$APPDIR/usr/share/applications/vigil.desktop"
install -m 0644 "$ROOT/packaging/linux/vigil.metainfo.xml" "$APPDIR/usr/share/metainfo/io.github.vigil.Vigil.metainfo.xml"
# Icon set: B smooth app icon, tray colour variants and monochrome variants.
vigil_stage_icons "$ROOT" "$APPDIR/usr/share/vigil/icons"
vigil_stage_hicolor "$ROOT" "$APPDIR/usr/share"
cp "$ROOT/assets/logo/chosen/app-b-smooth/icon-256.png" "$APPDIR/.DirIcon"
cp "$ROOT/assets/logo/chosen/app-b-smooth/icon-256.png" "$APPDIR/vigil.png"

echo "==> Building .deb"
DEBROOT="$DIST/deb"
rm -rf "$DEBROOT"
mkdir -p "$DEBROOT/DEBIAN"
cp -a "$APPDIR/usr" "$DEBROOT/usr"
# AppDir root files belonging to the desktop integration.
cp "$APPDIR/usr/share/applications/vigil.desktop" "$DEBROOT/usr/share/applications/vigil.desktop"
INSTALLED_SIZE="$(du -sk "$DEBROOT/usr" | awk '{print $1}')"
cat > "$DEBROOT/DEBIAN/control" <<EOF
Package: vigil
Version: ${VERSION}
Section: utils
Priority: optional
Architecture: ${ARCH}
Installed-Size: ${INSTALLED_SIZE}
Maintainer: Marcelo Salvador <esimarsa@gmail.com>
Description: Local-first market watch for crypto and stocks
 Native desktop market dashboard with a local SQLite cache, crypto refresh
 through CoinGecko and packages for the vigil-backtest CLI sidecar.
Homepage: https://github.com/ribaudequin/vigil
Depends: libc6, libgl1, libx11-6, libxcb1, libxkbcommon0, libwayland-client0
EOF
DEB_FILE="$DIST/vigil_${VERSION}_${ARCH}.deb"
dpkg-deb --build --root-owner-group "$DEBROOT" "$DEB_FILE"

if command -v appimagetool >/dev/null 2>&1 || [[ -n "${APPIMAGETOOL:-}" ]]; then
  TOOL="${APPIMAGETOOL:-appimagetool}"
  echo "==> Building AppImage with $TOOL"
  APPIMAGE_FILE="$DIST/vigil-${VERSION}-linux-x86_64.AppImage"
  # The tool may be a plain extracted AppRun or an AppImage without FUSE support.
  ARCH=x86_64 "$TOOL" "$APPDIR" "$APPIMAGE_FILE" || ARCH=x86_64 "$TOOL" --appimage-extract-and-run "$APPDIR" "$APPIMAGE_FILE"
  echo "AppImage: $APPIMAGE_FILE"
else
  echo "appimagetool not found; AppDir and .deb built (set APPIMAGETOOL=/path/to/appimagetool to build the AppImage)"
fi

echo "AppDir: $APPDIR"
echo "DEB: $DEB_FILE"
