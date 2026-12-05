#!/usr/bin/env bash
#
# Build a double-clickable macOS app bundle (and a plain CLI binary) in the
# repository root.
#
#   ./scripts/build-macos-app.sh
#
set -euo pipefail

cd "$(dirname "$0")/.."

APP_NAME="BIK Player"
BIN_NAME="bik-player"
APP_DIR="${APP_NAME}.app"

# Keep the bundle's version in sync with Cargo.toml.
VERSION="$(sed -n 's/^version *= *"\(.*\)"/\1/p' Cargo.toml | head -n 1)"
if [ -z "${VERSION}" ]; then
    echo "error: could not read the version from Cargo.toml" >&2
    exit 1
fi

echo "==> Building release binary"
cargo build --release

echo "==> Assembling ${APP_DIR} (version ${VERSION})"
rm -rf "${APP_DIR}"
mkdir -p "${APP_DIR}/Contents/MacOS" "${APP_DIR}/Contents/Resources"
cp "target/release/${BIN_NAME}" "${APP_DIR}/Contents/MacOS/${BIN_NAME}"

cat > "${APP_DIR}/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key>
    <string>BIK Player</string>
    <key>CFBundleDisplayName</key>
    <string>BIK Player</string>
    <key>CFBundleIdentifier</key>
    <string>com.leseman.bik-player</string>
    <key>CFBundleExecutable</key>
    <string>bik-player</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleIconFile</key>
    <string>AppIcon</string>
    <key>CFBundleVersion</key>
    <string>${VERSION}</string>
    <key>CFBundleShortVersionString</key>
    <string>${VERSION}</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleSupportedPlatforms</key>
    <array>
        <string>MacOSX</string>
    </array>
    <key>LSMinimumSystemVersion</key>
    <string>10.15</string>
    <key>NSHighResolutionCapable</key>
    <true/>
</dict>
</plist>
PLIST

# Turn src/icon.png into a proper macOS .icns (with a PNG fallback).
if [ -f "src/icon.png" ]; then
    if command -v iconutil >/dev/null 2>&1 && command -v sips >/dev/null 2>&1; then
        ICONSET="$(mktemp -d)/AppIcon.iconset"
        mkdir -p "${ICONSET}"
        while read -r size name; do
            sips -z "${size}" "${size}" "src/icon.png" \
                --out "${ICONSET}/${name}.png" >/dev/null
        done <<'ICONS'
16 icon_16x16
32 icon_16x16@2x
32 icon_32x32
64 icon_32x32@2x
128 icon_128x128
256 icon_128x128@2x
256 icon_256x256
512 icon_256x256@2x
512 icon_512x512
1024 icon_512x512@2x
ICONS
        iconutil -c icns "${ICONSET}" \
            -o "${APP_DIR}/Contents/Resources/AppIcon.icns"
        rm -rf "$(dirname "${ICONSET}")"
    else
        cp "src/icon.png" "${APP_DIR}/Contents/Resources/AppIcon.png"
    fi
fi

# Ad-hoc signature: enough for local use, no Apple Developer account required.
if command -v codesign >/dev/null 2>&1; then
    codesign --force --deep --sign - "${APP_DIR}" >/dev/null 2>&1 || true
fi

# Also leave a plain binary for terminal / CLI use.
cp "target/release/${BIN_NAME}" "./${BIN_NAME}"

echo "==> Done"
echo "    ${PWD}/${APP_DIR}   (double-click)"
echo "    ${PWD}/${BIN_NAME}  (terminal / --check / --probe)"
