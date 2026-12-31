#!/usr/bin/env bash
# Build the Linux package spike: AppDir, .deb and (when appimagetool is available) AppImage.
# Outputs under dist/linux:
#   Vigil.AppDir/
#   vigil_<version>_<arch>.deb
#   vigil-<version>-linux-x86_64.AppImage (when appimagetool is found)
#
# Smoke checks the packaged vigil-backtest (--version, --help and a fixture database)
# on the staged AppDir binary, the extracted .deb and, when built, the AppImage
# through its `backtest ...` dispatch.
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
# Licenses shipped with the package: MIT for Vigil and OFL 1.1 for the embedded IBM Plex fonts.
mkdir -p "$APPDIR/usr/share/doc/vigil/licenses"
install -m 0644 "$ROOT/LICENSE" "$APPDIR/usr/share/doc/vigil/LICENSE"
install -m 0644 "$ROOT/assets/fonts/OFL.txt" "$APPDIR/usr/share/doc/vigil/licenses/IBM-Plex-OFL.txt"
install -m 0644 "$ROOT/assets/logos/NOTICE" "$APPDIR/usr/share/doc/vigil/licenses/asset-logos-NOTICE.txt"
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

APPIMAGE_FILE=""
if command -v appimagetool >/dev/null 2>&1 || [[ -n "${APPIMAGETOOL:-}" ]]; then
  TOOL="${APPIMAGETOOL:-appimagetool}"
  echo "==> Building AppImage with $TOOL"
  APPIMAGE_FILE="$DIST/vigil-${VERSION}-linux-x86_64.AppImage"
  # Build next to the destination and rename, so the package can be rebuilt
  # while an older copy is still running (the running file stays busy).
  TMP_APPIMAGE="$DIST/vigil-${VERSION}-linux-x86_64.AppImage.new"
  rm -f "$TMP_APPIMAGE"
  # The tool may be a plain extracted AppRun or an AppImage without FUSE support.
  if ! ARCH=x86_64 "$TOOL" "$APPDIR" "$TMP_APPIMAGE"; then
    rm -f "$TMP_APPIMAGE"
    ARCH=x86_64 "$TOOL" --appimage-extract-and-run "$APPDIR" "$TMP_APPIMAGE"
  fi
  mv -f "$TMP_APPIMAGE" "$APPIMAGE_FILE"
  echo "AppImage: $APPIMAGE_FILE"
else
  echo "appimagetool not found; AppDir and .deb built (set APPIMAGETOOL=/path/to/appimagetool to build the AppImage)"
fi

# Build a small fixture database: AAA has 3000 completed 1h bars, CCC only a
# daily bar that the CLI must ignore.
write_fixture_db() {
  python3 - "$1" <<'PYFIXTURE'
import math
import sqlite3
import sys

conn = sqlite3.connect(sys.argv[1])
conn.executescript("""
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
INSERT INTO meta(key, value) VALUES('schema_version', '2');
CREATE TABLE bars (
  asset TEXT NOT NULL, interval_seconds INTEGER NOT NULL, ts INTEGER NOT NULL,
  open REAL, high REAL, low REAL, close REAL NOT NULL, adj_close REAL NOT NULL,
  volume REAL, currency TEXT NOT NULL, source TEXT NOT NULL,
  PRIMARY KEY (asset, interval_seconds, ts)
);
""")
start = 1_767_225_600
price = 100.0
rows = []
for index in range(3000):
    price *= 1.0 + math.sin(index * 0.42) * 0.035 + math.cos(index * 0.11) * 0.02 + 0.0007
    spread = price * 0.001
    rows.append(("AAA", 3600, start + index * 3600, price - spread, price + spread,
                 price - spread, price, price, 1000.0, "USD", "fixture"))
rows.append(("CCC", 86400, start, 50.0, 50.5, 49.5, 50.0, 50.0, 1000.0, "USD", "fixture"))
conn.executemany("INSERT INTO bars VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)", rows)
conn.commit()
conn.close()
PYFIXTURE
}

# Check --version, --help and a fixture run for one installed CLI prefix.
smoke_backtest() {
  local label="$1"
  shift
  local out
  out="$("$@" --version)"
  if [[ "$out" != "vigil-backtest $VERSION" ]]; then
    echo "smoke ($label): --version gave '$out'" >&2
    return 1
  fi
  out="$("$@" --help)"
  if ! grep -q -- "--horizon-hours" <<<"$out"; then
    echo "smoke ($label): --help does not list --horizon-hours" >&2
    return 1
  fi
  out="$("$@" --db "$FIXTURE_DB" --format csv)"
  if ! grep -q '^schema_version,generated_at,' <<<"$out" \
    || ! grep -q ',AAA,in_sample,' <<<"$out" \
    || ! grep -q ',AAA,out_of_sample,.*,ok$' <<<"$out" \
    || ! grep -q ',ALL,out_of_sample,.*,ok$' <<<"$out" \
    || grep -q ',CCC,' <<<"$out"; then
    echo "smoke ($label): CSV fixture output is wrong" >&2
    return 1
  fi
  out="$("$@" --db "$FIXTURE_DB" --format json)"
  if ! grep -q '"schema_version": 1,' <<<"$out" \
    || ! grep -q '"asset": "ALL"' <<<"$out" \
    || ! grep -q '"status": "ok"' <<<"$out" \
    || grep -q '"asset": "CCC"' <<<"$out"; then
    echo "smoke ($label): JSON fixture output is wrong" >&2
    return 1
  fi
  out="$("$@" --db "$FIXTURE_DB" --lang en)"
  if ! grep -q 'Asset | Sample | Horizon' <<<"$out" \
    || ! grep -q 'AAA | in_sample' <<<"$out" \
    || ! grep -q 'AAA | out_of_sample' <<<"$out"; then
    echo "smoke ($label): text fixture output is wrong" >&2
    return 1
  fi
  echo "smoke ($label): ok"
}

echo "==> Smoke testing packaged vigil-backtest"
SMOKE_DIR="$(mktemp -d)"
trap 'rm -rf "$SMOKE_DIR"' EXIT
FIXTURE_DB="$SMOKE_DIR/vigil.db"
if command -v python3 >/dev/null 2>&1; then
  write_fixture_db "$FIXTURE_DB"
else
  echo "python3 not found; fixture database checks are skipped" >&2
fi
smoke_backtest "AppDir" "$APPDIR/usr/bin/vigil-backtest"
mkdir -p "$SMOKE_DIR/deb"
dpkg-deb -x "$DEB_FILE" "$SMOKE_DIR/deb"
smoke_backtest "deb" "$SMOKE_DIR/deb/usr/bin/vigil-backtest"
if [[ -n "$APPIMAGE_FILE" && -x "$APPIMAGE_FILE" ]]; then
  # Extract instead of mounting so the check also works without FUSE.
  smoke_backtest "AppImage backtest dispatch" env APPIMAGE_EXTRACT_AND_RUN=1 "$APPIMAGE_FILE" backtest
fi

echo "AppDir: $APPDIR"
echo "DEB: $DEB_FILE"
