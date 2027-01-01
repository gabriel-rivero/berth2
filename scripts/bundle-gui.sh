#!/usr/bin/env bash
# Wrap the portable window in a macOS .app bundle.
# Usage: scripts/bundle-gui.sh [release|debug]
set -euo pipefail

cd "$(dirname "$0")/.."
CONFIG="${1:-release}"
APP="build/BerthGui.app"
BIN="core/target/$CONFIG/berth-gui"

if [[ ! -x "$BIN" ]]; then
  echo "bundle-gui: missing $BIN (run: make gui)" >&2
  exit 1
fi

# A shallow CI checkout has no tags, so a failed describe must not abort under
# `set -e`; callers can pass VERSION/BUILD explicitly.
VERSION="${VERSION:-$(git describe --tags --abbrev=0 2>/dev/null || echo 0.0.0)}"
VERSION="${VERSION#v}"
BUILD="${BUILD:-$(git rev-list --count HEAD 2>/dev/null || echo 1)}"

echo "==> assembling $APP ($VERSION build $BUILD)"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources/LICENSES"
cp "$BIN" "$APP/Contents/MacOS/berth-gui"
cp packaging/Berth.icns "$APP/Contents/Resources/Berth.icns"
cp LICENSE THIRD-PARTY-NOTICES.md "$APP/Contents/Resources/"
cp LICENSES/* "$APP/Contents/Resources/LICENSES/"
# The hook and wrapper commands need the CLI beside the window. Build it with
# `make cli` (or `make gui-app`); a bare window build simply omits it.
CLI="core/target/$CONFIG/berth"
if [[ -x "$CLI" ]]; then
  cp "$CLI" "$APP/Contents/MacOS/berth"
fi
# The window starts the surface daemon from its own directory. Without it the
# window falls back to owning PTYs in-process.
DAEMON="core/target/$CONFIG/berthd"
if [[ -x "$DAEMON" ]]; then
  cp "$DAEMON" "$APP/Contents/MacOS/berthd"
fi

SPARKLE_KEYS=""
if [[ -d vendor/sparkle/Sparkle.framework && -n "${SPARKLE_PUBLIC_KEY:-}" ]]; then
  echo "==> embedding Sparkle"
  mkdir -p "$APP/Contents/Frameworks"
  cp -R vendor/sparkle/Sparkle.framework "$APP/Contents/Frameworks/"
  cp vendor/sparkle/LICENSE "$APP/Contents/Resources/LICENSES/Sparkle-LICENSE"
  SPARKLE_KEYS=$(cat <<KEYS
  <key>SUFeedURL</key><string>https://github.com/gabriel-rivero/berth2/releases/latest/download/appcast.xml</string>
  <key>SUEnableAutomaticChecks</key><true/>
  <key>SUPublicEDKey</key><string>${SPARKLE_PUBLIC_KEY}</string>
KEYS
)
fi

# The window itself is the bundle executable. A launcher script here would make
# the running code a nested binary with no bundle identity, and macOS refuses
# notifications to such a process; the window sets its own data directory.
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Berth</string>
  <key>CFBundleDisplayName</key><string>Berth</string>
  <key>CFBundleIdentifier</key><string>dev.berth.gui</string>
  <key>CFBundleIconFile</key><string>Berth.icns</string>
  <key>CFBundleExecutable</key><string>berth-gui</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
  <key>CFBundleVersion</key><string>${BUILD}</string>
  <key>LSMinimumSystemVersion</key><string>14.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
${SPARKLE_KEYS}
</dict>
</plist>
PLIST

# Notifications need a real signing identity: macOS gives an ad-hoc bundle no
# notification identity, so its banners are dropped and clicks are impossible.
# Set CODESIGN_IDENTITY to an Apple Development or Developer ID name to sign.
IDENTITY="${CODESIGN_IDENTITY:-}"
if [ -n "$IDENTITY" ]; then
  echo "==> signing as $IDENTITY"
  if [[ -d "$APP/Contents/Frameworks/Sparkle.framework" ]]; then
    codesign --force --deep --timestamp --options runtime --sign "$IDENTITY" \
      "$APP/Contents/Frameworks/Sparkle.framework"
  fi
  for nested in "$APP/Contents/MacOS/berth-gui" "$APP/Contents/MacOS/berth" \
    "$APP/Contents/MacOS/berthd"; do
    [[ -f "$nested" ]] || continue
    codesign --force --timestamp --options runtime --sign "$IDENTITY" "$nested"
  done
  codesign --force --timestamp --options runtime --sign "$IDENTITY" "$APP"
else
  echo "==> ad-hoc signing (no notification identity)"
  codesign --force --deep --sign - "$APP"
fi
echo "ok: $APP ($VERSION)"
