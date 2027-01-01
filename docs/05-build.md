# Berth — build

Two toolchains, two halves. The Rust core builds anywhere; the app needs macOS.

## Prerequisites (app)

| Need | Version | Notes |
| --- | --- | --- |
| macOS | 14+ | Apple Silicon; Metal required |
| Xcode | 16+ | optional: needed only to compile GhosttyKit (Swift 6 toolchain, Metal shader compiler) |
| Zig | 0.17.x | `vendor/ghostty/build.zig.zon` pins the minimum; `scripts/bootstrap.sh` checks |
| Rust | stable | the portable core; `make core-lib` builds the static library |
| git | any | submodule handling |

No Homebrew packages required. Nothing is installed system-wide except Zig.

With only the Command Line Tools installed, skip the engine build and download
the one CI built for the pinned submodule commit (see below). `swift test` needs
Xcode's XCTest, so on a CLT-only machine the tests run in CI.

## First run

With Xcode:

```sh
git submodule update --init --recursive   # or: make bootstrap
make bootstrap                            # builds GhosttyKit.xcframework (minutes)
make build                                # builds libberth_ffi.a, then swift build
make app                                  # assembles + ad-hoc signs build/Berth.app
open build/Berth.app
```

Without Xcode (Command Line Tools only):

```sh
git submodule update --init --recursive
make fetch-engine                         # downloads the CI-built GhosttyKit + resources
make build
make app
```

`make fetch-engine` looks up the `ghostty-engine-<submodule-sha>` artifact that
the `app` job uploads from every push to `main`, so it only works after CI has
built the engine once for the pinned commit. It is the same artifact built from
the same sources; `FORCE=1` replaces an existing engine.

`make bootstrap` runs, inside `vendor/ghostty`:

```sh
zig build -Doptimize=ReleaseFast -Dapp-runtime=none \
  -Demit-xcframework=true -Demit-macos-app=false \
  -Dxcframework-target=native install
```

which produces two things we consume:

- `vendor/ghostty/macos/GhosttyKit.xcframework` — static lib + `ghostty.h` + a clang module map, so Swift does `import GhosttyKit`.
- `vendor/ghostty/zig-out/share/ghostty/` — terminfo, shell integration, themes. Copied into `Berth.app/Contents/Resources/ghostty`.

Both are gitignored. `app/Package.swift` references the xcframework by path, so `swift build` fails until bootstrap has run.

`-Demit-macos-app=false` matters: Ghostty defaults `emit-xcframework` to also build its own `.app` through Xcode, which is slower and pins us to whatever Xcode version Ghostty's app currently compiles with. We only consume the library. `-Dxcframework-target=native` emits one architecture slice instead of a universal fat archive.

`-Dapp-runtime=none` is what selects Ghostty's GUI core library (the thing the Ghostty macOS app itself links) instead of the standalone desktop app. `-Demit-lib-vt` stays off: we are not building the renderer-less VT library.

## Everyday loop

```sh
make test-core   # cargo test --workspace — 61 tests, no window needed
make test        # swift tests — 17 tests (framing, layout, lock-order guards)
make run         # bundle + launch
```

The core is where the product logic lives and it is fully headless-testable, so run `make test-core` on every change. The app tests stay thin on purpose; anything visual goes on the smoke list below.

## Before you push

CI runs the `core` job on Linux, macOS and Windows. Some failures only appear on
the Windows runner, so run the local gate first:

```sh
make hooks      # once per clone: point git at .githooks
make preflight  # fmt, clippy, tests, and a Windows cross-check
```

`scripts/preflight.sh` runs the fmt, clippy and test steps and then compiles the
workspace for `x86_64-pc-windows-msvc` (through `cargo-xwin`), which catches
`cfg(windows)` breakage and Windows-only dependency drift. It does not cover the
bindings drift check or the Xvfb window smoke, and it cannot run the Windows
test binaries, so a test that asserts a POSIX fact at runtime still only fails
in CI; keep such assertions on file names or `cfg`-gated values rather than a
whole path. The pre-push hook runs the same script; `git push --no-verify`
skips it.

Running the tests from inside a Berth pane is not the same as CI: the pane
exports `BERTH_DATA_DIR` and friends, which change what `paths` resolves. The
script clears them.

## M0 smoke checklist (run on the Mac after every Ghostty bump)

- [ ] Window opens, cursor blinks, prompt appears (default shell)
- [ ] `vim` opens, arrows/Esc work, `:q` exits
- [ ] `ctrl-c` interrupts a `sleep 100`, `ctrl-r` searches history, `ctrl-a`/`ctrl-e` move the line
- [ ] `⌘K` clears (Ghostty binding wins over the menu), `⌘Q` still quits
- [ ] `htop` renders colors and boxes without tearing
- [ ] `seq 1 100000 | less` scrolls smoothly; no dropped frames while tailing a log
- [ ] Resize the window: no artifacts, no ghost cells, grid reflows
- [ ] Move between Retina and non-Retina displays: text stays crisp
- [ ] Paste with `⌘V`, copy with `⌘C` (selection mouse-drag)
- [ ] Wheel scrolls back through `seq 1 5000`; drag-select highlights and copies
- [ ] `htop` responds to clicks and wheel (terminal mouse reporting)
- [ ] On a Spanish layout, `´` then `a` types `á`; emoji picker inserts text
- [ ] Close the window: child process is gone (`pgrep -P` empty), no zombie
- [ ] Idle CPU < 1 %, RSS sane for one pane
- [ ] `berth ping`, `berth ls`, `berth agents` answer from a terminal in the app
- [ ] `berth new -- sh` opens a second workspace; `berth surface read_text` returns that screen

Until every line passes, M0 is not done.

## M1 restore checklist (run on the Mac)

The release criterion is: three workspaces, six panes, quit, relaunch, and land
exactly where you left off including each shell's cwd.

1. Launch the app and confirm the sidebar and one terminal appear.
2. Click the sidebar `+` twice to create workspaces 2 and 3. Rename them mentally
   (or move them) so they are distinguishable.
3. In the selected workspace press `⌘D` once and `⌘⇧D` once to make three panes.
   Switch to each workspace and do the same, ending with six panes total.
4. In every pane, `cd` to a unique directory and run `pwd`, for example:
   `cd /tmp/berth-w1-a && pwd`.
5. In one pane press `⌘T` and `cd` the new tab somewhere else. Leave a different
   tab active in another pane.
6. Select workspace 2, then quit with `⌘Q`.
7. Relaunch. Check:
   - [ ] the same three workspaces are in the sidebar, same order
   - [ ] the same window layout (three panes per workspace) is rebuilt
   - [ ] workspace 2 is selected, and the active tab in every pane is preserved
   - [ ] every shell starts in the cwd it had before quitting (`pwd`)
   - [ ] cwd survives a shell whose process had already exited
   - [ ] no visible startup hitch before the first prompt
8. Crash path: make a small change, wait one second, then `kill -9` the app.
   Relaunch and repeat the checks. A change made less than 500 ms before the
   kill may be missing; that is the documented debounce window.

Split divider positions are a known gap (docs/04 M5); do not fail the criterion
on those until weights are wired back.

## M2 protocol checkpoint (run on the Mac)

Start a release build, then from the repo root:

```sh
export PATH="$PWD/core/target/release:$PATH"   # or: make cli
berth ping
berth schema | head                             # generated from the Rust types
berth new --name m2-check
berth active                                    # active surface id
make acceptance                                 # builds the CLI, then runs the check
make m3                                         # three agents: blocked + dying
```

The script creates a workspace, splits twice, types into the deepest pane, reads the screen back, and runs two independent `events --since 0` clients. It fails unless both clients see identical NDJSON with strictly increasing `seq`. It cleans up the workspace on exit.

Auth check: in `local` mode (default), a mutating call without a token must fail:

```sh
printf '%s\n' '{"id":1,"method":"workspace.create","params":{"name":"nope"}}' \
  | nc -U "$HOME/Library/Application Support/Berth/berth.sock"
# → {"id":1,"ok":false,"error":{"code":"permission_denied",...}}
```

Read the token from `~/Library/Application Support/Berth/token` or use `$BERTH_TOKEN` inside a Berth terminal. Socket mode lives in `~/.config/berth/config.json` (`off`, `local`, `trusted`) and in Settings.

## M3 agent checkpoint (run on the Mac)

This one needs real provider CLIs on `PATH` for the resume half; the attention
half can be driven with plain commands.

```sh
make cli
export PATH="$PWD/core/target/release:$PATH"

# workspace A: a real agent (or `-- sleep 600` for a resume-able dummy)
berth new --name agent-a
berth run --name claude-a -- claude

# workspace B
berth new --name agent-b
berth run --name codex-b -- codex

# workspace C
berth new --name agent-c
berth run --name dummy-c -- sleep 600
```

Check:

- [ ] Each run creates a tab in that workspace and the sidebar shows its
      provider glyph plus `detected`/`idle` within ~1 second.
- [ ] Force attention on B and C so A stays quiet:
      `berth agent-set AGENT_ID --state blocked --detail "permission prompt"` and
      `berth agent-set AGENT_ID --state errored --detail "process exited"`.
- [ ] B and C move to the top of the sidebar and show orange/red dots.
- [ ] `⌘⇧U` jumps to the newest attention item, then to the next on repeat.
- [ ] `⌘I` lists unread attention; picking one selects its workspace/surface.
- [ ] Quit with `⌘Q`, relaunch. The three workspaces, layouts, tabs, cwd and
      agent badges return; the real agents resume, and `dummy-c` comes back as
      `sleep 600`.
- [ ] Kill a saved agent's provider command (or remove it from `PATH`) and
      relaunch: that row must show `errored · resume failed`, not a silent shell.

`berth run` registers the exact argv/cwd as the resume payload. A passively
detected agent has no launch payload until its first hook reports a session id;
that hook then builds one from the surface's cwd and the hook's `PATH`, so
typing `claude` into a shell also resumes. A snapshot saved before that first
session id has nothing to resume, and the row comes back `unknown · not resumed`.

## M4 hooks checkpoint (run on the Mac)

```sh
make cli
./core/target/release/berth hooks print claude    # inspect before writing
./core/target/release/berth hooks install         # claude + opencode + copilot + cmd + gemini + cursor + amp
```

`hooks install` embeds the absolute path of the binary you invoked, so run it
from the build you want hooks to call. It merges into
`~/.claude/settings.json`, `~/.gemini/settings.json` and `~/.cursor/hooks.json`
(other hooks are preserved), and writes `~/.config/opencode/plugins/berth.ts`,
`~/.copilot/hooks/berth.json`, `~/.commandcode/settings.json` and
`~/.config/amp/plugins/berth.ts`.

Check:

- [ ] `berth hooks install` is idempotent: running it twice leaves one hook
      entry per event.
- [ ] Launch `berth run -- claude`; asking Claude to run a tool shows
      `tool · <tool name>` in the sidebar, and a permission prompt shows
      `blocked` with the prompt text.
- [ ] Finishing a turn shows `idle · turn complete`; quitting Claude shows
      `done · session ended`.
- [ ] Quit Berth and relaunch: the agent resumes with
      `claude --resume <session-id>` (the session id came from the hook, not a
      fresh `claude`).
- [ ] Type `claude` directly in a shell, with no wrapper. The `SessionStart`
      hook records the session id, and a relaunch resumes that chat too.
- [ ] Start it with `--allow-dangerously-skip-permissions`; the relaunch keeps
      the flag. Set `restoreLaunchFlags` to `false` and the resumed command is
      `claude --resume <id>` alone.
- [ ] The relaunched session starts bypassed: `--permission-mode
      bypassPermissions` is on the process. Set `claudeBypassPermissions` to
      `false` and it is gone.
- [ ] Start Copilot CLI in a pane; after its first turn, its session id is
      recorded and a relaunch resumes with `copilot --resume <id>`.
- [ ] Start opencode directly in a pane with the plugin installed; session
      idle/error and permission events update the row, and its session id
      resumes the chat after a relaunch. Copilot is detected but has no hook
      yet, so it needs `berth agent-set <id> --session-ref <id>`.

If hooks do not fire, check `~/.claude/settings.json` and run the generated
command by hand with a sample payload:
`echo '{"hook_event_name":"Stop"}' | ./core/target/release/berth hook claude`.

## M4 skills checkpoint

```sh
./core/target/release/berth skills print all      # inspect before writing
./core/target/release/berth skills install all    # seven harnesses
```

Check:

- [ ] Seven files exist: `~/.claude/skills/berth-terminal-control/SKILL.md`,
      `~/.config/opencode/skills/...`, `~/.copilot/skills/...`,
      `~/.commandcode/skills/...`, `~/.gemini/skills/...`,
      `~/.cursor/skills/...` and `~/.config/agents/skills/...`.
- [ ] `berth skills install all` twice leaves the same seven files, unchanged.
- [ ] `~/.agents/skills` is untouched: the dotfiles allowlist still owns it.
- [ ] Start a new harness session in a pane and ask it what it can do with Berth;
      it should name the `berth-terminal-control` skill.
- [ ] A session that was already running does not see it until
      `berth restart <surface>`.
- [ ] In a pane, `berth run --name probe --no-focus --workspace
      "$BERTH_WORKSPACE_ID" -- claude` opens a tab in this workspace and the
      selected tab does not change.
- [ ] `berth new-tab` from a pane opens beside that pane, in that directory.

## Packaging Linux

Every portable archive contains `berth-gui`, the `berth` CLI and `berthd`, the host that
owns the terminals; the CLI is what `berth run`, `hooks install` and the socket scripts call.

- **Debian/Ubuntu:** the tagged CI Linux job builds `berth_<version>_amd64.deb` (and
  `_arm64.deb` on the aarch64 runner) with `packaging/debian/build-deb.sh`, installing
  the three binaries, the desktop entry and icon under `/usr`. The binary needs only
  `libc6` and `libgcc-s1`; X11 and Wayland libraries are opened at runtime.
- **Arch:** `packaging/arch/PKGBUILD` builds the three binaries from the tag and
  installs the same files; `PKGBUILD-bin` installs the prebuilt archives. The tree
  copies carry the previous release's digests; run
  `packaging/arch/update-checksums.sh <version>` once CI publishes the tag tarball
  and before submitting to the AUR.
- **AppImage:** the tagged CI Linux job also runs
  `packaging/appimage/build-appimage.sh VERSION` on x86_64 and aarch64, producing
  `berth-gui-<version>-linux-<arch>.AppImage` with `berth`, `berth-gui`, `berthd`,
  the desktop entry, icon and license files inside. It downloads the pinned
  AppImageKit 13 `appimagetool` when `APPIMAGETOOL` is not set; `mksquashfs`
  (the `squashfs-tools` package) is required.
- **Systemd and autostart:** the .deb, RPM and Arch source package install
  `packaging/systemd/berthd.service` as a user unit and
  `packaging/berth-autostart.desktop` under `/etc/xdg/autostart`.
- **Local check:** `packaging/debian/build-deb.sh VERSION` after building the
  Linux binaries, `packaging/appimage/build-appimage.sh VERSION`, or
  `makepkg -si` from `packaging/arch` on Arch.

## Packaging Android

The APK is the portable window compiled for `aarch64-linux-android` and loaded by a
`NativeActivity` shell (`android-activity`); it carries no Java code. The window hosts its
PTYs in-process because an APK cannot exec a sibling `berthd`, state lives under the
activity's internal files directory, and the default shell is `/system/bin/sh`. Fonts are
read from `/system/fonts` directly: `fontdb` ships no Android directory list. Clipboard
(`arboard`) and the wallpaper picker (`rfd`) have no Android backend and are compiled out.

Requirements: NDK r28c (the tested one; `openpty` needs API 23), SDK platform 34 and
build-tools 34 (`aapt`, `zipalign`, `apksigner`), and the Rust target
`aarch64-linux-android`:

```sh
rustup target add aarch64-linux-android
tc="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64"
(cd core && env CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$tc/bin/aarch64-linux-android26-clang" \
  CC_aarch64_linux_android="$tc/bin/aarch64-linux-android26-clang" \
  cargo build --release --target aarch64-linux-android -p berth-gui --lib)
./packaging/android/build-apk.sh 0.32.2 \
  core/target/aarch64-linux-android/release/libberth_gui.so dist
```

`build-apk.sh VERSION [SO_PATH] [OUT_DIR]` packages the `.so` into
`berth-gui-<version>-android-arm64.apk` and signs it with an ephemeral debug key unless
`ANDROID_KEYSTORE` (plus `ANDROID_KEY_ALIAS`, `ANDROID_KEYSTORE_PASS`, `ANDROID_KEY_PASS`)
is set. The manifest targets API 34 with minSdk 26, and `ANDROID_HOME` plus
`ANDROID_BUILD_TOOLS` / `ANDROID_JAR` locate the SDK tools.

The CI `android` job builds and packages on every push and attaches the APK to every tagged
release. Neither a device nor an emulator has exercised the runtime yet. The window maps one
finger to the pointer (tap and drag) and a two-finger drag to the scroll wheel; a hardware
keyboard feeds the terminal through the normal key path. The soft keyboard is requested
(`set_ime_allowed`), but `android-activity` 0.6 has no IME text channel for `NativeActivity`
(`text_input_state` is a no-op; GameActivity is the path with real text input).

## Packaging Windows

`core` builds `berth-gui.exe`, `berth.exe` and `berthd.exe` with no dependency beyond the MSVC
runtime. Two artifacts exist:

- **Portable ZIP** (`berth-gui-<version>-windows-x86_64.zip`): the three executables,
  run from anywhere. This is the copy that works without an admin account or a
  UAC prompt.
- **MSI** (`berth-<version>-windows-x86_64.msi`): built from
  `packaging/windows/berth.wxs` with WiX 3.14, which the `windows-latest` runner
  image installs. It is per user (`InstallScope="perUser"`), so it needs no
  elevation: the binaries go to `%LOCALAPPDATA%\Programs\Berth`, a Start Menu
  entry points at the window, and the install adds that folder to the user
  `PATH` so `berth` works from any shell. The icon is read from
  `berth-gui.exe` so the installer and the executable cannot disagree.

Build it locally (from the repo root, after
`cargo build --release -p berth-gui -p berth-cli -p berth-headless`):

```powershell
$wix = "C:\Program Files (x86)\WiX Toolset v3.14\bin"
& "$wix\candle.exe" -nologo -arch x64 -ext WixUIExtension `
  "-dVersion=0.22.0" "-dSourceDir=core\target\release" `
  -o dist\berth.wixobj packaging\windows\berth.wxs
& "$wix\light.exe" -nologo -ext WixUIExtension -cultures:en-us `
  -o dist\berth-0.22.0-windows-x86_64.msi dist\berth.wixobj
```

The MSI is **not signed**. Windows SmartScreen warns on first run.
Notifications use the WinRT toast API when the Start Menu shortcut is installed
with the `dev.berth.gui` AppUserModelID (the MSI sets it), and fall back to the
tray balloon for a portable copy. The MSI also adds `berth-gui.exe` to the
current user's `Run` key for autostart. `packaging/winget/GabrielRivero.Berth.yaml`
is the winget singleton manifest; run `scripts/update-winget.sh VERSION` after
the release MSI exists. The declaration of who installs Berth is in
[docs/09-known-gaps.md](09-known-gaps.md).

## Signing and notarizing the macOS app

`make gui-app` produces an ad-hoc signed bundle, which is enough locally but
trips Gatekeeper when another Mac downloads it. Notarizing needs a paid Apple
Developer account:

1. Install a **Developer ID Application** certificate in the login keychain
   (Xcode: Settings, Accounts, Manage Certificates).
2. Store the notary credentials once:

   ```sh
   xcrun notarytool store-credentials berth-notary \
     --apple-id <apple-id> --team-id <team-id> --password <app-specific-password>
   ```

3. Sign and notarize:

   ```sh
   DEVELOPER_ID="Developer ID Application: Name (TEAMID)" \
   NOTARY_PROFILE=berth-notary make gui-notarize
   ```

The script signs the nested `berth-gui`, `berth` and `berthd` binaries and the bundle with
the hardened runtime and a timestamp, submits a zip with `notarytool --wait`,
staples the ticket, and checks the result with `spctl`. Without the certificate
it stops before changing anything. Tagged CI runs the same script when
`DEVELOPER_ID` and the `NOTARY_*` repository secrets are set, and otherwise
publishes the ad-hoc bundle with a warning. After the release assets exist, run
`scripts/update-homebrew.sh VERSION` to refresh `packaging/homebrew/berth.rb`
with the published zip's digest.

Auto-update uses Sparkle 2.11.2. `scripts/fetch-sparkle.sh` downloads and
checks that pinned release into the untracked `vendor/sparkle/`; with
`SPARKLE_PUBLIC_KEY` set, `scripts/bundle-gui.sh` embeds `Sparkle.framework`,
adds `SUFeedURL`/`SUPublicEDKey` to Info.plist, and `scripts/appcast.sh`
signs the zip with `SPARKLE_PRIVATE_KEY` into `build/appcast.xml`. Tagged CI
runs all three when those two repository secrets are present, and warns while
continuing without auto-update when either is missing.

## M4 crash and restore checkpoint (run on the Mac)

```sh
make cli
pkill -x Berth          # start from a clean instance
open build/Berth.app    # or the installed app
```

1. **Clean quit reaps PTYs.** Note the app pid (`pid=$(pgrep -x Berth)`), open
   three tabs, then quit with ⌘Q. `pgrep -P "$pid"` must be empty afterwards,
   and `ps -axo stat,pid,ppid,command | awk '$1 ~ /^Z/'` must not show Berth
   children.
2. **Crash restore loses at most 500 ms.** Create a workspace and split once,
   wait one second, then `kill -9 "$(pgrep -x Berth)"`. Relaunch: the workspace,
   split, tabs and cwd are back. Scrollback is intentionally not restored.
3. **Corrupt session falls back to the journal.** After the crash above, run
   `printf 'not json\n' > "$HOME/Library/Application Support/Berth/session.json"`
   and relaunch. The journal's newest snapshot must restore the layout instead
   of bootstrapping an empty session.
4. **Corrupt journal line is ignored.** Append a garbage line to
   `journal.ndjson` and relaunch; the app must still open and save over it.
5. **Restore rejects an inconsistent snapshot.** `cargo test -p berth-core
   store::tests` covers missing panes, duplicate surfaces and dangling agents;
   a rejected snapshot must leave the live state untouched and fall back.

## Known gaps

These are the gaps that remain on the macOS path; the ordering and ownership are in
[docs/04-roadmap.md](04-roadmap.md), and the consolidated inventory is
[docs/09-known-gaps.md](09-known-gaps.md). Closed since this list was written: token-file
auth with a peer-uid check, the group management UI (portable window), the Instruments
trace against the §9 budgets, the portable window's search, rename/reorder, graphics
and accessibility tree, multiple windows, pane zoom, and geometric arrow-key focus in
both shells.

1. **Headless app-test mode.** The acceptance script needs the GUI app running;
   there is no windowless app loop for CI.
2. **Journal semantics.** `journal.ndjson` stores whole snapshots (newest wins)
   rather than replayable structural events, because events cannot recreate
   PTYs. A crash loses at most the last 500 ms debounce window.
3. **Agent mute and multi-agent rows.** Banners are suppressed for the focused
   workspace, and `muteProviders` silences providers, but there is no Settings row
   and a workspace row shows one primary agent when several share it.
4. **AppKit parity.** Search with toggles across panes, prompt gutter, paste history,
   profiles/commands and layout pickers, output rules, session logging, scrollback
   restore, file drops, an OS-wide quick hotkey, tab tear-off and overflow exist only in
   the portable window; the Swift shell's find bar is Ghostty's, focused-surface only.
5. **A second launch raises the first window on Windows only.** The running
   instance is found by its hidden window class and asked to come forward; on
   Linux and macOS the second launch still exits with `endpoint busy` and points
   at `--socket`.

Done since the scaffold: key routing, IME and dead keys, mouse (wheel
scrollback, drag selection, terminal mouse reporting, right/middle buttons),
core bridge over UniFFI, clipboard with paste confirmation, OSC reporting
(title, cwd, progress, bell, notifications, URLs), split tree with draggable
dividers, sidebar with live metadata and drag reorder, per-pane tab stacks,
command palette, editable shortcuts, session restore with cwd and active tab,
live per-surface font reload, and diagnostics (breadcrumbs, stall watchdog,
surface geometry).

## Diagnostics

Two files under `~/Library/Logs/Berth/` answer "why did it hang or die":

- `berth.log` — rolling breadcrumbs: reconcile and dispatch durations, layout
  rebuilds, ignored divider resizes, detection passes, and one `surface:` line
  per geometry change. Capped at 2 MiB with one rotation.
- `crash.log` — uncaught exceptions and main-thread stalls, each with the 40
  breadcrumbs before it.

`docs/config.md` has the details, including the unified-logging predicate.

## Upgrading Ghostty

```sh
cd vendor/ghostty && git fetch --tags && git checkout v1.4.x
cd ../.. && make engine-clean && make bootstrap
```

Then run the M0 smoke checklist. Cost budget: one day per bump, all C access confined to `GhosttyHost.swift` / `GhosttySurfaceView.swift` / `BerthCoreHost.swift`. If a bump breaks the adapter twice in a row, invoke the kill criterion in docs/04-roadmap.md.

## Rust core

```sh
cd core
cargo test --workspace        # core + transport + server tests, no window needed
cargo run -p berth-cli -- ls  # needs a running Berth
```

After changing anything in `core/crates/berth-ffi`, regenerate the committed
bindings with `make bindings`; CI fails if they drift.

`berth-core` is pure logic; its only impure surface is the `SurfaceOps` trait,
implemented by the shell.

## Portable core (Linux and Windows)

The non-UI half is supported on all three platforms and tested in a CI matrix:

| Piece | What it does | Linux | macOS | Windows |
| --- | --- | --- | --- | --- |
| `berth-core` | model, agent state machine, protocol, persistence schema | ✓ | ✓ | ✓ |
| `berth-transport` | NDJSON framing; Unix socket vs named pipe | ✓ | ✓ | ✓ |
| `berth-server` | auth, subscriptions, replay, backpressure; hosts the core | ✓ | ✓ | ✓ |
| `berth-headless` | PTY + VT screen shell, no window | ✓ | ✓ | ✓ |
| `berth-gui` | portable window: winit + softbuffer + cosmic-text | ✓ | ✓ | ✓ |
| `berth` CLI | `ls/send/read/events/run/hooks` client | ✓ | ✓ | ✓ |
| Swift/AppKit shell | Ghostty-rendered workspace UI | — | ✓ | — |

```sh
cd core
cargo test --workspace                    # works under cmd, PowerShell and bash
cargo build --release -p berth-cli        # target/release/berth(.exe)
```

Path rules (implemented in `berth-core::paths`, overridable by env):

| | Linux/BSD | Windows |
| --- | --- | --- |
| data | `$XDG_DATA_HOME/berth` or `~/.local/share/berth` | `%APPDATA%\Berth` |
| socket | `$XDG_RUNTIME_DIR/berth/berth.sock` | `\\.\pipe\berth-<user>` |
| token | `<data>/token` | `<data>\token` |
| override | `BERTH_SOCKET_PATH`, `BERTH_TOKEN_FILE`, `BERTH_DATA_DIR` | same |

A Linux/Windows shell embeds `berth-server` (or speaks the protocol itself) and
implements `SurfaceOps`; the CLI and hooks work unchanged. `berth-headless` is
the first such shell: it owns real PTYs and a VT screen but paints nothing. Run
it alone, or use it for the protocol acceptance check without a display:

```sh
cargo build -p berth-headless -p berth-cli
BERTH_DATA_DIR=/tmp/berth-spike BERTH_SOCKET_PATH=/tmp/berth-spike/berth.sock \
  ./target/debug/berth-headless --mode trusted
# another shell, same BERTH_SOCKET_PATH:
./target/debug/berth new --name spike && ./target/debug/berth ls
```

See [docs/07-headless-shell.md](07-headless-shell.md) for the design, the
renderer decision and the remaining GUI work. `berth-gui` is the first visible
window; run `cargo run -p berth-gui` on a desktop, or see
[docs/08-minimal-window.md](08-minimal-window.md) for the Xvfb smoke. The Swift
app still runs its Swift transport (`app/Sources/Berth/SocketServer.swift`) and
will move to `berth-server` through UniFFI on a Mac, where the change can be
built and smoke-tested.

Hooks are platform-aware: `berth hooks install claude` writes POSIX redirection
on Linux/macOS and `>NUL` on Windows, resolving `berth` to an absolute path in
both cases.

## Troubleshooting

| Symptom | Cause |
| --- | --- |
| `artifact path does not exist: GhosttyKit.xcframework` | run `make bootstrap`, or `make fetch-engine` on a machine without Xcode |
| `ghostty_init` returns non-zero | resources not bundled; check `Berth.app/Contents/Resources/ghostty`, or set `GHOSTTY_RESOURCES_DIR` |
| blank window, no prompt | surface never created — check `createSurface` logs, view size 0 at first layout |
| app freezes seconds after launch, busy cursor | `crash.log` has `STALL main thread blocked`; a host callback waited on the main thread while the core held its state lock. Never block in a `HostOps` callback (see `pidInfo`, `notify`) |
| terminal draws at half size in the corner of the pane, clicks land at double | `layer.contentsScale` disagrees with the window's backing scale; `syncSize` must set it (Ghostty draws cells with the content scale but sizes its drawable from the layer) |
| app crashes on quit | a surface freed after its layer; free surfaces before `ghostty_app_free` |
| `Library not loaded: /Users/.../libberth_ffi.dylib` | the core was linked as a dylib; `Package.swift` must name `libberth_ffi.a` by path (CI checks the bundle with `otool -L`) |
| `zig: error: no module named ...` | wrong Zig version; `make bootstrap` prints the required one |
