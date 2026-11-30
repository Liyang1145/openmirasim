#!/usr/bin/env bash
# Builds om-server for the desktop shell and puts it where Tauri's `externalBin` expects it:
# apps/tauri/src-tauri/binaries/om-server-<target triple>[.exe].
set -euo pipefail
cd "$(dirname "$0")/.."
triple="${TAURI_TARGET_TRIPLE:-$(rustc -vV | sed -n 's/^host: //p')}"
cargo build --release -p om-server --bin om-server --target "$triple"
ext=""
case "$triple" in *windows*) ext=".exe" ;; esac
out="apps/tauri/src-tauri/binaries"
mkdir -p "$out"
cp "target/$triple/release/om-server$ext" "$out/om-server-$triple$ext"
echo "bundled $out/om-server-$triple$ext"
