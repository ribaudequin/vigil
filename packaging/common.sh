#!/usr/bin/env bash
# Shared helpers for Vigil packaging scripts.
set -euo pipefail

vigil_repo_root() {
  local script_dir
  script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
  (cd "$script_dir/.." && pwd)
}

vigil_workspace_version() {
  local root="$1"
  awk '
    /^\[workspace\.package\]/ { in_section=1; next }
    /^\[/ { in_section=0 }
    in_section && /^version[[:space:]]*=/ {
      gsub(/["[:space:]]/, "", $0);
      sub(/^version=/, "", $0);
      print $0;
      exit
    }
  ' "$root/Cargo.toml"
}

# Stage the selected B smooth icon set:
#   <dest>/app/icon-*.png, <dest>/app/icon.ico
#   <dest>/tray/color/*.png
#   <dest>/mono/black/*.png
#   <dest>/mono/white/*.png
vigil_stage_icons() {
  local root="$1"
  local dest="$2"
  local src="$root/assets/logo/chosen/app-b-smooth"
  if [[ ! -f "$src/icon.ico" || ! -f "$src/icon-256.png" ]]; then
    echo "icons: missing selected B smooth assets under $src" >&2
    return 1
  fi
  mkdir -p "$dest/app" "$dest/tray/color" "$dest/mono/black" "$dest/mono/white"
  cp "$src"/icon-*.png "$src/icon.ico" "$dest/app/"
  cp "$src"/tray/color/*.png "$dest/tray/color/"
  cp "$src"/mono/black/*.png "$dest/mono/black/"
  cp "$src"/mono/white/*.png "$dest/mono/white/"
}

# Copy hicolor PNGs for the desktop icon theme into <share>/icons/hicolor.
vigil_stage_hicolor() {
  local root="$1"
  local share="$2"
  local src="$root/assets/logo/chosen/app-b-smooth"
  local size
  for size in 16 24 32 48 64 128 256 512 1024; do
    mkdir -p "$share/icons/hicolor/${size}x${size}/apps"
    cp "$src/icon-${size}.png" "$share/icons/hicolor/${size}x${size}/apps/vigil.png"
  done
  mkdir -p "$share/icons/hicolor/scalable/apps"
  if [[ -f "$root/assets/logo/b-diamond-smooth/icon.svg" ]]; then
    cp "$root/assets/logo/b-diamond-smooth/icon.svg" "$share/icons/hicolor/scalable/apps/vigil.svg"
  fi
}
