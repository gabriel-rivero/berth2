Name:           berth
Version:        @VERSION@
Release:        1%{?dist}
Summary:        Terminal workspace for running coding agents side by side

License:        MIT
URL:            https://github.com/gabriel-rivero/berth2
Source0:        berth-gui-%{version}-linux-%{_arch}.tar.gz

# The binaries link only glibc, libgcc and libm; the window loads the rest at
# run time, so the graphical stack is a weak dependency: a headless box can
# still use the CLI, and a desktop already has these.
Requires:       glibc
Requires:       libgcc
Recommends:     dbus-libs
Recommends:     libX11
Recommends:     libX11-xcb
Recommends:     libXi
Recommends:     libXcursor
Recommends:     libxkbcommon
Recommends:     libxkbcommon-x11
Recommends:     libwayland-client
Recommends:     fontconfig
Recommends:     dejavu-sans-mono-fonts

%define debug_package %{nil}
%define __os_install_post %{nil}

%description
Berth is a terminal workspace for running coding agents side by side. It keeps a
typed agent lifecycle, a workspace and tab layout and session restore, and
exposes a local socket protocol for scripts and hooks. `berth` is the CLI,
`berth-gui` the window, and `berthd` the host that owns the terminals; all three
speak the same protocol.

%prep
%setup -q -c

%build

%install
install -Dm755 berth %{buildroot}%{_bindir}/berth
install -Dm755 berth-gui %{buildroot}%{_bindir}/berth-gui
install -Dm755 berthd %{buildroot}%{_bindir}/berthd
install -Dm644 %{_sourcedir}/berth.desktop \
  %{buildroot}%{_datadir}/applications/berth.desktop
install -Dm644 %{_sourcedir}/berth.svg \
  %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/berth.svg
install -Dm644 %{_sourcedir}/berthd.service \
  %{buildroot}%{_prefix}/lib/systemd/user/berthd.service
install -Dm644 %{_sourcedir}/berth-autostart.desktop \
  %{buildroot}%{_sysconfdir}/xdg/autostart/berth.desktop
install -Dm644 %{_sourcedir}/berth.1 %{buildroot}%{_mandir}/man1/berth.1
install -Dm644 %{_sourcedir}/berth.bash \
  %{buildroot}%{_datadir}/bash-completion/completions/berth
install -Dm644 %{_sourcedir}/_berth \
  %{buildroot}%{_datadir}/zsh/site-functions/_berth
install -Dm644 %{_sourcedir}/berth.fish \
  %{buildroot}%{_datadir}/fish/vendor_completions.d/berth.fish
install -Dm644 %{_sourcedir}/LICENSE \
  %{buildroot}%{_licensedir}/%{name}/LICENSE
install -Dm644 %{_sourcedir}/THIRD-PARTY-NOTICES.md \
  %{buildroot}%{_docdir}/%{name}/THIRD-PARTY-NOTICES.md
install -d %{buildroot}%{_docdir}/%{name}/LICENSES
install -m644 %{_sourcedir}/LICENSES/* \
  %{buildroot}%{_docdir}/%{name}/LICENSES/
install -Dm644 %{_sourcedir}/README.md \
  %{buildroot}%{_docdir}/%{name}/README.md

%files
%{_bindir}/berth
%{_bindir}/berth-gui
%{_bindir}/berthd
%{_datadir}/applications/berth.desktop
%{_datadir}/icons/hicolor/scalable/apps/berth.svg
%{_prefix}/lib/systemd/user/berthd.service
%{_sysconfdir}/xdg/autostart/berth.desktop
%{_mandir}/man1/berth.1
%{_datadir}/bash-completion/completions/berth
%{_datadir}/zsh/site-functions/_berth
%{_datadir}/fish/vendor_completions.d/berth.fish
%{_licensedir}/%{name}/LICENSE
%{_docdir}/%{name}/README.md
%{_docdir}/%{name}/THIRD-PARTY-NOTICES.md
%{_docdir}/%{name}/LICENSES/*

%changelog
* Sun Dec 13 2026 Gabriel Rivero <gabriel.rivero.sa@gmail.com> - @VERSION@-1
- Package the 0.30.0 portable window and CLI for Fedora and RHEL.
