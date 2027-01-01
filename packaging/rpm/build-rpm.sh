#!/usr/bin/env bash
# Build an RPM from prebuilt Linux binaries, on any distro that has rpmbuild.
# Usage: packaging/rpm/build-rpm.sh VERSION [BIN_DIR] [OUT_DIR]
set -euo pipefail

version="${1:?usage: build-rpm.sh VERSION [BIN_DIR] [OUT_DIR]}"
bin_dir="${2:-core/target/release}"
out_dir="${3:-dist}"
arch="${RPM_ARCH:-$(uname -m)}"

root="$(mktemp -d)"
trap 'rm -rf "$root"' EXIT
mkdir -p "$root"/{BUILD,BUILDROOT,RPMS,SOURCES,SPECS,SRPMS}

# Source0 is the same tarball the release publishes, so the spec can be pointed
# at a release asset or at a local build without changing anything else.
tarball="$root/SOURCES/berth-gui-${version}-linux-${arch}.tar.gz"
tar -czf "$tarball" -C "$bin_dir" berth berth-gui berthd
install -m 0644 packaging/berth.desktop packaging/berth.svg \
  packaging/systemd/berthd.service packaging/berth-autostart.desktop \
  packaging/berth.1 packaging/completions/berth.bash \
  packaging/completions/_berth packaging/completions/berth.fish \
  README.md LICENSE THIRD-PARTY-NOTICES.md "$root/SOURCES/"
cp -R LICENSES "$root/SOURCES/"

sed -e "s/@VERSION@/${version}/g" packaging/rpm/berth.spec > "$root/SPECS/berth.spec"

rpmbuild -bb \
  --define "_topdir $root" \
  --define "_arch ${arch}" \
  --define "_binary_payload w2.xzdio" \
  --target "${arch}" \
  "$root/SPECS/berth.spec"

mkdir -p "$out_dir"
find "$root/RPMS" -name '*.rpm' -exec cp {} "$out_dir/" \;
echo "ok: $(ls "$out_dir"/berth-"${version}"-*.rpm | tr '\n' ' ')"
