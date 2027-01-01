# Changelog

## 1.0.0 — 2027-01-01

### Features

- **Frozen v1 protocol and typed client.** The socket contract is v1 with a protocol
  changelog and semver rule, regenerated `docs/schema/berth.schema.json`, `system.hello`
  client identity and strict protocol negotiation, per-client identity in `system.clients`,
  an append-only NDJSON audit trail with `0600` permissions, per-connection token-bucket
  rate limits, a 32-connection cap, endpoint ownership locks and a peer-user check. The
  new `berth-client` crate gives typed access to hello, capabilities, clients, workspace,
  agent, notification and snapshot calls plus the event stream.
- **macOS distribution.** `berth-gui` ships as `BerthGui.app` with hardened-runtime
  Developer ID signing, notarytool submission and stapling when the release secrets are
  set, Sparkle 2.11.2 auto-updates with a signed appcast, and a Homebrew cask. The parked
  AppKit shell is still built in CI but is no longer the distributed app.
- **Linux distribution.** Releases publish an AppImage beside the .deb, RPM and Arch
  PKGBUILDs for x86_64 and aarch64; the packages install the systemd user unit and XDG
  autostart entry; the arch checksum sync covers both PKGBUILDs.
- **Windows distribution.** The per-user MSI carries the license files, registers the
  Start Menu shortcut's AppUserModelID, adds autostart and removes the licenses directory
  on uninstall; notifications use WinRT Action Center toasts with a tray-balloon
  fallback; the winget singleton manifest and updater script are in the tree.
- **Platform coverage.** The quick terminal honors work-area insets on Windows and macOS;
  file drops read the system cursor on Windows, macOS and Linux/X11; Alacritty and WezTerm
  report row-wrap flags; Windows and macOS CI render a window frame artifact; mixed-scale
  quick-terminal placement has unit tests.
- **Documentation and licensing.** Generated CLI reference, man page and bash/zsh/fish
  completions; `config.json` docs coverage test and 0.x migration note; in-app Licenses
  panel; release runbook; decision index; SPDX header policy; trademark note; README
  product image; refreshed known-gaps and competitive-gap audits. Every artifact carries
  `LICENSE`, `THIRD-PARTY-NOTICES.md` and `LICENSES/`, and the release publishes
  `SHA256SUMS`.

### Changed

- Release version bumps now update the explicit version pins on internal path
  dependencies and both Arch PKGBUILDs, and the preflight/CI gates check the third-party
  notices and CLI docs for drift.
- The quick terminal placement, macOS/Linux drop positioning and window smoke steps use
  the same logical-display conversion and work-area helper across platforms.

### Fixed

- Updated `zbus` and `zvariant` to patched releases for the 2026 RustSec advisories.
- Hardened the audit file permissions and bounded untrusted identity and method fields.
- Kept rejected protocol hellos out of `system.clients` and surfaced a pre-greeting
  refusal in the CLI.

## 0.33.0 — 2026-12-23

### Features

- **Android arm64 build.** `berth-gui` builds as a `cdylib` for
  `aarch64-linux-android` and loads into a `NativeActivity` shell
  (`android-activity`, no Java code). CI builds and packages it on every push
  and publishes `berth-gui-<version>-android-arm64.apk` beside the desktop
  archives, signed with a debug key for sideloading. Touch taps drive the
  pointer, a two-finger drag scrolls, state lives under the activity's files
  directory, and the window hosts its PTYs in-process because an APK cannot
  exec `berthd`. Build and packaging are verified locally; no device or
  emulator has exercised the runtime yet. Clipboard and the wallpaper picker
  are compiled out until Android backends exist, and soft-keyboard typing is
  not yet reliable on `NativeActivity`.

## 0.32.2 — 2026-12-16

### Fixed

- **The portable window opens on macOS again.** The menu-bar attention item was
  wired to a zero-argument `berthStatusAction:` handler, so loading the menu
  target aborted the app at launch. The handler now takes the button AppKit
  sends, and a test loads the class so a mismatched selector fails the suite.

## 0.32.1 — 2026-12-16

### Changed

- **Accessibility chain on zbus 5.** `accesskit` 0.25 and `accesskit_winit` 0.34
  move `accesskit_unix` to atspi 0.29, zbus 5.19 and zbus_xml 5.2. The bundled
  `quick-xml` 0.30 is gone, so `deny.toml` drops its two advisory exceptions and
  every advisory now fails the license gate. No behaviour change: the portable
  window publishes the same tree.

## 0.32.0 — 2026-12-14

### Features

- **0.18 close-out: durable daemons, provider depth and the remaining polish.**
  `berthd` now verifies its protocol in a `hello` handshake, exits cleanly on
  SIGTERM/SIGINT/SIGHUP and the `shutdown` verb, saves last screens to
  `last-screens.json` when launched with `--save-screens` (only with
  `scrollbackRestore` on), and serves `take_last_screen` once per surface. The
  window replaces a stale-protocol daemon, and after a hard crash respawns each
  live surface as a fresh shell (never the agent command) with the cached last
  screen behind a divider once. `berth` falls back to `berthd` for
  `ping`/`ls`/`read`/`send`/`close-surface` with no window open. Service entries
  ship for systemd, launchd and Windows Task Scheduler.
- **Gemini CLI, Cursor CLI and Amp get hooks, skills and pinned resume/bypass
  flags.** `berth hooks install|print` writes `~/.gemini/settings.json`,
  `~/.cursor/hooks.json` and `~/.config/amp/plugins/berth.ts`; `berth skills
  install|print` targets `~/.gemini/skills`, `~/.cursor/skills` and
  `~/.config/agents/skills`. Provider detection now covers every CLI in
  `berth run --bypass`, with verified resume commands.
- **Notification depth.** macOS gets a dock badge and menu-bar attention item,
  Windows tray balloons and Linux `notify-send --wait` banners route clicks to
  their workspace/pane/surface, `notificationSound` has a Settings row, and the
  attention panel groups by workspace with `g`.
- **Accessibility and contrast.** The active panel is published in the AccessKit
  tree (dialog, query, rows, selection), and `highContrast` switches the palette
  with a Settings row.
- **The remaining follow-ups.** Palette rows are cached per query and capped at
  500. Search indexes every tab and keeps buffers live; copy mode refreshes its
  buffer; paste history is per-window and promotes single-line picks; prompt
  marks are remapped through reflow; output rules match across wrapped logical
  lines and support `replace` capture-group rewrites; layouts save every tab and
  the active tab; quick hotkeys are checked against in-app bindings and log a
  pure-Wayland fallback; a config-dir `AGENTS.md` explains Berth's files.
  `t7`/`workspace/t7` text is clickable to open a Peek overlay, and a viewed
  `done` agent collapses to `idle`.

### Fixes

- **Dropped `cmd` paths with `%` or `"` are refused** rather than typed wrong,
  matching the existing rule for control characters.
- **The Windows build compiles the banner-click route.** `raise_window_for` is
  available on every platform (the tray balloon now routes clicks too), and the
  daemon/test Windows-only unused-variable warnings are gone.
- **Review hardening before the 0.32.0 tag.** Restored layouts select the saved
  active tab, PowerShell drops are always single-quoted, `t7`-like addresses no
  longer swallow URLs/paths, High contrast and Notification sound toggle on
  Enter, crash recovery clears the dead agent id and retains saved screens until
  a spawn succeeds, daemon replacement and recovery retry with truthful logs,
  `last-screens.json` is created 0600, and the CLI daemon fallback has a timeout
  and rejects `--hold` flags it cannot honour.


## 0.31.2 — 2026-12-14

### Fixes

- **The Windows daemon lock compiles clean.** The non-Unix lock file sets
  `truncate(false)` explicitly, so clippy's `suspicious_open_options` passes.

## 0.31.1 — 2026-12-14

### Fixes

- **The Windows clippy job passes.** `daemon_socket_path` ended its Windows arm
  with a `return` that `-D warnings` rejected, which turned the 0.31.0 tag's core
  matrix red even though its artifacts published. The path is unchanged.

## 0.31.0 — 2026-12-14

### Features

- **Live process durability.** The portable window no longer owns its PTYs.
  `berthd` is a detached host that keeps every terminal, its parser and its
  screen, and the window attaches over `berthd.sock`: a snapshot taken under
  the reader's lock, then a reliable byte stream. Quit, relaunch or update the
  window and an agent keeps running in the same process; the restored
  workspace adopts the live surface instead of respawning it, and resizing
  reattaches at the new width so the daemon's own reflow is what the window
  paints. Scrollback pages and foreground-pid lookups come from the daemon. A
  daemon crash is still a loss, and the macOS AppKit shell keeps owning its
  PTYs in one process. `berthd` ships beside `berth-gui` in every portable
  archive, the MSI, the .deb, the .rpm and the PKGBUILD; when it is missing the
  window falls back to the in-process host.

### Fixes

- **A reattach no longer doubles terminal output.** The daemon mints a
  subscription id per attach, drops it on detach or when its connection ends,
  and only its owner can stop it, so a resize or a resync streams one copy of
  each chunk. A connection also counts responses against the 4 MiB cap.

## 0.30.1 — 2026-12-13

### Fixes

- **Paste works from Wayland apps.** The window now reads and writes the
  compositor's clipboard through the data-control protocol on a Wayland session
  (arboard's `wayland-data-control` feature) instead of only the X11 selection.
  Text copied in a Wayland browser did not reach an X11 client, so paste failed
  with "the clipboard contents were not available". The backend is chosen when
  the clipboard opens: the compositor's when `WAYLAND_DISPLAY` is set and it
  offers a data-control protocol, the X11 selection otherwise.

## 0.30.0 — 2026-12-11

### Features

- **A workspace's cost and tokens sit in the status line.** `agent.usage_summary`
  sums what every agent in a workspace (or all of them) has reported, the
  portable window prints `$1.20 · 13k tok` beside the working chip, and
  `berth usage [--workspace] [--json]` answers the same question from a pane.
  Agents that have reported nothing are counted but shown as unreported, so a
  zero never reads as "spent nothing".
- **Three more agent CLIs are recognised.** Gemini CLI (`gemini`), Cursor CLI
  (`cursor-agent`, never the `cursor` editor) and Amp (`amp`) join the provider
  table with their own sidebar glyphs, so a pane running one is typed instead of
  sitting as a generic shell. No resume command or bypass flag is guessed: a
  wrong spelling would restore the wrong conversation, so both stay empty until
  the provider's own flags are pinned, and `berth run --bypass` refuses them
  rather than starting a sibling that would stall.
- **Saved layouts survive a quit and can be edited by hand.** `layout.save`
  writes `layouts.json` in the data directory, the window reloads it before the
  palette or `layout.open` reads it, and a corrupt file is reported and left on
  disk instead of being overwritten. A layout now captures each pane's
  environment as well as its cwd and argv, and reopening one normalises its
  weights, so a hand-made tree no longer jumps on the first resize.
- **The attention panel filters by level.** `f` cycles all / needs you / errors,
  shown in the panel title and its hint, so a burst of banners can be read by the
  ones that need an answer.
- **Agent banners have a Settings row.** The new **Agent banners** row mutes
  every provider through `agent.mute` without a relaunch, and unmuting restores
  them; a per-provider list still works in `config.json`.
- **The accessibility tree covers the sidebar and tabs.** Workspace rows are a
  `List` with each row's name and agent state, each tab of the focused pane is a
  `Tab` node with its selected state, and the tree republishes when either
  changes instead of only when the grid does.
- **The harness skill teaches `berth wait` and reporting back.**
  `berth-terminal-control` now blocks on `berth wait` instead of telling an agent
  to poll `berth read` on a timer, and covers `berth report` and `berth inbox` so
  a child can tell its parent where it got to.

### Tests

- **The protocol acceptance runs with no window.** `scripts/m2-acceptance.sh`
  starts `berth-headless` on a private socket when no app answers, so CI proves
  create, type, read and the two-client event replay without a display.
- **A benchmark with fixed workloads.** `scripts/bench.sh` opens N panes, runs an
  idle, spinner or agent workload and samples the process once a second, printing
  CPU and RSS so the 161 MB / ~0 % budget has a repeatable runner. It uses only
  bash builtins and `ps`/PowerShell, because under MSYS a bare `sort` or `awk`
  resolves to the Windows binaries.

### Docs

- **The journal decision is written down.** `docs/03-protocol.md` states that the
  crash journal keeps whole snapshots rather than replayable events, because a
  PTY cannot be reconstructed from structural events, and describes where layouts
  are stored.

## 0.29.0 — 2026-12-10

### Features

- **The agent inbox keeps what happened, not only what is happening.** The core
  records each agent's registration, lifecycle transitions, notifications and their
  acknowledgements, usage reports and reports to a parent in an inbox that the
  session snapshot carries, so the history survives a relaunch. `agent.inbox`
  returns it newest first (filtered by workspace or agent, 1000 kept), `berth inbox`
  prints it, and the portable window opens it with `Cmd+Shift+E` (`Ctrl+Alt+E`),
  jumping to the row's workspace and pane. The AppKit shell has no panel yet.

## 0.28.8 — 2026-12-09

### Features

- **The sidebar names each workspace's chord while the modifier is held.** On the
  portable window, holding `⌘` (`Ctrl` on Linux and Windows) paints each
  workspace's number on its row, and on the collapsed rail's tiles, so a row that
  floated up under attention can still be found by its chord. The number is the
  workspace's place in the core's list for that window, not its row position, so
  it travels with the workspace when pinned and attention rows reorder the list.

### Fixes

- **`⌘1…9` no longer reaches into another window.** The chord resolved against
  the session-wide workspace list, so a multi-window session could select a
  workspace whose row this window does not show. It now uses the same per-window
  list the sidebar paints, which is also what the numbers name.

## 0.28.7 — 2026-12-09

### Fixes

- **The notification click channel stays out of the Linux and Windows builds.**
  `NotificationActivated`, `Notice.route` and the route encoding exist only for
  macOS, so they are now compiled for it alone instead of tripping clippy's
  dead-code check on the other two targets.

## 0.28.6 — 2026-12-09

### Added

- **Clicking an agent banner takes the window to that agent.** On macOS the
  portable window posts a notification carrying the workspace, surface and agent
  ids; a click raises the window, selects that workspace, focuses the pane and
  acknowledges both the notification and the agent's attention, so the sidebar
  ring clears. macOS only for now; Windows keeps its balloon-to-focus and Linux
  still has no click channel. It needs a signed bundle: macOS refuses a
  notification identity to an ad-hoc build, so an unsigned or unbundled window
  keeps the `osascript` banner. Sign with `CODESIGN_IDENTITY="Apple Development:
  …" ./scripts/bundle-gui.sh`; a banner for the workspace already on screen is
  suppressed, matching the AppKit shell.

### Changed

- **The portable bundle's executable is the window itself.** `CFBundleExecutable`
  used to be a launcher script that `exec`ed `berth-gui`, so the running process
  had no bundle identity and macOS refused its notifications outright. The window
  now sets its own `Berth-Portable` data directory and ignores Finder's `-psn_`
  argument, which is what the script was for.

### Fixes

- **Each sidebar toggle points the way it acts.** The expanded sidebar's toggle
  draws `panel-left-close` and the collapsed rail draws `panel-left-open`, so the
  chevron shows what the click will do instead of one plain panel glyph in both
  states. A test pins each chevron's column so the two icons cannot drift into
  each other.

## 0.28.5 — 2026-12-09

### Changed

- **The chrome draws Lucide icons, and the settings button no longer overpowers the
  sidebar.** The three hand-plotted header glyphs, the tab close cross and the group
  button's `+`/`G` pair are replaced by Lucide 1.89.0's `plus`, `x`, `sliders-horizontal`,
  `panel-left`, `panel-left-close` and `folder-plus`, rasterized from vendored path data as
  antialiased strokes (ISC, `LICENSES/lucide.txt`); there is no SVG dependency, and a
  stroke never drops below 1.2 px so a nine-pixel button still reads. The settings button
  was sized from the whole sidebar header, so its glyph drew 25 px beside a 15 px collapse
  toggle and stayed that size on a Retina display; it now takes the header buttons' side
  and scales with the window. Every header icon is drawn at half its button instead of two
  fifths.

## 0.28.4 — 2026-12-08

### Fixes

- **The terminal font keeps its physical size when the window moves between
  displays.** The portable window's automatic scale cancelled itself out: the
  rule multiplied by `2 / backing` and then by `backing`, so it always produced
  `2 × points`, a fixed pixel count rather than a point size. A setting that read
  correctly on a 1× monitor (≈109 ppi) became half that size on a Retina panel
  (≈254 ppi), which is why every screen needed its own `fontSize`. Points now
  convert at the display's DPI (`points × 96/72 × scale`), the rule Ghostty
  uses, so one `fontSize` keeps nearly the same physical size on a 1× monitor, a
  Retina panel and a Windows display at another scaling percentage. `fontScale`
  now multiplies that automatic size: `0` is still automatic and `1.0` matches
  it. After upgrading, set `fontSize` once, because the old value renders smaller
  on a 1× display.

## 0.28.3 — 2026-12-08

### Fixes

- **Powerline separators no longer leave a one-pixel gap at the base.** The 0.28.2
  fix made every `U+E0B0–E0BF` separator fill its cell, but the font's flat base
  edge stays antialiased after scaling: the boundary column carries only partial
  coverage (~50% for `U+E0B0`, less for its mirrors), so compositing it over the
  next cell's background left a faint stripe between the arrow and the coloured
  segment beside it, the horizontal gap on both sides of a powerline status line.
  That base column is now made opaque, so it takes the segment's own colour and the
  two merge. Only edges that span the cell height are hardened, so outlined
  separators (`U+E0B1`, `U+E0B9`) keep their drawn weight.
- **The Linux CI test no longer reports the wrong cause.** On the Ubuntu image the
  default monospace resolves to the bitmap Unifont, which draws an ordinary
  character (`X`, 21px) wider than its 17px cell. The wide-glyph bleed test put a
  literal `X` in the cell after the checked one, so that glyph's own overflow was
  counted as the powerline separator bleeding, failing the Linux job since 0.27.1.
  The test now leaves both neighbouring cells blank and first confirms the glyph
  under test actually painted, so it still catches real bleed without blaming the
  wrong glyph.

## 0.28.2 — 2026-12-07

### Fixes

- **Powerline status-line segments join with no gap.** Only the first five
  separator glyphs (`U+E0B0–E0B4`) were fitted to fill their cell; the matching
  rounded and connected caps (`U+E0B5–E0BF`) fell through to the icon path, which
  never enlarges a glyph, so Meslo's 9px caps sat in a 10px cell and left a
  one-pixel background column between each cap and the solid segment beside it.
  The whole `U+E0B0–E0BF` separator block is now fitted to the cell, so the
  horizontal gaps between segments are gone.

## 0.28.1 — 2026-12-07

### Fixes

- **The window no longer restores off-screen, so a launch always shows a
  window.** Windows reports a minimized window's position as `-32000,-32000`,
  and the geometry save wrote that straight into `session.json`; minimizing Berth
  and quitting then made every later launch create the window at `-32000,-32000`,
  where it was never visible — the app appeared not to start. Geometry is no
  longer saved while the window is minimized, and a restore now keeps saved
  bounds only when they overlap an attached monitor, falling back to a default
  placement otherwise (which also recovers a session saved against a display
  that has since been unplugged).

## 0.28.0 — 2026-12-07

### Fixes

- **Every glyph on the grid shares one baseline, so fallback faces no longer
  drift a pixel up or down.** cosmic-text centres a standalone shape using *that
  glyph's* own ascent and descent, so an emoji, a CJK character or a symbol
  drawn from a fallback face landed on a different pixel row than the text
  beside it — the intermittent one-pixel misalignment on both Windows and macOS.
  The renderer now measures one baseline from the primary text face and draws
  every cell and shaped run against it, which leaves ordinary text where it was
  and pulls the fallback glyphs onto the same line.
- **The Windows executable carries the real app icon.** `make icon` let
  ImageMagick rasterise the SVG directly for `packaging/berth.ico`, and
  ImageMagick's built-in SVG reader does not understand the gradient defs, so
  every frame came out flat black while the PNG (drawn by `rsvg-convert`) was
  correct. The `.ico` sizes are now rendered by `rsvg-convert` and only assembled
  by ImageMagick, so Explorer, the taskbar, the title bar and the tray show the
  gold chevron and mint cursor the rest of the app uses.

## 0.27.1 — 2026-12-06

### Fixes

- **Nerd Font and box-drawing glyphs render in the right place and size on
  Windows.** The 0.27.0 icon fallback named `CaskaydiaCove`/`JetBrainsMono`
  Nerd Fonts in a fixed list, so a machine running any other Nerd Font build
  (`MesloLG… Nerd Font` here) matched nothing and fell through to Segoe MDL2 /
  Segoe UI Symbol, which drew wrong or missing icons. The fallback is now
  discovered from the installed faces: any family tagged `Nerd Font` is used,
  monospace variants first. Powerline separators and Private Use Area icons are
  fitted to the cell so they cannot overlap the neighbouring character.
- **Box-drawing characters tile seamlessly.** Font box-drawing glyphs can be
  wider or taller than the cell (a face drew `─` 34px wide in a 29px cell) and
  their corners sit off the cell centre, so connectors left gaps and junctions
  were misaligned. `U+2500–U+257F` is now drawn analytically as vector rules that
  exactly span each cell, so horizontal runs, vertical runs and corners join with
  no seam — matching what the fallback fonts could not guarantee.

## 0.27.0 — 2026-12-06

### Features

- **A flatter, quieter window chrome and a two-state sidebar.** The portable
  window drops its bright accent focus boxes: panes, tabs and workspace rows no
  longer draw a blue outline. The shell, titlebar and sidebar share one
  `#0c0d10` plane, the active tab and the terminal canvas share `#141519` so
  the tab merges into the grid, and the active workspace is a rounded `#22242a`
  pill with a small status dot instead of a thick left bar. Tabs carry a compact
  `>_ title ×` with a `+` button after the last one, and a Windows shell title
  that was a full executable path now reads as its stem (`pwsh`).
- **The sidebar collapses to an icon rail instead of hiding.** The collapse
  toggle moved to the sidebar's top row beside a `Search or run` pill. Clicking
  it shrinks the column to a ~50px rail that keeps the expand toggle, the
  new-workspace `+` and one coloured dot per workspace, so the sidebar is always
  one click from reopening rather than disappearing.

### Fixes

- **Nerd Font and box-drawing glyphs no longer overlap their neighbours on
  Windows.** The grid now tries `CaskaydiaCove`/`JetBrainsMono` Nerd Fonts, then
  `Cascadia Code`, `Consolas`, `Segoe UI Symbol` and `Segoe UI Emoji` for icon
  glyphs. Private Use Area icons that a fallback face draws wider than the cell
  are scaled down and centred on the cell, and Powerline separators are fitted
  to the exact cell, so powerline segments and box-drawing connectors tile
  without bleeding into adjacent text.

## 0.26.2 — 2026-12-07

### Features

- **PowerShell 7 is the default shell on Windows.** A pane with no configured
  `shell` used to run `%ComSpec%` (cmd.exe), the default `portable-pty` hard-wires;
  it now runs `pwsh` when PowerShell 7 is installed and falls back to cmd.exe
  where it is not. pwsh is probed on `PATH` first, so the Microsoft Store/MSIX
  app-execution alias is found as well as the classic
  `%ProgramFiles%\PowerShell\7` install, which the settings row previously missed
  on a Store-only machine. The resolved program is used for new panes only; the
  `shell` key in `config.json` is left empty, so the settings row still reads
  `default` and a save does not pin the resolved path.

## 0.26.1 — 2026-12-07

### Fixes

- **A stale `shell` no longer stops the window opening.** `config.json` outlives
  the tools it names, so a machine that once had Git Bash, MSYS2 or Cygwin keeps
  the old path after it is uninstalled. The portable window then failed to spawn
  its first pane, treated that as fatal and exited before any window was created:
  double-clicking the installed app did nothing. A configured shell that no
  longer resolves (a path that is gone, or a bare name missing from `PATH`
  through `PATHEXT`) is now reported once and ignored, so new panes run the
  platform default. A first-workspace spawn that the OS refuses also leaves the
  window up instead of exiting, so a failure is visible rather than looking like
  the app never started.

## 0.26.0 — 2026-12-06

### Features

- **Any program can report agent status.** OSC 7501 lets a shell script or a
  CLI Berth has never heard of say `working`, `blocked`, `done`, `error` or
  `idle`; the portable window maps it onto the existing typed states
  (`working → thinking`, `blocked → waiting_input`, and so on) and registers an
  unknown surface as a `custom` agent, so it appears in the sidebar with no
  hook. A report that skips a legal transition is routed through `idle` rather
  than loosening the state machine, and a surface that reports is left out of
  passive detection for ten seconds so the two sources do not fight. One
  `printf '\e]7501;state=blocked:app=demo\e\\'` is enough to try it.
- **`berth wait` blocks until an agent reaches a state.** It subscribes to the
  event stream and exits 0 with the matching event, or exits 2 on `--timeout`,
  so a shell can tell "not yet" from "failed". `--until done,errored` narrows
  the states and `--children all` waits on everything the agent started.
- **An agent can report back to the agent that started it.** `AgentSurface`
  gains a `parent` link, set by `berth run` from the caller's `BERTH_AGENT_ID`
  (or `--parent`), and `berth report MESSAGE` types `[child] message` plus
  Enter into the parent's pane. Newlines are collapsed so a report cannot
  submit a draft that was already there. The new `agent.report` event is what
  `berth wait` ends on.
- **`berth send` waits for your draft.** A send to a surface you are typing in
  is held until it has been quiet for `sendHoldMs` (default two seconds) or its
  hard deadline passes, instead of interleaving with a half-written prompt.
  `--hold MS` and `--no-hold` override it per call.
- **OSC 7577 program-resume reports are carried, unverified.** The body is kept
  on the surface's meta for the shell; the mac-and-token verification the
  published spec requires is not implemented yet.
- **A settings cog and a sidebar toggle in the footer.** The portable window
  pins both to the bottom of the sidebar as vector icons that scale with the
  window; the cog opens Settings and the toggle hides the sidebar. Both mirror
  the existing `cmd+,` and Toggle Sidebar actions.
- **Tabs have shape.** The active tab is a rounded pill with the accent
  underline hugging its bottom edge, an inactive tab under the pointer gets a
  tint, neighbours are divided by a hairline, and the close cross dims unless
  it matters. Hit rectangles are unchanged.

### Tests

- The state machine proves `idle` bridges every state an OSC report can name,
  so the GUI's retry path is not a hopeful fallback.
- Router tests cover the parent link, the unknown-parent refusal, the report
  landing in the parent's pane and newline collapsing; the CLI drives a real
  `berth wait` to completion and against a timeout.

## 0.25.1 — 2026-12-03

### Fixes

- **The bypass test passes on the Windows runner.** `berth run` resolves the
  program through `PATHEXT`, so `true` becomes `true.EXE` there; the test
  compared the whole path and failed only on Windows. It compares the file stem
  now.

### Tests

- **A local gate runs the CI `core` job before a push.** `make preflight` (and
  the `pre-push` hook, installed once with `make hooks`) runs fmt, clippy and the
  tests, then cross-compiles the workspace for `x86_64-pc-windows-msvc` through
  `cargo-xwin`, so `cfg(windows)` breakage surfaces without the round trip. The
  script also clears the `BERTH_*` variables a Berth pane exports, which
  otherwise change what the `paths` tests resolve.

## 0.25.0 — 2026-12-03

### Features

- **`berth run --bypass` starts a sibling with permission checks off.** A
  delegated tab exists to finish a task without someone watching, and without the
  flag it stalls on the first permission prompt. `--bypass` appends the
  provider's own bypass flag from the provider table
  (`--dangerously-skip-permissions` for Claude Code, `--yolo` for Command Code,
  `--auto` for opencode, `--allow-all` for Copilot,
  `--dangerously-bypass-approvals-and-sandbox` for Codex), so one command works
  for every harness. The flag goes into the saved launch command and survives a
  restore; a provider Berth has no flag for is refused instead of starting a
  sibling that would stall. The `berth-terminal-control` skill now passes it in
  its delegation example.

### Fixes

- **Hook install no longer breaks a symlinked settings file.** A dotfiles setup
  that keeps `~/.commandcode/settings.json` (or any harness settings file) in a
  synced folder and links it into place had the link replaced by a regular file
  on every install, silently stopping the sync. Berth now writes through to the
  link's target, so the synced copy receives the hooks.

## 0.24.1 — 2026-12-03

### Features

- **The status bar says how many harnesses are working.** A chip reads
  `2 working · 1 needs you` for the workspace the window shows, counted from the
  same agent states the sidebar uses: `thinking` and `tool` are working, so a
  harness running its own sub-agents counts for as long as they run. Nothing
  working and nothing waiting means no chip. `berth working` answers the same
  question from a pane, with `--workspace W` to narrow it and `--json` for
  scripting.

## 0.24.0 — 2026-12-03

### Features

- **Harnesses learn what Berth can do.** `berth skills install` writes a
  `berth-terminal-control` skill into Claude Code, opencode, Copilot and Command
  Code at user scope, so an agent in a pane can find the CLI that creates panes,
  hands work to a sibling tab and reads a surface back. `berth skills print`
  shows the document without writing, and the Settings panel gains a "Reinstall
  agent skills" row beside the hooks one. The skill tells an agent to prefer a
  sibling interactive tab it can watch over a sub-agent the user cannot steer.
- **Delegating no longer takes the view.** `berth run` gains `--no-focus`,
  `--workspace W` and `--pane P`, so an agent can start a sibling in its own
  workspace without becoming the visible tab. `berth new-tab` opened from inside
  a pane now targets that pane and that directory.

### Fixes

- An unfocused spawn stays unfocused. `surface.create`, `surface.split` and
  `surface.duplicate` with `focus: false` no longer switch the pane's visible tab
  or the workspace's active surface; only a focused spawn does.

## 0.23.2 — 2026-12-02

### Features

- **The portable window has the Sessions menu too.** `Sessions` sits between
  Window and Help on every platform: the painted bar on Linux and the native
  bars on macOS and Windows. It lists the newest Claude Code, Copilot, opencode
  and Command Code sessions found on disk, newest first, and opens the chosen
  one in a new tab in its own directory with the harness's resume command typed
  into the shell. The list is re-read when the menu opens (Linux) or when the
  window regains focus (native bars). The two database-backed harnesses read
  their SQLite stores through the `sqlite3` CLI, the same requirement as the
  `sessions` shell function, and are skipped where it is not installed.

## 0.23.1 — 2026-12-02

### Features

- **The macOS shell resumes a past agent session from the menu bar.** A new
  Sessions menu lists the newest Claude Code, Copilot, opencode and Command Code
  sessions it finds on disk, newest first, with each session's age, harness,
  directory and title. Picking one opens a tab in that session's directory and
  types the harness's own resume command, so PATH and shell aliases apply and
  the tab stays open after the agent exits. The list is rebuilt every time the
  menu opens; sessions whose directory no longer exists are skipped. This is the
  app's half of the `sessions` shell function, and it reads the same stores
  (JSONL transcripts and the two SQLite databases) natively.

## 0.23.0 — 2026-11-30

### Features

- **`terminalBackend: "wezterm"` is a real engine.** The portable window's
  selectable VT engine gained WezTerm's terminal model (`wezterm-term`),
  alongside the existing `builtin` and `alacritty` backends. It brings WezTerm's
  own grid, scrollback and reflow, and answers the child's queries (`CSI 6n`
  cursor reports, device attributes, window-size requests) through the PTY the
  same way the Alacritty adapter routes its events. The adapter reads cells
  through `Screen::with_phys_lines`, so a full-grid snapshot stays
  allocation-free, and it maps a column inside a wide glyph to the glyph and its
  trailing half the way the renderer expects. `ghostty` is still config-only.
  The dependency is WezTerm pinned by revision, since upstream is not published
  to crates.io.

## 0.22.1 — 2026-11-30

### Performance

- **A styled TUI updates without the reader stalling behind full-grid snapshots.**
  The PTY reader's extended-style overlay diffed the whole grid around a flush,
  and `GridSnapshot::from_engine` went through `cell()`, which allocates a
  `String` for every cell — roughly ten thousand allocations per snapshot on a
  200×50 pane. SGR-dense output (Textual, most full-screen TUIs) flushes at every
  style run, so a busy program paid that twice and held the screen lock the paint
  pass needs. Each engine now has an allocation-free `fingerprint`, and a
  recording flush reuses the previous flush's snapshot as its "before" instead of
  taking two. Input and output in a TUI like `pr-reviewer ui` land sooner.
- **A burst of PTY reads paints one coalesced frame.** Every read woke the window
  and requested a repaint, so continuous output repainted at paint-throughput
  rate, and each repaint copied the grid again. A wake that arrives within 8 ms
  of the last presented frame is now deferred to the next frame edge, so
  repaints stay bounded by the display cadence and no longer compete with the
  reader for the grid lock.
- **A paint with no output rules no longer builds a `String` per row.** The
  per-row text used to be assembled for the rule matcher regardless of whether
  any rule was configured; it is skipped when the rule set is empty.

## 0.22.0 — 2026-11-28

### Features

- **The portable window is a Windows application, not a window that happens to
  run there.** Five system surfaces that winit does not expose are wired
  directly to Win32:
  - A **native menu bar** (`SetMenu` on the window, Alt-accelerators, chords in
    the accelerator column) replaces the painted one on Windows. The menu is
    built from the same table macOS uses, and a window subclass turns
    `WM_COMMAND` back into the entry, so both bars run the same commands.
  - **Desktop notifications** through a tray icon. `Shell_NotifyIcon` with
    `NIF_INFO` is the one path an unpackaged app can use; Windows 10 and later
    render it as a toast and keep it in the Action Center. Every banner now
    comes from the core's `SurfaceOps::notify_os`, so an agent that needs input
    reaches the desktop on all three platforms, not only on macOS and Linux.
  - A **tray icon** with Show, Quick Terminal, New Window and Quit, which also
    survives an Explorer restart.
  - **Taskbar progress and an attention badge** from OSC 9;4 and the
    unacknowledged-notification count, plus a **taskbar flash** when one arrives
    while the window is behind another. The badge is a generated circle (red for
    an error, amber for a wait) with the count capped at `9+`.
  - A **jump list** on the taskbar button: New Window and Quick Terminal, each
    running the CLI so the request reaches the instance that is already running
    instead of starting a second one that would exit on the busy endpoint.
  - The **drop point** is read from the system cursor when the drop event
    arrives, so a file released over a second pane is typed into that pane
    instead of the last one the pointer reported.
- **The bell is a system call.** `MessageBeep` replaces a PowerShell process
  per bell.
- **A second launch raises the running window.** It finds the running instance by
  the class of its hidden tray window and posts an activate message, which the
  owner turns into the same Show command the tray menu runs. Raising a window from
  a process that does not own the foreground needs the foreground thread's input
  queue, so the first instance attaches to it for the call.
- **A Windows MSI installer** (`packaging/windows/berth.wxs`, built by CI on
  every Windows run and attached to tagged releases): per-user, no elevation,
  installs to `%LOCALAPPDATA%\Programs\Berth` with a Start Menu entry, an
  Add/Remove Programs listing, the MIT license and `berth` on the user PATH.

### Fixes

- **A notification body can no longer split a surrogate pair.** The fixed
  256-unit field truncated by UTF-16 unit, so an emoji on the boundary became a
  replacement glyph; truncation now stops at a whole character.
- **The attention list acknowledges everything at once.** `Ctrl+A` in the panel
  acknowledges every unacknowledged notification, which also clears the taskbar
  badge; before, a burst of ten agent notifications took ten `Enter` presses.

## 0.21.4 — 2026-11-26

### Tests

- **The tab and workspace chord swap is pinned.** Ghostty's `Cmd+T` opens a new
  tab; in Berth's model that is a workspace with its own split tree, while
  `Cmd+T` was bound to the tab-in-pane command, so splitting afterwards halved
  the same pane. Rebinding `newWorkspace` to `cmd+t` and `newTab` to
  `cmd+shift+t` restores the familiar behaviour, and a test now covers the
  override both ways so the two chords cannot silently resolve to each other
  (the shortcut table is searched in order, so a duplicate lets the first
  action win without a word). No default changes: the swap is a `config.json`
  preference, so it needs no new build to take effect.

## 0.21.3 — 2026-11-26

### Fixes

- **The sidebar header no longer clips its label.** The header was a fixed 30
  physical pixels while the row height scaled, so on a Retina display (35px of
  chrome text) the first workspace row painted over the bottom of "WORKSPACES".
  The header is now a logical height multiplied by the window scale, and the
  label is centred in it.
- **The header buttons scale with it.** The `+` and `+G` buttons were a fixed
  28px box, so a 2× display left the icon the same size in a box twice as tall.
  Both buttons are now sized from the scaled header, and the `+` is drawn as a
  vector so it grows with them instead of staying at the chrome font's size.

## 0.21.2 — 2026-11-26

### Fixes

- **A window's sidebar and palette show only its own workspaces.** Both were built
  from the whole session, so with two windows open each listed the other's
  workspaces; picking one moved content the user could not see from where they
  clicked. Each window now resolves its own scope, and a group row is drawn only
  when this window has a workspace in it. A workspace with no `window_id` stays
  visible in every window, so it cannot become unreachable.
- **Painting and hit-testing build the same sidebar.** They were five independent
  call sites, so a scoped paint would have left clicks landing on rows that were
  not drawn. Both now go through one builder.

## 0.21.1 — 2026-11-26

### Features

- **Command timing.** The reader times each command between the `C` and `D` prompt marks
  its shell emits, because no documented dialect carries a duration on `D`
  (`133;D;[status]` is the whole of it in FinalTerm, iTerm2, kitty and VS Code). Jumping
  to a prompt with `previousPrompt`/`nextPrompt` or clicking its gutter tick shows the
  timing in the status line (`1.5s · ok`, `4m12s · failed`) for a few seconds; a failed
  command with no `C` to time still reads as `exit N`.
- **A shell that does report a duration is honoured.** If a `D` does carry a second
  number, it is taken as milliseconds and used instead of the measured gap.
- **Recent-choice ranking for launches.** The core records which profile or command was
  opened last, so `berth profiles` and the portable palette list them in that order. Both
  read the one ranking the core keeps, so they cannot disagree about what "recent" means;
  the AppKit shell pushes its profiles to the same core but has no picker yet.

### Fixes

- **The Windows icon is visible.** The portable window sets its icon at runtime and the
  executable carries the icon resource, so Explorer, the taskbar and the title bar no
  longer show a blank default. `packaging/berth.ico` and `packaging/berth-icon.png` are
  generated from `packaging/berth.svg`; `make icon` reproduces both.

## 0.21.0 — 2026-11-25

### Features

- **Menu shortcuts and parity.** The macOS menu bar now shows each item's chord beside
  its label — pulled from the same shortcut table the window runs — and the menus cover
  the commands people expect: File (new window, new workspace, close tab, close
  workspace, palette), Edit (copy, paste, find, paste history, copy mode), Terminal
  (new tab, splits, tab/pane cycling, zoom, broadcast, quick terminal), View (sidebar,
  directional focus, zoom, attention) and Window (next window, minimize, full screen,
  close window), plus a Help menu for the docs and the issue tracker.

### Fixes

- **Quick terminal stays open.** Opening the dropdown no longer gets dragged back to the
  selected window by the follow-the-selection pass, and hiding it hands the active slot
  back to the window the user was in instead of leaving the app pointed at a hidden
  window. A quick window created from the CLI or the palette is revealed too, not just
  one opened by the hotkey or the menu.

## 0.20.0 — 2026-11-25

### Features

- **Wallpaper.** `wallpaper` sets an image drawn behind the terminal, and
  `wallpaperFollowDesktop` uses the desktop's own wallpaper instead — read through
  `NSWorkspace`, so it tracks whatever the system is set to. `wallpaperOpacity`
  controls how strongly it shows through, as a fraction like Ghostty's
  `background-image-opacity`; the default when a source is named is `0.3`. The
  picture is composited *over* the theme background rather than replacing it, so the
  palette stays the dominant term and text keeps its contrast, and a cell that sets
  its own background still paints it. PNG and JPEG decode, and a source larger than
  6000px is downscaled once at load. Settings gains **Wallpaper** (off / desktop /
  configured path), **Wallpaper strength** and **Wallpaper image…**, which opens the
  platform's own picker (`rfd`, built without GTK) and adopts the choice. The
  portable window only: the AppKit shell keeps leaving its background to Ghostty.

## 0.19.0 — 2026-11-25

### Features

- **Native macOS menu bar.** The portable window's `Berth`, `Terminal`, `View` and
  `Window` menus are real `NSMenu`s in the system menu bar, appended to the
  application menu winit installs. The app menu's Quit is routed through Berth so it
  saves the session before exiting, and macOS no longer reserves a row for a painted
  bar. Linux and Windows keep the painted menu. The macOS items are click-only for
  now; keyboard chords still run through the window.

## 0.18.0 — 2026-11-25

### Features

- **Window font selector.** `uiFontFamily` sets the chrome face — tabs, sidebar, menu bar
  and status — independently of the terminal's `fontFamily`. Settings → **Window font**
  cycles the default and every installed family, and the default is the system
  sans-serif. Text advances are measured per glyph, so a proportional face lays out
  correctly, and changing it leaves the terminal zoom alone.
- **System appearance.** `theme` now accepts `system` (and an absent key means it),
  which follows the OS light/dark setting and switches live on `ThemeChanged`.
  `berth-dark` and `berth-light` still force a palette.
- **The painted menu bar works.** `Berth`, `Terminal`, `View` and `Window` open real
  dropdowns with their current chords; click, hover, arrow and Enter run the same
  commands as the shortcut table, and Escape closes. It is painted into the frame
  because winit has no native menu API, so it is not in the macOS system menu bar yet.

### Fixes

- **Closing the last terminal closes the window.** When the final pane in the final
  workspace exits, the portable window saves and quits instead of leaving an empty
  "no live surface" frame, matching the macOS shell.

## 0.17.0 — 2026-11-25

### Features

- **OSC 133/633 prompt marks.** A shell that emits shell integration now gets a gutter
  beside the grid. `A` and `B` mark a prompt, `C` the row a command's output started on,
  and `D` reports the exit status that colours the prompt above: green when the command
  succeeded, red when it failed. `633` (VS Code's dialect) is read the same way. The
  marks are keyed by absolute grid line, so they follow their text through scrollback,
  and a column change drops them rather than pointing at the wrong rows.
- **Jump to prompt.** `previousPrompt` and `nextPrompt` (`Cmd+Shift+Up`/`Down` on macOS,
  `Ctrl+Shift+Up`/`Down` elsewhere) walk the marked prompts, and clicking a gutter tick
  brings that command's output to the top of the pane. Both are in the palette and the
  settings shortcut table.
- **The gutter costs nothing when unused.** A pane spends columns on the gutter only
  after its shell emits a mark, so a shell without integration keeps the full grid.
- **Search parity.** Search now takes a regex toggle (`Cmd/Ctrl+R`) and a whole-word
  toggle (`Cmd/Ctrl+W`) while the panel is open, and it covers every pane of the
  visible workspace rather than only the focused scrollback. A query is literal unless
  regex is on, so `a[` finds those characters instead of failing to compile; an invalid
  pattern reports its error in the title and matches nothing. Every hit in a pane is
  tinted, the one the panel is on is tinted in the accent, and the tint survives closing
  the panel. The detail column names the pane a hit came from and jumping to a hit in
  another pane focuses that pane first.
- **Copy mode.** `Cmd+Shift+C` (`Ctrl+Shift+Space` elsewhere) opens a vi-style modal
  selection over the pane's scrollback: `h`/`j`/`k`/`l`, `w`/`b`/`e`, `0`/`$`, `g`/`G`,
  `Ctrl+D`/`Ctrl+U` pages, a count prefixes any motion, `v` starts a visual selection and
  `y` copies it. Every key is captured while the mode is open, so a mistyped motion
  cannot reach the shell, and the status line shows a `COPY`/`COPY-V` chip. The cursor
  is an absolute line rather than a visible row, so it keeps its text as the view
  scrolls, and the buffer is captured on entry so a yank can span more than one screen —
  which the mouse selection cannot. A click moves the cursor instead of starting a mouse
  selection, and the wheel re-paints the selection as the view moves under it.
- **Paste history.** `Cmd+Shift+V` (`Ctrl+Alt+V` elsewhere) picks from the last twelve
  copies and pastes one. The ring lives in memory for the session and is never written to
  disk; it records the user's own copies and pastes, not OSC 52 writes from a program,
  and copy-on-select does not feed it. A repeated copy moves to the front instead of
  appearing twice, a blank or oversized entry is skipped, and an entry's picker label is
  clipped when it is recorded rather than every frame. On macOS the chord sits on the
  fixed paste binding, so an empty history falls back to a plain paste; a multi-line
  entry still asks for the paste confirmation, and is only recorded once it is confirmed.
- **Quick terminal.** `quickHotkey` (`Cmd+Shift+backquote` by default) registers a global chord
  that opens a dropdown terminal over whatever application is frontmost. The window is a
  core window with `kind: quick`: it has no sidebar, floats above other windows, hides
  when it loses focus, and is deliberately kept out of the session file so it never pops
  up at launch. The chord toggles it, and its shell keeps running while hidden, so the
  next press shows the same session. `quickPlacement` (`top`, `bottom`, `center`) and
  `quickHeight` set where it sits; an empty `quickHotkey` disables the global chord and
  leaves the menu entry. `berth window quick` opens it from the CLI, and the AppKit shell
  reaches it from the Terminal menu (`quickTerminal`).
- **Profiles, commands and layouts.** `profiles` and `commands` in `config.json` are named
  launches with a program, arguments, environment, cwd, shell and tab label; a bare
  program path or a list both parse, so a `wsl.exe` preset is one object. They are
  reachable from the palette (`Launch`, `<name> Workspace`, `Command`), from
  `berth new --profile` / `berth new-tab --profile`, and from `berth profiles` — all
  resolving the same core definition, so the two shells cannot drift. `layout.save NAME`
  captures the selected workspace's tree with each pane's cwd and command, and
  `layout.open NAME` restores it with fresh pane ids, from the CLI or the palette. The
  palette is now heterogeneous, indexing launches and layouts beside the chord table.
- **Output rules and session logging.** `outputRules` tints the rows whose text
  matches a regex (`fg`, `bg`, `bold`), matched against the visible row at paint time so
  it covers scrollback too, with the first rule winning. A rule that styles nothing or
  whose pattern does not compile is reported at startup and skipped. `sessionLog` writes
  each pane's output to `sessions/<id>.log`, appended as it arrives, rotating once at
  8 MiB; it is off by default because a log outlives the session.
- **Scrollback restore.** `scrollbackRestore` keeps each pane's visible screen in the
  session file and replays it on the next launch, so a relaunch shows the screen you
  left rather than only the cwd. The text is capped at 64 KiB per pane, plain, and
  replayed with a carriage return per line — a bare line feed after a full-width line
  would push the next one down a row and leave a gap. A full-screen program's screen is
  not saved, and the copy is consumed by the replay so `clear` or a restart cannot bring
  it back. Off by default.
- **File drops.** Dropping a file or folder on a pane types its path, quoted for the
  shell that will read it — POSIX single quotes, PowerShell's literal form, or `cmd`
  double quotes, chosen from the pane's program so a WSL pane on Windows gets POSIX.
  Several files become one command line, and the target pane is outlined while a file
  hovers. Shell quoting alone is not enough, because the text reaches the line editor
  before any shell: a filename containing `^U`, `DEL` or `ESC [ A` can erase the opening
  quote or recall a command, so those paths are refused, the text is wrapped in a
  bracketed paste where the program asked for one, and a drop is refused into a
  full-screen program, where a path is a sequence of editor commands.
- **Palette depth.** The palette now indexes the session, not just the shortcut table:
  every workspace, the tabs of the visible workspace (labelled with their pane, so three
  `shell` rows stay distinguishable) and each group, whose row says whether Enter
  collapses or expands it. Profiles, commands and layouts were already there. With an
  empty query the rows are ordered by what you picked last in that window; destructive
  actions are never promoted, since the palette preselects the first row and a repeat
  would be one Enter away.
- **Find in the AppKit shell.** `Cmd+F` opens a find bar over the focused terminal,
  backed by Ghostty's own incremental search: it shows the current and total match,
  `Enter` steps forward, `Shift+Enter` back, and `Esc` closes it and returns focus to
  the shell. `Cmd+Shift+Up/Down` jump between OSC 133 prompt marks through Ghostty's
  `jump_to_prompt` binding, so the AppKit shell gets prompt navigation without the
  portable window's gutter.

## 0.16.3 — 2026-11-24

### Features

- **Branch in the portable status line.** The status line now shows the focused pane's
  git branch beside its cwd. The branch is read from `.git/HEAD` (following a worktree or
  submodule `gitdir:` pointer) rather than by spawning `git`, and cached per directory,
  so a frame never forks a process. A detached HEAD shows no branch.

## 0.16.2 — 2026-11-24

### Features

- **Copy and paste from the right-click menu.** The portable window's action menu gains
  Copy and Paste above the tab/pane commands. Copy takes the selection of the pane the
  menu was opened on, and Paste focuses that pane first. The AppKit shell had no context
  menu at all: right-click now opens Copy, Paste and Select All, and a terminal that
  tracks the mouse still receives the click.
- **App icon.** `packaging/berth.svg` is redrawn as a 1024 px master — a gold prompt
  chevron and a mint cursor on a dark rounded tile — and `packaging/Berth.icns` is
  generated from it for the macOS bundles (`make icon` regenerates it).

## 0.16.1 — 2026-11-24

### Features

- **Multiple windows.** `window.create/list/get/select/update/close` join the protocol,
  each `Workspace` names its window, selection is per-window, and the session snapshot
  (now `version: 2`) stores windows, geometry, sidebar width and broadcast. v1 sessions
  migrate automatically into one `main` window, so existing layouts keep restoring.
- **Pane zoom, swap and move.** `pane.zoom` maximises a pane (persisted on the
  workspace), `pane.swap` exchanges two leaves and `pane.move` moves one next to another.
  The portable window treats zoom as a layout override and paints a `ZOOM` chip.
- **Tab tear-off, restart and duplicate.** `surface.move` gains `pane_id` and
  `window_id` targets; `surface.restart` respawns the saved command under the same id and
  `surface.duplicate` opens the same cwd/argv/env as a sibling tab. Surfaces now persist
  their launch argv/env so both survive a restore.
- **Broadcast input.** `Window.broadcast` routes typed keys, paste and IME commits to the
  active tab of every pane in the visible workspace, with a persistent status banner.
- **Geometric focus.** Arrow chords pick the nearest pane by rectangle on both shells.
- **Window state and handoff.** Bounds, monitor and sidebar width persist through
  `window.update`; the portable window saves them debounced and raises the selected window
  when another client selects it.
- **Sidebar depth and chrome.** The portable sidebar filters by name/cwd/agent, shows one
  row per agent, and the window gains an in-window menu strip, a status line (modifiers,
  broadcast, zoom, cwd, window index), a resize cursor over dividers, a right-click action
  menu, a scrollable tab strip with a `»` overflow menu, and font zoom kept session-only.
- **CLI.** `berth window …`, `berth zoom`, `berth broadcast`, `berth restart`,
  `berth duplicate`, `berth swap-pane`, `berth move-pane`, and `berth move-tab --pane/--window`.
- **AppKit.** Window registry with per-window sidebars, pane zoom, persisted geometry,
  New Window / Zoom Pane / Broadcast / Duplicate / Restart / geometric-focus menu items and
  palette entries, and last-window semantics that close a core window instead of exiting.

## 0.16.0 — 2026-11-24

### Features

- **Selectable terminal engine.** `terminalBackend` in `config.json` picks the
  parser/grid behind `berth-gui`: `builtin` (the existing `vt100` engine, the
  default) or `alacritty` (`alacritty_terminal`, with native reflow, scrollback
  and selection). The reader's side channel (synchronized output, the kitty
  keyboard protocol, DECSCUSR, kitty graphics, sixel, OSC 8) is shared, so both
  engines report the same modes and styles. `wezterm` and `ghostty` are accepted
  by the config but fall back to `builtin` until those backends land; the
  settings panel gains a **VT engine (relaunch)** row. A parity test feeds both
  engines the same bytes and compares cells.
- **Command Code (`cmd`) is an agent provider.** A `cmd` (Unix), `cmdc`
  (Windows) or `command-code` process is detected like the other CLIs and
  resumes with `command-code --resume <ref>`. `berth hooks install cmd` writes
  `SessionStart`, `PreToolUse`, `PostToolUse` and `Stop` hooks into
  `~/.commandcode/settings.json`, so tool detail and the session id reach the
  agent layer; the sidebar uses the `⌘` glyph. The short `cmd` alias never
  matches the Windows `cmd.exe` shell.

## 0.15.9 — 2026-11-23

### Features

- **Font picker in the portable settings.** The Font row cycles the built-in
  default and every installed monospace face. The window rebuilds its glyphs on
  the change, and the choice is written to `fontFamily` in `config.json`.

### Fixes

- **Ligatures now show with the default font.** An unset `fontFamily` fell back
  to the system monospace, which on macOS is Monaco, and Monaco has no
  programming ligatures, so `=>`, `!=` and `===` drew as separate glyphs
  however they were shaped. The default now prefers an installed ligature face
  (JetBrains Mono, Fira Code, Victor Mono, Meslo, Cascadia Code, Hack, Iosevka)
  and keeps the system monospace last.

## 0.15.8 — 2026-11-21

### Fixes

- Terminal text now sits on the cell grid. A shaped run kept the font's natural
  advances, which are narrower than the rounded cell, so a long word ended before
  its last cell and the cursor sat past the text. Each glyph now lands on the cell
  that holds it.

## 0.15.7 — 2026-11-21

### Fixes

- The portable window no longer cuts the last letter of a word. The cell width rounds
  up to the font's advance, so a shaped run stays inside its cells instead of losing
  the tail of its final glyph.

## 0.15.6 — 2026-11-20

### Features

- **Resize reflow.** A column change captures the grid with a newline only where the
  program broke the line, replays it at the new width, and restores the cursor and the
  input modes, so narrowing a pane re-wraps history instead of cutting it off.
  Full-screen programs keep the plain resize because they redraw on SIGWINCH.

## 0.15.5 — 2026-11-20

### Features

- **Selectable bell.** `bell` picks `none`, `visual` (the default pane flash) or
  `audio`, which plays the system bell sound once per bell.

- **Themes, window opacity and font zoom.** `theme` selects `berth-dark` or
  `berth-light` and persists the choice, `opacity` fades the portable window on macOS,
  and `Cmd/Ctrl + =`, `-` and `0` zoom the font on both shells for the session. The
  AppKit shell hands `opacity` and `backgroundBlur` to Ghostty when they are set. The portable renderer writes opaque pixels,
  so it cannot blur what is behind the window.

## 0.15.4 — 2026-11-20

### Features

- **Font options, ligatures and blink in the portable window.** `fontWeight`,
  `lineHeight`, `fontFeatures` and per-face `fontMetrics` are read from `config.json`.
  Adjacent cells with the same style are shaped as one run, so faces with ligatures draw
  them, and text with SGR 5 blinks with the cursor phase.

## 0.15.3 — 2026-11-20

### Features

- **Cursor shapes, focus reporting and OSC 52 read in the portable window.** DECSCUSR
  selects a block, underline or bar cursor and its blink state. CSI ?1004 sends FocusIn
  and FocusOut when the window or the focused pane changes. An OSC 52 read request opens a
  confirmation dialog and only sends the clipboard after Allow; Deny, a lost window or an
  oversized selection gets an empty reply.

### Fixes

- A program that rewrites the same characters with a new extended style now replaces the
  old style instead of leaving it on the cell, including after a cursor move. Custom tab
  stops and unusual escapes still fall back to the grid diff. Platform key events that
  report no text no longer send the raw character in legacy mode, which preserves
  dead-key and IME input.
- Hyperlinks open only http(s), mailto, ftp(s) and local paths; other schemes are
  refused. On Windows the opener uses the shell handler instead of `cmd`, so a URL
  cannot inject a command.
- The release script builds the Rust artifacts with cargo on every OS, needs `make` only
  for the macOS Swift shell, and passes `7z` a Windows path.

## 0.15.2 — 2026-11-20

### Features

- **Styled text and OSC 8 hyperlinks in the portable window.** The CSI side channel
  records SGR 9/29 strikethrough, SGR 4:1..5 underline styles, SGR 58 underline colour,
  and OSC 8 hyperlink spans on the cells they style. The window paints single, double,
  curly, dotted and dashed underlines in their own colour, underlines a hyperlink on
  hover, and opens it with Cmd/Ctrl-click; text URL detection remains the fallback.

## 0.15.1 — 2026-11-20

### Features

- **Kitty keyboard protocol in the portable window.** The PTY reader tracks the
  progressive-enhancement flags a program pushes, sets or pops, answers `CSI ? u` so the
  DA1-based detection used by Neovim and Helix succeeds, and keeps separate main and
  alternate-screen stacks. Key events use `CSI u` with the requested event types (press,
  repeat, release), alternate keys and associated text; Escape is disambiguated, and
  Enter, Tab and Backspace keep their legacy bytes unless "report all keys" is on. Neovim, Helix and agents that query the protocol now receive
  the keys they bind.

## 0.15.0 — 2026-11-20

### Features

- **Synchronized output (DECSET 2026) in the portable window.** The PTY reader's
  side-channel scanner now observes CSI sequences and records `CSI ? 2026 h`/`l`;
  `screen_view` reports the flag and the window keeps showing a surface's previous frame
  until the program ends the frame, so full-screen TUIs stop tearing. A hold that lasts
  longer than 500 ms is released, so a client that crashes mid-frame cannot freeze the
  pane. The scanner is the CSI side channel the remaining 0.15 items reuse.

### Fixes

- Next/previous tab in the portable window sent `surface.cycle` with `delta`, but the
  method takes a `direction` (`next`/`prev`); the request was rejected as `bad_request`
  and the chord did nothing. The window now sends the protocol's spelling of the step.

## 0.14.1 — 2026-11-20

### Features

- `shell` in `config.json` chooses the program a new terminal runs, as a path or
  an argv (`["C:\\Program Files\\Git\\bin\\bash.exe", "--login", "-i"]`). The
  settings panel cycles through the shells it finds: Git Bash, pwsh, MSYS2 and
  Cygwin zsh/bash and WSL on Windows, `/etc/shells` and `PATH` entries elsewhere.
  Agent panes keep their own command; the macOS app does not read the key yet.

### Fixes

- `ctrl+shift+[` and `ctrl+shift+]` (previous/next tab on Linux and Windows) are
  recognised. The keyboard reports the shifted character (`{`, `}`), so the
  chord spelling never matched and both bindings were dead. Every default chord
  now has a test that types it the way winit reports it on a US layout.
- `berth-gui` builds as a GUI-subsystem binary, so double-clicking it no longer
  leaves a console window with `berth-gui: restored 1 session(s)` and the launch
  banner above the terminal. Started from a terminal it still attaches to that
  terminal for `--help`, `--version`, `--smoke-*` and errors, and redirected
  stdout/stderr keep going to their file or pipe.

## 0.14.0 — 2026-11-19

### Security

- On Unix the socket server rejects a client whose effective uid differs from
  its own, before the token check. The token is no longer exported into child
  environments; clients read the 0600 token file. `trusted` mode still bypasses
  auth by design and now warns at launch.
- The CLI rejects a `hello` whose protocol version is stated and differs from
  its own.

### Fixes

- A horizontal wheel gesture (trackpad swipe or tilt wheel) is reported to a
  mouse-tracking program as xterm buttons 6 and 7. It used to be read as
  `y > 0.0 == false`, so a sideways swipe arrived as a wheel-down and moved the
  selection instead of shifting the view.

### Performance

- Cold start with a restored session is 135–143 ms (budget 150 ms) and an idle
  eight-pane window sits near 0 % CPU. The system font database is read once and
  the two font systems are built on worker threads while the window and adapter
  come up; passive agent detection now reads `libproc`/`sysctl` instead of
  forking `ps` twice per surface per second, which was the idle CPU cost.
- `BERTH_TRACE=1` prints startup phases and repaint times, the release binary
  logs the first frame in milliseconds, and `make perf-trace` records a
  symbolized Time Profiler trace of the launch path.

### Packaging

- `make gui-notarize` signs the bundle and nested binaries with a Developer ID
  and the hardened runtime, submits to `notarytool`, staples the ticket and
  checks it with `spctl`. It needs a paid Apple Developer certificate and stored
  notary credentials; the local build stays ad-hoc signed.

### Features

- Kitty graphics, verified with a real yazi preview: the PTY reader separates
  APC sequences, reassembles chunked transmissions, decodes PNG/RGB/RGBA,
  stores images by id and answers the `a=q` capability probe, so clients pick
  kitty instead of falling back to text. The paint pass renders U+10EEEE
  placeholder cells, decoding the row and column from the kitty diacritics.
- Sixel graphics: the scanner holds DCS sequences, decodes palette registers,
  raster attributes, repeats and carriage-return/newline motion, and paints the
  image at the cursor. Verified with `chafa --format sixel`. A DCS that is not
  sixel is replayed to the parser unchanged.
- `surface.resize` takes the text area in pixels. The program can then query the
  cell size with XTWINOPS (`CSI 16 t`, `CSI 14 t`), which image clients use to
  size a preview.
- The window is smoke-tested under a headless Weston Wayland session in CI,
  alongside the existing Xvfb frame.
- CLI: `rename-workspace`, `group-create`, `group-rename`, `group-color` and
  `group-delete` complete the documented commands.

## 0.13.0

### Features

- Tab drag shows the dragged tab outlined and an insertion line at the drop
  slot.
- Settings has a "Reinstall agent hooks" row that runs the CLI beside the
  window, so a moved app or repo refreshes all three hooks in one step.
- CLI: `new-tab`, `select-workspace`, `focus-pane`, `close-pane`,
  `close-surface`, `rename`, `move-tab` and `save` join the client, closing the
  documented tab/pane/session gaps. The portable window warns at launch when the
  socket runs in `trusted` mode.
- Agent polish: `muteProviders` silences OS notifications per provider while the
  in-app attention stays, `agent.usage` (and `berth agent-usage`) records tokens
  and cost for the sidebar row, and the opencode plugin handles passive surfaces.
- `resumeArgs` adds per-provider arguments to every resume command, the general
  form of `claudeBypassPermissions`.
- Copilot CLI has a hook integration: `berth hooks install copilot` writes
  `~/.copilot/hooks/berth.json`, and `agentStop`/`preCompact`/`sessionEnd` update
  the state and record the session id for `copilot --resume`. The opencode
  plugin now also works for a plain `opencode` in a pane, not just `berth run`.
- Sidebar groups can be created from `+G` (the selected workspace moves into
  the new group), renamed by double-click, and coloured by Shift-click;
  workspace rows render their stored colour and icon, and a workspace with
  several agents shows the count.
- Linux packaging: every archive now contains the `berth` CLI beside
  `berth-gui`, and releases attach a Debian `.deb` (both binaries, desktop
  entry, icon) built in CI. An Arch `PKGBUILD` builds both from the tag.
- `scrollbackLines` configures how many rows of history each surface keeps
  (default 4,000, ceiling 100,000). The history lives in memory in the terminal
  parser and is not part of the snapshot.
- iTerm2 inline images (`OSC 1337 File=...`) render at the cursor cell, scaled to
  the requested cell or pixel size and clipped to the pane. `graphics` (default
  on) controls decoding; the per-surface cache is capped at eight images and
  32 MB. Kitty graphics is next.

### Fixes

- Wide characters (emoji) were cut in half: the continuation cell's background
  was filled after the glyph. Both halves are filled first now, so emoji render
  whole.

## 0.12.1

### Fixes

- `Option+Left` and `Option+Right` move the prompt caret a word at a time by
  sending `ESC b`/`ESC f`, which readline and Claude Code bind. The window sent
  `ESC ESC [D` and no modifier-bearing function key was encoded.
- Named keys now use xterm modifier sequences: `Ctrl+Left` is `CSI 1;5D`,
  `Shift+Left` is `CSI 1;2D`, and arrows, Home/End, Insert/Delete, Page keys and
  F1–F12 carry Shift/Alt/Ctrl instead of being sent unmodified.

## 0.12.0

### Features

- Copy on select: releasing a multi-cell selection writes it to the clipboard,
  and `Super+C` falls back to the last pane that had a selection. Configurable
  with `copyOnSelect` and a Settings row.
- Tabs can be renamed with a user title that OSC does not overwrite, and dragged
  to reorder inside their pane (`surface.rename`, `surface.move`). Workspaces
  and groups rename from the sidebar with a double-click.
- Scrollback search (`Super+F` / `Ctrl+Shift+F`): case-insensitive, with a match
  count, Enter/Shift+Enter to walk matches, scrolling and highlighting each.

## 0.11.4

### Changes

- A restored Claude session now starts with permissions bypassed: Berth appends
  `--permission-mode bypassPermissions` to the resume command.
  `claudeBypassPermissions` in `config.json`, or the Settings row, turns it off
  (default on). The mode is applied at restore time and is not written into the
  saved launch command, so the setting can be reversed later.

## 0.11.3

### Changes

- A resumed agent keeps the flags it was launched with. The provider template
  used to replace the whole command, so
  `claude --allow-dangerously-skip-permissions` came back without it; the saved
  launch argv is now captured for passive agents too and replayed on resume.
  `restoreLaunchFlags` in `config.json`, or the Settings row, turns it off
  (default on).
- A pane whose process exits now closes by default, so `Ctrl+D` in a shell
  removes its tab and the layout reflows instead of leaving a "process exited"
  banner. If it was the last pane in the last workspace, a fresh workspace
  opens. `closeExitedPanes` in `config.json`, or the Settings row, keeps the
  final screen for inspection when set to `false`.

## 0.11.2

### Fixes

- Harnesses started by typing `claude` or `opencode` in a shell now resume after
  a relaunch. Passive detection registered those agents without a resume
  payload, so the `SessionStart` hook's session id failed with
  `unsupported: agent … has no resume payload` and the hook command hid the
  error. The first reported session id now builds a resume payload from the
  surface's cwd, and the hook adds its own `PATH`, because an app launched from
  Finder cannot resolve a provider installed under the user's shell path. Agents
  that still have no resume come back `unknown · not resumed` with no attention
  instead of carrying stale state onto a plain shell.
- Clicking a pane whose program tracks the mouse (Claude Code, opencode, vim)
  now moves keyboard focus to that pane. The press was sent to the program and
  the handler returned before `surface.activate`, so copy and paste kept using
  the previously focused pane.
- `Shift+Enter` sends `ESC CR`, which Claude Code maps to a prompt newline, so a
  partial prompt is no longer submitted when the text spans two lines.
- Arabic, Hebrew and other right-to-left phrases render. A cell was shaped on
  its own, and a right-to-left glyph is placed at the right edge of the shaping
  buffer, so the ink landed outside the cell and the text appeared blank. Whole
  runs are now shaped once and drawn at their own width.
- The opencode plugin's session id now builds a resume payload like the Claude
  hook does, and `copilot` is a known provider (`copilot --resume <ref>`), so it
  is detected and resumes once a session id is recorded.
- `Cmd+Left` and `Cmd+Right` move the prompt caret to the beginning and end of
  the line by sending Home/End. The window used to drop every Super chord that
  was not a configured shortcut.
- Block elements are painted as sub-cell rectangles instead of font glyphs. The
  fallback face drew `█` 11x16 inside a 10x22 cell, so Claude Code's pixel-art
  mascot came out as disconnected bars; it now tiles exactly.

## 0.11.1

### Fixes

- The portable window no longer deadlocks when a tab strip is double-clicked or
  `⌘T` is pressed. `new_tab` held the state lock and then called a helper that
  took the same non-reentrant lock, so the main thread blocked forever and the
  window beachballed. The helper now reads a borrowed state.
- Double-clicking a pane's tab strip opens the tab in **that** pane. The click
  used to resolve the workspace's active surface, which is usually the other
  pane after a split.
- Arrow keys move the settings, palette and attention selection. `overlay_key`
  took the overlay out of `self` and then measured the row count through
  `self.overlay_len()`, which saw `None` and clamped every key press back to the
  first row.
- The portable window repaints when something changes instead of on a 30 Hz
  timer. Pty output, child exits and socket requests wake the loop; the only
  scheduled wakes are the 530 ms cursor blink, bell flash expiry, the autosave
  debounce, the one-second agent poll and the thirty-second stale sweep, none of
  which paints unless something changed. Idle CPU went from a full core to under
  1 %.
- The macOS shell's config save merges into the file instead of rewriting it
  with only the keys it owns, so `fontFamily` and the portable window's keys
  survive a font-size change.

### Portable window

- `fontFamily` in `config.json` takes one name or a list, like Ghostty's
  `font-family`. The first installed name draws the text and the rest fill in
  the glyphs it lacks, so a Nerd Font listed after the text face supplies prompt
  icons and powerline separators. The system monospace stays the last resort.
  The resolved list is logged at startup, with the cell size.
- Glyphs are rasterised into a padded box, so icons and powerline separators are
  no longer clipped at the cell edge, and a face that lacks a character hands
  over to the next family instead of silently borrowing an unrelated font.

## 0.11.0

The portable window closes the remaining daily-use parity with the AppKit shell
and ships as a download.

### Portable window: parity closure

- Input methods: composition is drawn at the cursor and committed text is sent
  on `Ime::Commit`; the candidate window follows the cursor cell. Dead keys and
  CJK input work through the platform IME.
- Selection auto-scrolls when a drag passes the top or bottom of a pane.
- Crash journal: every save appends `journal.ndjson` (last five snapshots, like
  the macOS shell), restore takes the newest of the snapshot and the journal, and
  a clean exit clears it.
- Accessibility: an AccessKit tree publishes the focused pane as a `Terminal`
  node with its visible text and accepts `ReplaceSelectedText`; the window is
  created hidden so the adapter exists before it is shown.
- `Ctrl+C` and `SIGTERM` save the session and exit cleanly instead of losing the
  last changes.
- Releases now attach `berth-gui-<version>-<platform>` archives for Linux
  x86_64, Windows x86_64 and macOS arm64, built by a new CI matrix job.

## 0.10.1

### Fixes

- Windows and Linux build again. `default_socket_path` returned from a
  `cfg(windows)` block and left unreachable code that `-D warnings` rejects, and
  the macOS-only AppleScript helper was dead code elsewhere; both are fixed and
  the workspace now checks and lints for all three targets.
- The terminal answers cursor-position (`CSI 6n`, `CSI 5n`) and device-attribute
  queries. Without the reply a shell can stall before its first prompt, which is
  what Windows CI exposed: the child's first bytes were a cursor query and the
  screen stayed empty.
- The PTY acceptance test re-sends its command on a cold console, waits longer
  and reports the surface's state on failure.
- CI pins the core macOS matrix entry to `macos-15`. GitHub cancelled the
  `macos-latest` job twice with "not acquired by a runner" while the app job on
  `macos-15` ran; on capacity-constrained days that job may still be skipped by
  GitHub, but the pin removes the label ambiguity.

## 0.10.0

Berth now ships a portable window. `berth-gui` runs on Linux, Windows and macOS
from one Rust core, speaks the same protocol as the macOS app, and has closed the
daily-use gaps against it: real text, scrollback, selection, clipboard, mouse
reporting, links, panels and session safety. The macOS app is unchanged apart
from the shared core and its version.

### Portable window: real text and daily terminal basics

- `berth-gui` now renders real system fonts through `cosmic-text` instead of the
  8×16 bitmap face: font discovery with fallback, so Cyrillic, CJK and colour
  emoji draw; real bold, italic, dim and underline; per-cell glyph cache; a
  smaller chrome font for tabs and the sidebar. Cell metrics follow the same
  `fontSize` × `fontScale` rule as the macOS shell, including the automatic
  `2 / backing` scale.
- The window became a terminal: wheel and `Shift+PageUp`/`Shift+PageDown` scroll
  the 10,000-line scrollback, drag/shift-drag/double-click select, and
  `Super+C`/`Ctrl+Shift+C` copy while `Super+V`/`Ctrl+Shift+V` paste with
  bracketed paste when the program asks for it.
- Terminal events now reach the core: OSC 0/2 titles become tab labels and the
  window title, OSC 7 sets the cwd, BEL counts and flashes the pane, OSC 9;4
  reports progress, OSC 52 writes the clipboard, and OSC 9/777 create
  notifications. A child exit is reported once as `surface.exited` and leaves a
  "process exited" banner instead of a frozen screen.
- `berth-headless` grew the plumbing: `ScreenMeta` callbacks for title, cwd,
  bell, progress, clipboard and notifications; `ScreenView` now carries cursor
  visibility, scrollback offset, bracketed paste and per-cell dim/italic/
  underline/wide flags; plus `screen_meta`, `take_screen_meta_requests`,
  `set_scrollback`, `is_alive`, `contents_between` and `line_text`.
- Layout parity: draggable split dividers (`split.resize`), a resizable sidebar,
  tab strips that share width and truncate labels with a close cross, a `+`
  button and double-click to create a workspace, middle-click to close a tab or
  workspace, group chevrons (`group.update`), pinned-first and attention-ranked
  ordering, agent rows with state, detail and OSC progress, and `⌘⇧U` jump to
  the newest attention.
- The command palette (`⌘⇧P`/`Ctrl+Shift+P`) lists all 14 configurable actions
  with their chord and a fuzzy filter; the attention panel (`⌘I`) lists
  unacknowledged notifications newest first and jumps to the workspace and
  surface that raised one on Enter. Both share one panel geometry, keyboard
  handling and hit testing; clicking outside or focusing another window closes
  them.
- Passive agent detection runs in the window on the macOS cadence: once a second
  over surfaces without an agent, then a stale sweep every 30 seconds. macOS
  process names come from `ps`, so a `claude`/`codex`/`opencode` started inside a
  pane appears as a sidebar agent row.
- The session autosaves 500 ms after the last core event, including changes made
  by another client through the socket.
- `Server::start` probes the endpoint before binding and refuses with
  `AddrInUse` when another Berth is listening, so a second launch can no longer
  unlink a live socket. A handle that did not bind also no longer removes the
  endpoint on drop, which previously made `--mode off` delete a running
  instance's socket.
- `config.json` is now read by the portable window: `fontSize`, `fontScale`,
  `compactSidebar`, `socket` and all 14 `shortcuts`, with a Ctrl-based default
  table outside macOS. `BERTH_CONFIG` overrides the path.
- `--smoke-png` renders a frame to PNG and exits, which is how the visual work
  was checked on macOS; `--smoke-ms` keeps its headless Xvfb role. New tests
  cover font metrics and caching, sidebar ordering and groups, geometry and
  dividers, config parsing, shortcut resolution, selection and paint blending.
- The workspace MSRV moves to 1.89 for `cosmic-text`, and the lints that
  MSRV-aware clippy now raises in existing crates were collapsed to let-chains.

### Portable window: settings, mouse, links and release hardening

- Settings panel (`⌘,` / `Ctrl+,`): font size, display scale, compact sidebar,
  socket mode and all 14 shortcuts. Arrows adjust or cycle, Enter toggles or
  records a chord, Backspace unbinds; changes apply live and are written back to
  `config.json` with unknown keys preserved.
- Mouse reporting to the PTY in X10, UTF-8 and SGR encodings, with modifier
  bits, drags and wheel events. Shift-click keeps local selection inside a TUI.
- `Super`/`Ctrl`-click opens URLs and absolute paths under the pointer; the
  pointer changes over links, dividers, the sidebar edge and terminal text.
- Multi-line paste opens a preview and sends only on Enter.
- Panes show a scrollbar while scrolled; the sidebar scrolls with the wheel and
  rows drag-reorder live through `workspace.move`.
- Agent rows show token counts and cost when the hooks report them; OSC 9/777
  notifications also raise a desktop notification on macOS and Linux.
- Breadcrumbs go to `berth.log` beside the macOS app's log, rotating at 1 MiB.
- CI renders a window frame under Xvfb on Linux and uploads it as an artifact.
- The workspace version now matches the release (`0.10.0`), so `berth-gui
  --version` reports the shipped version.

### Portable foundation: Linux and Windows

- `berth-core` now owns every platform path decision (`berth_core::paths`):
  `~/Library/Application Support/Berth` on macOS (unchanged), `$XDG_DATA_HOME` /
  `~/.local/share/berth` on Linux, `%APPDATA%\Berth` on Windows, with
  `BERTH_DATA_DIR`, `BERTH_SOCKET_PATH` and `BERTH_TOKEN_FILE` overrides.
- New `berth-transport` crate: one local-socket API — Unix domain sockets on
  Linux/macOS, named pipes on Windows — plus the NDJSON framer and its limits.
- New `berth-server` crate: the NDJSON server (hello, token auth, read-only
  classification, subscription filters, 1024-event replay ring with `gap`,
  constant-time token compare, backpressure) in Rust, hostable by any shell.
  `session.save` is a shell callback; events are drained after every request.
- `berth` CLI now runs on Linux and Windows: portable socket connect, platform
  path resolution, `PATHEXT`-aware `berth run` resolution, absolute-path hook
  commands (`>/dev/null 2>&1` on POSIX, `>NUL` on Windows), and atomic file
  replacement that works with Windows `rename` semantics.
- `SurfaceOps` is now `Send + Sync`, so shells can hand it to the server thread.
- New `berth-headless` crate (`berth-headless` binary): the first non-Swift
  shell slice. Real PTYs via `portable-pty`, a `vt100` screen with 10k lines of
  scrollback, synthetic key encoding, `tcgetpgrp` foreground `pid_info`,
  atomic session save/restore, and the full `berth-server` contract. Its
  integration test spawns a workspace, types `echo …` + Enter, reads the screen
  back, resizes, and closes the PTY on Linux/macOS/Windows CI. No GUI yet; see
  `docs/07-headless-shell.md`.
- New `berth-gui` crate (`berth-gui` binary): the first visible Linux/Windows
  window. `winit` + `softbuffer` + an 8×16 bitmap grid, 256/RGB colors, block
  cursor, key routing through the headless encoder, PTY resize, embedded
  `berth-server`, restore/save. Draws the selected workspace's weighted split
  tree with one terminal per leaf; clicking a pane focuses its surface and
  broadcasts the focus events. Per-pane tab strips (click, Ctrl+Shift+T/W,
  Ctrl+PageUp/PageDown) and a clickable workspace sidebar sit on the same
  snapshot. Divider dragging, scrollback, selection and clipboard are next.
  `--smoke-ms` renders under Xvfb for headless checks. See
  `docs/08-minimal-window.md`.
- CI runs fmt, clippy and tests on Ubuntu, macOS and Windows; the Swift app job
  remains macOS-only. The Swift app still uses its Swift transport until the
  UniFFI migration is smoke-tested on a Mac.
- New `docs/09-known-gaps.md`: audited inventory of missing GUI behavior,
  headless-shell limits, core/server/CLI gaps, macOS gaps and intentional
  non-goals, plus the test-coverage matrix.

## 0.9.0

### Focus fix

- Clicking a pane no longer loses focus a moment later. A click made the view
  first responder but never told the core, so the core's active surface stayed on
  the other pane and the next reconcile pass (an agent event, the one-second
  detection pass, a socket call) handed focus back. A click now reports
  `surface.activate`, and a reconcile pass never places focus while a terminal
  already holds it.
- The correction is logged as `ui: reconcile placed focus on <surface>`, so a
  recurrence shows up in `berth.log` instead of looking like a random jump.
- `FocusPolicyTests` pins the rule that focus is not taken from a terminal.

## 0.8.4

### Display fix

- On a 1× display the terminal drew at half size in the top-left corner of the
  pane, leaving the rest empty, and clicks selected text at double their visual
  position. Ghostty sizes its drawable from the layer's `contentsScale` but
  draws cells with the surface's content scale, and it sets the layer scale only
  once, at surface creation, from the config's `scale_factor`. Berth creates
  surfaces before they are in a window, so that value was always 2.0 while a 1×
  display set the content scale to 1.0. `syncSize` now keeps the layer scale
  equal to the window's backing scale, as Ghostty's own macOS app does, and the
  surface is created with the screen's scale instead of a hardcoded 2.0.
- `~/Library/Logs/Berth/berth.log` records one `surface:` line per geometry
  change: bounds, backing scale, layer scale, surface pixels, grid, cell size
  and font. A grid that disagrees with the drawn text is visible there.

## 0.8.3

### Lock fix

- The app could stop responding a second or two after launch, with the busy
  cursor and dead keystrokes. `Engine.dispatch` holds the core's state mutex for
  the whole request, and passive agent detection runs off the main thread and
  asked for the foreground pid with `DispatchQueue.main.sync`. When the main
  thread was inside a core dispatch, it was waiting for the mutex the detection
  thread held while waiting for the main thread: both wedged. `pidInfo` now
  reads a pid snapshot the main thread publishes once per detection tick, and
  notifications are queued instead of blocking.
- Detection no longer hops to the main thread at all, so `ps` still runs
  off-main and keystrokes never wait for it.

### Diagnostics

- `~/Library/Logs/Berth/berth.log` keeps rolling breadcrumbs (reconcile and
  dispatch durations, layout rebuilds, ignored divider resizes, detection
  passes), capped at 2 MiB with one rotation.
- A watchdog pings the main queue once a second and appends a stall to
  `crash.log` with the 40 breadcrumbs before it when the runloop stops
  answering for two seconds.
- `make fetch-engine` downloads the CI-built GhosttyKit, so a Mac with only the
  Command Line Tools can build and run the app.

## 0.8.2

### Crash fix

- ⌘D (and any other structural layout change: ⌘T, ⌘W, workspace switch) could
  crash the app with a stack overflow. Rebuilding the pane tree posts
  `NSSplitViewDidResizeSubviews`; the handler reported those half-laid-out
  divider positions to the core, which synchronously rebuilt the tree again and
  re-entered `MainWindow.apply` until the stack ran out
  (`EXC_BAD_ACCESS` on the stack guard region). Two guards close the loop:
  resizes observed while a rebuild is running are ignored, and `reconcileAll`
  defers a re-entrant call to the next runloop turn (coalesced with
  `scheduleReconcile`) instead of recursing.

## 0.8.1

### Release fix

- `bundle.sh` now expands `CFBundleShortVersionString` and `CFBundleVersion`;
  0.8.0 shipped literal `${VERSION}`/`${BUILD}` placeholders, which makes the
  bundle invalid to LaunchServices (typically "The application cannot be
  opened" with error `-47` / `fBsyErr`).
- The bundler rejects unexpanded placeholders and non-numeric build numbers,
  and CI validates both keys with `plutil` before uploading the archive.

## 0.8.0

### Agents (M3)

- A dead agent is visible immediately: `SHOW_CHILD_EXITED` marks the bound live
  agent `errored` (`reason: process_exit`) and emits `surface.exited`.
- Passive detection runs every second, off the main thread; `ps` no longer
  blocks the render path.
- Agent attention now reaches macOS Notification Center (previously only
  explicit `notification.create` did).
- `⌘⇧U` acknowledges the agent it visits; `agent.ack` clears derived attention
  and its unread notifications. Sidebar attention ranking now matches the core
  (error > needs_input).
- New `agent-ack` CLI and `make m3` acceptance script.
- The generated opencode plugin is now an OpenCode V2 `Plugin.define` with
  `id`/`setup` and an event-stream subscription; a CI test locks that shape so
  the "Expected object at [default]" load failure cannot return.

### Protocol and persistence (M2/M4)

- `session.save` is wired to the shell's real atomic snapshot + journal write.
- `session.restore` replaces live state after validation instead of appending.
- `berth schema` now emits a real JSON Schema from the Rust types at
  `docs/schema/berth.schema.json`; the CLI can run it without a daemon.
- Event contract fixed: `surface.exited`, `agent.attention_changed`,
  `workspace.layout`, `split.resize`, and group/move events are documented and
  advertised. The never-emitted `session.dirty` event was removed.
- `system.hello` reports the real transport auth mode; `system.ping` reports
  uptime.
- Journal is capped at 5 snapshots / 4 MiB; deterministic restore fuzzing and a
  replace-state test were added.

### Display and UI (M4)

- Font sizing is per-surface and per-display: 1× monitors get an automatic 2×
  point multiplier, overridable in Settings (`fontScale`, `0` = auto). Font
  changes apply live via `ghostty_surface_update_config`.
- Split weights round-trip: divider positions are restored and dragged
  positions are persisted with `split.resize`.
- Dedicated `⌘I` attention panel, one-screen onboarding, theme tokens, and a
  compact sidebar option.
- Startup, restore, save, core dispatch, socket auth/backpressure, and surface
  create/teardown now log under subsystem `dev.berth.app`; uncaught exceptions
  append to `~/Library/Logs/Berth/crash.log`.
- Configuration reference at `docs/config.md`.

### Known gaps

Headless app-test mode, peer-UID socket verification, hiding `BERTH_TOKEN` from
children, group management UI, geometric focus, and replayable journal events
remain in `docs/04-roadmap.md` (M5).
