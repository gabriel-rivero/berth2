# Durability: a detached PTY host

Status: decided 2026-12-11; complete in 0.32.0. All five slices have landed
([Slices](#slices)): the portable window is a client of a detached `berthd`,
adopts the live surface across a relaunch, restarts a stale daemon after a
protocol mismatch, saves last screens on a clean SIGTERM/shutdown, and recovers
from a daemon crash with a fresh shell and an optional last-screen divider.

The question: an app quit or update must not kill a running agent. Today every
PTY dies with the window process, whether that is `berth-gui` or the AppKit
shell.

## Decision

**`berthd` owns the terminals.** It is `berth-headless` promoted to a service:
the same `SurfaceOps` seam, the same `vt100` engine, one detached process.
Shells call it instead of spawning PTYs in-process and render the screen it
streams.

**Domain state stays in the app.** Workspaces, panes, agents, attention and the
inbox do not move. The daemon is a resource layer: PTY, parser, scrollback,
screen metadata, foreground pid. This is exactly the split `SurfaceOps` already
draws (`docs/02-architecture.md` §2.3), moved from a trait call to a socket
call. Moving the domain core into the daemon is a v2 question, not this one:
the GUI reads `AppState` and `ScreenView` directly in thousands of places, and
none of the durability promise needs it.

**tmux/zellij is rejected as the primary mechanism.** It would sit between
every program and Berth's parser, and the 0.15 terminal floor depends on that
parser seeing the program's raw bytes: synchronized output, the Kitty keyboard
protocol, OSC 8 spans, styled underlines, reflow and prompt marks are all Berth
features on the reader side. tmux owns its own screen, so each of those works
only through passthrough, which varies by tmux version and is dropped for the
older ones. It also imports a configuration format and a keybinding layer, and
the typed agent model would be reading a screen tmux already rewrote.

## Not solved here: the AppKit shell

The AppKit shell is in maintenance ([14-swift-shell-parked.md](14-swift-shell-parked.md)), so
this design does not touch it. `ghostty_surface_new` owns the PTY and there is no external-PTY or
feed-output API in the vendored Ghostty 1.4.0 (`vendor/ghostty/include/ghostty.h` exports
no PTY entry point). GhosttyKit therefore cannot render a surface whose PTY
lives in another process. Decisions A1/A2 in `docs/02-architecture.md` stand.

That leaves the macOS AppKit shell out of this milestone. Its options at 1.0
are, in order of cost:

1. tmux attach inside a Ghostty surface, accepting the floor regression above;
2. an attach client rendered *into* a Ghostty surface (a terminal inside a
   terminal), which is tmux rebuilt with the socket as the protocol;
3. Ghostty gains an external PTY and the AppKit shell attaches natively.

The portable window is the one shell this design covers, and it is the one
that runs on all three platforms. The 0.18 done criterion does not name a
shell; the AppKit gap is recorded in `docs/04-roadmap.md` so it is a decision.
The concrete recover-on-attach rule is unchanged: a kept terminal recovers
with a fresh shell and never reruns the task, a normal exit still ends it, and
a lost program's last screen can be shown above the new shell behind a divider
and is consumed once (`docs/13-herdr-teardown.md` §4).

## Failure domains

Durability is not one behaviour. Each row needs its own rule:

| Event | Terminals | Agents | Rule |
| --- | --- | --- | --- |
| App quit, restart or update | Keep running | Keep running | Client reattaches; nothing is respawned |
| Daemon crash or kill | Die | Die | Fresh shell, last screen optional above it, **never rerun the task** |
| Child program exits | Surface stays, dead | `errored` (`process_exit`) | A normal exit always ends it; no silent restart |
| Machine reboot | Die | Die | Today's restore from `session.json` (resume argv when a hook recorded a session id) |
| Protocol version skew | Either | Either | The daemon rejects a stated `hello` protocol mismatch with `unsupported`; the client also fails the handshake, asks the stale daemon to `shutdown`, and starts a replacement; the old daemon saves last screens if `--save-screens` was on. This is the only case where an update ends programs |

The last row is why the daemon protocol is additive and versioned
(`hello`), and why the daemon should outlive app updates rather than be
restarted on every launch.

## Ownership

| Resource | Owner | Notes |
| --- | --- | --- |
| PTY master/slave, child process | daemon | Same `portable-pty` path as today |
| Grid, scrollback, side channels, `ScreenView` | daemon | Both sides parse; see risks |
| `pid_info`, resize, write, close | daemon | `SurfaceOps` methods over the wire |
| `AppState`, protocol server, agents, inbox | app | Unchanged |
| `session.json`, `journal.ndjson` | app | Single writer; the daemon's registry is disposable |
| Config (`config.json`) | app | Pushes terminal options to the daemon at spawn |

Two sockets: the app keeps the automation socket (`docs/03-protocol.md`), and
the daemon listens on `<runtime>/berthd.sock` (`\.\pipe\berthd-<user>` on
Windows), `0600`, same uid check and the same token as today. Clients never
need the daemon socket; it is an internal dependency of a shell. The app
exposes the daemon's surfaces through its own protocol.

## Attach wire

The daemon is the `SurfaceOps` server. The verbs a shell needs are small. They
are bare names, not the app protocol's `surface.*`, because this socket is a
shell's private dependency:

| method | returns |
| --- | --- |
| `spawn {surface_id, argv, env, cwd, cols, rows}` | `{pid, tty, cols, rows}`: idempotent by id; an existing live id is adopted, not respawned |
| `attach {surface_id, history?}` | a snapshot (with a subscription id, liveness and optional history), then a byte stream |
| `detach {surface_id, sub_id}` | `{}` |
| `write {surface_id, data}` | `{}` (base64 input) |
| `resize {surface_id, cols, rows, pixel_width?, pixel_height?}` | `{}` |
| `read_text {surface_id, scope, max_bytes?}` | `{text, truncated}` |
| `scrollback {surface_id, from, rows}` | `{lines, total}` |
| `pid_info {surface_id}` | `{pid, comm, argv}` |
| `close {surface_id}` | `{}` |
| `list {}` | live surfaces and their shape |
| `digest {surface_id}` | the daemon's canonical view, for parity checks |
| `take_last_screen {surface_id}` | `{text, cols?, rows?}` from a clean shutdown, consumed once |
| `shutdown {}` | save last screens (when enabled), unlink the socket and exit |
| `hello {protocol?}` | `{protocol, app:"berthd", version}`; checked on every connect; a stated protocol other than 1 returns `unsupported` |

**The snapshot is taken under the read lock the streamer feeds through, and the
subscription is registered in the same critical section.** In the extracted
`SurfaceState` that lock is the scanner mutex `feed` holds
(`core/crates/berth-headless/src/lib.rs:687`), so a lock, snapshot, subscribe
sequence cannot interleave with a read. That is what makes attach lossless: no
byte is missed between the screen image and the first streamed chunk, and none
is replayed. The repaint is built from `ScreenView`, one absolute cursor move
per row, so it carries every attribute a cell has: 24-bit colours, underline
style and colour, strikethrough, blink and OSC 8 hyperlinks. `reflow.rs` proved
the same round trip first for resize
(`core/crates/berth-headless/src/reflow.rs:17`, tests at `:171`). The meta frame
therefore carries only what cells cannot: title, cwd, bell count, progress,
cell pixels, cursor shape and visibility, mouse and keyboard modes, bracketed
paste, alternate-screen and synchronized-output flags, Kitty flags, and the
prompt marks rebased to the visible screen.

**The stream is reliable, not the event ring.** Output is base64 in NDJSON
frames on the attach connection (`output {surface_id, data}`),
never in the 1024-entry replay ring, because a dropped terminal frame is a
corrupt screen while a dropped notification is not. The existing raw tap cannot
serve attach either: it is a 1 MiB buffer drained by its first reader
(`MAX_OUTPUT_TAP`, `core/crates/berth-headless/src/lib.rs:42`), so attach needs
its own fan-out, one queue per connection. A client that falls past the 4 MiB
cap has its connection closed and the reader ends, so every pending request
fails at once and the client reconnects; when the daemon still lists the
surface alive the client reattaches (a resync, no respawn and no crash report),
and only surface ids the daemon no longer lists take the crash-recovery path.
Chunks are the reader's 16 KiB reads, so 33 % base64 overhead costs nothing
measurable on a local socket (round trip measured at 0.05 ms p99,
`docs/02-architecture.md` §9).

**History is replayed at attach.** The daemon sends the buffer oldest first as
plain text, before the screen; the client parses it so scrollback, copy mode and
prompt marks keep the daemon's absolute line numbers. A reattach reuses the
previous grid's history instead of transferring it again. Styles in history are
not transferred (a decision recorded under Decisions on the former open questions);
the text and the lines are. `scrollback` pages at
2000 lines per response, so opening copy mode or a search cannot approach the
connection cap.

**A resize reattaches.** The daemon reflows at the new width, which a client
cannot reproduce from its old grid, so the window asks for a new snapshot at
the new size instead of resizing its local copy. A row-only change resizes in
place, because rows do not reflow. The daemon mints the subscription id and
returns it, and only the connection that owns it can detach, so one client
cannot stop another's stream and a reattach never doubles the byte flow. A
lagging connection that is closed has the same cost: one reattach.

## Client side

The GUI must end up with the same `ScreenView` it paints today, for every
surface. That seam exists: `SurfaceState`
(`core/crates/berth-headless/src/lib.rs:614`) holds the grid, side channels and
every screen reader, and `SurfaceState::feed` runs bytes through the same
scanner the PTY reader uses (`:687`). `PtyHost` delegates to it. A remote
surface owns one `SurfaceState`, feeds it the socket stream, and answers
`screen_view` identically, including marks and styles, because it is the same
scanner.

The window now binds its `host` to `Local(PtyHost) | Remote(SurfaceClient)`
through `SurfaceHost` (`core/crates/berth-headless/src/host.rs`). No paint,
hit-test, selection, copy-mode or prompt code changes, because they all read
`ScreenView`; input and PTY mutations go to the daemon.

## Slices

Each slice is demoable and leaves the tree runnable.

1. **`SurfaceState` extraction** (1 session). Lift the reader bundle and the
   screen readers out of `PtyHost`; no behaviour change. Done when the crate
   tests and the portable window build and run against the in-process host.
   **Landed 2026-12-11**: the parser, side channels and every screen reader now
   live in `SurfaceState`, `PtyHost` delegates, and
   `given_bytes_fed_to_a_detached_state_then_the_screen_view_matches_a_pty_surface`
   proves the pipeline renders from bytes with no PTY. 158 tests green, clippy
   clean, `berth-gui` checks.
2. **Daemon and attach** (2–3 sessions). Surface verbs, attach handshake, byte
   stream, paged scrollback, `RemoteSurface` client. Done when an integration
   test attaches a second process to a running surface, types, resizes, scrolls,
   and asserts the two `ScreenView`s match (text, cursor, marks, styles) after
   a redraw, and when a client disconnect leaves the surface running.
   **Landed 2026-12-11**: `berthd` (`src/bin/berthd.rs`) serves spawn, attach,
   write, resize, read, scrollback paging, pid info, digest, close and list on
   `berthd.sock`, uid- and token-gated; `SurfaceClient` matches responses by id
   and feeds the stream into a local `SurfaceState`. The acceptance test is
   `core/crates/berth-headless/tests/attach.rs`: parity by canonical digest,
   live output after attach, resize, 60 lines of scrollback, and a second
   process finding the same pid and screen after the first disconnects. Also
   landed: per-subscription `detach`, so a resize reattaches without doubling
   the stream; history replay; and `alive` in the snapshot, so an exited
   surface does not attach as live. History stays plain text and a dropped
   connection is handled by the client reconnecting and reattaching any surface
   the daemon still lists, so it is a resync rather than a respawn or crash.
3. **Portable window as a client** (2 sessions). Start or connect to the
   daemon at launch, adopt live surfaces by id instead of respawning, reattach
   after an app restart. This is the slice that ships the promise. Done when an
   app restart during `claude` leaves the agent in the same state at the same
   prompt. Raising a second launch is still Windows-only, so that part of the
   0.16 single-instance gap is not closed by this slice.
   **Landed 2026-12-11**: the window connects to `berthd`, starts it detached
   (`setsid`/`DETACHED_PROCESS`) when it is missing, and adopts existing ids by
   suppressing the restore close and letting the idempotent spawn find the live
   process. Verified end to end: a first window spawned a shell (pid 34177) in
   `berthd`, the window exited, commands typed into the daemon landed, and a
   second window restored one session, reattached at 142x37 with the recorded
   prompt and scrollback, and the daemon still reported that same pid. A second
   launch still raises the window on Windows only; the single-instance gap on
   macOS/Linux is unchanged.
4. **Lifecycle and packaging** (1–2 sessions). Readiness handshake, clean
   shutdown save on SIGTERM, stale socket recovery, launchd/systemd/Task entry,
   version check and restart-on-skew. Done when a reboot brings the daemon up
   before the app and `berth ls` works with no window open.
   **Landed**: `SurfaceClient::connect` performs the `hello` handshake and
   rejects a protocol mismatch (`ErrorKind::InvalidData`); the window asks a
   stale daemon to `shutdown`, waits for its socket to go away, and retries
   starting its replacement until it connects. `berthd` handles
   SIGTERM/SIGINT/SIGHUP and the `shutdown` verb, writes `<data>/last-screens.json`
   only when launched with `--save-screens` (the window passes it when
   `scrollbackRestore` is on and it starts the daemon), unlinks its socket, and
   serves `peek_last_screen` (non-consuming) and `take_last_screen` (consumed). `berthd` unlinks stale sockets under its exclusive lock. Service
   entries ship in `packaging/systemd/berthd.service`,
   `packaging/launchd/dev.berth.berthd.plist` and
   `packaging/windows/berthd-task.xml`. The CLI falls back to `berthd` for
   `ping`, `ls`, `read`, `send` and `close-surface` when no window answers, so
   `berth ls` works with no window open.
5. **Crash recovery contract** (1 session). Daemon death: fresh shell, last
   screen once behind a divider when `scrollbackRestore` is on, never a rerun.
   Done when `kill -9` on the daemon during an agent run leaves a shell with the
   last screen above it and no task restarted.
   **Landed**: the client sees EOF on the daemon stream, marks its connection
   disconnected, starts a replacement through the relauncher and respawns each
   previously live id with the default shell only (never the saved agent argv),
   seeding `restore_text` with the cached visible screen and a divider
   (`recovery_screen`) when `scrollbackRestore` is on. The recovered id list is
   drained by the window, which marks its agents `errored` with detail
   "daemon stopped". The recovered screen becomes the new visible screen, so a
   later crash or clean exit can save that screen again; the divider itself is
   not duplicated within one recovery. A clean shutdown's saved screens are
   wrapped the same way by `take_last_screen` after a successful spawn, and a
   failed spawn leaves the saved screen in place. `tests/attach.rs` pins both
   paths, including the agent command not being rerun and exactly one divider
   in the recovered history.

Out of scope: the AppKit shell (above), multi-user or remote daemons (SSH is a
stated non-goal), tmux, moving the domain core.

## Risks

- **Double parsing.** The daemon parses for readback and the client parses for
  paint; 8 panes of spinners fit the current 0.0–0.2 % idle budget with
  headroom, but it is unmeasured. If S2 misses the budget, the wire changes to
  damage frames over `screen_view` with the same attach contract and snapshot;
  nothing else in the design moves.
- **Snapshot fidelity.** Every cell attribute travels in the repaint and every
  non-cell mode in the meta frame; the risk is a mode the repaint does not emit.
  The S2 test compares canonical digests, so a missing mode fails the suite
  instead of showing up as a styled row that turns plain after a restart.
  Images and Kitty placeholders are not in the repaint: content drawn before an
  attach comes back only when the program redraws it.
- **Security.** The daemon socket inherits the automation model (uid + token,
  `0600`, per-user pipe ACL) and refuses a foreign uid before the handshake, as
  `berth-server` does. A daemon that accepts any local connection is worse than
  no daemon: it hands out every terminal. The token is the same file the app
  uses, so `local` mode authenticates the same way.
- **Dropped connections.** A connection that falls behind is closed; the
  daemon drops that connection's subscriptions when the socket ends, so nothing
  accumulates across window restarts.
- **Version skew.** An app update that bumps the daemon protocol must not kill
  agents. Keep frames additive, gate on `system.hello`, and only restart a
  daemon whose protocol is too old, after saving.
- **Process lifetime.** The daemon must not be in the app's process group, job
  object or session: `setsid` on Unix, a detached process group on Windows.
  Otherwise closing the terminal that launched it takes the agents with it. An
  exclusive `berthd.lock` stops a second instance from unbinding the running
  daemon's socket.
- **Adoption, not respawn.** `PtyHost::spawn` is idempotent by surface id while
  the child lives, and replaces a corpse under the same id. The window suppresses
  a close only during the restore, then releases the adopted ids, so a user
  close really ends the terminal. `store::restore_with` still resets a populated
  state (`core/crates/berth-core/src/store.rs:400`); the restore is only safe
  because the startup state is empty and the adopted ids are held until it
  returns.
- **Hooks when no app is running.** A daemon with no app has no agent model,
  so `berth agent-set` from a hook fails until S3. Read/send work. The daemon
  also hands its own environment to every child, so an inherited
  `BERTH_SOCKET_PATH` (or a stale token) reaches the shell; S3 must inject the
  app's endpoint deliberately and clear the rest.
- **Windows ConPTY.** The daemon owns the ConPTY handles, so they survive app
  death; this is compile- and CI-tested today but not manually smoked.

## Decisions on the former open questions

1. One daemon per user (shared by every window and instance) under the exclusive
   `berthd.lock`; the app owns selection state.
2. `berth` falls back to the daemon for `ping`, `ls`, `read`, `send` and
   `close-surface` when the app socket is absent. Agent and workspace verbs
   still need the app, because the daemon does not hold the domain model.
3. Scrollback pages are plain text, 2000 lines per response; styles and marks
   arrive with the snapshot. History styles were considered and left out: the
   repaint carries full styles and the history is re-parsed as plain lines.
4. Last screens are saved by the daemon on clean SIGTERM/`shutdown` only when
   it was launched with `--save-screens` (the window passes that flag when
   `scrollbackRestore` is on and it starts the daemon itself; service-unit
   daemons omit it), written to `last-screens.json` in the data directory
   (created 0600 on Unix) and consumed once after a successful spawn. A hard
   crash (`kill -9`) cannot be saved by the daemon, so the client's cached screen
   supplies the divider text; with `scrollbackRestore` off the window neither
   writes nor replays a screen.

## Evidence

- Reader seam: `core/crates/berth-headless/src/lib.rs:614` (`SurfaceState`),
  `:687` (`feed`), `:793` (`screen_view`), `:1582` (PTY reader).
- Attach wire and client: `core/crates/berth-headless/src/attach.rs` (repaint,
  digest, `SurfaceClient`), `src/daemon.rs` (verbs, snapshot, stream),
  `src/bin/berthd.rs`; acceptance in `tests/attach.rs`.
- Repaint primitive and its tests: `core/crates/berth-headless/src/reflow.rs:17`,
  `:171`.
- Protocol ring and backpressure: `docs/03-protocol.md` §1 and §3.
- GUI paint consumers: `core/crates/berth-gui/src/main.rs:3628` (`paint`),
  `:4327`, `:4463`, and the other `screen_view` call sites.
- Ghostty constraint: `docs/02-architecture.md` §1 and decision A2; no PTY
  entry point in `vendor/ghostty/include/ghostty.h`.
- Competitor contract: `docs/13-herdr-teardown.md` §4.
