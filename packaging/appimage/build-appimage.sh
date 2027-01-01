#!/usr/bin/env bash
# Build a self-contained AppImage from prebuilt Linux binaries.
# Usage: packaging/appimage/build-appimage.sh VERSION [BIN_DIR] [OUT_DIR]
set -euo pipefail

version="${1:?usage: build-appimage.sh VERSION [BIN_DIR] [OUT_DIR]}"
bin_dir="${2:-core/target/release}"
out_dir="${3:-dist}"

case "$(uname -m)" in
  x86_64|amd64)
    app_arch=x86_64
    tool_sha=df3baf5ca5facbecfc2f3fa6713c29ab9cefa8fd8c1eac5d283b79cab33e4acb
    ;;
  aarch64|arm64)
    app_arch=aarch64
    tool_sha=334e77beb67fc1e71856c29d5f3f324ca77b0fde7a840fdd14bd3b88c25c341f
    ;;
  *)
    echo "appimage: unsupported architecture: $(uname -m)" >&2
    exit 1
    ;;
esac

tool="${APPIMAGETOOL:-}"
if [[ -z "$tool" ]]; then
  cache="${XDG_CACHE_HOME:-$HOME/.cache}/berth/appimagetool-$app_arch.AppImage"
  if [[ ! -x "$cache" ]]; then
    mkdir -p "$(dirname "$cache")"
    curl -fsSL --retry 3 -o "$cache" \
      "https://github.com/AppImage/AppImageKit/releases/download/13/obsolete-appimagetool-$app_arch.AppImage"
    printf '%s  %s\n' "$tool_sha" "$cache" | sha256sum -c -
    chmod +x "$cache"
  fi
  tool="$cache"
fi

appdir="$out_dir/Berth.AppDir"
rm -rf "$appdir"
mkdir -p "$appdir/usr/bin" "$appdir/usr/share/applications" \
  "$appdir/usr/share/icons/hicolor/scalable/apps" "$appdir/usr/share/doc/berth/LICENSES"

install -m 0755 "$bin_dir/berth" "$bin_dir/berth-gui" "$bin_dir/berthd" "$appdir/usr/bin/"
install -m 0644 packaging/berth.desktop "$appdir/usr/share/applications/berth.desktop"
cp packaging/berth.desktop "$appdir/berth.desktop"
install -m 0644 packaging/berth.svg \
  "$appdir/usr/share/icons/hicolor/scalable/apps/berth.svg"
cp packaging/berth.svg "$appdir/berth.svg"
install -m 0644 LICENSE THIRD-PARTY-NOTICES.md "$appdir/usr/share/doc/berth/"
install -m 0644 LICENSES/* "$appdir/usr/share/doc/berth/LICENSES/"

cat > "$appdir/AppRun" <<'RUN'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/usr/bin/berth-gui" "$@"
RUN
chmod 0755 "$appdir/AppRun"

mkdir -p "$out_dir"
out="$out_dir/berth-gui-${version}-linux-${app_arch}.AppImage"
ARCH="$app_arch" APPIMAGE_EXTRACT_AND_RUN=1 "$tool" --no-appstream "$appdir" "$out"
chmod 0755 "$out"
rm -rf "$appdir"
echo "ok: $out"
