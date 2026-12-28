# Windows 11 default terminal: design note

Status: **not implemented; deferred after 1.0.** This note records what the feature needs,
why it is not a small patch, and the design it should land with. It is the largest
Windows adoption item left: without it, Berth is an application people remember to
open, not the thing `cmd` and `pwsh` open into.

## 1. What the feature is

Windows 11 lets a user choose which terminal receives every newly started console
program. ConEmu had a version of this from 2012 and Windows Terminal owns it today.
The choice is two values under one key:

```
HKCU\Console\%%Startup
  DelegationConsole   REG_SZ  {CLSID}   # the console host to use
  DelegationTerminal  REG_SZ  {CLSID}   # the terminal to hand the console to
```

When a console program starts, the delegating console host creates the console
session and then asks the registered terminal, over COM, to take it. The terminal
receives a transfer handle and returns a pseudoconsole handle it will read and
write. From that point the terminal owns the screen for a process it did not start.
Windows Terminal's `ConsoleHandoff.idl` interface and its `OpenConsole.exe
-Embedding` server are the reference implementation (MIT).

## 2. Why Berth cannot accept it today

Every Berth surface is **spawned**: `PtyHost::spawn` opens a pseudoconsole with
`portable-pty`, creates the child, and registers the surface against the id the core
minted. A handed-off console is the opposite:

- the process already exists and is already attached to a console;
- there is no `SpawnRequest`, no argv, no cwd, and no child pid to report;
- the read/write channel is a handle the shell gave us, not one we created;
- closing the pane must terminate a session whose lifetime we did not begin.

That difference reaches the surface model (`SurfaceKind`), the PTY host, session
restore (an attached console cannot be restored after a relaunch), agent detection
(no child to watch), and the exit path (`surface.exited` when the console ends).

## 3. Design

**A new surface kind, adopted rather than spawned.**

1. `berth-gui` registers itself as a COM local server once, at install time, in
   `HKCU` (per user, matching the per-user MSI). No elevation.
2. The server implements the handoff interface. On `Handoff`, it reads the pseudoconsole
   handle, wraps it as a `PtyHandle` that `PtyHost` can register the same way it
   registers a spawned pair, and returns the same handle to the caller.
3. `PtyHost` gains `adopt(surface_id, handle, size)`. It starts the reader thread,
   builds the same screen, and never owns the child. `is_alive` for an adopted
   surface asks the console, not a pid.
4. The core mints the surface with `kind: attached`, `pid: null`, `argv: []`, and
   `restorable: false`. Session save skips it; restore never tries to replay it.
5. Closing the pane closes the pseudoconsole, which ends the console session; the
   console's own exit arrives through the reader thread reaching EOF, which is the
   same `surface.exited` path a spawned surface uses.
6. The first handoff opens a window when none exists, and a tab in the selected
   workspace otherwise. A second handoff while one is pending opens another tab.

**Registration and rollback.** A Settings row ("Make Berth the default terminal")
writes both values, remembering the previous pair in `HKCU\Software\Berth` so
turning it off restores exactly what was there. The row stays disabled where the
feature is not available (pre-Windows-11, or a build without the COM server).

## 4. Security and failure modes

- **Integrity levels.** A console started by an elevated process must not be handed
  to a medium-integrity terminal. The server rejects a handoff from a higher
  integrity level and the shell falls back to `conhost`; Berth must log that and
  show nothing, rather than opening an empty pane.
- **Orphaned sessions.** If the terminal dies while holding a console, the console
  session must not outlive it invisibly. The existing journal and exit paths need
  an "attached surfaces are lost on crash" line in the docs, because restore cannot
  bring them back.
- **One registrant at a time.** Writing the two values while Windows Terminal owns
  them silently replaces the user's choice. The Settings row asks before it
  overwrites a value that is not Berth's own CLSID.
- **COM lifetime.** The local server must exit when the last Berth window closes;
  a stale `LocalServer32` entry that starts a second copy of the GUI is how this
  feature produces a bug report.
- **No `--socket` interaction.** A handoff to a second instance with a different
  endpoint is refused, not queued.

## 5. Acceptance criteria

1. With Berth registered, `cmd` from Explorer opens a Berth tab, typing works, and
   closing the tab ends `cmd.exe` (check with `tasklist`).
2. `pwsh`, `wsl.exe` and a full-screen program (`vim`, `btop`) render and resize
   correctly in the adopted surface, including the alternate screen and mouse
   reporting.
3. Turning the setting off restores the previous delegation values byte for byte.
4. An elevated console falls back to `conhost` and Berth logs why; no empty pane.
5. Killing Berth with `taskkill /F` does not leave a console process running.
6. Session save skips the adopted surface, and a relaunch does not try to restore it.

## 6. Effort and ordering

Two pieces, in this order:

1. **Adopt a handle** in `berth-headless` + the surface model, driven by a test
   harness that hands it a pseudoconsole handle over the existing socket. This is
   the risky half, and it is testable without Windows 11.
2. **The COM server and registration**, which is mostly shell plumbing and the
   Settings row.

Rough size: a week to ten days, most of it in the first half. It should not be
mixed into a release that also changes the PTY lifetime rules; land the detached
PTY host (0.18) first, since both touch who owns a session.

## 7. Decision

Deferred until after 1.0 in [docs/04-roadmap.md](04-roadmap.md), because it changes
the process model rather than adding a surface to it. The 0.21.x Windows work
(native menus, notifications, tray, taskbar progress, badge, jump list, single-instance
handoff, MSI) deliberately did not wait for it.
