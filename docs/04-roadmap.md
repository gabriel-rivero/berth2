# Berth — Roadmap

Schedule assumes one developer, evenings + weekends, on an Apple Silicon Mac. Dates are *ordering*, not promises. Each milestone ends with a demoable app; no milestone may leave `main` unable to run a terminal.

M0–M4 are closed at **0.14.1**, and the pull-forward milestones have shipped since: 0.15
(the terminal floor), 0.16 (the window model), 0.17 (shell integration and recall,
finished by 0.21.1), 0.18 (durability and agent depth, closed by 0.32.0), and Android
arm64 in 0.33.0. What is left is distribution (1.0). The evidence for every item below,
including what competitors ship and what the code actually does, is
[docs/11-competitive-gaps.md](11-competitive-gaps.md).

## Shipped

| Milestone | Shipped | What closed it |
| --- | --- | --- |
| **M0 Foundations** | before 0.9 | GhosttyKit host, Metal surface, input/IME/clipboard, config passthrough; the M0 smoke checklist in `docs/05-build.md` is the standing check. The last display defect closed in 0.8.4. |
| **M1 Workspace shell** | before 0.9 | Split tree with weights, per-pane tabs, sidebar metadata, session restore incl. cwd and weights, palette, editable shortcuts. |
| **M2 Core + protocol** | before 0.9 | `berth-core` model/router/events, UniFFI bridge, authenticated NDJSON transport, replay ring, subscriptions, backpressure, CLI, generated schema; `scripts/m2-acceptance.sh` drives the real app. |
| **M3 Agent layer** | 0.8.x | Typed `AgentSurface` state machine, attention ladder, one-second passive detection, `berth run`, resume payloads, agent-aware restore. |
| **M4 Daily driver** | 0.9–0.14 | Perf budgets met (cold start 135–143 ms, idle ~0 % CPU, 161 MB at 8 panes), crash hardening, hooks for five providers, notarization script ready. |
| **0.18 Durability and agent depth** | 0.29–0.32.0 | Detached `berthd` owning the PTYs with attach/adoption, clean shutdown screen save, crash recovery with fresh shell and last-screen divider, provider hooks and skill targets for Gemini/Cursor/Amp, inbox, cost meter, notification depth, accessibility panels and high contrast, and the remaining 0.17-known-gaps follow-ups. |
| **Android arm64** | 0.33.0 | `berth-gui` builds as a `cdylib` for `aarch64-linux-android` and loads into a NativeActivity shell; CI builds and debug-signs a sideload APK beside the desktop archives. |

The three defects that daily use found (split-resize feedback crash, detection deadlock,
half-size rendering on 1× displays) are fixed and recorded in `CHANGELOG.md`. The
diagnostics that found them stay.

### M5 close-out

The M5 pull-forward list is closed. Items that finished:

- **Group management** — create/rename/colour in the portable window (0.13), via
  `group.create/update/delete`.
- **Agent mute, multi-agent counts, usage** — `muteProviders`, `agent.usage`, and a
  count on a workspace row (0.13).
- **Socket hardening** — peer-uid check, token in a 0600 file instead of the child
  environment, `trusted` mode warns (0.14).
- **Perf and notarization** — the Instruments trace and §9 budgets (0.14).
- **Portable parity** — search, rename/reorder, accessibility tree, kitty/sixel/iTerm2
  graphics, .deb and PKGBUILD. Remaining AppKit parity stays out of 1.0; the shell is
  parked ([14-swift-shell-parked.md](14-swift-shell-parked.md)).

Items that did **not** close, and where they went:

| Item | Now |
| --- | --- |
| Geometric focus | 0.16 |
| Journal stores snapshots, not replayable events | 0.18, decided 0.30.0 |
| Headless app-test loop for the real GUI | 0.18, protocol loop 0.30.0; GUI frame smokes remain |
| Notification list filters, bulk ack, dock badge | 0.18, closed 0.32.0 (filters 0.30.0, badge/menu-bar 0.32.0) |
| Windows notifications are a balloon, not a packaged toast | 0.18, balloon + click route in 0.32.0; real toast in 1.0 |

## The 1.0 bar

1. Two consecutive weeks of personal use with no fallback to another terminal. **Met
   2026-12-09**, after three weeks of exclusive use, solid since the fixes at the end of
   the second week. This is M4's acceptance criterion; it gates 1.0, not a release
   number.
2. A terminal that passes the protocol floor in §1 of the gap analysis, on both shells.
3. More than one window, and a pane you can maximise.
4. Installed by someone other than me, on three platforms, updating itself, with the
   socket contract frozen at v1.

## 0.15 — Terminal floor (≈3 weeks)

Goal: stop being a 2019 terminal in a 2026 shell. Every item is portable-only unless
tagged; the AppKit shell inherits these from Ghostty already. Work through the list in
this order, one item per session: item 1 builds the CSI side-channel scanner that items
2 and 3 reuse, and each item lands with its tests and a changelog entry.

1. **Synchronized output (DECSET 2026)** — landed in 0.15.0. The PTY reader's CSI
   side channel records begin/end, `screen_view` carries the flag, and the window keeps
   the previous frame until the program ends it or 500 ms passes, so full-screen TUIs
   stop tearing and a crashed client cannot freeze the pane.
2. **Kitty keyboard protocol** — landed in 0.15.1. The scanner tracks the flags a
   program pushes, sets or pops (with separate main and alternate-screen stacks),
   answers `CSI ? u`, and the encoder honours the flags: `CSI u` for modified keys and
   disambiguated Escape, release and repeat events, alternate keys and associated text.
   Modifier-only key events are not reported. Agents and Neovim/Helix bind it.
3. **Styled text** — landed in 0.15.2. SGR 9/29 strikethrough, SGR 4:1..5 underline
   styles (single, double, curly, dotted, dashed), SGR 58 underline colour, and OSC 8
   hyperlink spans are recorded on the cells they style. Hover underlines a hyperlink
   and Cmd/Ctrl-click opens it; text URL detection is the fallback.
4. **Cursor and focus** — landed in 0.15.3. DECSCUSR selects block, underline and bar
   cursors with their blink state, CSI ?1004 reports focus in/out for the focused pane,
   and an OSC 52 read opens a confirmation dialog before returning the clipboard.
5. **Fonts and ligatures** — landed in 0.15.4. Adjacent cells with the same style are
   shaped as one run, so a face with ligatures draws them. `fontWeight`, `lineHeight`,
   `fontFeatures` and per-face `fontMetrics` are read from `config.json`, and SGR 5 text
   blinks.
6. **Appearance and zoom**: landed in 0.15.5. `theme` picks `berth-dark` or
   `berth-light` and persists, `opacity` fades the window on macOS, and
   `backgroundBlur` reaches Ghostty in the AppKit shell. `Cmd/Ctrl + =`, `-` and `0`
   zoom the font on both shells for the session; `fontSize` stays the base.
7. **Resize reflow**: landed in 0.15.6. A column change captures the grid with a newline
   only where the program broke the line, replays it at the new width, and restores the
   cursor and the input modes, so shrinking a pane re-wraps history instead of cutting
   it. Alternate-screen programs keep the plain resize because they redraw on SIGWINCH,
   and images skip it because their anchors are line-based.
8. **Bell**: landed in 0.15.5. `bell` selects `none`, `visual` (the default pane-border
   flash) or `audio`, which plays the system bell sound. A repeated bell rings once per
   batch, not once per frame.

**Done when:** `nvim`, `lazygit`, `yazi`, `htop` and a Claude Code session render and
respond identically to stock Ghostty at the same size, and a scripted transcript of each
sequence above produces the documented state.

## 0.16 — Window and pane parity (≈2 weeks)

Goal: the layout model cmux and every other terminal already have.

**Landed in 0.16.x** (protocol, core, persistence, CLI and both shells): multiple
windows with per-window sidebar selection and geometry, pane zoom/swap/move, tab
tear-off across panes and windows, a scrollable tab strip with an overflow menu,
broadcast input, geometric focus, sidebar filtering and one row per agent, an
in-window menu strip and status line with a resize cursor, right-click tab/pane
actions, and a v1→v2 session migration that keeps existing layouts. The AppKit shell
gained the window registry, pane zoom, geometry persistence and the new menu items;
its broadcast flag is not yet wired into the key path, and RTL chrome plus the
sidebar colour/icon picker remain.

- **Multiple windows** in both shells: `window.create/list/close/select` in the protocol,
  windows in the session snapshot, per-window sidebar and workspace selection, CLI
  commands.
- **Pane zoom**: maximise the focused pane and restore the tree, with the state visible
  in the status bar and surviving restore.
- **Tab tear-off**: drag a tab out to a new window, and move surfaces across panes and
  windows from the CLI (`surface.move` gains a window/pane target). Restart and duplicate
  a tab from the palette and the tab menu.
- **Tab overflow**: scrollable strip plus an overflow menu, replacing the current
  squeeze-and-truncate behaviour.
- **Broadcast input**: type into every pane of the workspace, off by default, with a
  persistent banner while it is on.
- **Geometric focus**: arrow-key spatial navigation (M5 carryover).
- **Window state**: persist geometry, monitor and sidebar width; a second launch brings
  the first window forward instead of exiting.
- **Sidebar depth**: filter, one row per agent, colour and icon picker, and right-to-left
  shaping for rows, tab labels and panel text (terminal panes already do this).
- **Menus, status bar and pointer**: a menu bar and a status line that shows chord mode,
  broadcast state, pane zoom and the focused pane's cwd and branch; a resize cursor over
  dividers; right-click menus on tabs and panes; pane swap and move between splits.

**Done when:** three windows with nested splits survive quit and relaunch with geometry
and focus intact, and a pane can be zoomed, broadcast to, and torn into a window without
the CLI.

## 0.17 — Shell integration and recall (≈2 weeks)

Goal: the prompt becomes a place in the buffer, not a string in a stream.

- **OSC 133/633 prompt marks** in the portable parser: prompt start, command start, exit
  status and duration; a gutter mark per command and click-to-jump between prompts.
  Without command blocks; that is a renderer change and stays out. **Landed in 0.17.0**
  as prompt start, command start and exit status: the reader records each mark against
  its absolute grid line, `screen_view` carries the visible ones, the portable window
  draws a green or red tick per prompt plus a dim mark where output began, a gutter
  click brings that command to the top of the pane, and `previousPrompt`/`nextPrompt`
  walk them (`Cmd+Shift+Up`/`Down`, `Ctrl+Shift+Up`/`Down`). **Finished in 0.21.1**: the
  reader times the gap between `C` and `D` itself, because no documented dialect puts a
  duration on `D` (FinalTerm, iTerm2, kitty and VS Code all define it as `D;[status]`),
  and that timing is shown in the status line as `1.5s · ok` for a few seconds when a
  jump or a gutter click lands there. The gutter costs columns only in a pane whose shell emits marks, and the
  AppKit shell inherits Ghostty's own shell integration rather than this gutter.
- **Search parity**: search in the AppKit shell; regex and whole-word toggles; search
  across the panes of a workspace, not just the focused scrollback. **Landed in 0.17.0**:
  the portable panel compiles a literal or regex query once per keystroke, applies a
  whole-word test on the same character class a double-click uses, runs over every pane
  in the visible workspace, tints all hits with the selected one in the accent, and
  focuses the owning pane before jumping. The AppKit shell gained a find bar over
  Ghostty's own search (`Cmd+F`), with next/previous and a match count.
- **Copy mode**: vi-style keyboard selection, motions, yank in the portable window.
  **Landed in 0.17.0**: a modal key capture in front of the chord table, with
  `h`/`j`/`k`/`l`, word and line motions, counts, `g`/`G`, paging, a visual selection and
  a yank from a buffer captured on entry, so a selection can span more than one screen.
  The cursor is an absolute line, so it survives scrolling; a click moves it, and the
  wheel keeps the painted tint on the right rows. The AppKit shell uses Ghostty's own
  copy-mode bindings and needs nothing here.
- **Paste history**: the last N clipboards with a picker, never persisted to disk.
  **Landed in 0.17.0**: `pasteHistory` keeps twelve entries in memory, newest first, with
  move-to-front dedupe, a byte cap and a label clipped at record time. It records the
  user's copies and pastes, not OSC 52 writes or copy-on-select. On macOS the chord
  overlaps the fixed paste binding, so an empty history falls back to a plain paste.
- **Quick terminal**: a global-hotkey dropdown window per display, both shells.
  **Landed in 0.17.0** for the portable window: `quickHotkey` is an OS-wide chord, the
  dropdown is a `WindowKind::Quick` window that floats, hides on focus loss, toggles on
  the chord and is excluded from the session file, with `quickPlacement`/`quickHeight`
  setting where it sits. It has its own spawned workspace, and `window.quick` leaves
  `selected_window` alone so opening it cannot steal the window the user is in. The
  AppKit shell opens it from the Terminal menu but registers no OS-wide chord.
- **Commands and profiles**: user-defined commands from `config.json`, recent-choice
  ranking, named launch presets that replace the single `shell` key (argv, env, cwd,
  shell, label) on both shells, and saving the current tree as a named layout.
  **Landed in 0.17.0** as the shared `launch` module: profiles and commands parse in the
  core, so the palette, `berth new --profile` and `berth profiles` all resolve the same
  definition; `layout.save`/`layout.open` round-trip a workspace tree with fresh pane
  ids. **Finished in 0.21.1**: the core remembers which launch was opened last, so
  `launch.list` — and therefore `berth profiles` and the portable palette — orders
  profiles and commands by what the user reaches for, without either shell keeping its
  own copy of that ordering. The AppKit palette is still not wired.
- **Output rules and logging**: regex rules that style matching lines, as ConEmu's
  Highlight and iTerm2's Triggers do, and a per-pane session log written to a file.
  **Landed in 0.17.0** for the portable window: `outputRules` tint a whole visible row
  (first match wins, invalid rules reported and skipped) and `sessionLog` appends each
  pane's output to `sessions/<id>.log` with a single 8 MiB rotation. The AppKit shell
  reads neither key yet.
- **Scrollback restore**: opt-in and capped by bytes, so a relaunch keeps the last screen
  of a pane instead of only its cwd. **Landed in 0.17.0** for the portable window:
  `scrollbackRestore` captures each pane's screen on a clean exit, capped at 64 KiB,
  replayed with CRLF per line and skipped for alternate-screen programs; the saved copy
  is consumed by the replay.
- **File drops**: dropping files and folders on a pane types their quoted paths.
  **Landed in 0.17.0** for the portable window, with per-shell quoting, batching and
  bracketed paste; paths with control characters and drops into full-screen programs are
  refused rather than typed wrong.
- **Palette depth**: workspace, tab and group commands, and a palette that indexes the
  new actions. **Landed in 0.17.0** for the portable window: the palette is
  heterogeneous, indexing actions, profiles, commands, layouts and the live session
  (workspaces, tabs with their pane, groups), with per-window recency that never
  promotes a destructive action.

**Done when:** a failing command can be found by jumping prompt to prompt and reading its
status, a search in one pane reaches the others, a selection can be made without the
mouse, and a WSL/Git Bash/admin preset starts in one click. The first three hold in the
portable window; the fourth holds there for WSL and Git Bash through `profiles`, while an
admin preset is an elevated launch and stays after 1.0 with
[the rest of the elevated-pane work](#known-gaps-after-0170). The AppKit shell reaches none
of this through a picker yet; see [the Swift gap table](#not-implemented-in-the-swift-appkit-shell).

## 0.18 — Durability and agent depth (≈3 weeks) — closed at 0.32.0

Goal: an app update should not kill a running agent, and the typed agent model should
show its history.

- **Live process durability.** Decided 2026-12-11: a detached PTY host, `berthd`,
  with the portable window as its client. tmux/zellij is rejected as the primary
  mechanism because it would sit between every program and the 0.15 reader-side
  floor. The daemon owns the PTYs and the screen, the app keeps the domain state, and
  attach is a locked screen snapshot plus a reliable byte stream. The AppKit shell
  cannot join until Ghostty exposes an external PTY. Slices 1–5 shipped in
  [docs/16-durability.md](16-durability.md): the window starts or connects to the
  daemon and adopts the live surface across a relaunch, verifies the protocol
  handshake and restarts a stale daemon, saves screens on clean SIGTERM/shutdown
  when `scrollbackRestore` is on, and recovers a crashed daemon with a fresh shell
  and the cached last screen behind a divider, never rerunning the task. Herdr's
  recovery contract is kept verbatim: a kept terminal recovers with a fresh shell
  and **never reruns the task**, a normal exit still ends it, and the lost
  program's last screen is shown above the new shell behind a divider, consumed
  once ([docs/13-herdr-teardown.md](13-herdr-teardown.md) §4).
- **Agent inbox**: persist the per-agent timeline (state transitions, notifications,
  cost) and show it in a panel; the events already exist, this is storage and UI.
  **Landed in 0.29.0** for the portable window: the core records registration,
  transitions, notifications and acks, usage reports and reports to a parent in a
  capped inbox, the session snapshot carries it, `agent.inbox` returns it newest
  first, and `cmd+shift+e` (`ctrl+alt+e`) opens the Inbox panel with a jump to the
  workspace and pane. Older entries fall off at 1000. The AppKit shell has no panel
  yet; see [the Swift table](#not-implemented-in-the-swift-appkit-shell).
- **Cost and token meter** per workspace, from `agent.usage`. **Landed in 0.30.0**:
  `agent.usage_summary` sums the agents in one workspace (or all of them) and the
  portable window prints `$1.20 · 13k tok` beside the working chip, refreshed from the
  same state the sidebar reads. `berth usage [--workspace]` answers the same question
  from a pane; the sidebar row still shows one agent's own numbers.
- **Provider coverage**: add the providers that hook without per-project configuration
  (Gemini CLI, Cursor CLI, Amp) to the current four, and detect a provider behind a
  wrapper script or a renamed argv. Alongside the table, ingest **OSC program status**
  (herdr's 7501) and **program resume** (7577) as additional *sources* into the existing
  typed states, so a script or an unknown CLI reports `thinking`/`waiting_input`/`done`/
  `errored` with no hook at all. The OSC dispatcher already exists in
  `berth-headless`; this is a mapping, not a new model. **Detection landed in 0.30.0**:
  the three are in the provider table with their own glyphs, so a Gemini, Cursor-agent
  or Amp pane is recognised and typed. Their hook files are not written yet, and no
  resume argv or bypass flag is guessed: a wrong spelling would restore the wrong
  conversation, so those stay out until pinned. The OSC sources landed in 0.26.0.
- **Harness skills for the new providers.** `berth skills install` ships a
  `berth-terminal-control` skill for Claude Code, opencode, Copilot, Command Code,
  Gemini CLI, Cursor CLI and Amp; ``berth wait``, ``berth report`` and `berth inbox`
  are in the skill body and the CLI. The remaining targets landed in 0.32.0.
- **Journal**: replayable structural events, or an explicit decision to keep snapshots
  and say why in the protocol doc. **Decided in 0.30.0**: snapshots stay, and
  [03-protocol.md](03-protocol.md#session) states why (a PTY cannot be recreated from
  structural events), so the journal is a bounded crash tail rather than a replay log.
- **Headless app-test loop** for the real GUI, so acceptance runs on CI (M5 carryover).
  **Landed in 0.30.0** for the protocol: `scripts/m2-acceptance.sh` starts
  `berth-headless` on a private socket when no app answers, so the whole create-type-read
  contract runs with no display. The GUI itself still has only the frame smokes.
- **Push instead of polling**: the detached daemon's attach stream pushes `output` and
  `exit` events through the client waker, and a graceful session snapshot runs on
  SIGINT/SIGTERM for both the window and `berthd` (which saves screens on SIGTERM when
  `--save-screens` is on). Local screen-meta reads stay a request at the event-loop tick,
  by design; there is no polling timer.
- **Notification depth**: filters, bulk acknowledge, dock/taskbar badge, optional sound, a
  macOS menu-bar item, a mute row in Settings, and a notifications entry reachable from
  the sidebar. Activating a banner selects the workspace, pane and surface that raised it:
  **landed for macOS in the portable window** (workspace, pane, surface and both acks), on a
  signed bundle only, since macOS gives an ad-hoc build no notification identity.
  **Completed in 0.32.0**: Windows balloon clicks route to the same notification target,
  Linux uses `notify-send --wait` with an action, the macOS dock badge and menu-bar
  attention item mirror the unacknowledged count, `notificationSound` and its Settings row
  control sound, the attention panel filters by level or groups by workspace (`f`/`g`),
  and the **Agent banners** row mutes every provider through `agent.mute` without a
  relaunch.
- **Accessibility beyond the pane**: sidebar, tabs and panels in the AccessKit tree, and a
  high-contrast mode. **Sidebar and tabs landed in 0.30.0**; **completed in 0.32.0**:
  the active panel is a `Dialog` node with its query and selectable row nodes, and
  `highContrast` switches the palette to black surfaces, white text and yellow focus
  colours (Settings row included).

**Done when:** relaunching or updating the app leaves agent sessions alive, and a
workspace's inbox shows every transition since it was created, up to the 1000-entry
cap. **Met at 0.32.0**: the inbox and every other bullet landed by 0.30.0, the
remaining named hooks, skills targets, dock badge/menu-bar item and high-contrast mode
landed with the durability follow-ups in 0.32.0, and the portability window keeps its
sessions through relaunch and update, adopts a live surface, recovers a crashed daemon
with a fresh shell plus an optional last-screen divider, and serves the CLI without a
window through `berthd` ([docs/16-durability.md](16-durability.md)). The AppKit shell
is parked and owns its PTYs in one process; it is not part of this milestone's
acceptance.

## 1.0 — Distribution and the portable window (≈2 weeks)

Goal: a product, not a repository. 1.0 ships the portable window (`berth-gui`) on
macOS, Linux and Windows; Android stays the sideload APK from 0.33.0. The Swift/AppKit
shell stays parked in maintenance ([14-swift-shell-parked.md](14-swift-shell-parked.md));
its parity list is no longer 1.0 work. The work is ordered in five phases: contract,
distribution, platform coverage, docs, release. Each phase closes with its tests and CI
green.

- **Contract and transport (first):** freeze the protocol at v1 with semver; close the
  transport gaps — socket ownership lock (not a probe), per-client identity, audit trail,
  rate limit and client cap, server-side protocol negotiation; regenerate
  `docs/schema/berth.schema.json`; publish typed client crates with an example; add the
  protocol changelog.
- **Distribution:**
  - **macOS**: `berth-gui` is the distributed app — notarized Developer ID build,
    hardened runtime, Sparkle auto-update, Homebrew cask. The parked AppKit shell is
    built for maintenance but is not the shipped default.
  - **Linux**: AppImage beside the .deb, RPM and PKGBUILD; AUR submission; a systemd
    user unit and autostart entry; Linux aarch64 release asset.
  - **Windows**: MSI or winget package, real toast notifications, taskbar progress and
    jump lists, peer-SID check and a per-user pipe name, autostart. The Windows 11
    default-terminal handoff and elevated panes stay after 1.0 ([12-windows-default-terminal.md](12-windows-default-terminal.md)).
  - Every artifact carries `LICENSE`, `THIRD-PARTY-NOTICES.md` and `LICENSES/`, plus a
    release checksum manifest.
- **Platform coverage**: mixed-DPI hotplug tested, window smokes on Windows and macOS
  CI (not only Xvfb and Weston), system cursor for file drops on macOS/Linux,
  quick-terminal work-area insets, and row-wrap flags for the optional VT engines.
- **Docs**: every `config.json` key documented for both shells with a coverage test and
  a migration note for anyone on 0.x; CLI reference, man page and completions; re-audit
  `09-known-gaps.md` and `11-competitive-gaps.md`; release process, ADR index, notices,
  SPDX/trademark notes and the README product image.

**Done when:** a stranger can install the portable window on three platforms without
opening a terminal, the macOS app updates itself, and an editor plugin can be written
against a frozen v1 schema and published typed client.

## After 1.0 (ordered, not scheduled)

1. **Windows 11 default-terminal handoff and elevated instances** — design in
   [12-windows-default-terminal.md](12-windows-default-terminal.md); changes the process
   model (adopted surfaces and COM handoff), so it stays after 1.0.
2. **Session search** — find the workspace where that `pnpm test` failed, across all
   scrollback.
3. **Editor integration** — a `berth` shim so an agent in Neovim/Zed reports state
   without hooks.
4. **Remote clients** — mobile or web read-only view over the same event stream.
5. **Kitty graphics depth** (shared memory, z-index, direct placements) and **automatic
   profile switching** per directory, only if a tool or workflow needs them.
6. **Browser pane**, **SSH workspaces**, **remote tmux mirror** — only if the above is
   boring and stable.
7. **GPU backend for the portable window** — `wgpu` + `glyphon` behind a `gpu` feature,
   `softbuffer` staying the default until the numbers say otherwise. The shaping runs
   `cosmic-text` already computes become glyph-atlas quads, and the image paint pass
   ([10-graphics.md](10-graphics.md) step 3) stops scaling pixels on the CPU every frame.
   Gate to flip the default: idle CPU and 10k-line scrollback frame time improve at least
   2x on the reference machine with no change to `terminalBackend` behaviour.
8. **Published numbers** — `scripts/bench.sh --json` already reports startup, CPU and RSS
   per pane against Ghostty; add a present-to-present frame-time probe for the window, and
   let the README link a table generated from both. A measured claim ages better than an
   adjective.
9. **Distribution surface** — Show HN, awesome-rust, This Week in Rust, lib.rs. Nothing to
   build; it is the cheapest reach available and it is a task, not a milestone.

## The Swift/AppKit shell — parked (2026-12-12)

The AppKit shell did its job: it proved the workspace shape, the agent layer and the
protocol against real use, and it is where Ghostty's renderer is proven. It is now in
**maintenance**: bug fixes, security and anything that keeps it building, no new
features. The portable window is where features land. The disposition options, the exact
gate before the shell is deleted, and what a reader loses are in
[14-swift-shell-parked.md](14-swift-shell-parked.md).

**Why not delete it now:** it is the only macOS build with Ghostty-grade VT, and deleting
it removes the comparison that keeps the portable window honest. **Why not keep growing
it:** two shells divide every feature and every bug, which is exactly the mistake the
single-framework competitor avoided.

## Documentation and licensing (running list)

Not a milestone: it is the work that keeps the tree legible to someone who is not its author.
Recorded so it resumes from this file. The tag is what the item needs — **[A]** text or a
script anywhere, **[B]** a `cargo` build, **[C]** macOS and the app running.

### Landed 2026-12-12

| Item | Where it lives |
| --- | --- |
| Document map, so a reader knows which file answers what | [README.md](README.md) in this directory |
| How to build, what CI runs, commit style, inbound=outbound MIT | [../CONTRIBUTING.md](../CONTRIBUTING.md) |
| Attack surface in order of severity and the private report path | [../SECURITY.md](../SECURITY.md) |
| Issue forms (version, shell, reproduction) and a PR template that asks what was not tested | [../.github/](../.github/) |
| Third-party notices generated from the lockfile, plus `LICENSES/` with verified texts | [../THIRD-PARTY-NOTICES.md](../THIRD-PARTY-NOTICES.md), `make notices` |
| `cargo-deny` gate: no GPL/AGPL-only dependency, no undeclared license, two known git sources | `deny.toml`, CI job `license` |
| Schema freshness gate, so a committed contract cannot drift from the code | CI step `schema is current` |
| Advisories fail the gate with no exceptions; the two `quick-xml` DoS advisories closed in 0.32.1 by moving the accessibility chain to zbus 5 (`accesskit` 0.25 / `accesskit_winit` 0.34) | `deny.toml` `[advisories]` |
| RPM spec, Arch `-bin` package, one `install.sh` and a per-family dependency table | `packaging/rpm/`, `packaging/arch/`, `scripts/install.sh`, [15-install.md](15-install.md) |

### Remainder, in priority order

| Item | Tag | Why it is next |
| --- | --- | --- |
| Build a Linux aarch64 asset, so the `PKGBUILD-bin` sums stop being `SKIP` for that arch and `install.sh` does not fall back to the tarball | **[B]** | Releases ship Linux only for x86_64 today; the packaging already has the slots |
| Regenerate the notices when the lockfile changes, and gate it in CI | **[A]** | `make notices` is manual today; a bumped lockfile with stale notices is a legal drift |


At that point `LICENSES/` held only the Lucide icons while a release linked 561 crates and
bundled Ghostty — Apache-2.0 section 4 was not satisfied by a distributed `.app`, MSI or `.deb`.
Three crates declare a copyleft option and all three are dual-licensed, so the notices name the
permissive option used; none is copyleft-only.

### Remaining, in the order worth doing

| Item | Need | Note |
| --- | --- | --- |
| Release artifacts carry `LICENSE` and `THIRD-PARTY-NOTICES.md` | [A] | The `.deb` and PKGBUILD already install `LICENSE`; `scripts/release.sh` (dmg/MSI) does not, so two of the four artifacts are incomplete |
| CLI reference for the 20+ subcommands | [B] | `docs/cli.md` generated from `--help` with one real example per command; the protocol is the product and its CLI is undocumented |
| `config.md` coverage test | [B] | Serialize the config struct, compare against the table, fail on drift; 78 keys are documented by hand today |
| Release process document | [A] | `scripts/release.sh`, notarization, the manual `CHANGELOG.md` section, the version bump order |
| Re-audit `09-known-gaps.md` and `11-competitive-gaps.md` | [B] | Both say "audited 2026-11-26 at 0.21.3"; the tree is 0.30.0, and the matrix predates the Warp comparison |
| Protocol changelog | [A] | `03-protocol.md` is still "v1 draft" while the schema moved; a client cannot tell what breaks where |
| README opens with a product image and a one-line pitch | [C] | Needs the app running and a clean capture; the changelog paragraph belongs in `CHANGELOG.md` |
| Man page and shell completions | [B] | `clap` emits all three; `packaging/debian` installs them |
| ADR index | [A] | `02-architecture.md` refers to ADRs that are scattered across the docs |
| Licenses panel in the app | [C] | The About box or settings, fed from the notices file |
| SPDX header policy | [A] | Zero files carry one: either add them in one pass or state that the root `LICENSE` covers the tree |
| Trademark note | [A] | "Ghostty" is someone else's mark and appears in the README as if it were ours |

## Explicitly deferred

Webview panes; iOS; cloud VMs; teams; plugin system; TUI; telemetry; browser automation;
collapsible command blocks (prompt marks and jump-to-prompt land in 0.17); agent
hibernation under memory pressure (the eight-pane budget is 161 MB); a task manager or
process list (use the shell); Far Manager and DOSBox integration (ConPTY made the hook
layer obsolete). Auto-update moved into 1.0. Notarized distribution ships with 1.0, when
there is someone other than me installing it.

## Coverage ledger

Every gap in [docs/11-competitive-gaps.md](11-competitive-gaps.md) and
[docs/09-known-gaps.md](09-known-gaps.md) maps to one row here. Anything that is not in a
milestone is listed as deferred with its reason, so a missing feature is a decision and
not an oversight.

| Area | Owned by |
| --- | --- |
| Kitty keyboard, synchronized output, styled underlines, OSC 8, OSC 52 read, focus and cursor reporting | 0.15 |
| Font weight, line height, metrics, ligatures, blink | 0.15 |
| Themes, opacity and blur, font zoom | 0.15 |
| Resize reflow, audio bell | 0.15 |
| Scrollback restore, paste history, copy mode, search parity and cross-pane search | 0.17 |
| OSC 133 prompt marks, jump-to-prompt, exit status and duration | 0.17, duration 0.21.1 |
| Output highlight rules, session logging | 0.17 |
| Launch profiles, custom commands, named layouts, palette depth, recent-choice ranking | 0.17, ranking 0.21.1 |
| Quake dropdown, file drops | 0.17 |
| Multiple windows, pane zoom, pane swap, tab tear-off, tab overflow, restart and duplicate | 0.16 |
| Broadcast input, geometric focus | 0.16 |
| Menus, status bar, divider cursor, right-click menus, RTL chrome | 0.16 |
| Window geometry, single-instance handoff, sidebar filter and pickers, per-agent rows | 0.16 |
| Agent inbox | 0.18, landed 0.29.0 (portable window) |
| Cost meter, provider coverage and detection, mute row | 0.18, landed 0.30.0 |
| Harness skills for the remaining providers | 0.18, closed 0.32.0 (seven targets) |
| Notification filters, sound, dock badge, menu-bar item, banner clicks | 0.18, closed 0.32.0 |
| Journal semantics, headless app test, push callbacks, graceful SIGTERM | 0.18, closed 0.32.0 |
| Accessibility beyond the pane, high contrast | 0.18, closed 0.32.0 (panels in tree, `highContrast`) |
| Live process durability (detached PTY host or tmux attach) | 0.18, slices 1–5 closed in [16-durability.md](16-durability.md) |
| Herdr: a kept core recovers with a fresh shell and never reruns the task; last screen optional | 0.18, closed 0.32.0 (divider consumed once) |
| Herdr: OSC 7501 program status and OSC 7577 program resume as sources into the typed model | **0.26.0** (7577 carried, unverified) |
| Herdr: `berth wait`, parent/child links, report-back into the parent's pane | **0.26.0** |
| Herdr: draft-aware `surface.send_text`, held until quiet and capped | **0.26.0** (`sendHoldMs`) |
| Herdr: layouts on disk with hot reload, last-good-on-error, config `AGENTS.md` | **0.30.0** `layouts.json`; 0.32.0 config-dir `AGENTS.md` guide |
| Herdr: peek overlay, short clickable terminal addresses, done→idle once looked at | 0.18, closed 0.32.0 (`Peek`, `t7`/`workspace/t7`, done→idle on view) |
| Herdr: settings cog, sidebar toggle, shaped tabs with hover | **0.26.0**, portable window |
| Herdr: bench script with fixed workloads and a Ghostty comparison | **0.30.0**, `scripts/bench.sh` |
| Notarization, Sparkle, Homebrew, AppImage, AUR, Windows package, autostart | 1.0 (macOS app is `berth-gui`) |
| AppKit parity (search, rename/reorder/overflow, groups, geometric focus, a11y, socket, config keys) | Parked shell, not 1.0 ([14-swift-shell-parked.md](14-swift-shell-parked.md)) |
| Protocol freeze, typed clients, socket lock, client identity and audit, rate limit, negotiation | 1.0 (first phase) |
| Windows 11 default-terminal handoff, elevated instance | After 1.0, design in [12-windows-default-terminal.md](12-windows-default-terminal.md) |
| Mixed-DPI hotplug and Windows/macOS window CI | 1.0 |
| Session search, editor shim, remote clients, kitty graphics depth, automatic profiles | After 1.0 |
| GPU backend (`wgpu` + `glyphon`) behind a flag, `softbuffer` fallback | After 1.0 |
| Published numbers: startup, ms/frame at 10k lines, RSS per pane, `berth wait` latency | After 1.0 (`scripts/bench.sh` from 0.18) |
| Swift/AppKit shell in maintenance: fixes only, no new features | Decision 2026-12-12, [14-swift-shell-parked.md](14-swift-shell-parked.md) |
| Linux install surface: RPM, Arch `-bin`, one-line installer, per-family deps | [15-install.md](15-install.md), `scripts/install.sh` |
| Documentation and licensing remainder: artifact notices, CLI reference, config coverage, release doc, re-audit, protocol changelog, man page, ADR index, SPDX policy, trademarks | [Documentation and licensing (running list)](#documentation-and-licensing-running-list) above |
| Browser pane, SSH, remote tmux, webview, iOS, cloud, teams, plugins, TUI | Deferred by design |
| Command blocks, agent hibernation, task manager, Far/DOSBox | Deferred by design |

## Kill criteria

Stop or re-scope if any holds after 0.16:

- Keystroke latency measurably worse than Ghostty in the same machine session (renderer
  integration is not viable).
- Ghostty API churn costs more than one day per upgrade, twice in a row.
- Agent adapters need per-project configuration to be useful (the typed model is not
  paying for itself).
- I catch myself opening another terminal for real work two days in a row.
- The terminal floor forces replacing the portable window's shaping or buffer model
  rather than extending it: reflow plus ligatures plus OSC 8 must fit in 0.15–0.16, or
  the portable window becomes a thin client of the macOS core instead.
- `scripts/bench.sh` shows the CPU renderer above 8 ms/frame at 10k lines of scrollback on
  the reference machine: that moves the GPU backend ahead of 1.0 instead of after it.
- The parked AppKit shell needs more than one fix a month: parking failed, and the honest
  options become finish the parity list or delete the shell outright.

## Known gaps after 0.16.1

These are the 0.16 items that shipped partially, recorded so they are decisions and not
oversights. They are picked up by the milestones named beside them.

| Gap | Where it goes |
| --- | --- |
| AppKit broadcast sets the flag but typed input still goes only to the focused surface | 0.16.x follow-up |
| AppKit has no tab tear-off, tab overflow, status bar or right-click tab/pane actions (right-click gives Copy/Paste/Select All) | 0.16.x follow-up |
| AppKit sidebar has no filter, one-row-per-agent or colour/icon pickers | 0.16.x follow-up |
| RTL shaping for sidebar rows, tab labels and panel text in either shell | 0.16.x follow-up |
| Pane swap/move are protocol and CLI only; no palette or menu entry | 0.16.x follow-up |
| The portable menu strip is decorative; it has no dropdowns | 0.16.x follow-up |
| The portable shell still exits on a busy socket instead of raising the running window | 0.16.x follow-up |
| AppKit parity list (search, rename/reorder, groups, a11y, socket, config keys) | Parked shell, not 1.0 |

## Known gaps after 0.16.2

The right-click menus and the app icon closed two of the 0.16.x follow-ups. What they
left open is recorded here; the rows of the 0.16.1 table that are not repeated still
stand.

| Gap | Where it goes |
| --- | --- |
| The AppKit right-click menu is terminal-only: no tab/pane actions, no separators, no search or paste-as-plain-text | 0.16.x follow-up |
| The portable right-click panel is one flat list: Copy cannot be greyed out when the pane has no selection, and there are no separators between groups | 0.16.x follow-up |

## Known gaps after 0.17.0

The 0.17 items that shipped partially or only in one shell, recorded so they are
decisions and not oversights. Items closed in 0.21.1 (command duration,
recent-choice ranking) and 0.21.2 (the palette's cross-window session rows) are no
longer listed here.

| Gap | Where it goes |
| --- | --- |
| Paste history is portable-only; the AppKit shell ignores the key and `Cmd+Shift+V` pastes through Ghostty | Parked shell (not 1.0) |
| Profiles and commands are offered in the portable palette only; the AppKit palette does not index them | Parked shell (not 1.0) |
| Palette rows are rebuilt on every paint; the list is uncapped, so a very large session makes each frame allocate | **Closed 0.32.0**: cached per query and capped at 500 rows |
| AppKit has no palette entry for profiles, commands, layouts or session rows | Parked shell (not 1.0) |
| File drops are portable-only; the AppKit shell does not accept a dropped file yet | Parked shell (not 1.0) |
| A drop uses the last pointer position, which winit freezes during a native drag, so a multi-pane release can target the wrong pane | 1.0 platform coverage (Windows reads the cursor; macOS/Linux use the last reported position) |
| `cmd` cannot escape `"` or `%` inside a path, so such a path is emitted without the quote and `%` is left unexpanded | **Closed 0.32.0**: such paths are refused for `cmd` instead of typed wrong |
| Scrollback restore is portable-only and captured at clean exit, so a crash restores the previous screen or none | Parked shell (not 1.0) |
| Output rules and session logging are portable-only; the AppKit shell reads neither key | Parked shell (not 1.0) |
| Output rules tint a row but cannot match across a wrapped line, and cannot rewrite text (no capture-group substitution) | **Closed 0.32.0**: logical lines joined across wrapped rows, `replace` with capture groups; wrapped matching is engine-reported (builtin yes, optional Alacritty/WezTerm engines still per-row) |
| A saved layout captures only each pane's active tab, not every tab | **Closed 0.32.0**: layouts save every tab and active index; per-pane `env` captured 0.30.0 |
| `layout.open` leaves a saved layout's weights unnormalised, so a hand-made layout can jump on the first resize | **Closed 0.30.0**: `open_layout` normalises the tree it rebuilds |
| Saved layouts live in memory for the session; nothing writes them to disk or to `config.json` | **Closed 0.30.0**: `layouts.json` in the data directory, reloaded before a palette or `layout.open` read |
| Quick terminal registers no OS-wide hotkey in the AppKit shell; it is menu- and shortcut-only | Parked shell (not 1.0) |
| The quick terminal has one display placement, not a per-display dropdown, and is not positioned inside the work area's menu-bar/dock insets | 1.0 platform coverage (follows the current monitor) |
| A global `quickHotkey` colliding with an in-app binding is not detected; the OS takes the key silently | **Closed 0.32.0**: validated against the shortcut table at startup and logged/refused |
| The OS-wide quick chord is X11/macOS/Windows only; a pure-Wayland session falls back to the menu | **Closed 0.32.0**: pure-Wayland sessions log the fallback and keep the menu/chord |
| Paste history is one ring shared by every native window, not per window | **Closed 0.32.0**: stashed per window |
| Picking a single-line history entry does not move it to the front, while a confirmed multi-line one does | **Closed 0.32.0**: both paths record and promote the picked entry |
| The AppKit shell has no prompt gutter: it inherits Ghostty's marks and `jump_to_prompt` but draws no gutter | Parked shell (not 1.0) |
| Prompt marks are dropped on a column change rather than remapped through the reflow | **Closed 0.32.0**: marks follow matching row text through the reflow |
| Search indexes each pane's active surface only, so a non-active tab in a pane is not searched | **Closed 0.32.0**: every tab in every pane is indexed |
| Search captures its buffers when the panel opens; output that arrives while it is open is not indexed | **Closed 0.32.0**: buffers refresh while the panel is open |
| The AppKit find bar is focused-surface only and has no regex or whole-word toggles (Ghostty owns the matching) | Parked shell (not 1.0) |
| Copy mode has no `vi` operator-pending grammar (`d`/`c`), no block selection and no in-mode `/` search | After 1.0 |
| Copy mode captures its buffer on entry, so output that arrives mid-session is not selectable | **Closed 0.32.0**: copy-mode buffer refreshes while open |

## Known gaps after 0.29.0

| Gap | Where it goes |
| --- | --- |
| The inbox panel is portable-only; the AppKit shell has no inbox view | Parked shell (not 1.0) |
| The inbox keeps the newest 1000 entries and drops the oldest, so a long session is a window rather than a complete history | Accepted cap, documented in [09-known-gaps.md](09-known-gaps.md) |

## Known gaps after 0.30.0

| Gap | Where it goes |
| --- | --- |
| Gemini CLI, Cursor CLI and Amp are detected but install no hooks and have no pinned resume argv or bypass flag | **Closed 0.32.0**: hooks/plugin installed, resume and bypass pinned |
| `berth skills install` still targets the four original harnesses | **Closed 0.32.0**: seven targets (claude, opencode, copilot, cmd, gemini, cursor, amp) |
| The attention panel filters by level only; there is no per-workspace grouping | **Closed 0.32.0**: `g` toggles grouping by workspace |
| macOS still has no dock badge or menu-bar item; Windows banners raise the window and stop; Linux has no click channel | **Closed 0.32.0**: dock badge + menu-bar attention item, Windows balloon route, Linux `notify-send --wait` action |
| Panels are not in the AccessKit tree and there is no high-contrast mode | **Closed 0.32.0**: panel dialog/rows published, `highContrast` palette + Settings row |
| `layouts.json` is portable-only; the AppKit shell reads no layouts | Parked shell (not 1.0) |
| A saved layout still captures only each pane's active tab | **Closed 0.32.0**: all tabs and active index saved |
| `scripts/bench.sh` measures the headless core; the GUI's own numbers still come from the Instruments trace | 1.0 platform coverage |
| Wrapped-line output-rule matching needs engine row-wrap flags; builtin reports them, Alacritty and WezTerm do not yet | 1.0 engine parity |

## Not implemented in the Swift (AppKit) shell

The Swift shell in `app/` is the macOS-native front end; it drives Ghostty for the grid
and shares the Rust core over the socket. The portable window (`core/crates/berth-gui`)
implemented much of 0.17 first, so the list below is what the Swift shell still does not
do. Each row names the portable behaviour it is missing. None of these blocks a release;
they are parked-shell maintenance notes, not 1.0 work, recorded here so the gap is visible
in one place.

| Area | Portable window | Swift (AppKit) shell |
| --- | --- | --- |
| Prompt gutter | Draws a per-prompt tick, red on failure, plus the output mark, and shows the command's timing on a jump | No gutter and no status bar; inherits Ghostty's marks and `jump_to_prompt` |
| Agent inbox | `command+shift+e` opens the persisted inbox with a jump to the row's workspace and pane | No panel; `agent.inbox` is readable over the socket |
| Paste history | `pasteHistory` picker over the last twelve clipboards | Not read; `Cmd+Shift+V` pastes through Ghostty |
| Profiles and commands | `profiles`/`commands` indexed in the palette and openable | Pushed to the core with `launch.configure`, but there is no menu or picker to open one |
| Named layouts | `layout.save`/`layout.open` from the palette and CLI | No menu entry or picker |
| Palette | Indexes actions, launches, layouts and the live session, ranked by recency | Fixed list of 29 actions; no launches, layouts or session rows, and no recency |
| Output rules | `outputRules` tints matching rows | Not read |
| Session logging | `sessionLog` appends each pane to `sessions/<id>.log` | Not read |
| Scrollback restore | `scrollbackRestore` replays the last screen on relaunch | Not read; Ghostty owns the surface |
| File drops | Types a dropped path, quoted per shell | Does not accept a dropped file |
| Quick terminal | OS-wide `quickHotkey` dropdown | Menu and chord only; no system-wide hotkey |
| Copy mode | Modal vi-style selection and yank | Uses Ghostty's own copy-mode bindings |
| Find bar | Regex and whole-word toggles, search across every pane of the workspace | `Cmd+F` over Ghostty's search: focused surface only, no toggles |
| Elevated panes | n/a | No elevated instance; see the After 1.0 Windows note |
