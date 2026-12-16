#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Builds a minimal Idunn.app bundle on macOS. Build the binaries first:
#   cargo build --release -p idunn -p idunn-cli
# Usage: scripts/package-macos.sh [output-dir]
set -eu

cd "$(dirname "$0")/.."
OUT="${1:-dist}"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
BIN="${IDUNN_BIN:-target/release/idunn}"
CLI="${IDUNN_CLI:-target/release/idunn-cli}"
[ -x "$BIN" ] || { echo "package-macos.sh: build first: cargo build --release -p idunn -p idunn-cli" >&2; exit 1; }
[ -x "$CLI" ] || { echo "package-macos.sh: build first: cargo build --release -p idunn -p idunn-cli" >&2; exit 1; }

# Refuse to package non-macOS binaries. Using target/release on Linux silently
# produced a broken .app containing Linux ELF executables; require Mach-O
# (thin or universal) for both the app and the CLI.
macho_magic() {
  od -An -tx1 -N4 "$1" | tr -d ' \n'
}
for binary in "$BIN" "$CLI"; do
  case "$(macho_magic "$binary")" in
    cffaedfe|cefaedfe|feedfacf|feedface|cafebabe|bebafeca) ;;
    *)
      echo "package-macos.sh: $binary 不是 macOS Mach-O 二进制（请使用 macOS 构建或交叉编译产物，设置 IDUNN_BIN/IDUNN_CLI 指定）" >&2
      exit 1
      ;;
  esac
done

APP="$OUT/Idunn.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/idunn"
cp "$CLI" "$APP/Contents/MacOS/idunn-cli"
cp packaging/idunn.svg "$APP/Contents/Resources/idunn.svg"
cp packaging/idunn.icns "$APP/Contents/Resources/idunn.icns"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Idunn</string>
  <key>CFBundleDisplayName</key><string>Idunn</string>
  <key>CFBundleIdentifier</key><string>run.idunn.app</string>
  <key>CFBundleExecutable</key><string>idunn</string>
  <key>CFBundleIconFile</key><string>idunn.icns</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.utilities</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST

# Optional Developer ID signing + notarization (run on macOS with an identity):
#   IDUNN_CODESIGN_IDENTITY="Developer ID Application: ... (TEAMID)" \
#   IDUNN_NOTARY_PROFILE="idunn-notary" sh scripts/package-macos.sh dist
# Without the identity the app is only ad-hoc signed for local execution.
SIGN_ID="${IDUNN_CODESIGN_IDENTITY:-}"
NOTARY_PROFILE="${IDUNN_NOTARY_PROFILE:-}"
if [ -n "$SIGN_ID" ]; then
  command -v codesign >/dev/null 2>&1 || {
    echo "package-macos.sh: IDUNN_CODESIGN_IDENTITY 已设置，但未找到 codesign（需在 macOS 上运行）" >&2
    exit 1
  }
  codesign --force --deep --options runtime --timestamp --sign "$SIGN_ID" "$APP"
  codesign --verify --deep --strict --verbose=2 "$APP"
elif command -v codesign >/dev/null 2>&1; then
  # Ad-hoc signature so Gatekeeper allows local execution.
  codesign --force --deep --sign - "$APP"
fi

mkdir -p "$OUT"
ZIP="$OUT/Idunn-$VERSION-macos.zip"
make_zip() {
  rm -f "$ZIP"
  if command -v ditto >/dev/null 2>&1; then
    (cd "$OUT" && ditto -c -k --keepParent Idunn.app "$(basename "$ZIP")")
  else
    (cd "$OUT" && zip -qr "$(basename "$ZIP")" Idunn.app)
  fi
}
make_zip

if [ -n "$NOTARY_PROFILE" ]; then
  if [ -z "$SIGN_ID" ]; then
    echo "package-macos.sh: IDUNN_NOTARY_PROFILE 需要同时设置 IDUNN_CODESIGN_IDENTITY" >&2
    exit 1
  fi
  command -v xcrun >/dev/null 2>&1 || {
    echo "package-macos.sh: 未找到 xcrun（notarytool 需在 macOS 上运行）" >&2
    exit 1
  }
  xcrun notarytool submit "$ZIP" --keychain-profile "$NOTARY_PROFILE" --wait
  xcrun stapler staple "$APP"
  make_zip
fi

# Optional installer package. Build it after signing/notarization so the app
# inside the package is the final artifact. Requires pkgbuild (macOS).
if command -v pkgbuild >/dev/null 2>&1; then
  PKG="$OUT/Idunn-$VERSION-macos.pkg"
  PKG_STAGE="$(mktemp -d "${TMPDIR:-/tmp}/idunn-pkg.XXXXXX")"
  trap 'rm -rf "$PKG_STAGE"' EXIT
  if command -v ditto >/dev/null 2>&1; then
    ditto "$APP" "$PKG_STAGE/Idunn.app"
  else
    cp -R "$APP" "$PKG_STAGE/Idunn.app"
  fi
  PKG_SIGN_ID="${IDUNN_INSTALLER_SIGN_IDENTITY:-}"
  if [ -n "$PKG_SIGN_ID" ]; then
    pkgbuild --root "$PKG_STAGE" --install-location /Applications \
      --identifier run.idunn.app --version "$VERSION" --sign "$PKG_SIGN_ID" "$PKG"
  else
    pkgbuild --root "$PKG_STAGE" --install-location /Applications \
      --identifier run.idunn.app --version "$VERSION" "$PKG"
  fi
  rm -rf "$PKG_STAGE"
  echo "$PKG"
fi
echo "$ZIP"
