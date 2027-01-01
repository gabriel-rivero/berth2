#!/usr/bin/env bash
# Rewrite the winget manifest version and MSI digest for a published release.
# Usage: scripts/update-winget.sh VERSION
set -euo pipefail

version="${1:?usage: update-winget.sh VERSION}"
url="https://github.com/gabriel-rivero/berth2/releases/download/v$version/berth-$version-windows-x86_64.msi"
sha="$(curl -fsSL --retry 3 "$url" | sha256sum | cut -d' ' -f1)"

python3 - "$version" "$sha" "$url" <<'PY'
import pathlib, re, sys

version, sha, url = sys.argv[1:4]
path = pathlib.Path("packaging/winget/GabrielRivero.Berth.yaml")
text = path.read_text()
text = re.sub(r"^PackageVersion: .*$", f"PackageVersion: {version}", text, count=1, flags=re.M)
text = re.sub(r"^    InstallerUrl: .*$", f"    InstallerUrl: {url}", text, count=1, flags=re.M)
text = re.sub(r"^    InstallerSha256: .*$", f"    InstallerSha256: {sha}", text, count=1, flags=re.M)
path.write_text(text)
print(f"updated packaging/winget/GabrielRivero.Berth.yaml for {version}")
PY
