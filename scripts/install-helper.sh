#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Installs the narrow VFIO helper and its polkit action system-wide.
# Usage: scripts/install-helper.sh [path-to-idunn-helper]
set -eu

cd "$(dirname "$0")/.."
HELPER="${1:-target/release/idunn-helper}"
if [ ! -x "$HELPER" ]; then
  echo "install-helper.sh: build it first: cargo build --release -p idunn-helper" >&2
  exit 1
fi

install -m 0755 -o root -g root "$HELPER" /usr/libexec/idunn-helper
install -m 0644 -o root -g root packaging/idunn-helper.policy \
  /usr/share/polkit-1/actions/org.idunn.helper.policy
echo "installed /usr/libexec/idunn-helper and polkit action org.idunn.helper.vfio"
