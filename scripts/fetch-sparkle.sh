#!/usr/bin/env bash
# Fetch the pinned Sparkle framework and its sign_update helper for macOS builds.
set -euo pipefail

cd "$(dirname "$0")/.."
version="2.11.2"
sha="5bf1bedbee125ed4de7fa2499969976ba5bd8e2a5bd0c2e3a6ad8757178ac528"
url="https://github.com/sparkle-project/Sparkle/releases/download/$version/Sparkle-$version.tar.xz"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
curl -fsSL --retry 3 -o "$tmp/Sparkle.tar.xz" "$url"
printf '%s  %s\n' "$sha" "$tmp/Sparkle.tar.xz" | sha256sum -c -
tar -xJf "$tmp/Sparkle.tar.xz" -C "$tmp" ./Sparkle.framework ./bin/sign_update ./LICENSE

rm -rf vendor/sparkle
mkdir -p vendor/sparkle/bin
cp -R "$tmp/Sparkle.framework" vendor/sparkle/
cp "$tmp/bin/sign_update" vendor/sparkle/bin/sign_update
chmod +x vendor/sparkle/bin/sign_update
cp "$tmp/LICENSE" vendor/sparkle/LICENSE
echo "ok: Sparkle $version in vendor/sparkle"
