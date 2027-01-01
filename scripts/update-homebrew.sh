#!/usr/bin/env bash
# Rewrite the Homebrew cask version and sha256 for a published release.
# Usage: scripts/update-homebrew.sh VERSION
set -euo pipefail

version="${1:?usage: update-homebrew.sh VERSION}"
url="https://github.com/gabriel-rivero/berth2/releases/download/v$version/berth-gui-$version-macos-aarch64.app.zip"
sha="$(curl -fsSL --retry 3 "$url" | sha256sum | cut -d' ' -f1)"

python3 - "$version" "$sha" <<'PY'
import pathlib, re, sys

version, sha = sys.argv[1:3]
path = pathlib.Path("packaging/homebrew/berth.rb")
text = path.read_text()
text = re.sub(r'version "[^"]*"', f'version "{version}"', text, count=1)
text = re.sub(r'sha256 "[^"]*"', f'sha256 "{sha}"', text, count=1)
path.write_text(text)
print(f"updated packaging/homebrew/berth.rb for {version}")
PY
