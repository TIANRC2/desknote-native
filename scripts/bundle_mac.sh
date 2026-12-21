#!/usr/bin/env bash
# 构建 macOS .app 包（本机自用、ad-hoc 签名、不公证）并打 zip 到 target/release/bundle。
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
BUNDLE=target/release/bundle
APP="$BUNDLE/Desknote Native.app"
ZIP="$BUNDLE/Desknote_Native_${VERSION}_macOS.zip"

cargo build --release

rm -rf "$APP" "$ZIP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/desknote-native "$APP/Contents/MacOS/DesknoteNative"
cp assets/icons/icon.icns "$APP/Contents/Resources/icon.icns"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>zh_CN</string>
    <key>CFBundleDisplayName</key>
    <string>Desknote Native</string>
    <key>CFBundleExecutable</key>
    <string>DesknoteNative</string>
    <key>CFBundleIconFile</key>
    <string>icon.icns</string>
    <key>CFBundleIdentifier</key>
    <string>com.desknote.app</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>Desknote Native</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>${VERSION}</string>
    <key>CFBundleVersion</key>
    <string>${VERSION}</string>
    <key>LSMinimumSystemVersion</key>
    <string>26.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSPrincipalClass</key>
    <string>NSApplication</string>
    <key>LSApplicationCategoryType</key>
    <string>public.app-category.productivity</string>
</dict>
</plist>
PLIST

# ad-hoc 签名：本机自用可运行；没有 Developer ID 时不要对外分发。
codesign --force --sign - "$APP"

mkdir -p "$BUNDLE"
ditto -c -k --keepParent "$APP" "$ZIP"
echo "built: $APP"
echo "zip:   $ZIP"
