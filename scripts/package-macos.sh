#!/bin/bash
set -euo pipefail

if [[ $# != 2 && $# != 3 ]]; then
    echo "Usage: $0 <release executable> <output dmg> [cosign executable]" >&2
    exit 2
fi

binary=$1
image=$2
repo_root="$(cd "$(dirname "$0")/.." && pwd)"
version="$("$binary" --version)"
version="${version#billcraft }"
mac_version="${version%%[-+]*}"
staging="$(mktemp -d)"
trap 'rm -rf "$staging"' EXIT

disk="$staging/disk"
app="$disk/BillCraft.app"
iconset="$staging/BillCraft.iconset"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$iconset"
install -m 755 "$binary" "$app/Contents/MacOS/billcraft"
install -m 644 "$repo_root/assets/licenses/noto-sans.txt" "$app/Contents/Resources/Noto-Sans-LICENSE.txt"
if [[ $# == 3 ]]; then
    install -m 755 "$3" "$app/Contents/MacOS/billcraft-cosign"
    install -m 644 "$repo_root/assets/licenses/cosign.txt" "$app/Contents/Resources/Cosign-LICENSE.txt"
    codesign --force --sign - "$app/Contents/MacOS/billcraft-cosign"
fi

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key>
    <string>com.eckphi.billcraft</string>
    <key>CFBundleName</key>
    <string>BillCraft</string>
    <key>CFBundleExecutable</key>
    <string>billcraft</string>
    <key>CFBundleIconFile</key>
    <string>BillCraft.icns</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>BillCraftVersion</key>
    <string>$version</string>
    <key>CFBundleShortVersionString</key>
    <string>$mac_version</string>
    <key>CFBundleVersion</key>
    <string>$mac_version</string>
    <key>NSHighResolutionCapable</key>
    <true/>
</dict>
</plist>
PLIST

# Match the running Dock icon's inset at the largest iconset resolution.
sips -z 832 832 "$repo_root/assets/icons/original/green.png" --out "$staging/artwork.png" >/dev/null
sips -p 1024 1024 "$staging/artwork.png" --out "$staging/icon.png" >/dev/null
for size in 16 32 128 256 512; do
    retina=$((size * 2))
    sips -z "$size" "$size" "$staging/icon.png" --out "$iconset/icon_${size}x${size}.png" >/dev/null
    sips -z "$retina" "$retina" "$staging/icon.png" --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil --convert icns --output "$app/Contents/Resources/BillCraft.icns" "$iconset"

sdk_version="$(xcrun --sdk macosx --show-sdk-version 2>/dev/null || true)"
sdk_major="${sdk_version%%.*}"
if [[ "$sdk_major" =~ ^[0-9]+$ ]] && (( sdk_major >= 26 )) &&
    xcrun --find actool >/dev/null 2>&1; then
    compiled_icon="$staging/compiled-icon"
    mkdir -p "$compiled_icon"
    xcrun --sdk macosx actool "$repo_root/assets/icons/BillCraft.icon" \
        --compile "$compiled_icon" \
        --app-icon BillCraft --development-region en --enable-on-demand-resources NO \
        --platform macosx --target-device mac --minimum-deployment-target 26.0 \
        --output-partial-info-plist "$staging/icon-info.plist"
    icon_name="$(plutil -extract CFBundleIconName raw "$staging/icon-info.plist")"
    test -s "$compiled_icon/Assets.car"
    cp "$compiled_icon/Assets.car" "$app/Contents/Resources/"
    plutil -insert CFBundleIconName -string "$icon_name" "$app/Contents/Info.plist"
elif [[ "${BILLCRAFT_REQUIRE_COMPOSER_ICON:-0}" == 1 ]]; then
    echo "BillCraft.icon requires Xcode with actool and a macOS 26 or newer SDK." >&2
    exit 1
else
    echo "Xcode asset compiler unavailable; using the static ICNS icon." >&2
fi

plutil -lint "$app/Contents/Info.plist"
codesign --force --sign - "$app"
codesign --verify --strict "$app"

ln -s /Applications "$disk/Applications"
mkdir -p "$(dirname "$image")"
hdiutil create -ov -volname BillCraft -fs HFS+ -format UDZO -srcfolder "$disk" "$image"
hdiutil verify "$image"
