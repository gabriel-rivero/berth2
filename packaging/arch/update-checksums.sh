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
raw="https://raw.githubusercontent.com/$repo/v$version"
desktop="$(hash "$raw/packaging/berth.desktop")"
svg="$(hash "$raw/packaging/berth.svg")"
license="$(hash "$raw/LICENSE")"
notice="$(hash "$raw/THIRD-PARTY-NOTICES.md")"
license_texts=(Apache-2.0.txt BSD-2-Clause.txt BSD-3-Clause.txt BSL-1.0.txt \
  ISC.txt MIT.txt MPL-2.0.txt Unicode-3.0.txt Zlib.txt lucide.txt)
license_hashes=()
for text in "${license_texts[@]}"; do
  license_hashes+=("$(hash "$raw/LICENSES/$text")")
done

x86="$(hash "$base/berth-gui-$version-linux-x86_64.tar.gz")"
aarch="$(curl -fsSL --retry 3 -o "$tmp/a.tar.gz" "$base/berth-gui-$version-linux-aarch64.tar.gz" \
  2>/dev/null && sha256sum "$tmp/a.tar.gz" | cut -d' ' -f1 || echo SKIP)"

python3 - "$version" "$tag_tar" "$x86" "$desktop" "$svg" "$license" "$notice" "$aarch" \
  "${license_hashes[@]}" <<'PY'
import pathlib, re, sys
version, tag_tar, x86, desktop, svg, license_, notice, aarch, *license_hashes = sys.argv[1:]

source = pathlib.Path("packaging/arch/PKGBUILD")
text = source.read_text()
text = re.sub(r"^pkgver=.*$", f"pkgver={version}", text, count=1, flags=re.M)
text = re.sub(r"^sha256sums=.*$", f"sha256sums=('{tag_tar}')", text, count=1, flags=re.M)
source.write_text(text)

common = [desktop, svg, license_, notice, *license_hashes]

def sums(first):
    return "\n".join(f"  '{value}'" for value in [first, *common])

p = pathlib.Path("packaging/arch/PKGBUILD-bin")
s = p.read_text()
s = re.sub(r"^pkgver=.*$", f"pkgver={version}", s, count=1, flags=re.M)
s = re.sub(r"sha256sums_x86_64=\([^)]*\)",
           "sha256sums_x86_64=(\n" + sums(x86) + "\n)", s, count=1)
s = re.sub(r"sha256sums_aarch64=\([^)]*\)",
           "sha256sums_aarch64=(\n" + sums(aarch) + "\n)", s, count=1)
p.write_text(s)
print("PKGBUILD-bin actualizado")
PY

echo "actualizado para $version:"
grep -n "^pkgver=\|^sha256sums=" packaging/arch/PKGBUILD
grep -n "sha256sums_" -A18 packaging/arch/PKGBUILD-bin | head -40
