# Known gaps and missing behavior

Last audited: 2026-12-31, code at the 0.33.0 release plus the 1.0 distribution and
platform-coverage work. The audit covers real text,
scrollback, selection with auto-scroll, clipboard, mouse reporting, IME, links, OSC events,
prompt marks and command timing, copy mode, paste history, search across panes, output
rules, session logging, scrollback restore, file drops, quality-of-life window work
(wallpaper, window font, system theme, menus), divider and sidebar dragging, the palette,
attention and settings panels, agent detection, autosave, journal, accessibility, logs and
per-platform archives. This is the
honest inventory of what is **not** in the tree. It separates missing UI, missing
platform work, and deliberate non-goals so the three do not get confused. The
competitive view, and which milestone owns each item, is
[docs/11-competitive-gaps.md](11-competitive-gaps.md) and
[docs/04-roadmap.md](04-roadmap.md).

The portable window is no longer a spike: it renders real text and is usable as a
daily terminal. It is still not feature parity with the macOS app, and the macOS
app itself has the gaps listed in
[docs/05-build.md](05-build.md#known-gaps) and [docs/04-roadmap.md](04-roadmap.md).

## 1. `berth-gui` (portable window)

### Terminal rendering

- **The protocol floor is nearly complete.** Synchronized output (DECSET 2026), the Kitty
  keyboard protocol, styled text, OSC 8 hyperlinks, cursor shapes, focus in/out, OSC 52
  read and OSC 133/633 prompt marks are in. The AppKit shell inherits the floor from
  Ghostty. Prompt marks are a gutter, jump-to-prompt and a per-command timing shown in the
  status line: there are no collapsible command blocks, and a pane spends gutter columns
  only once its shell emits a mark. The reader times the gap between the `C` and `D` marks
  itself because no documented dialect puts a duration on `D`; a `D` that carries one is
  honoured as milliseconds.
- **Font options, ligatures and zoom.** `fontFamily` picks the face at the
  configured point size (times `fontScale` when set); `uiFontFamily` sets the chrome
  face; `fontWeight`, `lineHeight`,
  `fontFeatures` and per-face `fontMetrics` tune it. Adjacent cells with the same style are
  shaped as one run, so ligatures render, and the default prefers an installed ligature
  face. Settings → **Font** cycles the installed monospace faces, and **Window font** cycles
  every installed family. `Cmd/Ctrl + =`, `-` and `0` zoom.
- **Two palettes, or the system's.** `theme` follows the OS light/dark appearance
  (`system`, the default) or forces `berth-dark`/`berth-light`, switching live on a system
  appearance change; `opacity` fades the window on macOS. The terminal's 16-colour ANSI
  table is still fixed, and the portable window cannot blur what is behind it: its software
  renderer writes opaque pixels, so `backgroundBlur` applies only to the AppKit shell.
- **Wallpaper is composited, not transparent.** `wallpaper` / `wallpaperFollowDesktop`
  draw a picture behind the terminal in the portable window by blending it over the
  theme background; the AppKit shell leaves this to Ghostty's `background-image`. The
  picture covers the whole window, so a split shows one continuous image instead of a
  copy per pane, and chrome (sidebar, tab strips, menus) stays solid. Settings →
  **Wallpaper image…** opens the platform picker, so no config editing is needed.
  Following the *desktop's* wallpaper is macOS-only (`NSWorkspace`); Linux and Windows
  have no portable API for it, so there the explicit path or the picker is the way in.
  Blend strength is the only tuning: there is no per-pane image, fit mode, position or
  repeat key yet.
- **Text effects stop short of per-cell fonts.** Strikethrough, underline colour, single,
  double, curly, dotted and dashed underlines, and blink are in. There is no per-cell
  font change. Hyperlinks open only http(s), mailto, ftp(s) and local paths; other
  schemes are refused.
- **Bells are one or the other.** `bell` selects `none`, `visual` or `audio`; the AppKit
  shell follows Ghostty's `bell-features` instead. OSC 9/777 notifications also reach the
  desktop on macOS and Linux.
- **Partial graphics protocols.** iTerm2 inline images, kitty graphics and
  sixel render. Kitty shared memory, z-index and direct placements are not
  supported, so clients fall back to base64 or text. Sixel covers the raster
  subset: 256 colour registers, RGB and HLS definitions, repeats and motion.


### Input and clipboard

- **Accessibility covers the terminal, the sidebar, tabs and panels.** The focused pane
  is a `Terminal` node with its text, the sidebar is a `List` of workspace rows carrying
  their agent state, the focused pane's tabs are `Tab` nodes with their selected state,
  and an open panel is a `Dialog` with its query (`TextInput`) and `ListItem` rows with
  the selected row marked. `highContrast` (and Settings → **High contrast**) switches to
  a black-background, white-text, yellow-focus palette.
- **Settings covers appearance, launches and shortcuts — not everything.** The `⌘,` panel
  edits terminal and window font, font size, display scale, theme, high contrast,
  notification sound, opacity, wallpaper, bell, shell, VT engine, sidebar density and
  width, exit/restore, copy-on-select, agent banners, hook reinstall, socket mode and
  every shortcut. `fontWeight`, `lineHeight`,
  `fontFeatures`, `fontMetrics`, profiles, commands, output rules, session logging, a
  per-provider mute list and `quickHotkey` stay in `config.json`.
- **The quick terminal is portable-only for the OS-wide chord.** `quickHotkey` is
  registered globally by `berth-gui`; the AppKit shell opens the same window from the
  Terminal menu and the `quickTerminal` shortcut but registers no system-wide hotkey.
  A `quickHotkey` that collides with an in-app shortcut is detected at startup, logged
  and left unregistered; a pure-Wayland session logs that no OS-wide backend exists and
  falls back to the menu or `quickTerminal` chord. There is still one placement, not one
  dropdown per display; it follows the current monitor and respects the work area on
  Windows (taskbar/app bars) and macOS (`NSScreen.visibleFrame`), while Linux still uses
  the full monitor bounds.
- **File drops are portable-only.** Dropping a file on a pane types its quoted path, with
  the quoting chosen per shell; the AppKit shell does not accept a dropped file yet.
  A `cmd` path containing `"` or `%` is refused rather than typed wrong, because cmd
  cannot escape them reliably inside quotes. The target pane is the one under the release
  point: Windows, macOS and Linux/X11 read the system cursor when the drop event
  arrives; a pure-Wayland session keeps the last reported position. Tab, workspace and
  divider drags are internal.
- **Right-to-left text is shaped in terminal panes only.** Sidebar rows, tab
  labels and panel text still draw one character at a time, so an RTL workspace
  name or OSC title is not reordered there.
- **The palette is one list of everything.** It indexes actions, profiles, commands,
  layouts and the live session, and remembers the keys picked in each window so an empty
  palette opens on the last thing. Its session rows are scoped to the window that opened
  it, so a window cannot list or switch to another window's workspace. Rows are built
  once per query (on open and each keystroke), not per paint, and capped at 500 rows.

### Terminal engine

- **Two engines are built; four are selectable.** `terminalBackend` accepts
  `builtin` (`vt100`) and `alacritty` (both shipped). `wezterm` and `ghostty`
  are accepted by the config but fall back to `builtin`: `termwiz` is a parser
  without scrollback parity, and Ghostty needs a `libghostty-vt` build through
  its Zig toolchain.
- **Inline images are side-channel decoded.** Both engines share the reader's
  OSC 1337/sixel/kitty handling, so images are not an engine feature; the
  builtin engine anchors iTerm2 images in its parser callback and other engines
  through the side channel.

### Output and logs

- **Output rules style and rewrite logical lines.** `outputRules` matches the first rule
  whose regex hits a whole visible logical line joined across wrapped rows (first rule
  wins, invalid rules reported and skipped), and can tint, bold or `replace` the line
  with regex capture groups, clipped to the cell grid. The builtin, Alacritty and WezTerm
  engines all report row-wrap flags; the optional engines are covered by the engine
  parity tests.
- **Session logging is one rotated file per pane.** `sessionLog` appends each pane's output
  to `sessions/<surface id>.log` with a single rotation at 8 MiB; scrollback itself stays in
  memory, and the AppKit shell reads neither key.

### Layout, workspaces and tabs

- **Multiple windows, pane zoom, swap and move are in.** Windows are a core model with
  per-window selection and persisted geometry; a pane can be maximised, swapped or moved
  between splits. Tab tear-off works across panes and windows in the portable shell.
- **Sidebar polish is partial.** Groups can be created, renamed, collapsed and
  picked from a fixed colour cycle; workspaces show an icon if one is stored and
  a colour bar. The portable window has a sidebar filter, a colour/icon cycle and one
  row per agent; there is no free-form colour or icon picker.
- **Tab overflow lands as a scrollable strip.** The strip scrolls with the wheel and a
  `»` button opens the hidden tabs. Rename and drag-reorder are in.
- **Menus are native on macOS and Windows.** `berth-gui` puts real `NSMenu`s in the
  macOS system menu bar and a real `HMENU` on each Windows window, both with the chords
  drawn beside each label; Linux keeps the painted in-window bar because winit exposes no
  menu API and GTK is deliberately absent. The AppKit shell uses the native menu bar, and
  its right-click menu offers only Copy, Paste and Select All (no tab/pane actions).
- **One icon, three formats.** `packaging/berth.svg` is the master; `make icon` turns it
  into `packaging/Berth.icns` for the macOS bundles, and `packaging/berth-icon.png` and
  `packaging/berth.ico` are generated from it for Windows and Linux. The portable window
  sets the PNG as its window icon at runtime and `build.rs` embeds the `.ico` as the
  executable's icon resource, so Explorer, the taskbar and the title bar all show it. A
  cross-compiled Windows build needs `windres` (or the MSVC resource compiler) on the
  build host; CI builds on `windows-latest`, where it is present.
- **No divider cursor change in AppKit.** The portable window switches to a resize cursor
  over dividers; the AppKit split views keep the arrow.
- **Window geometry is persisted** in `Window.bounds`. A second launch does not hand off:
  it finds the busy endpoint and exits, telling you to close the other instance or pass
  `--socket`.
- **Copy mode is vi-only.** `copyMode` opens a modal selection
  with `h`/`j`/`k`/`l`, words, counts, `g`/`G`, paging, visual selection and `y`; there
  is no `/` search, no block selection and no `vi` operator-pending grammar (`d`/`c`).
  The buffer is captured when the mode opens, so output that arrives mid-session is not
  selectable.
- **Paste history is portable-only and session-only.** `pasteHistory` keeps twelve
  entries in memory, never on disk, and records the user's own copies and pastes but not
  OSC 52 writes from a program. The AppKit shell has no such action, so the shared
  `pasteHistory` key in `config.json` is ignored there and `Cmd+Shift+V` pastes through
  Ghostty instead.

### Agents, attention and notifications

- **Copilot resumes from a hook.** `berth hooks install copilot` writes
  `~/.copilot/hooks/berth.json`; its known events arrive after the first turn,
  so a session quit before any turn has no id to resume.
- **Command Code's short alias differs on Windows.** The CLI is `cmd` on
  Unix, `cmdc` on Windows and `command-code` everywhere; `cmd` deliberately does
  not match the Windows `cmd.exe` shell. `berth hooks install cmd` writes
  `~/.commandcode/settings.json`, and its `SessionStart` hook carries the session
  id immediately.
- **A harness restores only after its hooks are installed.** The session id
  that makes a resume possible arrives from a hook, so an agent that ran without
  one saves no id and comes back as a bare shell on the next launch. That
  conversation is not recovered. Install hooks before relying on restore:
  `berth hooks install all`, or the Settings row. A settings file that a
  dotfiles manager symlinks into place is written through the link, so the
  install reaches the synced copy instead of replacing the link.
- **Restore needs a saved session id, not just a provider.** An agent whose
  hooks never fired has no resume payload. Berth cannot rebuild a command for it
  from the provider alone without risking the wrong conversation, so that pane
  returns as a plain shell with the agent row marked `not resumed`.
- **Detection is process-name only.** A provider is recognised from the
  foreground process name and argv; an agent whose CLI name changed, or one
  running through a wrapper script, is not detected.
- **Notifications live in the attention list and the inbox.** `⌘I` lists
  unacknowledged notifications (Enter jumps and acknowledges, `Ctrl+A` acknowledges
  all, `f` cycles all / needs you / errors, `g` groups by workspace). The list is
  reachable from the menu bar and palette, not the sidebar.
- **Banners, badges and click routes are per platform.** Every notification the core
  emits reaches the desktop through `SurfaceOps::notify_os`, so an agent that needs
  input banners on macOS, Linux and Windows. Windows posts an Action Center toast
  through the WinRT toast API on an installed copy (the MSI start-menu shortcut carries
  `dev.berth.gui` as its AppUserModelID) and falls back to a `Shell_NotifyIcon` balloon
  for a portable copy; both support the click route, plus a taskbar badge with the
  unacknowledged count, a flash while the window is behind another, and a jump list
  with New Window and Quick Terminal. Linux uses `notify-send --wait` with an action
  for the click route, and macOS uses `UNUserNotificationCenter` on a signed bundle with
  `osascript` fallback, plus a dock badge and menu-bar attention item. Sound is
  controlled by `notificationSound` (default true); a tray icon on Windows carries
  Show, Quick Terminal, New Window and Quit. `notify_os` in the headless shell still
  prints to stderr, and the AppKit shell has no dock badge/menu-bar item of its own.
- **Mute has a Settings row.** `muteProviders` silences desktop notifications, and the
  **Agent banners** row toggles it for every provider through `agent.mute` without a
  relaunch; a per-provider list is still hand-written in `config.json`. The **Licenses**
  row opens a read-only panel with the project MIT license and the bundled
  `THIRD-PARTY-NOTICES.md` text. Usage needs a
  client to report it: `agent.usage` exists, the sidebar shows one agent's numbers, and
  `agent.usage_summary` / `berth usage` sum a workspace, but the bundled hooks do not
  report tokens or cost yet.
- **The inbox is a capped window.** `⌘⇧E` opens the portable window's inbox, and
  `agent.inbox` serves the same entries over the socket. The core keeps the newest
  1000 and drops the oldest, and the snapshot carries them, so a relaunch keeps the
  history. The AppKit shell has no panel. The panel lists the newest 200; `berth
  inbox --workspace/--agent` filters, and nothing filters by level.

### Session and lifecycle

- **Scrollback restore is opt-in, clean-exit and crash-divider aware.**
  `scrollbackRestore` saves each pane's screen (capped at 64 KiB) and replays it. When
  the window starts `berthd` with the key on it passes `--save-screens`, so a clean
  shutdown writes `last-screens.json` (0600 on Unix, consumed once after a successful
  spawn; service-unit daemons omit the flag); after a hard daemon crash the window
  replays its cached screen above a fresh shell behind a divider, never rerunning the
  task. With the key off the window neither writes nor replays a screen. The AppKit
  shell does not read the key.
- **A relaunch adopts the live terminal in the portable window.** `berthd` owns the
  PTYs, the window starts or connects to it, verifies the `hello` protocol, adopts live
  surfaces across a restore, and replaces a stale-protocol daemon after asking it to
  `shutdown`. A daemon crash respawns each live surface as a fresh shell (its last
  screen behind a divider when `scrollbackRestore` is on; a later crash can save the
  recovered screen again), marks its agents errored and never reruns the agent command. Service entries live in `packaging/` (systemd,
  launchd, Windows Task Scheduler). The AppKit shell still respawns from its saved cwd
  and argv and keeps its PTYs in one process.
- **Saved layouts live in `layouts.json`.** `layout.save` writes the file and the
  portable window reloads it before a palette or `layout.open` read, so a hand edit
  applies without a relaunch; a corrupt file is reported and left on disk. A layout
  saves every tab of each pane and its active tab index, and the AppKit shell reads no
  layouts.
- **Autosave is debounced.** A change is written 500 ms after the last event, and
  the same snapshot is appended to `journal.ndjson` (five kept). A crash inside
  the debounce loses the last interaction; a corrupt newest entry falls back to
  the older snapshots, not a replay of structural events.
- **Single-instance handoff raises the window on Windows only.** A second launch
  detects the live endpoint and refuses to rebind it. On Windows it also finds the
  running instance's hidden window and posts an activate message, so the window comes
  forward instead of the launch failing; on Linux and macOS it still exits with
  `endpoint busy` and points at `--socket`.

### Platform and distribution

- **Wayland and X11 are both smoke-tested** (`gui-smoke.sh` under Xvfb and a
  headless Weston session); the Windows and macOS CI jobs also render one frame and
  keep it as an artifact. Mixed-DPI placement, work-area insets and scale changes are
  covered by unit tests; a physical hotplug still needs a display to exercise.
- **Linux and Windows packages.** Releases attach an AppImage, a Debian `.deb`, an RPM,
  an Arch `PKGBUILD`, and a per-user Windows MSI built from
  `packaging/windows/berth.wxs`; the MSI registers autostart and the winget manifest
  lives in `packaging/winget/`. The Linux packages install the systemd user unit and
  the XDG autostart entry. The MSI is unsigned and there is no Windows auto-update yet,
  so SmartScreen warns on first run; the macOS app carries Sparkle. AUR submission is
  manual.
- **Android arm64 (0.33.0) is an early sideload port.** The APK is debug-signed and no
  device or emulator has exercised the runtime in CI; clipboard and the wallpaper picker
  are compiled out, and soft-keyboard typing is unreliable on NativeActivity.
- **HiDPI and multi-monitor** are exercised through winit's scale factor, the font
  rebuild on scale change and unit tests for mixed-scale quick-terminal placement; a
  hardware hotplug remains manual.
- **The Windows taskbar mirrors the session.** The window's button shows the highest
  OSC 9;4 progress among its panes, a badge with the unacknowledged-notification count
  (red for an error, amber for a wait), and a flash until the window is focused. The
  jump list carries New Window and Quick Terminal. The badge count is per window, and a
  notification with no workspace is attributed to the active window.
- **Windows 11 default-terminal handoff is designed, not built.** A console that
  `cmd` or `pwsh` starts cannot be adopted by the current surface model, which
  spawns every pane's process itself. The contract, the adopted-surface design and
  its acceptance criteria are in
  [docs/12-windows-default-terminal.md](12-windows-default-terminal.md).

## 2. `berth-headless` (portable shell)

- `berthd` is the packaged surface host the portable window starts or attaches to;
  `berth-headless` itself has no GUI, tray or window.
- Scrollback defaults to 10,000 lines per surface and is configurable; daemon-backed
  restore/replay is configured in the window (`scrollbackRestore`).
- **Remote clients get pushed events; local `SurfaceOps` still offers reads.**
  The daemon attach stream pushes `output` and `exit`, which the window turns into
  wakes; a local `PtyHost` also wakes through its waker. `SurfaceOps` still has no
  `surface_exited` callback, so a third-party shell must read exit state. Bell, OSC
  title/cwd, progress, clipboard and notification requests arrive through `screen_meta`
  at the event-loop tick.
- `notify_os` prints to stderr; the window's `GuiOps` delivers the desktop banner.
- `berthd` saves its screens on SIGTERM/`shutdown` when launched with `--save-screens`;
  the window snapshots the session on SIGINT/SIGTERM. `session.save` remains explicit
  over the socket.
- Linux/Unix PTYs are manually tested; Windows ConPTY and macOS PTYs are
  CI-only.
- `send_text` is deliberately raw; clients must send `\r` or use `send-key
  enter`.
- Key encoding covers the documented named keys and the kitty keyboard protocol;
  modifier-only key events and other xterm modifier combinations are not modelled.
- Debian/Arch packages exist and service templates ship in `packaging/`
  (`berthd.service`, `dev.berth.berthd.plist`, `berthd-task.xml`), not auto-installed
  by the packages. The log keeps one rotated file.

## 3. Portable core, transport, server and CLI

- **Local endpoints only.** Unix domain socket or Windows named pipe; no TCP,
  TLS, SSH tunnel helper or remote transport.
- **Token auth is the authorization model.** `local` needs a token for
  mutations; `trusted` bypasses it; `off` denies. Unix endpoints reject a
  different peer uid before the token check, and Windows named pipes compare the
  client process-token SID with this process's user SID. Clients identify
  themselves with `system.hello`; `system.clients` reports live connections and
  an audit trail appends one NDJSON record per request when the shell configures
  `audit_path` (the portable window and `berth-headless` use
  `<logs>/audit.ndjson`). The server caps concurrent connections (default 32)
  and gives each connection a request token bucket (default 100/s, burst 200);
  both live in `ServerConfig`.
- **Tokens live in a 0600 file**, not in child environments. `trusted` mode
  intentionally has no token check.
- **Socket ownership is locked.** `Server::start` takes an exclusive OS lock on
  the endpoint's lock file (beside the socket on Unix, derived from the pipe
  name under the per-user temp directory on Windows) before probing, binding or
  unlinking; only the handle that bound the endpoint unlinks it. A stale lock or
  socket left by a crashed owner is reclaimed; the `connect()` probe remains as
  a fast path for an older instance that predates the lock.
- **CLI is complete for the documented methods.** Tabs, pane focus/close,
  surface rename/close, session save, workspace rename/select, tab move and the
  group commands exist; when no window answers, `ping`, `ls`, `read`, `send` and
  `close-surface` fall back to `berthd`.
- **Typed Rust client.** `berth-client` wraps the hello, capabilities, clients,
  workspace/agent/notification/snapshot results and the event stream, with
  `crates/berth-client/examples/list_workspaces.rs` as the example. Other
  languages use `docs/schema/berth.schema.json` or the generated Swift bindings;
  there is no TS or Python client package yet.
- **Protocol negotiation is server-side in `system.hello`.** A stated protocol
  other than `PROTOCOL_VERSION` returns `unsupported` with `data.supported`; an
  absent protocol stays accepted for older clients and there is no downgrade.
  The daemon `hello` rejects a stated `DAEMON_PROTOCOL` mismatch with
  `unsupported`.
- **Windows named-pipe path is per-user but still one global name**; multiple
  profiles/instances share the collision risk.
- **Service entries ship as templates.** `packaging/systemd/berthd.service`,
  `packaging/launchd/dev.berth.berthd.plist` and `packaging/windows/berthd-task.xml`
  exist for a reboot to bring `berthd` up before the window. The Linux packages install
  the systemd user unit and XDG autostart, the MSI registers the window in the per-user
  `Run` key, and the macOS bundle carries the app; there is no macOS launchd autostart
  entry for the window itself.

## 4. macOS app (existing, not regressions)

The Swift/AppKit app still uses its own `SocketServer.swift`/
`CoreHandler.swift`; it has not been migrated onto `berth-server` through
UniFFI. The shell is parked in maintenance ([14-swift-shell-parked.md](14-swift-shell-parked.md));
1.0 ships `berth-gui` as the macOS app, and the notes below are maintenance/gap
tracking, not 1.0 deliverables. Known gaps already tracked in the macOS docs:

- Group management UI (create/rename/color) is absent even though
  `group.create/update/delete` exist.
- In-terminal search is a find bar over Ghostty's own incremental search (`Cmd+F`),
  with next/previous and a match count; it has no regex or whole-word toggles, and it
  covers the focused surface only, not the other panes of the workspace. Prompt
  navigation (`Cmd+Shift+Up/Down`) is Ghostty's `jump_to_prompt`, so it has no gutter.
- No tab rename UI, tab drag-reorder, or tab overflow handling.
- Geometric focus is implemented: arrow-key spatial navigation sends
  `surface.activate` (`AppDelegate.focusDirection`, `WorkspaceWindow.surfaceInDirection`).
- Agent mute and multi-agent workspace rows are incomplete; banners have no
  per-provider mute.
- Journal stores whole snapshots, not replayable structural events; a crash can
  lose the last ~500 ms. This is a decision now, not a gap: a PTY cannot be rebuilt
  from structural events, and `docs/03-protocol.md#session` says so.
- Protocol acceptance runs without a window: `scripts/m2-acceptance.sh` starts
  `berth-headless` when no app answers. The GUI itself still has only the frame
  smokes, so window-level interaction is not scripted.
- No terminal accessibility model; VoiceOver sees the sidebar and panels only.
- Socket hardening: peer-uid and the token file are in the core and portable
  path, not in this shell's own `SocketServer.swift`, so the Swift app still
  exposes `BERTH_TOKEN` to children.
- The 0.14 Instruments trace covers `berth-gui` only. The Swift shell has no profiling
  run, and the portable numbers need a rerun once 0.15 touches the renderer.
- Scrollback is intentionally not restored.
- Most `config.json` keys are read only by the portable window
  (`fontFamily`, `closeExitedPanes`, `restoreLaunchFlags`, `copyOnSelect`,
  `scrollbackLines`, `graphics`, `shell`, `resumeArgs`, `muteProviders`,
  `sidebarWidth`); the Swift shell reads `shortcuts`, `fontSize`, `fontScale`,
  `compactSidebar`, `theme`, `opacity`, `backgroundBlur`, `socket`, and keeps
  `profiles`/`commands` as raw JSON.

## 5. Explicit non-goals (intentional, not gaps)
From [docs/01-vision.md](01-vision.md#4-non-goals-for-v1):

- Browser panes, cookie import, agent-driven web automation.
- SSH workspaces, remote tmux mirroring, cloud VMs.
- iOS companion, push notifications, teams/multiplayer.
- Plugin marketplace, TUI mode, custom command DSLs.
- Feature parity with cmux.

Deferred until after v1: webview panes, cloud, plugins and telemetry. The macOS
portable window carries Sparkle auto-update in release builds (branch builds omit
it when the key is not configured). The renderer decision is settled: winit + `vt100` +
cosmic-text, with a side-channel scanner for graphics, so there is no planned
move to GTK4 + `libghostty-vt`.

## 6. Coverage summary

| Surface | Automated | Manual / CI |
| --- | --- | --- |
| `berth-core`, `berth-transport`, `berth-server` | Unit + integration tests | Linux local; Ubuntu/macOS/Windows CI |
| `berth-cli` | Integration round-trip | Linux local; CI |
| `berth-headless` | PTY integration test + OSC/meta unit tests | Linux local; CI |
| `berth-gui` | Geometry, view-model, font, config, keymap, mouse, link, panel, a11y and journal tests | PNG frames on Windows/macOS CI; Xvfb + headless Weston smoke and artifacts on Linux CI; release archives per platform |
| macOS app | Swift tests + build in CI | manual daily use |

## 7. Recommended order

The roadmap supersedes this list; it is kept as the ordering the gap analysis
arrived at:

1. **Terminal floor in the portable window** (0.15): Kitty keyboard, synchronized
   output, styled text and OSC 8, focus reporting, cursor shapes, ligatures, reflow.
2. **Window model** (0.16): multiple windows, pane zoom, tab tear-off, broadcast input,
   geometric focus, persisted geometry.
3. **Shell integration and recall** (0.17): OSC 133 prompt marks, AppKit search, copy
   mode, paste history, quick terminal.
4. **Durability and agent depth** (0.18): detached PTY host (decided, `berthd` in
   [16-durability.md](16-durability.md)), agent inbox, cost meter, more providers,
   headless test loop.
5. **Distribution** (1.0): notarization, Sparkle, Homebrew cask, AppImage, AUR metadata,
   Windows package and autostart landed in the 1.0 line; external AUR, winget and
   Homebrew publication are manual.
6. **Kitty protocol depth:** shared memory, z-index and direct placements, only
   if a tool in use needs them.
