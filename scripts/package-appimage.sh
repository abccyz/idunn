#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Builds an AppImage for Idunn. Build the binaries first:
#   cargo build --release -p idunn -p idunn-cli -p idunn-helper
# Usage: scripts/package-appimage.sh [output-dir]
# Set APPIMAGETOOL to a path if appimagetool is not on PATH.
set -eu

cd "$(dirname "$0")/.."
OUT="${1:-dist}"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
BIN="${IDUNN_BIN:-target/release/idunn}"
CLI="${IDUNN_CLI:-target/release/idunn-cli}"
HELPER="${IDUNN_HELPER:-target/release/idunn-helper}"
TOOL="${APPIMAGETOOL:-appimagetool}"

if [ ! -x "$BIN" ] || [ ! -x "$CLI" ] || [ ! -x "$HELPER" ]; then
  echo "package-appimage.sh: build first: cargo build --release -p idunn -p idunn-cli -p idunn-helper" >&2
  exit 1
fi
command -v "$TOOL" >/dev/null 2>&1 || { echo "package-appimage.sh: appimagetool not found (set APPIMAGETOOL)" >&2; exit 1; }

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
DIR="$WORK/Idunn.AppDir"
mkdir -p "$DIR/usr/bin" "$DIR/usr/libexec" \
  "$DIR/usr/share/polkit-1/actions" \
  "$DIR/usr/share/applications" \
  "$DIR/usr/share/icons/hicolor/scalable/apps" \
  "$DIR/usr/share/doc/idunn"
install -m755 "$BIN" "$DIR/usr/bin/idunn"
install -m755 "$CLI" "$DIR/usr/bin/idunn-cli"
install -m755 "$HELPER" "$DIR/usr/libexec/idunn-helper"
install -m755 packaging/AppRun "$DIR/AppRun"
install -m644 packaging/idunn.desktop "$DIR/idunn.desktop"
install -m644 packaging/idunn.svg "$DIR/idunn.svg"
install -m644 packaging/idunn.desktop "$DIR/usr/share/applications/idunn.desktop"
install -m644 packaging/idunn.svg "$DIR/usr/share/icons/hicolor/scalable/apps/idunn.svg"
install -m644 packaging/idunn-helper.policy "$DIR/usr/share/polkit-1/actions/org.idunn.helper.policy"
install -m644 packaging/copyright "$DIR/usr/share/doc/idunn/copyright"

mkdir -p "$OUT"
ARCH=x86_64 "$TOOL" "$DIR" "$OUT/idunn_${VERSION}_x86_64.AppImage"
