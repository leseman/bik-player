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

echo "==> Building release binary"
cargo build --release

echo "==> Assembling ${APP_DIR}"
rm -rf "${APP_DIR}"
mkdir -p "${APP_DIR}/Contents/MacOS" "${APP_DIR}/Contents/Resources"
cp "target/release/${BIN_NAME}" "${APP_DIR}/Contents/MacOS/${BIN_NAME}"

cat > "${APP_DIR}/Contents/Info.plist" <<'PLIST'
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
    <key>CFBundleVersion</key>
    <string>0.1.0</string>
    <key>CFBundleShortVersionString</key>
    <string>0.1.0</string>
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

# Ad-hoc signature: enough for local use, no Apple Developer account required.
if command -v codesign >/dev/null 2>&1; then
    codesign --force --deep --sign - "${APP_DIR}" >/dev/null 2>&1 || true
fi

# Also leave a plain binary for terminal / CLI use.
cp "target/release/${BIN_NAME}" "./${BIN_NAME}"

echo "==> Done"
echo "    ${PWD}/${APP_DIR}   (double-click)"
echo "    ${PWD}/${BIN_NAME}  (terminal / --check / --probe)"
