#!/usr/bin/env bash
# 构建 macOS .app 包并打 zip 到 target/release/bundle。
# 配置 MACOS_CERT_P12_BASE64 + MACOS_CERT_PASSWORD（固定的自签名证书）时用证书签名，
# 更新后 macOS 仍认作同一应用，保留辅助功能/输入监控授权；未配置时退回 ad-hoc。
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

if [ -z "${MACOS_CERT_P12_BASE64:-}" ]; then
    # shortcut: 未配置固定证书时退回 ad-hoc，每次更新后需重新授权
    codesign --force --sign - "$APP"
    echo "signed: ad-hoc"
else
    DIR=$(mktemp -d)
    KEYCHAIN="$DIR/sign.keychain-db"
    TRUSTED=0
    CERT_SHA1=""
    ORIGINAL_KEYCHAINS=()
    while IFS= read -r keychain; do
        keychain="${keychain#"${keychain%%[![:space:]]*}"}"
        keychain="${keychain#\"}"
        keychain="${keychain%\"}"
        ORIGINAL_KEYCHAINS+=("$keychain")
    done < <(security list-keychain -d user)
    cleanup() {
        if [ "$TRUSTED" = 1 ]; then
            sudo security remove-trusted-cert -d "$DIR/cert.pem" 2>/dev/null || true
            if [ -n "$CERT_SHA1" ]; then
                sudo security delete-certificate -Z "$CERT_SHA1" /Library/Keychains/System.keychain 2>/dev/null || true
            fi
        fi
        if [ "${#ORIGINAL_KEYCHAINS[@]}" -gt 0 ]; then
            security list-keychain -d user -s "${ORIGINAL_KEYCHAINS[@]}" 2>/dev/null || true
        fi
        rm -rf "$DIR"
    }
    trap cleanup EXIT
    printf '%s' "$MACOS_CERT_P12_BASE64" | base64 -D > "$DIR/cert.p12"
    security create-keychain -p desknote "$KEYCHAIN"
    security set-keychain-settings "$KEYCHAIN"
    security unlock-keychain -p desknote "$KEYCHAIN"
    security import "$DIR/cert.p12" -k "$KEYCHAIN" -P "${MACOS_CERT_PASSWORD:-}" -T /usr/bin/codesign -A >/dev/null
    security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k desknote "$KEYCHAIN" >/dev/null
    # 自签名证书默认不受信任，codesign 只使用受信任身份；临时写入系统代码签名信任设置
    security find-certificate -a -p "$KEYCHAIN" > "$DIR/cert.pem"
    sudo security add-trusted-cert -d -r trustRoot -p codeSign -k /Library/Keychains/System.keychain "$DIR/cert.pem"
    TRUSTED=1
    # codesign 只在钥匙串搜索列表中查找身份
    security list-keychain -d user -s "$KEYCHAIN" "${ORIGINAL_KEYCHAINS[@]}"
    IDENTITY=$(security find-identity -v -p codesigning "$KEYCHAIN" | sed -n 's/^ *[0-9]*) \([0-9A-F]\{40\}\) "\(.*\)".*/\1 \2/p' | head -1)
    CERT_SHA1="${IDENTITY%% *}"
    if [ -z "$IDENTITY" ]; then
        echo "error: 证书导入失败，找不到可用的代码签名身份" >&2
        exit 1
    fi
    codesign --force --sign "${IDENTITY%% *}" --timestamp=none "$APP"
    echo "signed: ${IDENTITY#* }"
fi

mkdir -p "$BUNDLE"
ditto -c -k --keepParent "$APP" "$ZIP"
echo "built: $APP"
echo "zip:   $ZIP"
