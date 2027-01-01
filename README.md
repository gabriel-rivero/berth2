# Berth

![Berth portable window](docs/berth-window.png)

A terminal workspace for running coding agents side by side — a Rust core and one portable
window on Linux, macOS, Windows and Android (arm64), with a typed agent lifecycle and a
push-based protocol.

Status: 0.33.0. Per-release detail lives in [CHANGELOG.md](CHANGELOG.md); the document map is
[docs/README.md](docs/README.md).

**What it does today.** Put terminals side by side in workspaces, run an agent CLI in each, and
the window tells you which one is working, which is blocked, which errored and which is done —
including an agent it has never heard of, because a program that emits OSC 7501 announces
itself. `berth wait` blocks until an agent reaches a state, `berth report` types a child's
result into the pane that started it, and `berth inbox` keeps the ones that need you. Sessions
of Claude Code, Copilot, opencode and Command Code are found on disk and resumed in a new tab,
in their own directory, with their own launch flags.

**The window.** `berth-gui` is one Rust window (winit + softbuffer + cosmic-text, no GPU) on all
four platforms (Android is a sideload APK): a selectable VT engine (`vt100` builtin or
Alacritty), ligatures, real system fonts with emoji, scrollback with regex search,
selection and copy mode, per-pane tabs and a
workspace sidebar with groups, agent rows and progress, the command palette, the attention
panel, settings, and per-workspace cost and token meters. Terminals live in `berthd`, a
detached host that keeps them across a window restart: the window starts it, attaches over its
own socket, and adopts the live surface after a relaunch or an update
([docs/16-durability.md](docs/16-durability.md)). On Windows it is an installed
application — native `HMENU` menu bar, WinRT Action Center toasts with a balloon fallback,
taskbar progress and jump list, per-user MSI with the CLI on PATH and autostart, and a winget
manifest. Linux releases ship an AppImage, a Debian package, an RPM and Arch PKGBUILDs, with a
systemd user unit and XDG autostart entry; Android ships a sideload APK
(`berth-gui-*-android-arm64.apk`).

**macOS.** The shipped macOS app is the portable window (`berth-gui`) as `BerthGui.app`:
notarized with a Developer ID when the release secrets are set, Sparkle auto-updates, and a
Homebrew cask. The AppKit shell is built by CI for maintenance coverage but is no longer the
distributed app; it went into maintenance at 0.30.0. [docs/14-swift-shell-parked.md](docs/14-swift-shell-parked.md)
has the decision, the deletion gate and what the parked tree is still worth.

## Install

```sh
# macOS
brew install --cask berth
# Linux, any distribution (download the .AppImage from the release page and run it)
# Debian / Ubuntu
sudo apt install ./berth_<version>_amd64.deb
# Fedora / RHEL / Rocky / Alma
sudo dnf install ./berth-<version>-1.x86_64.rpm
# Arch / CachyOS / EndeavourOS, prebuilt (no compiler)
cd packaging/arch && cp PKGBUILD-bin PKGBUILD && makepkg -si
# Windows: download berth-<version>-windows-x86_64.msi from the release page
# anything else, or to let the script choose
curl -fsSL https://raw.githubusercontent.com/gabriel-rivero/berth2/main/scripts/install.sh | sh
```

Every package is in [latest release](https://github.com/gabriel-rivero/berth2/releases); the
dependencies per family, the uninstall commands and the tarball path are in
[docs/15-install.md](docs/15-install.md). Both binaries link only glibc, libgcc and libm — the
graphical stack is `dlopen`ed, so the CLI runs on a headless box. See
[docs/07-headless-shell.md](docs/07-headless-shell.md) for the portable shell and
[docs/08-minimal-window.md](docs/08-minimal-window.md) for the window.

```sh
make test-core    # rust core + transport + server, any platform (Linux/macOS/Windows)
make bootstrap    # macOS + Xcode: build pinned GhosttyKit
make fetch-engine # macOS, Command Line Tools only: download the CI-built GhosttyKit
make run          # macOS: bundle + launch
```

The Rust half — `berth-core`, `berth-transport`, `berth-server`, `berth-client`, `berth-headless`, `berth-gui`
and the `berth` CLI — builds and tests on Linux, macOS and Windows, all at 0.33.0.
`berth-headless` is the portable PTY/protocol shell and `berth-gui` is the window above; both
shells speak the same protocol, so a client written against the socket does not care which one
is on screen. Parity and remaining gaps are tracked in
[docs/09-known-gaps.md](docs/09-known-gaps.md).

## The idea in one paragraph

cmux proved the shape (sidebar of workspaces next to a split grid of terminals) but models agents as free-form status strings that integrations push and heuristics guess. Berth keeps the shape and changes the foundation: an agent is a **typed object** with a lifecycle, a resume payload, and an attention level; every change is an **ordered event** on a subscribable socket, so editors, dashboards and hooks never poll. Terminals stay plain terminals — nothing is required to run a normal shell or a normal agent CLI.

## Documents

| Doc | What it covers |
| --- | --- |
| [docs/00-cmux-teardown.md](docs/00-cmux-teardown.md) | What cmux is, its features, socket API, integrations, and where it is weak |
| [docs/01-vision.md](docs/01-vision.md) | User, principles, non-goals, differentiators, definition of done |
| [docs/02-architecture.md](docs/02-architecture.md) | Process model, layers, Ghostty integration, Rust core, repo layout, ADRs, budgets |
| [docs/03-protocol.md](docs/03-protocol.md) | Socket transport, auth, methods, events, agent schema and state machine |
| [docs/04-roadmap.md](docs/04-roadmap.md) | M0–M5 milestones with acceptance criteria, post-v1, kill criteria |
| [docs/05-build.md](docs/05-build.md) | Toolchain, bootstrap, smoke checklist, known gaps, Ghostty upgrades |
| [docs/06-0.9.md](docs/06-0.9.md) | 0.9 scope: focus ownership fix, Instruments trace, filed-bug queue |
| [docs/07-headless-shell.md](docs/07-headless-shell.md) | Linux/Windows shell spike: portable PTY host, VT readback, protocol acceptance |
| [docs/08-minimal-window.md](docs/08-minimal-window.md) | Portable window: real text, scrollback, selection, clipboard, dividers, tabs, sidebar |
| [docs/09-known-gaps.md](docs/09-known-gaps.md) | Audited inventory: portable GUI, headless shell, core/server/CLI, macOS gaps, non-goals |
| [docs/10-graphics.md](docs/10-graphics.md) | Terminal graphics design: side-channel parser, image store, protocol order |
| [docs/11-competitive-gaps.md](docs/11-competitive-gaps.md) | Feature matrix against cmux, Ghostty, iTerm2, WezTerm, kitty, Warp, with sources |
| [docs/12-windows-default-terminal.md](docs/12-windows-default-terminal.md) | Windows 11 default-terminal handoff: contract, design, effort |
| [docs/13-herdr-teardown.md](docs/13-herdr-teardown.md) | Herdr: what it is, the side-by-side, and the behaviours worth taking |
| [docs/14-swift-shell-parked.md](docs/14-swift-shell-parked.md) | Why the AppKit shell is in maintenance, and the gate before it is deleted |
| [docs/15-install.md](docs/15-install.md) | Installing on Debian, Fedora/RHEL and Arch: packages, dependencies, service entries, uninstall |
| [docs/README.md](docs/README.md) | The document map, if you do not know which one to open |
| [docs/16-durability.md](docs/16-durability.md) | Live process durability: `berthd` owns PTYs, the portable window attaches, the attach wire and slices |
| [docs/17-release.md](docs/17-release.md) | Release runbook: bump, tag, signing secrets, published assets, post-release package updates |
| [docs/18-decisions.md](docs/18-decisions.md) | Index of settled decisions and where each is recorded |
| [docs/config.md](docs/config.md) | `config.json`, font/display scale, sidebar density, socket and env vars, logs |
| [docs/cli.md](docs/cli.md) | `berth` CLI reference: every command, generated usage and environment |
| [CHANGELOG.md](CHANGELOG.md) | Release notes for every version |

## Repo layout

```
app/            Swift 6 + AppKit shell, hosts GhosttyKit (Package.swift + Sources/Berth)
core/           cargo workspace: berth-core (portable domain) · berth-transport (sockets/pipes) · berth-server (NDJSON server) · berth-client (typed Rust client) · berth-headless (PTY/VT shell) · berth-gui (portable window) · berth-cli (`berth`)
vendor/ghostty  git submodule, pinned to v1.4.0
scripts/        bootstrap.sh (engine) · fetch-engine.sh (CI-built engine) · bundle.sh (.app)
docs/           00 teardown · 01 vision · 02 architecture · 03 protocol · 04 roadmap · 05 build · 07 headless shell · 08 minimal window · 09 known gaps · 10 graphics · 11 competitive gaps · 12 windows default terminal · 13 herdr teardown · 14 swift parked · 15 install · 16 durability · config
```


## Route chosen (and why)

- **Shell: Swift 6 + AppKit, hosting vendored GhosttyKit.** `ghostty_surface_new` makes Ghostty own the PTY *and* the renderer; there is no external-PTY mode. libghostty-vt 1.0 has no renderer at all. Any route that isn't "host Ghostty's app library" means writing Metal text rendering from scratch — the most expensive and least differentiating part of this product.
- **Domain core: Rust (`berth-core`), UniFFI'd into the app.** Model, agent state machine, attention policy, protocol codec, persistence, provider adapters — all portable, all headless-testable, zero UI I/O.
- **Protocol: NDJSON JSON-RPC over a unix socket, bidirectional with subscriptions.** The durable contract; the future Linux/Windows shell and every integration target it.
- **Rejected:** all-Rust GPU UI now (Rune is pre-release, no PRs, cannot embed a native Metal terminal view); Tauri (text quality, input latency); Go (no mature native GPU UI).
- **License: MIT.** No GPL surface inherited from cmux.

## Non-goals for v1

Browser panes, SSH, iOS, cloud VMs, teams, plugins, TUI. Windows and Linux builds are no
longer a non-goal: the portable window is the third shell and ships archives for both.

## Licensing

Berth is MIT ([LICENSE](LICENSE)). The release binaries statically link Rust crates that are
Apache-2.0, BSD, ISC, Zlib, MPL-2.0 and Unicode-3.0, and bundle the Ghostty engine, so a
redistributor needs more than `LICENSE`:

- [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md) — every dependency and the license it is
  used under, generated from `core/Cargo.lock` by `make notices`.
- [LICENSES/](LICENSES/) — the verbatim text of each license family in use.
- `deny.toml` — the allow list CI enforces; a GPL/AGPL-only dependency fails the build.
- [TRADEMARK.md](TRADEMARK.md) — project naming and third-party marks; Berth is not affiliated
  with Ghostty or the platforms and agents it works with.

Contributions are MIT in, MIT out; see [CONTRIBUTING.md](CONTRIBUTING.md).
