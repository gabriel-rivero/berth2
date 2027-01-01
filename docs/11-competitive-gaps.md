# Competitive gap analysis

Audited 2026-11-26 at 0.21.3, with the Windows surfaces re-checked on 2026-11-28
for 0.22.0, the 0.18 close-out rows updated on 2026-12-14 for 0.32.0, the 1.0
re-baseline level checked on 2026-12-27 at 0.33.0, and the 1.0 distribution pass
updated on 2026-12-31 (macOS app, AppImage, Windows package, quick-terminal work area);
earlier items are marked as they land.
Berth's column is read
from source in this tree; the competitor columns come from vendor docs and release notes of
the same month, not from memory. The purpose is to separate three things that get
confused: **already shipped**, **missing and worth building**, and **deliberately not
ours**.

Ranked gaps and the milestone that owns each are in
[docs/04-roadmap.md](04-roadmap.md). This file is the evidence behind them.

## 1. Where Berth stands

The workspace shape is cmux's, finished: sidebar of workspaces with groups, split panes
each holding a tab stack, per-surface OSC metadata, session restore, a command palette,
an attention ladder, and a socket with subscriptions and replay. The terminal engine is
the split:

- **AppKit shell**: Ghostty owns emulation, rendering and input, so it inherits the whole
  modern protocol set. Berth's gaps there are UI, not VT.
- **Portable window (`berth-gui`)**: its own renderer over the `vt100` crate (or
  `alacritty_terminal`), with shaping runs for ligatures. Synchronized output, the Kitty
  keyboard protocol, styled text, OSC 8 hyperlinks and OSC 133/633 prompt marks with
  command timing are in as of 0.15–0.21.1.

That split is the single most important fact in this document: every VT-level gap below
is portable-only, and every macOS gap is UI-only.

## 2. Feature matrix

● shipped · ◐ partial · ○ absent · — not applicable to that shell.

| Area | Feature | Portable | AppKit | cmux | Common elsewhere |
| --- | --- | :-: | :-: | :-: | --- |
| **Emulation** | true colour, wide chars, RTL text | ● | ● | ● | ● |
| | ligatures | ● | ● | ● | Ghostty, WezTerm, kitty |
| | Kitty keyboard protocol | ● | ● | ● | most 2026 GUI terminals |
| | synchronized output (DECSET 2026) | ● | ● | ● | near-universal |
| | styled and coloured underlines, strikethrough | ● | ● | ● | iTerm2, Ghostty, WezTerm |
| | OSC 8 hyperlinks | ● | ● | ● | ● |
| | OSC 52 clipboard write / read | ● / ● | ● / ● | ● | ● |
| | theme list, light/dark, window opacity | ● | ● | ● | iTerm2, Ghostty, kitty |
| | background blur | ○ | ● | ● | Ghostty, kitty |
| | focus reporting, cursor shapes (DECSCUSR) | ● | ● | ● | ● |
| | iTerm2 / kitty / sixel images | ● | ● | ● / ● / ○ | ● |
| | resize reflow of wrapped lines | ● | ● | ● | ● |
| | audio bell option | ● | ● | ● | ● |
| **Scrollback** | configurable depth, wheel, scrollbar | ● | ● | ● | ● |
| | search | ● | ○ (focused pane, no toggles) | ● | ● |
| | scrollback restore on relaunch | ● (opt-in) | ○ | ● | iTerm2, kitty |
| | vi copy mode / keyboard selection | ● | ● (Ghostty's) | ● | iTerm2, WezTerm, Alacritty |
| | paste history | ● | ○ | ○ | iTerm2, kitty |
| **Layout** | tabs, nested splits, drag dividers | ● | ● | ● | ● |
| | tabs inside a pane | ● | ● | ● | cmux only |
| | multiple windows | ● | ● | ● | ● |
| | pane zoom / maximise | ● | ● | ● | Ghostty, WezTerm, kitty |
| | tab tear-off, cross-window drag | ● | ○ | ● | Ghostty, kitty |
| | tab overflow menu | ● | ○ | ● | kitty, Warp |
| | broadcast input to all panes | ● | ◐ (flag not wired to keys) | ○ | kitty, tmux |
| | geometric (arrow-key) pane focus | ● | ● | ● | cmux, iTerm2 |
| | workspace groups, reorder, colours | ● | ◐ (no create UI) | ● | — |
| | quake / dropdown hotkey window | ● | ◐ (menu only) | ● | Ghostty, iTerm2, kitty |
| **Workflow** | command palette | ● (34 verbs) | ● (29 verbs) | ● (indexes everything) | ● |
| | shell integration (OSC 133), jump to prompt | ● | ● (Ghostty's, no gutter) | ● | ● |
| | command blocks / per-command status | ○ | ○ | ◐ | Warp, kitty marks |
| | declarative layouts, custom commands | ● | ○ | ● | WezTerm, kitty, Warp |
| | profiles / automatic profile switching | ◐ (no auto switching) | ○ | ○ | iTerm2 |
| | triggers on output | ● | ○ | ○ | iTerm2, Alacritty |
| | file drag-and-drop | ● | ○ | ○ | iTerm2, kitty |
| **Agents** | typed lifecycle, attention, events | ● | ● | ◐ (free-form) | Berth only |
| | hook install for providers | ● (7 hooks, 8 detected) | ● (4) | ● (13) | — |
| | resume across relaunch | ● | ● | ● | — |
| | multi-agent rows in the sidebar | ◐ (count) | ◐ (count) | ● | — |
| | per-agent inbox / timeline | ○ | ○ | ● | — |
| | token and cost meter | ● (per agent and per workspace) | ◐ (per row) | ○ | Warp |
| | OS notifications | ● | ● | ● | ● |
| | dock badge, sounds, menu bar item | ◐ (portable window: badge, sound, menu-bar item; AppKit no) | ◐ | ● | iTerm2 |
| **Session** | layout, tabs, cwd restore | ● | ● | ● | ● |
| | agent resume | ● | ● | ● | — |
| | live processes survive quit/update | ● (portable window via `berthd`; AppKit no) | ○ | ◐ (tmux/zellij) | WezTerm mux |
| | single-instance handoff | ◐ (Windows raises it) | ○ | ● | ● |
| | window geometry persisted | ● | ● | ● | ● |
| **Platform** | macOS / Linux / Windows | ● | ● (macOS) | ○ | — |
| | installers | ◐ (.deb, PKGBUILD, Windows MSI) | ◐ (ad-hoc) | ● | ● |
| | auto-update | ○ | ○ | ● (Sparkle) | iTerm2, Warp |
| | terminal accessibility | ◐ (focused pane) | ○ | ◐ | Terminal.app |
| **Protocol** | event stream with replay | ● | ● | ○ | Berth only |
| | CLI for every method | ● | ● | ● | WezTerm, kitty |
| | typed client library | ○ | ○ | ○ | WezTerm, kitty |
| | SSH workspaces, remote tmux | ○ | ○ | ● | iTerm2, WezTerm, kitty |

## 3. The gaps that matter, in order

The protocol floor is closed: synchronized output, the kitty keyboard protocol, styled
text, OSC 8, cursor shapes, focus reporting, OSC 52 read and OSC 133 shell integration
with prompt marks, jump-to-prompt and command timing all ship in the portable window, and
the AppKit shell inherits them from Ghostty. What remains, in order:

1. **Live process durability.** cmux's answer is bolting on tmux; WezTerm owns a mux
   server. Berth's architecture already separates the domain core from the shell, so a
   detachable PTY host is the honest version of this and the one item that changes the
   process model.
2. **Agent depth is the differentiator, and the halves that remain are narrower.** The
   typed state machine, the persisted inbox and a per-workspace cost meter are in; five
   providers install hooks and three more (Gemini CLI, Cursor CLI, Amp) are detected but
   still need their hook formats pinned, against cmux's thirteen.
3. **AppKit parity.** The Swift shell is behind the portable window on search toggles, the
   prompt gutter, paste history, profiles, layouts, output rules, session logging,
   scrollback restore, file drops and the OS-wide quick hotkey, and it has no tab tear-off
   or overflow.
4. **Distribution.** .deb and PKGBUILD exist, the notarization script is written but
   unused, and there is no auto-update. This is the difference between a repo and a
   product, and it is mostly CI work.
5. **Single-instance handoff and accessibility depth.** A second launch exits rather than
   raising the first window, and the AccessKit tree covers the focused pane only.

Every row of the matrix above is mapped to a milestone, or to a documented decision, in
the coverage ledger at the end of [docs/04-roadmap.md](04-roadmap.md).

## 4. ConEmu, the dead Windows incumbent

Last release 2023-07-24 and no maintainer activity since; its issue tracker has been
asking whether the project is over. It matters anyway: for a decade it was the Windows
terminal people configured instead of `conhost`, it is the closest ancestor of this
product's shape (tabs, splits, quake, task presets, a macro API), and its users are the
one audience with no obvious successor. Windows Terminal replaced most of them; cmux does
not run there; the portable window is the only terminal of this shape that does.

| ConEmu feature | Berth today |
| --- | --- |
| Tabs, splits and nested panes, drag resize | ● both shells |
| Quake dropdown on a global hotkey | ● portable, 0.17; menu-only in AppKit |
| **Shell selection** (`shell`, settings cycle: Git Bash, pwsh, MSYS2, Cygwin, WSL) | ● 0.14.1 |
| **Named task presets** (argv, env, cwd, shell, admin, hotkey) | ◐ `profiles`/`commands` from 0.17 (no admin) |
| **Elevated tabs** (`ConEmuC /sudo`) | ○ parked at 1.0 as a separate instance |
| **Replace the default Windows terminal** | ○ |
| Session/layout restore | ● tabs, cwd, splits; no scrollback |
| Unicode, 256/true colour, mouse reporting, clipboard, paste guard | ● |
| Progress in tab/sidebar (OSC 9;4) | ● |
| Search in the buffer | ● portable (regex, whole-word, all panes); ○ AppKit |
| Tab rename / restart / duplicate | ● portable, rename in AppKit |
| Hotkey rebinding | ● |
| **Automation API** (`GuiMacro`, `ConEmuC -GuiMacro`) | ● superseded by socket, CLI and events |
| Link and file-path detection | ● |
| **Output highlight rules** (regex → line style) | ● portable, 0.17 |
| **Log console output to a file** | ● portable, 0.17 (`sessionLog`) |
| **Window transparency / background** | ◐ (wallpaper; opaque pixels) |
| **Status bar and toolbar** | ● status bar, ○ toolbar |
| **Taskbar progress and jump lists** | ● progress, badge and jump list |
| Named configurations, portable XML settings | ◐ one `config.json` |
| Attach/detach a running console | ● portable window via `berthd` (0.32.0); AppKit no |
| Far Manager child GUI, DOSBox | N/A; ConPTY makes the hook layer obsolete |

What is worth taking, in order:

1. **Launch profiles.** `shell` is the first step toward ConEmu's Tasks. Windows users
   start WSL, Git Bash, admin PowerShell and a specific project directory from one menu;
   today that is one global key. A profile needs argv, env, cwd and a label, on both
   shells.
2. **Default-terminal handoff on Windows 11.** ConEmu had this from 2012. Without it the
   portable window is an app you remember to open, not the thing `cmd` and `pwsh` open
   into. It is the largest Windows adoption feature on the list, and it needs a surface
   kind that adopts a console rather than spawning one: see
   [docs/12-windows-default-terminal.md](12-windows-default-terminal.md).
3. **Quake dropdown**, already scheduled for 0.17, and **taskbar progress plus jump
   lists**, which is how a Windows user finds a running build again.
4. **Output highlight rules and session logging.** Both are cheap, both exist in iTerm2
   as Triggers and in ConEmu as Highlight and logging, and both are what an agent user
   wants when a 2,000-line run ends in one red line.
5. **Transparency and a status bar.** Polish, and the status bar is implied by the
   portable window having no place to show chord mode, broadcast state or pane zoom.

Elevated launch stays out of a pane: it needs a separate process at a different integrity
level, and mixing that into the terminal's PTY model is how Windows terminal projects
lose a week.

## 5. Where the competition is weak (our openings)

- **cmux costs memory and CPU at scale** and freezes under many tabs; its own issue
  tracker carries 16 GB for 187 surfaces. Berth's eight-pane budget of ~161 MB and idle
  ~0 % CPU is a real advantage that the roadmap should not spend.
- **cmux's agent state is inferred**, ours is typed and subscribable. Nothing in the
  competitor matrix beats that; the gap is in what we put on top of it.
- **Settings sprawl.** cmux ships 200+ settings and users cannot find the bell toggle.
  Every new key we add should earn its place and appear in the in-app settings panel.
- **macOS-only.** The portable window is the only agent-workspace terminal that runs on
  Linux and Windows. Parity work there has no direct competitor.

## 6. Not gaps (do not reopen)

Browser panes, cookie import, SSH workspaces, remote tmux mirroring, iOS, cloud VMs,
teams, plugin marketplaces, a TUI client, telemetry. They are excluded in
[docs/01-vision.md](01-vision.md#4-non-goals-for-v1) and appear here only so that a
competitor shipping one is not mistaken for a defect. Live-process durability is the one
borderline case: it is now implemented as `berthd` (own daemon, 0.18), not as a copy of
cmux's tmux fallback.

## 7. Sources

- cmux: [docs](https://cmux.com/docs/concepts), [changelog](https://cmux.com/docs/changelog),
  [API](https://cmux.com/docs/api), [session restore](https://cmux.com/docs/session-restore),
  [repo](https://github.com/manaflow-ai/cmux).
- Herdr: [site](https://herdr.dev/), [core README](https://github.com/herdrdev/herdr-core),
  [app README](https://github.com/herdrdev/herdr-app); the side-by-side and the behaviours
  worth taking are in [docs/13-herdr-teardown.md](13-herdr-teardown.md).
- Protocol adoption: [terminfo.dev extension matrix](https://terminfo.dev/api/v1/data.json);
  [Kitty keyboard protocol](https://sw.kovidgoyal.net/kitty/keyboard-protocol/);
  [synchronized output spec](https://github.com/contour-terminal/contour/blob/master/docs/vt-extensions/synchronized-output.md).
- Vendors: [Ghostty features](https://ghostty.org/docs/features),
  [WezTerm](https://wezterm.org/features.html),
  [kitty](https://sw.kovidgoyal.net/kitty/overview/),
  [Alacritty](https://github.com/alacritty/alacritty/blob/master/docs/features.md),
  [iTerm2](https://iterm2.com/features.html).
- cmux weaknesses: [HN discussion](https://news.ycombinator.com/item?id=49206763),
  [memory issue #4607](https://github.com/manaflow-ai/cmux/issues/4607).
- ConEmu: [documentation index](https://conemu.github.io/en/TableOfContents.html),
  [tasks](https://conemu.github.io/en/Tasks.html),
  [default terminal](https://conemu.github.io/en/DefaultTerminal.html),
  [GuiMacro](https://conemu.github.io/en/GuiMacro.html),
  [last release 230724](https://github.com/ConEmu/ConEmu/releases/tag/230724),
  [maintenance question #2608](https://github.com/ConEmu/ConEmu/issues/2608).
