# Installing on Linux

Linux has one distro-independent AppImage and three package families. Nothing here
compiles except the Arch source package, and that one is optional.

| Family | Package | Install |
| --- | --- | --- |
| Linux, any distro | `berth-gui-<version>-linux-x86_64.AppImage` or `_aarch64.AppImage` | `chmod +x` it and run it |
| Debian, Ubuntu, Mint, Pop!_OS | `berth_<version>_amd64.deb` or `_arm64.deb` | `sudo apt install ./berth_*.deb` |
| Fedora, RHEL, Rocky, Alma, CentOS Stream | `berth-<version>-1.x86_64.rpm` or `.aarch64.rpm` | `sudo dnf install ./berth-*.rpm` |
| Arch, CachyOS, EndeavourOS, Manjaro | `PKGBUILD-bin` (prebuilt) or `PKGBUILD` (source) | `makepkg -si` |

The AppImage is self-contained and needs no package manager: download it from the release
page, `chmod +x`, and run it. It carries the window, CLI and `berthd` plus the license files.
The `packaging/arch` PKGBUILDs are AUR-ready; publish them to the `berth`/`berth-bin` AUR
repositories with `makepkg --printsrcinfo > .SRCINFO` after each release.

One command that picks the right one:

```sh
curl -fsSL https://raw.githubusercontent.com/gabriel-rivero/berth2/main/scripts/install.sh | sh
```

`berth_<version>_amd64.deb` (and `arm64.deb` on aarch64) is a real Debian package: `apt`
resolves it, records it, and `apt remove berth` takes it out. Same for the RPM and `dnf`.
The Arch path installs the prebuilt binaries under `/usr/local` — it needs no Rust
toolchain, which is why a fresh CachyOS machine can take it in one step.

## What gets installed

```
/usr/bin/berth                  the CLI, the client of the socket protocol
/usr/bin/berth-gui              the window
/usr/bin/berthd                 the surface host the window starts
/usr/share/applications/berth.desktop
/usr/share/icons/hicolor/scalable/apps/berth.svg
/usr/lib/systemd/user/berthd.service
/etc/xdg/autostart/berth.desktop
/usr/share/doc/berth/ or /usr/share/licenses/berth/   LICENSE, THIRD-PARTY-NOTICES.md, LICENSES/
```

`berth`, `berth-gui` and `berthd` are the whole product. The window starts `berthd`
detached on first launch and attaches to it, so terminals survive closing the window.
The packages install `/usr/lib/systemd/user/berthd.service` and the XDG autostart entry
`/etc/xdg/autostart/berth.desktop`; enable the daemon with
`systemctl --user enable --now berthd` or let the desktop launch `berth-gui` at login.
The same service entry is in `packaging/systemd/berthd.service` for custom installs
(copy to `~/.config/systemd/user/`); `packaging/launchd/dev.berth.berthd.plist`
(copy to `~/Library/LaunchAgents/` and `launchctl bootstrap gui/$(id -u) …`, editing
the binary path if needed), and `packaging/windows/berthd-task.xml`
(`schtasks /Create /TN BerthDaemon /XML packaging\windows\berthd-task.xml`, editing
the install path if needed) do the same on those platforms. The window serves the
automation socket and the CLI finds it through `BERTH_SOCKET_PATH`.

## Runtime dependencies

The binaries link only `libc`, `libgcc_s` and `libm`. Everything graphical is `dlopen`ed at
run time, so the packages declare it as a *recommendation*, not a hard dependency: a
headless box can run the CLI with nothing else.

| What it needs | Debian | Fedora/RHEL | Arch |
| --- | --- | --- | --- |
| core | `libc6`, `libgcc-s1` | `glibc`, `libgcc` | `glibc`, `gcc-libs` |
| X11 session | `libx11-6`, `libx11-xcb1`, `libxi6`, `libxcursor1` | `libX11`, `libX11-xcb`, `libXi`, `libXcursor` | `libx11`, `libxcb`, `libxi`, `libxcursor` |
| Wayland session | `libwayland-client0` | `libwayland-client` | `wayland` |
| keyboard | `libxkbcommon0`, `libxkbcommon-x11-0` | `libxkbcommon`, `libxkbcommon-x11` | `libxkbcommon`, `libxkbcommon-x11` |
| tray notifications | `libdbus-1-3` | `dbus-libs` | `dbus` |
| a monospace font | `fonts-dejavu-core` | `dejavu-sans-mono-fonts` | `ttf-dejavu` |
| emoji in the grid | `fonts-noto-color-emoji` | `google-noto-color-emoji-fonts` | `noto-fonts-emoji` |

If `berth-gui` exits instantly on a desktop, the usual cause is a missing `libxkbcommon-x11`
(X11) or `libwayland-client` (Wayland); the message on stderr names the library.

## Checking an install

```sh
dpkg -s berth        # Debian: status and the recommended X11/Wayland packages
rpm -qi berth        # Fedora: version, size, license
pacman -Qi berth-bin # Arch: version, depends, optdepends
berth help           # the CLI's command list, works with no instance running
```

`berth` is a client: agent and workspace commands talk to a running `berth-gui` over the
socket. When no window is running, `berth ls`, `read` and `send` fall back to `berthd`, so
terminals started by the daemon remain inspectable with the window closed. On a fresh
install with no daemon running, `berth ls` says it cannot connect; that is expected, not a
broken package.

## Uninstalling

```sh
sudo apt remove berth          # Debian family
sudo dnf remove berth          # Fedora family
sudo rm /usr/local/bin/{berth,berth-gui,berthd} ...   # Arch, or scripts/install.sh --uninstall
```

Nothing of yours lives in the package: sessions, layouts and logs stay in
`~/.local/share/berth` (or `BERTH_DATA_DIR`) and survive a reinstall.

## Installing without a package manager

The portable tarball is the same three binaries:

```sh
tar -xzf berth-gui-<version>-linux-x86_64.tar.gz -C ~/.local/bin
```

That is what `scripts/install.sh` does on an unknown distro, and what a container wants.

## Building the packages yourself

```sh
./packaging/debian/build-deb.sh 0.30.0 core/target/release dist
./packaging/rpm/build-rpm.sh    0.30.0 core/target/release dist
```

Both take prebuilt binaries and only need `dpkg-deb` / `rpmbuild` — no Rust build, no
network. CI runs both on every push for exactly that reason: a spec that only gets
exercised during a release is a spec that breaks during a release.

On Arch the two PKGBUILDs are `packaging/arch/PKGBUILD` (builds from the tag tarball, needs
`cargo` and about ten minutes) and `packaging/arch/PKGBUILD-bin` (installs the release
binaries, seconds). `packaging/arch/update-checksums.sh VERSION` rewrites the `sha256sums`
of both after a release is published.
