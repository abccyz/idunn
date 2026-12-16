#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Builds a Debian package for Idunn. Build the binaries first:
#   cargo build --release -p idunn -p idunn-cli -p idunn-helper
# Usage: scripts/package-linux.sh [output-dir]
# Override binaries with IDUNN_BIN / IDUNN_CLI / IDUNN_HELPER for testing.
set -eu

cd "$(dirname "$0")/.."
OUT="${1:-dist}"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
ARCH="$(dpkg --print-architecture)"
BIN="${IDUNN_BIN:-target/release/idunn}"
CLI="${IDUNN_CLI:-target/release/idunn-cli}"
HELPER="${IDUNN_HELPER:-target/release/idunn-helper}"

if [ ! -x "$BIN" ] || [ ! -x "$CLI" ] || [ ! -x "$HELPER" ]; then
  echo "package-linux.sh: build first: cargo build --release -p idunn -p idunn-cli -p idunn-helper" >&2
  exit 1
fi

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT

install -Dm755 "$BIN" "$STAGE/usr/bin/idunn"
install -Dm755 "$CLI" "$STAGE/usr/bin/idunn-cli"
install -Dm755 "$HELPER" "$STAGE/usr/libexec/idunn-helper"
install -Dm644 packaging/idunn-helper.policy \
  "$STAGE/usr/share/polkit-1/actions/org.idunn.helper.policy"
install -Dm644 packaging/idunn.desktop "$STAGE/usr/share/applications/idunn.desktop"
install -Dm644 packaging/idunn.svg \
  "$STAGE/usr/share/icons/hicolor/scalable/apps/idunn.svg"
install -Dm644 packaging/copyright "$STAGE/usr/share/doc/idunn/copyright"

mkdir -p "$STAGE/DEBIAN"
cat > "$STAGE/DEBIAN/control" <<CONTROL
Package: idunn
Version: $VERSION
Architecture: $ARCH
Maintainer: Idunn developers
Depends: qemu-system-x86, ovmf, qemu-utils
Section: misc
Priority: optional
Description: Run macOS from a single click
 Idunn prepares Apple's macOS recovery image and an OpenCore bootloader,
 then runs the result in QEMU/KVM with an embedded VNC display.
CONTROL

mkdir -p "$OUT"
dpkg-deb --build --root-owner-group "$STAGE" "$OUT/idunn_${VERSION}_${ARCH}.deb"
echo "$OUT/idunn_${VERSION}_${ARCH}.deb"
