#!/usr/bin/env bash
# Builds target/bundle/Nimbra.app: the release binary plus the Icon Composer icon, the
# alternate icons and the Dock tile plug-in.
# Needs Xcode 26 or newer for `actool` support of .icon files.
set -euo pipefail
cd "$(dirname "$0")/.."

APP="target/bundle/Nimbra.app"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"

# Build-time settings for official builds (the usage-count key), kept outside the repo.
# Without the file the build sends no usage counts.
BUILD_ENV="${HOME}/.config/nimbra/build.env"
if [ -f "$BUILD_ENV" ]; then
  set -a
  # shellcheck disable=SC1090
  . "$BUILD_ENV"
  set +a
fi

# Release builds update themselves from the website's manifest (src/update.rs); others never.
if [ "${NIMBRA_RELEASE:-}" = "1" ]; then
  if ! [[ "${NIMBRA_UPDATE_TEAM:-}" =~ ^[A-Z0-9]{10}$ ]]; then
    echo "Set NIMBRA_UPDATE_TEAM to the Developer ID team signing this release." >&2
    exit 1
  fi
  export NIMBRA_UPDATE_TEAM
  export NIMBRA_UPDATE_FEED="https://github.com/kolengri/nimbra-desktop/releases/latest/download/latest.json"
fi

mail-oauth/prepare-core.sh package
scripts/gpui-patch.sh sync
executable=$(node scripts/release-engine.mjs build)

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$executable" "$APP/Contents/MacOS/nimbra"
# The sound mail notifications play (src/notify.rs).
cp assets/sounds/mail.caf "$APP/Contents/Resources/mail.caf"
cp assets/sounds/welcome.caf "$APP/Contents/Resources/welcome.caf"

# The alternate app icons (Settings › Appearance › App Icon), and the Dock tile plug-in
# that keeps the picked one on the Dock while Nimbra is closed (macos/DockTile).
mkdir -p "$APP/Contents/Resources/AppIcons"
cp assets/app-icons/*.png "$APP/Contents/Resources/AppIcons/"
PLUGIN="$APP/Contents/PlugIns/NimbraDockTile.docktileplugin"
mkdir -p "$PLUGIN/Contents/MacOS"
xcrun clang -fobjc-arc -fmodules -bundle -arch arm64 -arch x86_64 -mmacosx-version-min=13.0 \
  -framework AppKit -O2 -Wall -Werror \
  -o "$PLUGIN/Contents/MacOS/NimbraDockTile" macos/DockTile/NimbraDockTile.m
cat > "$PLUGIN/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>com.riangle.nimbra.docktile</string>
  <key>CFBundleName</key><string>NimbraDockTile</string>
  <key>CFBundleExecutable</key><string>NimbraDockTile</string>
  <key>CFBundlePackageType</key><string>BNDL</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
  <key>CFBundleVersion</key><string>${VERSION}</string>
  <key>NSPrincipalClass</key><string>NimbraDockTile</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
</dict>
</plist>
PLIST

# Compile the layered icon into Assets.car (for macOS 26+) and AppIcon.icns (fallback).
xcrun actool assets/AppIcon.icon \
  --compile "$APP/Contents/Resources" \
  --app-icon AppIcon \
  --platform macosx \
  --target-device mac \
  --minimum-deployment-target 13.0 \
  --output-partial-info-plist target/bundle/icon-info.plist \
  --output-format human-readable-text --errors --warnings >/dev/null

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Nimbra</string>
  <key>CFBundleDisplayName</key><string>Nimbra</string>
  <key>CFBundleIdentifier</key><string>com.riangle.nimbra</string>
  <key>CFBundleExecutable</key><string>nimbra</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
  <key>CFBundleVersion</key><string>${VERSION}</string>
  <key>CFBundleIconName</key><string>AppIcon</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.productivity</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSDockTilePlugIn</key><string>NimbraDockTile.docktileplugin</string>
  <key>NSHumanReadableCopyright</key><string>© 2026 Luan Gjokaj</string>
  <key>LSFileQuarantineEnabled</key><true/>
  <key>NSUserActivityTypes</key><array><string>INSendMessageIntent</string></array>
  <key>NSContactsUsageDescription</key><string>Nimbra reads your contacts on this Mac to suggest addresses, find people in search and show their photos. Your contacts stay on this Mac and are never sent anywhere.</string>
  <key>CFBundleURLTypes</key>
  <array>
    <dict>
      <key>CFBundleURLName</key><string>Email Address URL</string>
      <key>CFBundleURLSchemes</key><array><string>mailto</string></array>
      <key>CFBundleTypeRole</key><string>Editor</string>
    </dict>
  </array>
</dict>
</plist>
PLIST

# Sign with a stable identity. macOS ties Keychain permission to the app's signature, so an
# unsigned build is a "new app" after every rebuild and asks for the Keychain again.
"$(dirname "$0")/sign-macos.sh" "$APP"

echo "Built $APP"
