#!/usr/bin/env bash
# Install Berth on Debian/Ubuntu, Fedora/RHEL and Arch without reading a wiki.
#
#   curl -fsSL https://raw.githubusercontent.com/gabriel-rivero/berth2/main/scripts/install.sh | sh
#   ./scripts/install.sh --dry-run          # show what it would do
#   ./scripts/install.sh --version 0.30.0   # pin a release
#   ./scripts/install.sh --prefix ~/.local  # Arch and fallback paths
#   ./scripts/install.sh --uninstall
#
# Native package when the distro has one (.deb, .rpm). On Arch it installs the
# prebuilt binaries under --prefix, because the AUR build needs a Rust toolchain
# and this does not. Nothing here needs an agent, a browser or a compile step.
set -euo pipefail

REPO="gabriel-rivero/berth2"
PREFIX="/usr/local"
REL=""
DRY_RUN=0
UNINSTALL=0

log()  { printf '%s\n' "$*" >&2; }
die()  { printf 'error: %s\n' "$*" >&2; exit 1; }
run()  { if [ "$DRY_RUN" = 1 ]; then printf '  would run: %s\n' "$*"; else "$@"; fi; }

while [ $# -gt 0 ]; do
  case "$1" in
    --version) REL="${2:?--version needs a value}"; shift 2 ;;
    --prefix)  PREFIX="${2:?--prefix needs a value}"; shift 2 ;;
    --dry-run) DRY_RUN=1; shift ;;
    --uninstall) UNINSTALL=1; shift ;;
    -h|--help) sed -n '2,14p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown argument: $1" ;;
  esac
done

need() { command -v "$1" >/dev/null 2>&1; }
SUDO=""
if [ "$(id -u)" != 0 ] && [ "$PREFIX" = "/usr/local" ] && need sudo; then SUDO="sudo"; fi
as_root() { run $SUDO "$@"; }

# ---------- distro ----------
[ -r /etc/os-release ] || die "no /etc/os-release: unknown distro"
# shellcheck disable=SC1091
. /etc/os-release
ID="${ID:-unknown}"
LIKE="${ID_LIKE:-}"
family="unknown"
case "$ID $LIKE" in
  *debian*|*ubuntu*) family="debian" ;;
  *fedora*|*rhel*|*centos*|*rocky*|*almalinux*|*ol*) family="rhel" ;;
  *arch*|*cachyos*|*endeavouros*|*manjaro*) family="arch" ;;
esac
log "berth: detected ${PRETTY_NAME:-$ID} (family: $family)"

ARCH="$(uname -m)"
case "$ARCH" in
  x86_64)  DEB_ARCH="amd64" ;;
  aarch64) DEB_ARCH="arm64" ;;
  *) die "unsupported architecture: $ARCH" ;;
esac

# ---------- uninstall ----------
if [ "$UNINSTALL" = 1 ]; then
  case "$family" in
    debian) as_root apt-get remove -y berth 2>/dev/null || as_root dpkg -r berth ;;
    rhel)   as_root dnf remove -y berth 2>/dev/null || as_root rpm -e berth ;;
    *)      as_root rm -f "$PREFIX/bin/berth" "$PREFIX/bin/berth-gui" "$PREFIX/bin/berthd" \
              "$PREFIX/share/applications/berth.desktop" \
              "$PREFIX/share/icons/hicolor/scalable/apps/berth.svg"
            as_root rm -rf "$PREFIX/share/doc/berth" ;;
  esac
  log "berth: removed"
  exit 0
fi

# ---------- version ----------
# Note: /etc/os-release defines VERSION, so this cannot be called VERSION.
if [ -z "$REL" ]; then
  REL="$(curl -fsSL "https://api.github.com/repos/$REPO/releases/latest" \
    | sed -n 's/.*"tag_name": *"v\{0,1\}\([^"]*\)".*/\1/p' | head -n1)"
  [ -n "$REL" ] || die "could not read the latest release; pass --version"
fi
log "berth: release $REL"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
# Returns non-zero instead of exiting: several callers fall back to the tarball.
fetch() { curl -fsSL --retry 3 -o "$2" "$1" || { log "berth: could not download $1"; return 1; }; }
base="https://github.com/$REPO/releases/download/v$REL"

install_tarball() {
  local tarball="$base/berth-gui-$REL-linux-$ARCH.tar.gz"
  log "berth: downloading $tarball"
  fetch "$tarball" "$tmp/berth.tar.gz"
  run tar -xzf "$tmp/berth.tar.gz" -C "$tmp"
  as_root install -d "$PREFIX/bin" "$PREFIX/share/applications" \
    "$PREFIX/share/icons/hicolor/scalable/apps"
  as_root install -m 0755 "$tmp/berth" "$tmp/berth-gui" "$PREFIX/bin/"
  # Releases before 0.31 have no berthd; the window hosts PTYs in-process there.
  if [ -f "$tmp/berthd" ]; then
    as_root install -m 0755 "$tmp/berthd" "$PREFIX/bin/"
  fi
  as_root install -d "$PREFIX/share/doc/berth/LICENSES"
  for doc in LICENSE THIRD-PARTY-NOTICES.md; do
    if [ -f "$tmp/$doc" ]; then
      as_root install -m 0644 "$tmp/$doc" "$PREFIX/share/doc/berth/"
    fi
  done
  for license_file in "$tmp"/LICENSES/*; do
    [ -f "$license_file" ] || continue
    as_root install -m 0644 "$license_file" "$PREFIX/share/doc/berth/LICENSES/"
  done
  fetch "https://raw.githubusercontent.com/$REPO/v$REL/packaging/berth.desktop" \
    "$tmp/berth.desktop"
  fetch "https://raw.githubusercontent.com/$REPO/v$REL/packaging/berth.svg" "$tmp/berth.svg"
  as_root install -m 0644 "$tmp/berth.desktop" "$PREFIX/share/applications/berth.desktop"
  as_root install -m 0644 "$tmp/berth.svg" \
    "$PREFIX/share/icons/hicolor/scalable/apps/berth.svg"
  log "berth: installed to $PREFIX/bin"
}

case "$family" in
  debian)
    if need apt-get; then
      fetch "$base/berth_${REL}_${DEB_ARCH}.deb" "$tmp/berth.deb" 2>/dev/null || {
        log "berth: no .deb for $ARCH in this release, falling back to the tarball"
        install_tarball; exit 0; }
      as_root apt-get install -y "$tmp/berth.deb"
    else
      fetch "$base/berth_${REL}_${DEB_ARCH}.deb" "$tmp/berth.deb"
      as_root dpkg -i "$tmp/berth.deb"
    fi
    ;;
  rhel)
    fetch "$base/berth-${REL}-1.${ARCH}.rpm" "$tmp/berth.rpm" 2>/dev/null || {
      log "berth: no .rpm for $ARCH in this release, falling back to the tarball"
      install_tarball; exit 0; }
    if need dnf; then as_root dnf install -y "$tmp/berth.rpm"
    else as_root rpm -Uvh --replacepkgs "$tmp/berth.rpm"; fi
    ;;
  arch)
    # The AUR PKGBUILD compiles; this does not, so it works on a fresh install.
    install_tarball
    log "berth: on Arch you can also build from source with packaging/arch/PKGBUILD"
    ;;
  *)
    log "berth: unknown distro, installing the prebuilt binaries under $PREFIX"
    install_tarball
    ;;
esac

if [ "$DRY_RUN" = 0 ]; then
  log "berth: done — run \`berth-gui\` for the window, \`berth help\` for the CLI (both talk to a running instance)"
fi
