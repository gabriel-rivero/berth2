#!/usr/bin/env bash
# Rewrite the sha256sums in the Arch PKGBUILDs for a published release.
#   packaging/arch/update-checksums.sh 0.30.0
# Needs the release assets to exist (CI publishes them), then commit the files.
set -euo pipefail

version="${1:?usage: update-checksums.sh VERSION}"
repo="gabriel-rivero/berth2"
base="https://github.com/$repo/releases/download/v$version"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

hash() { curl -fsSL --retry 3 "$1" | sha256sum | cut -d' ' -f1; }

tag_tar="$(hash "https://github.com/$repo/archive/refs/tags/v$version.tar.gz")"
desktop="$(hash "https://raw.githubusercontent.com/$repo/v$version/packaging/berth.desktop")"
svg="$(hash "https://raw.githubusercontent.com/$repo/v$version/packaging/berth.svg")"
license="$(hash "https://raw.githubusercontent.com/$repo/v$version/LICENSE")"

x86="$(hash "$base/berth-gui-$version-linux-x86_64.tar.gz")"
aarch="$(curl -fsSL --retry 3 -o "$tmp/a.tar.gz" "$base/berth-gui-$version-linux-aarch64.tar.gz" \
  2>/dev/null && sha256sum "$tmp/a.tar.gz" | cut -d' ' -f1 || echo SKIP)"

sed -i -e "s/^pkgver=.*/pkgver=$version/" \
       -e "s/^sha256sums=.*/sha256sums=('$tag_tar')/" packaging/arch/PKGBUILD

python3 - "$version" "$x86" "$desktop" "$svg" "$license" "$aarch" <<'PY'
import pathlib, re, sys
version, x86, desktop, svg, license_, aarch = sys.argv[1:7]
p = pathlib.Path("packaging/arch/PKGBUILD-bin")
s = p.read_text()
s = re.sub(r"^pkgver=.*$", f"pkgver={version}", s, count=1, flags=re.M)
s = re.sub(r"sha256sums_x86_64=\([^)]*\)",
           f"sha256sums_x86_64=(\n  '{x86}'\n  '{desktop}'\n  '{svg}'\n  '{license_}'\n)", s, count=1)
s = re.sub(r"sha256sums_aarch64=\([^)]*\)",
           f"sha256sums_aarch64=(\n  '{aarch}'\n  '{desktop}'\n  '{svg}'\n  '{license_}'\n)", s, count=1)
p.write_text(s)
print("PKGBUILD-bin actualizado")
PY

echo "actualizado para $version:"
grep -n "^pkgver=\|^sha256sums=" packaging/arch/PKGBUILD
grep -n "sha256sums_" -A5 packaging/arch/PKGBUILD-bin | head -14
