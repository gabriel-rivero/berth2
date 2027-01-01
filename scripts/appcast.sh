#!/usr/bin/env bash
# Write build/appcast.xml for the Sparkle feed from a signed macOS zip.
# Usage: scripts/appcast.sh VERSION ZIP BUILD_KEY_FILE
set -euo pipefail

version="${1:?usage: appcast.sh VERSION ZIP BUILD_KEY_FILE}"
zip="${2:?missing zip path}"
build="${3:?missing build number}"
key="${4:?missing Sparkle private key file}"
signer="vendor/sparkle/bin/sign_update"
[[ -x "$signer" ]] || { echo "appcast: missing $signer (run scripts/fetch-sparkle.sh)" >&2; exit 1; }
[[ -f "$zip" ]] || { echo "appcast: missing $zip" >&2; exit 1; }
[[ -f "$key" ]] || { echo "appcast: missing private key file" >&2; exit 1; }

signature="$("$signer" -f "$key" "$zip")"
mkdir -p build
cat > build/appcast.xml <<XML
<?xml version="1.0" standalone="yes"?>
<rss xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle" version="2.0">
  <channel>
    <title>Berth</title>
    <link>https://github.com/gabriel-rivero/berth2/releases</link>
    <description>Berth releases</description>
    <item>
      <title>Berth $version</title>
      <pubDate>$(date -u "+%a, %d %b %Y %H:%M:%S +0000")</pubDate>
      <sparkle:version>$build</sparkle:version>
      <sparkle:shortVersionString>$version</sparkle:shortVersionString>
      <sparkle:minimumSystemVersion>14.0</sparkle:minimumSystemVersion>
      <enclosure url="https://github.com/gabriel-rivero/berth2/releases/download/v$version/$(basename "$zip")" $signature type="application/octet-stream"/>
    </item>
  </channel>
</rss>
XML
echo "ok: build/appcast.xml"
