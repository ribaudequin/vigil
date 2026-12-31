#!/usr/bin/env bash
# Build the macOS package spike: Vigil.app and a DMG with an Applications symlink.
# Outputs under dist/macos:
#   Vigil.app/ (both binaries, Info.plist, Vigil.icns, icons sets)
#   vigil-<version>-macos-arm64.dmg (when hdiutil is available)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=../common.sh
source "$ROOT/packaging/common.sh"

VERSION="${VIGIL_VERSION:-$(vigil_workspace_version "$ROOT")}"
DIST="$ROOT/dist/macos"
APP="$DIST/Vigil.app"
CONTENTS="$APP/Contents"
RES="$CONTENTS/Resources"
ICON_SRC="$ROOT/assets/logo/chosen/app-b-smooth"

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "macos/package.sh must run on macOS (iconutil, hdiutil, Mach-O build)" >&2
  exit 1
fi
ARCH="$(uname -m)"
if [[ "$ARCH" != "arm64" ]]; then
  echo "warning: building on $ARCH (release target is arm64)" >&2
fi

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

echo "==> Staging Vigil.app"
rm -rf "$APP"
mkdir -p "$CONTENTS/MacOS" "$RES/icons"
install -m 0755 "$BIN" "$CONTENTS/MacOS/vigil"
install -m 0755 "$CLI" "$CONTENTS/MacOS/vigil-backtest"
sed "s/@VERSION@/${VERSION}/g" "$ROOT/packaging/macos/Info.plist.in" > "$CONTENTS/Info.plist"

# B smooth app icon, tray colour variants and monochrome variants.
vigil_stage_icons "$ROOT" "$RES/icons"
cp "$ICON_SRC/icon-256.png" "$RES/Vigil.png"
# Licenses for the app and the embedded IBM Plex fonts (OFL 1.1).
mkdir -p "$RES/licenses"
install -m 0644 "$ROOT/LICENSE" "$RES/LICENSE"
install -m 0644 "$ROOT/assets/fonts/OFL.txt" "$RES/licenses/IBM-Plex-OFL.txt"
install -m 0644 "$ROOT/assets/logos/NOTICE" "$RES/licenses/asset-logos-NOTICE.txt"

# Build Vigil.icns from the selected PNGs when iconutil is available.
if command -v iconutil >/dev/null 2>&1; then
  ICONSET="$DIST/Vigil.iconset"
  rm -rf "$ICONSET"
  mkdir -p "$ICONSET"
  cp "$ICON_SRC/icon-16.png" "$ICONSET/icon_16x16.png"
  cp "$ICON_SRC/icon-32.png" "$ICONSET/icon_16x16@2x.png"
  cp "$ICON_SRC/icon-32.png" "$ICONSET/icon_32x32.png"
  cp "$ICON_SRC/icon-64.png" "$ICONSET/icon_32x32@2x.png"
  cp "$ICON_SRC/icon-128.png" "$ICONSET/icon_128x128.png"
  cp "$ICON_SRC/icon-256.png" "$ICONSET/icon_128x128@2x.png"
  cp "$ICON_SRC/icon-256.png" "$ICONSET/icon_256x256.png"
  cp "$ICON_SRC/icon-512.png" "$ICONSET/icon_256x256@2x.png"
  cp "$ICON_SRC/icon-512.png" "$ICONSET/icon_512x512.png"
  cp "$ICON_SRC/icon-1024.png" "$ICONSET/icon_512x512@2x.png"
  iconutil -c icns "$ICONSET" -o "$RES/Vigil.icns"
  rm -rf "$ICONSET"
else
  echo "warning: iconutil not found; Vigil.icns not generated" >&2
fi

# Apple Silicon requires at least an ad-hoc signature to execute; no trusted identity is used.
if command -v codesign >/dev/null 2>&1; then
  codesign --force --sign - "$APP" >/dev/null
fi

echo "==> Building DMG"
STAGE="$DIST/dmg-stage"
DMG="$DIST/vigil-${VERSION}-macos-${ARCH}.dmg"
if command -v hdiutil >/dev/null 2>&1; then
  rm -rf "$STAGE"
  mkdir -p "$STAGE"
  cp -R "$APP" "$STAGE/Vigil.app"
  ln -s /Applications "$STAGE/Applications"
  rm -f "$DMG"
  hdiutil create -volname "Vigil" -srcfolder "$STAGE" -ov -format UDZO "$DMG"
  rm -rf "$STAGE"
  echo "DMG: $DMG"
else
  echo "warning: hdiutil not found; DMG not generated" >&2
fi

echo "App: $APP"
