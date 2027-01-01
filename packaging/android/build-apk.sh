#!/usr/bin/env bash
# Build an Android arm64 APK from a prebuilt libberth_gui.so.
# Usage: packaging/android/build-apk.sh VERSION [SO_PATH] [OUT_DIR]
set -euo pipefail

version="${1:?usage: build-apk.sh VERSION [SO_PATH] [OUT_DIR]}"
so="${2:-core/target/aarch64-linux-android/release/libberth_gui.so}"
out_dir="${3:-dist}"

if [ ! -f "$so" ]; then
  echo "build-apk: missing $so (build berth-gui with: cargo build --release --target aarch64-linux-android -p berth-gui --lib)" >&2
  exit 1
fi

sdk="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-/usr/local/lib/android/sdk}}"

latest_build_tools() {
  local dir
  for dir in "$sdk"/build-tools/*; do
    if [ -d "$dir" ]; then
      printf '%s\n' "${dir##*/}"
    fi
  done | sort -t . -k1,1n -k2,2n -k3,3n | tail -1
}

latest_platform() {
  local dir
  for dir in "$sdk"/platforms/android-*; do
    if [ -d "$dir" ]; then
      printf '%s\n' "${dir##*/}"
    fi
  done | sort -t - -k2,2n | tail -1
}

build_tools="${ANDROID_BUILD_TOOLS:-}"
if [ -z "$build_tools" ]; then
  name="$(latest_build_tools)"
  if [ -n "$name" ]; then
    build_tools="$sdk/build-tools/$name"
  fi
fi
android_jar="${ANDROID_JAR:-}"
if [ -z "$android_jar" ]; then
  name="$(latest_platform)"
  if [ -n "$name" ]; then
    android_jar="$sdk/platforms/$name/android.jar"
  fi
fi

aapt="${AAPT:-$build_tools/aapt}"
zipalign="${ZIPALIGN:-$build_tools/zipalign}"
apksigner="${APKSIGNER:-$build_tools/apksigner}"
for tool in "$aapt" "$zipalign" "$apksigner"; do
  if [ ! -x "$tool" ]; then
    echo "build-apk: missing Android build tool $tool (set ANDROID_HOME or ANDROID_BUILD_TOOLS)" >&2
    exit 1
  fi
done
if [ ! -f "$android_jar" ]; then
  echo "build-apk: missing $android_jar (set ANDROID_HOME or ANDROID_JAR)" >&2
  exit 1
fi
if ! command -v zip >/dev/null 2>&1; then
  echo "build-apk: zip is needed to add the native library to the APK" >&2
  exit 1
fi

# Android versionCode is a 32-bit integer. A semver triple packs into
# major*10000 + minor*100 + patch (0.32.2 -> 3202); untagged branch builds use
# 0.0.0, which is invalid on Android, so it floors to 1.
IFS=. read -r major minor patch <<< "$version"
code=$(( ${major:-0} * 10000 + ${minor:-0} * 100 + ${patch:-0} ))
[ "$code" -lt 1 ] && code=1

root="$(mktemp -d)"
trap 'rm -rf "$root"' EXIT
mkdir -p "$out_dir" "$root/assets/LICENSES"
cp LICENSE THIRD-PARTY-NOTICES.md "$root/assets/"
cp LICENSES/* "$root/assets/LICENSES/"

"$aapt" package -f \
  -M packaging/android/AndroidManifest.xml \
  -S packaging/android/res \
  -A "$root/assets" \
  -I "$android_jar" \
  --min-sdk-version 26 --target-sdk-version 34 \
  --version-code "$code" --version-name "$version" \
  -F "$root/base.apk"

mkdir -p "$root/lib/arm64-v8a"
cp "$so" "$root/lib/arm64-v8a/libberth_gui.so"
(cd "$root" && zip -q -X base.apk lib/arm64-v8a/libberth_gui.so)
"$zipalign" -f -p 4 "$root/base.apk" "$root/aligned.apk"

keystore="${ANDROID_KEYSTORE:-}"
if [ -n "$keystore" ] && [ ! -f "$keystore" ]; then
  echo "build-apk: ANDROID_KEYSTORE points at missing $keystore" >&2
  exit 1
fi
if [ -z "$keystore" ]; then
  # No release signing identity yet, the same open item the MSI has. A debug
  # key signs an installable sideload APK; set ANDROID_KEYSTORE (and optionally
  # ANDROID_KEY_ALIAS, ANDROID_KEYSTORE_PASS, ANDROID_KEY_PASS) to sign for release.
  keystore="$root/debug.keystore"
  if ! command -v keytool >/dev/null 2>&1; then
    echo "build-apk: keytool is needed to create the debug signing key" >&2
    exit 1
  fi
  keytool -genkeypair -keystore "$keystore" -storepass android -keypass android \
    -alias berth -keyalg RSA -keysize 2048 -validity 10000 \
    -dname "CN=Berth Android Debug, O=Berth" >/dev/null 2>&1
fi
alias="${ANDROID_KEY_ALIAS:-berth}"
store_pass="${ANDROID_KEYSTORE_PASS:-android}"
key_pass="${ANDROID_KEY_PASS:-$store_pass}"

output="$out_dir/berth-gui-${version}-android-arm64.apk"
"$apksigner" sign \
  --ks "$keystore" --ks-key-alias "$alias" \
  --ks-pass "pass:$store_pass" --key-pass "pass:$key_pass" \
  --v4-signing-enabled false \
  --out "$output" "$root/aligned.apk"
"$apksigner" verify --print-certs "$output" >/dev/null
echo "ok: $output"
