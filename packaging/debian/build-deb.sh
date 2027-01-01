#!/usr/bin/env bash
# Build a Debian package from prebuilt Linux binaries.
# Usage: packaging/debian/build-deb.sh VERSION [BIN_DIR] [OUT_DIR]
set -euo pipefail

version="${1:?usage: build-deb.sh VERSION [BIN_DIR] [OUT_DIR]}"
bin_dir="${2:-core/target/release}"
out_dir="${3:-dist}"
arch="${ARCH:-amd64}"
package="berth_${version}_${arch}"

root="$(mktemp -d)"
trap 'rm -rf "$root"' EXIT
pkg="$root/$package"
mkdir -p "$pkg/DEBIAN" "$pkg/usr/bin" "$pkg/usr/share/applications" \
  "$pkg/usr/share/icons/hicolor/scalable/apps" "$pkg/usr/share/doc/berth"

install -m 0755 "$bin_dir/berth" "$bin_dir/berth-gui" "$bin_dir/berthd" "$pkg/usr/bin/"
install -m 0644 packaging/berth.desktop "$pkg/usr/share/applications/berth.desktop"
install -m 0644 packaging/berth.svg \
  "$pkg/usr/share/icons/hicolor/scalable/apps/berth.svg"
install -Dm644 packaging/systemd/berthd.service \
  "$pkg/usr/lib/systemd/user/berthd.service"
install -Dm644 packaging/berth-autostart.desktop \
  "$pkg/etc/xdg/autostart/berth.desktop"
install -Dm644 packaging/berth.1 "$pkg/usr/share/man/man1/berth.1"
install -Dm644 packaging/completions/berth.bash \
  "$pkg/usr/share/bash-completion/completions/berth"
install -Dm644 packaging/completions/_berth \
  "$pkg/usr/share/zsh/vendor-completions/_berth"
install -Dm644 packaging/completions/berth.fish \
  "$pkg/usr/share/fish/vendor_completions.d/berth.fish"
install -m 0644 README.md LICENSE THIRD-PARTY-NOTICES.md "$pkg/usr/share/doc/berth/"
install -d "$pkg/usr/share/doc/berth/LICENSES"
install -m 0644 LICENSES/* "$pkg/usr/share/doc/berth/LICENSES/"

installed_size="$(du -sk "$pkg" | cut -f1)"

# The binaries link only glibc, libgcc and libm; the window loads the graphical
# stack at run time, so it is Recommended rather than Depends: a headless box can
# use the CLI, and a desktop already satisfies all of it.
cat > "$pkg/DEBIAN/control" <<CONTROL
Package: berth
Version: $version
Section: x11
Priority: optional
Architecture: $arch
Installed-Size: $installed_size
Depends: libc6, libgcc-s1
Recommends: libx11-6, libx11-xcb1, libxi6, libxcursor1, libxkbcommon0,
 libxkbcommon-x11-0, libwayland-client0, libdbus-1-3, fontconfig,
 fonts-dejavu-core
Suggests: fonts-noto-color-emoji
Maintainer: Gabriel Rivero <gabriel.rivero.sa@gmail.com>
Homepage: https://github.com/gabriel-rivero/berth2
Description: Terminal workspace for coding agents
 Berth is a terminal workspace for running coding agents side by side.
 It keeps a typed agent lifecycle, a workspace/tab layout and session restore,
 and exposes a local socket protocol for scripts and hooks.
CONTROL

mkdir -p "$out_dir"
dpkg-deb --build --root-owner-group "$pkg" "$out_dir/$package.deb"
echo "ok: $out_dir/$package.deb"
