# Berth — Protocol (v1)

The protocol is the durable contract. Everything else (Swift shell, CLI, future Linux shell, editor plugins) is a client of it. Protocol 1 is frozen for Berth 1.0: additive methods and fields stay on 1, and breaking changes bump the integer. Changes that arrived since the 0.x draft are in the [v1 changelog](#10-v1-changelog).

## 1. Transport

- Local IPC: a Unix domain socket on Linux/macOS (`$XDG_RUNTIME_DIR/berth/berth.sock` or `~/Library/Application Support/Berth/berth.sock`) and a named pipe on Windows (`\\.\pipe\berth-<user>`). Override: `BERTH_SOCKET_PATH`.
- **One owner per endpoint.** A server takes an exclusive OS lock on the endpoint's lock file before probing and binding: `<socket>.lock` on Unix, or `<pipe-name>.lock` under the per-user temp directory on Windows. A second starter gets `AddrInUse`; a stale socket or lock file from a crashed owner is reclaimed. Only the handle that bound the endpoint unlinks it.
- **NDJSON**: one JSON object per line, `\n`-terminated, UTF-8. Bidirectional: clients send requests, server sends responses **and** events on the same connection.
- No length prefixes, no binary framing. Payloads above 8 MiB are rejected (`payload_too_large`).

## 2. Handshake and auth

On connect the server sends a hello event; the client then sends `system.hello` with its name, version and protocol. This registers the client's identity for `system.clients` and the audit trail, and lets the server reject an unsupported protocol with `unsupported` (`data.supported` lists the accepted versions). The server never downgrades.

```json
{"event":"hello","data":{"protocol":1,"app":"Berth","version":"0.33.0","instance":"inst_8c1d","auth":"local"}}
```
```json
{"id":0,"method":"system.hello","params":{"client_name":"berth-cli","client_version":"0.33.0","protocol":1}}
```

Modes (config `socket` in `~/.config/berth/config.json`):

| Mode | Behaviour |
| --- | --- |
| `off` | no socket |
| `local` (default) | socket `0600`, same-user only; mutating methods require the token |
| `trusted` | socket `0600`, same-user only; no token (hooks convenience) |

Same-user is the first gate: Unix compares the peer's effective uid, and Windows compares the named-pipe client's process-token SID with the server's user SID; a peer the platform cannot identify is refused.

Token: `<data>/token` (`0600`; `~/Library/Application Support/Berth/token` on macOS, `%APPDATA%\Berth\token` on Windows, `$XDG_DATA_HOME/berth/token` on Linux), also exported to children as `BERTH_TOKEN`. Clients pass it as a top-level `token` field (or inside `params`). Auth is uid + token, not process ancestry — ancestry checks break under tmux, `nohup`, editors, and remote shells, which is exactly where we need to work. Read-only methods (`*.list`, `*.get`, `system.*`, `events.subscribe`, `session.dump`) are allowed without a token in `local` mode; anything that reads terminal text or mutates state needs one. A failed check returns `permission_denied` with the request `id` and does not close the connection.

Limits: request lines above 8 MiB are rejected (`payload_too_large`) and the connection is closed, because the framing can no longer be trusted. If a client stops reading and its outbound queue exceeds 4 MiB, the server disconnects it rather than growing without bound. The server caps concurrent connections (default 32); a connection over the cap receives `rate_limited` and is closed. Each connection also has a request token bucket (default 100 requests/s, burst 200): a request over the budget receives `rate_limited` with its `id` and is not dispatched, while the connection stays open. Both defaults are `ServerConfig` fields.

Audit: when the shell configures an audit path (the portable window and `berth-headless` use `<logs>/audit.ndjson`, mode `0600` on Unix), the server appends one NDJSON record per request with `ts`, `client_id`, `client_name?`, `client_version?`, `uid?`, `method`, `ok` and `error_code?`. It never records request params, tokens or screen text, and an audit write failure is reported on stderr without failing the request. Names and methods are trimmed, control characters removed, and capped at 64 and 128 characters. A client's identity is the `client_name`/`client_version` it sent with `system.hello`, plus its connected `id`, `uid` (Unix) and `connected_ms`; `system.clients` returns those records for live connections.

## 3. Envelope

Request:
```json
{"id":1,"method":"surface.split","params":{"surface_id":"srf_91c2","direction":"right"}}
```

Response:
```json
{"id":1,"ok":true,"result":{"surface_id":"srf_a7f0"}}
{"id":1,"ok":false,"error":{"code":"surface_not_found","message":"no surface srf_91c2","data":{}}}
```

Event:
```json
{"event":"agent.state_changed","seq":42,"ts":"2026-11-10T14:02:11.882Z","data":{"agent_id":"agt_44de","from":"thinking","to":"waiting_input","reason":"hook"}}
```

- `seq` is process-wide and strictly monotonic. Each connection tracks its own cursor starting after the last event delivered (no duplicates on a single connection). On connect or reconnect the client passes `since=<seq>` via `events.subscribe` and receives replayed events from a bounded ring buffer (last 1024) or an explicit `{"event":"gap","data":{"dropped":N}}` before the surviving events.
- `ts` is RFC3339 UTC with milliseconds. **Model timestamps are epoch milliseconds** (`created_ms`, `since_ms`, `last_seen_ms`) — logs are for humans, state is for machines.

- Unknown methods → `method_not_found`; unknown params fields are ignored (forward-compatible), unknown *types* are errors.

## 4. Errors

| code | meaning |
| --- | --- |
| `bad_request` | malformed JSON / wrong types / missing param |
| `method_not_found` | unsupported method |
| `not_found` | id does not exist |
| `invalid_state` | legal method, illegal in current state |
| `permission_denied` | token missing/invalid |
| `payload_too_large` | > 8 MiB |
| `rate_limited` | request rate budget or connection cap exceeded |
| `unsupported` | capability not compiled in, or an unsupported protocol version |
| `internal` | bug; `data.detail` carries context |

## 5. Methods (v1)

### system
| method | params | result |
| --- | --- | --- |
| `system.hello` | `{client_name?, client_version?, protocol?}` | `{protocol, app, version, instance, auth, client:ClientInfo}` |
| `system.ping` | `{}` | `{pong:true, uptime_ms}` |
| `system.capabilities` | `{}` | `{methods:[…], events:[…], features:[…]}` |
| `system.clients` | `{}` | `{clients:[ClientInfo]}` — live connections, sorted by numeric `id` |

`ClientInfo` is `{id, name?, version?, uid?, connected_ms}`. `id` is the server's connection number, `name`/`version` come from the client's `system.hello`, `uid` is the Unix peer effective uid (absent where Windows gates by SID), and `connected_ms` is epoch milliseconds. `system.hello` accepts a stated `protocol` of 1 (or omits it for older clients); any other value returns `unsupported` with `data: {supported: [1]}`.

### window
| method | params | result |
| --- | --- | --- |
| `window.list` | `{}` | `{windows:[Window], selected_window, selected_workspace, selected_surface}` |
| `window.get` | `{window_id}` | `{window:Window}` |
| `window.create` | `{name?, workspace_id?, focus?}` | `{window:Window}` — `workspace_id` moves that workspace into the new window (tear-off). A `quick` window must be made with `window.quick` |
| `window.quick` | `{}` | `{window:Window}` — the dropdown quick terminal, created with its own spawned workspace on first call. Does not change `selected_window` |
| `window.select` | `{window_id}` | `{}` |
| `window.update` | `{window_id, name?, bounds?, monitor?, sidebar_width?, broadcast?, active_workspace?, clear_bounds?}` | `{window:Window}` |
| `window.close` | `{window_id}` | `{}` — closes its workspaces; the last window is never removed |

`Window` is `{id, name, created_ms, bounds?, monitor?, sidebar_width?, active_workspace?, active_surface?, broadcast, kind}`. `kind` is `main` (an ordinary window with a sidebar) or `quick` (the dropdown, which never appears in the session file). `bounds` is `{x, y, width, height, maximized, scale}`. `Workspace.window_id` names the window that shows it; `AppState.selected_window` names the focused one. The top-level `selected_workspace`/`selected_surface` mirror the selected window so older clients keep working.

### surface (screen capture)
| method | params | result |
| --- | --- | --- |
| `surface.remember_screen` | `{surface_id, text}` | `{}` — stores the pane's visible screen for the next launch, capped at 64 KiB and replayed with CRLF per line. The saved copy is consumed by the replay. Off unless the shell decides to capture (`scrollbackRestore`). |

### launch and layout
| method | params | result |
| --- | --- | --- |
| `launch.configure` | `{profiles:[Launch], commands:[Launch]}` | `{profiles:N, commands:M}` — the shell pushes its `config.json` launches in; names are validated |
| `launch.list` | `{}` | `{profiles:[{name,label,argv,cwd,has_command}], commands:[…]}` — ordered by the core's recent choices, newest first |
| `launch.open` | `{name, kind?: "tab"\|"workspace", pane_id?, cwd?, focus?}` | `{surface_id}` or `{workspace_id}` — resolves a configured profile; the shell pushes `profiles`/`commands` into the core from `config.json` and the core remembers which was opened last |
| `layout.save` | `{name, workspace_id?}` | `{name}` — captures the workspace's tree, each pane's tabs (cwd, argv, env), each pane's active tab, and the tree weights |
| `layout.list` | `{}` | `{layouts:[name]}` |
| `layout.open` | `{name}` | `{workspace_id}` — restores the tree with fresh pane ids |

Layouts are persisted by the shell in `layouts.json` (see below); the core holds the in-memory map. `surface.create` also takes `label`, so a profile's tab title survives without the core reading the config.

### workspace
| method | params | result |
| --- | --- | --- |
| `workspace.list` | `{}` | `{workspaces:[Workspace], groups:[Group], selected_workspace, selected_surface}` |
| `workspace.layout` | `{workspace_id}` | `{workspace, panes:[Pane+active_surface], surfaces:[Surface], agents:[Agent]}` |
| `workspace.create` | `{name?, cwd?, group_id?, icon?, color?, focus?}` | `{workspace:Workspace}` |
| `workspace.get` | `{workspace_id}` | `{workspace:Workspace}` |
| `workspace.update` | `{workspace_id, name?, icon?, color?, group_id?, clear_group_id?, pinned?}` | `{workspace:Workspace}` |
| `workspace.select` | `{workspace_id}` | `{}` |
| `workspace.close` | `{workspace_id}` | `{}` |
| `workspace.move` | `{workspace_id, index}` | `{}` |

### group
| method | params | result |
| --- | --- | --- |
| `group.list` | `{}` | `{groups:[Group]}` |
| `group.create` | `{name, color?}` | `{group:Group}` |
| `group.update` | `{group_id, name?, color?, clear_color?, collapsed?}` | `{group:Group}` |
| `group.delete` | `{group_id}` | `{}` |

### pane
| method | params | result |
| --- | --- | --- |
| `pane.list` | `{workspace_id?}` | `{panes:[Pane]}` |
| `pane.focus` | `{pane_id}` | `{}` |
| `pane.zoom` | `{pane_id, zoomed?}` | `{zoomed_pane}` — omitted `zoomed` toggles; `null` restores the tree |
| `pane.swap` | `{pane_id, target_pane_id}` | `{}` — exchange two leaves |
| `pane.move` | `{pane_id, target_pane_id, before?}` | `{}` — move a leaf next to another |
| `pane.resize` | `{pane_id, weight}` | `{}` |
| `split.resize` | `{split_id, index, weight}` | `{}` |
| `pane.close` | `{pane_id}` | `{}` |

### surface
| method | params | result |
| --- | --- | --- |
| `surface.list` | `{workspace_id?, pane_id?}` | `{surfaces:[Surface]}` |
| `surface.create` | `{pane_id?, cwd?, argv?, env?, focus?}` | `{surface_id}` |
| `surface.split` | `{surface_id, direction:"left"\|"right"\|"up"\|"down", cwd?, argv?, focus?}` | `{surface_id, pane_id}` |
| `surface.focus` | `{surface_id}` | `{surface_id}` |
| `surface.activate` | `{surface_id}` | `{surface_id}` |
| `surface.cycle` | `{surface_id, direction:"next"\|"prev"}` | `{surface_id}` |
| `surface.close` | `{surface_id}` | `{}` |
| `surface.update` | `{surface_id, title?, cwd?, progress?, clear_progress?, bell?, exited?}` | `{}` |
| `surface.rename` | `{surface_id, title}` | `{}` — sets the user title; an empty string clears it |
| `surface.move` | `{surface_id, index?, pane_id?, window_id?}` | `{}` — reorders inside its pane; a `pane_id` moves it to that pane, a `window_id` moves it to that window (tear-off) |
| `surface.restart` | `{surface_id}` | `{surface_id}` — respawn the saved command under the same id |
| `surface.duplicate` | `{surface_id, focus?}` | `{surface_id}` — new tab with the same cwd/argv/env |
| `surface.send_text` | `{surface_id, text, hold_ms?}` | `{}` — `hold_ms` holds the text while the user has a draft in that surface |
| `surface.send_key` | `{surface_id, key:"enter"\|"ctrl-c"\|"esc"\|…, mods?:[…]}` | `{}` |
| `surface.read_text` | `{surface_id, scope:"screen"\|"scrollback", max_bytes?}` | `{text, truncated}` |
| `surface.resize` | `{surface_id, cols, rows, pixel_width?, pixel_height?}` | `{}` |

`surface.read_text` maps to `ghostty_surface_read_text`; `send_text`/`send_key` map to `ghostty_surface_text`/`ghostty_surface_key`. This is the automation surface: no accessibility tree, no screen scraping hacks.

### agent — the differentiator
| method | params | result |
| --- | --- | --- |
| `agent.register` | `{surface_id, provider, name?, agent_id?, resume?, meta?, parent?}` | `{agent:Agent}` |
| `agent.detect` | `{surface_id}` | `{agent:Agent\|null}` |
| `agent.update` | `{agent_id, state?, detail?, progress?, clear_progress?, session_ref?, meta?}` | `{agent:Agent}` |
| `agent.get` | `{agent_id}` | `{agent:Agent}` |
| `agent.list` | `{workspace_id?, state?, parent?}` | `{agents:[Agent]}` |
| `agent.inbox` | `{workspace_id?, agent_id?, limit?}` | `{events:[AgentEvent]}` — newest first |
| `agent.clear` | `{agent_id}` | `{}` |
| `agent.ack` | `{agent_id}` | `{agent}` — clears derived attention and acks its notifications |
| `agent.report` | `{agent_id, message}` | `{agent}` — types `[child] message` + Enter into the parent's pane |
| `agent.usage` | `{agent_id, tokens_in?, tokens_out?, cost_usd?}` | `{agent}` |
| `agent.usage_summary` | `{workspace_id?}` | `{usage:WorkspaceUsage}` — sums the agents in one workspace, or all agents when omitted |
| `agent.mute` | `{providers: [...]}` | `{}` — silences OS notifications; in-app attention stays |
| `agent.resume` | `{agent_id}` | `{surface_id}` |

`WorkspaceUsage` is `{workspace_id?, tokens_in, tokens_out, cost_usd, agents, reporting}`: `agents` counts every agent in scope and `reporting` counts those that reported at least one number.

`agent.register` is idempotent per surface: re-registering rebinds rather than
duplicating. `agent_id` lets `berth run` mint the id before spawning so the
child can receive `BERTH_AGENT_ID`; registration then adopts that id. Omit it
and the core mints one.

`agent.detect` is the passive tier: it inspects the surface's foreground
process (`HostOps.pid_info`) and creates an `unknown` agent when the
command/argv matches a provider. It is idempotent and returns `null` when the
surface already has an agent or no provider is recognized. A passive agent has
no launch payload of its own; the first `session_ref` an agent hook reports
builds one from the surface's cwd. `berth hook claude` and `berth agent-set`
also send the hook's `PATH`, so a provider installed outside the app's own path
still resolves after restore. `berth run` and an explicit `agent.register`
supply a payload up front.

Resume payloads are `{argv, cwd, session_ref?, env?}`. `env` carries the
launch environment (notably `PATH`) because Ghostty runs commands through a
login shell with a minimal environment; without it a resumed `claude` can miss
its interpreter. On restore, a provider session ref uses the provider template
(`claude --resume <ref>`, `codex resume <ref>`, `opencode --session <ref>`,
`copilot --resume <ref>`, `command-code --resume <ref>`);
without a ref the saved argv is executed verbatim. A failed resume keeps the
surface in the tree and marks the agent `errored` with detail `resume failed`.
`agent.update` accepts `session_ref` to fill that ref once a hook observes the
provider's session id, without re-registering or losing the saved argv, and
fills the payload when the agent had none. A shell that saved no command
captures the live foreground argv at that moment, so launch flags such as
`--allow-dangerously-skip-permissions` survive a restore.

**The inbox is append-only, not a live view.** Each entry carries the agent's
name and surface as well as its ids, so a row still explains what happened after
the agent was cleared or the app relaunched. The core records registration and
detection, lifecycle transitions, notifications and their acks, usage reports
and reports to a parent; the newest 1000 entries are kept, and the session
snapshot carries them so they survive a relaunch. `limit` defaults to 200 and
cannot exceed the stored cap. An entry's `detail` is truncated to 160 characters.

**Status the program reports.** A program can say what it is doing through
**OSC 7501**, the Program Status Protocol:
`\e]7501;state=blocked:app=my-agent\e\\`. The shell maps the state onto the
typed machine — `working → thinking`, `blocked → waiting_input` (the program's
"blocked" means "waiting for you", not the error-level `blocked`), `done →
done`, `error → errored`, `idle → idle`, and an unknown word is ignored. A
surface with no agent is registered as `custom` first, so any script or
unrecognized CLI appears without a hook. A report that skips a transition the
machine would reject is routed through `idle`; `transition_allowed` is never
loosened. A surface that reports is exempt from `agent.detect` for ten seconds
so the two sources do not argue. A report is not a heartbeat: `sweep_stale`
still escalates an active state that goes silent, so a long task should re-emit
`state=working`.

**Program resume.** **OSC 7577** carries a resume command as
`pid=…:time=…:argv=…:cwd=…:mac=…`. The headless shell keeps the raw body on the
surface's meta (`agent_resume`) for the shell to verify; the mac-and-token check
the published spec requires is not implemented, so a report is carried and never
trusted on its own.

A surface has two titles. `title` is the program's OSC 0/2 title and changes
whenever the program does; `user_title` is set by `surface.rename` and is never
overwritten by OSC. Tab labels and the window use `user_title` when present,
then `title`, then the cwd's last component.

`surface.move` reorders a tab inside its own pane by zero-based `index`, clamped
to the end. The pane's active index follows the moved surface, and the change is
part of the next snapshot.

### notification
| method | params | result |
| --- | --- | --- |
| `notification.create` | `{title, body?, workspace_id?, surface_id?, level?:"info"\|"needs_input"\|"error"}` | `{notification:Notification}` |
| `notification.list` | `{unread_only?}` | `{notifications:[Notification]}` |
| `notification.ack` | `{notification_id}` | `{}` |
| `notification.clear` | `{all?:true}` | `{}` |

### events
| method | params | result |
| --- | --- | --- |
| `events.subscribe` | `{types?:[…], since?:seq}` | `{subscribed:[…]}` |
| `events.unsubscribe` | `{types?:[…]}` | `{}` |

### session
| method | params | result |
| --- | --- | --- |
| `session.dump` | `{}` | `{session:SessionSnapshot}` |
| `session.save` | `{}` | `{path}` |
| `session.restore` | `{session:SessionSnapshot}` | `{restored:count}` |

**The journal stores snapshots, not replayable events.** This is a decision, not
an omission. A PTY cannot be recreated from the structural events that produced
it: the process, its scrollback and its screen are outside the event model, so
replaying `surface.created` after a crash would build a pane whose terminal is
gone. The crash journal therefore keeps the last five whole snapshots and restore
takes the newest of `session.json` and the journal, which loses at most the
500 ms autosave debounce and never invents a session that did not exist. Events
stay what subscribers consume; the snapshot stays what restore reads.

### layouts

`layout.save` and `layout.open` are file-backed in the shell, not the core: the
core keeps no I/O. The portable window reads `layouts.json` from the data
directory at launch, before opening the palette, and after every save. A corrupt
file is reported and left on disk rather than overwritten, so its last good
contents can be repaired. A layout saves every tab of each pane and its active
tab index; older files without `tabs`/`active_tab` replay the single saved
`cwd`/`argv`/`env` entry. The AppKit shell reads no layouts.

### Events

| event | payload |
| --- | --- |
| `agent.created` / `agent.deleted` | `{agent}` / `{agent_id}` |
| `agent.state_changed` | `{agent_id, from, to, reason}` (`reason`: `update`, `stale`, `process_exit`) |
| `agent.attention_changed` | `{agent_id, attention, reason}` |
| `agent.progress` | `{agent_id, progress, detail?}` |
| `agent.report` | `{agent_id, parent_id, surface_id, message}` — a child reported into its parent's pane |
| `workspace.created` / `workspace.closed` / `workspace.changed` | `{workspace}` |
| `window.created` / `window.closed` / `window.changed` | `{window}` / `{window_id}` / `{window}` |
| `window.selected` | `{window_id}` |
| `pane.zoom_changed` | `{workspace_id, pane_id, workspace}` (`pane_id` is `null` when restored) |
| `pane.swapped` / `pane.moved` | `{workspace_id, pane_id, target_pane_id, workspace}` |
| `surface.restarted` | `{surface}` |
| `workspace.selected` | `{workspace_id}` |
| `workspace.moved` | `{workspace_id, index}` |
| `group.created` / `group.updated` | `{group}` |
| `group.deleted` | `{group_id}` |
| `pane.focus_changed` | `{pane_id, surface_id}` |
| `surface.created` / `surface.closed` | `{surface}` / `{surface_id}` |
| `surface.title_changed` | `{surface_id, title}` |
| `surface.pwd_changed` | `{surface_id, cwd}` |
| `surface.bell` | `{surface_id}` |
| `surface.progress` | `{surface_id, value}` (OSC 9;4) |
| `surface.exited` | `{surface_id}` — child exited; a bound live agent becomes `errored` |
| `notification.created` / `notification.acked` | `{notification}` / `{notification_id}` |

Events are derived from Ghostty actions where possible: `SET_TITLE`, `PWD`, `PROGRESS_REPORT`, `RING_BELL`, `COMMAND_FINISHED`, `DESKTOP_NOTIFICATION`, `OPEN_URL`, `SHOW_CHILD_EXITED`. That means OSC 9/99/777 notifications, OSC 7 cwd, and shell-integration command-finished work *without any Berth-specific hook*.

## 6. Agent schema

```jsonc
{
  "id": "agt_44de",
  "surface_id": "srf_91c2",
  "workspace_id": "ws_7f3a",
  "provider": "claude-code",          // claude-code | codex | opencode | copilot | command-code | custom
  "name": "fix-auth-refresh",         // human label; defaults to provider + short id
  "state": "waiting_input",           // see lifecycle
  "detail": "permission: allow edit src/auth.ts",  // one line, ≤120 chars
  "progress": 0.62,                   // 0..1 or null (unknown)
  "attention": "needs_input",         // none | info | needs_input | error
  "since_ms": 1762783331882,          // when state changed (epoch millis)
  "last_seen_ms": 1762783331882,      // last update or heartbeat
  "tokens": {"in": 41233, "out": 1904, "cost_usd": 0.41},
  "resume": {"argv": ["claude","--resume","8f1c…"], "cwd": "/Users/me/p/app", "session_ref": "8f1c…", "env": [["PATH","/opt/homebrew/bin:/usr/bin"]]},
  "meta": {}                           // provider-specific, ≤4 KiB
}
```

### Lifecycle

```
            register
               │
               ▼
            unknown ──update──► idle
                                 │ ▲
                    update       │ │ finished
                                 ▼ │
        ┌──────────► thinking ────┘
        │              │  ▲
        │   tool_call  │  │ tool_result
        │              ▼  │
        └──────────── tool
                       │
          needs input  ▼
                 waiting_input ──update/done──► done
                       │
                       └──► blocked        (external: permission, auth, crash prompt)
                              │
                              ▼
                           errored  ──► (terminal state; resume or clear)
```

- `unknown` is the honest default: a surface whose foreground process matches a known provider but which never registered. The sidebar shows a dim, unbadged provider glyph.
- Illegal transitions are rejected with `invalid_state`; `unknown | idle → *` is always allowed (recovery).
- **Staleness**: if `state ∈ {thinking, tool}` and no update/`last_seen` refresh for `agent.ttl` (default 180 s), core moves it to `blocked` with `reason:"stale"` and raises `attention: error`. Silent hangs are the common failure mode and must surface.
- `attention` is *derived* by core, not supplied: `waiting_input`→`needs_input`, `blocked/errored`→`error`, `done`→`info` (once), else `none`. Callers may only force it via `notification.create` level.

### Attention escalation (v1)

1. Pane ring (animated border, 1.2 s) on transition into `needs_input`/`error` for a non-focused pane.
2. Workspace unread badge in sidebar; sidebar row sorts attention-first, not by creation time.
3. `notification.created` event; in-app popover (`⌘I`) lists the ladder.
4. macOS notification, deduped per agent per 60 s, suppressed when the tab is focused.
5. `⌘⇧U` jumps to the newest unacked attention item; repeat to cycle through them.

Notification sound is controlled by `notificationSound` (default `true`; Settings →
Notification sound). Per-provider mute is `muteProviders` (or the `agent.mute` method with
a provider list): the sidebar row, ring and attention list still update, only the desktop
banner is skipped, and macOS banners are also suppressed for the workspace currently being
viewed. A banner click routes back to the workspace, pane and surface on macOS, Linux
(`notify-send --wait` action) and Windows (tray balloon click; the shell does not
label individual balloons, so the latest shown route is used).

## 7. Integration paths

Three tiers, all writing the same typed state — tier 1 needs no cooperation at all:

1. **Passive**: shell reports foreground pid/argv (`ghostty_surface_foreground_pid`, `tty_name`) plus Ghostty actions (title, OSC 9/99/777, progress, bell) → core matches provider table → `state: unknown`, live cwd/ports from `/proc`-equivalent (`lsof`), no registration.
2. **Wrapper**: `berth run -- claude` creates a surface with `BERTH_AGENT_ID`, registers on start, forwards exit status → `done`/`errored`. Zero per-project setup; the argv is recorded as the resume payload automatically.
3. **Hooks**: `berth hooks install` writes Claude Code `settings.json` hooks, an opencode plugin, a Copilot CLI hooks file, Command Code hooks in `~/.commandcode/settings.json`, Gemini CLI hooks in `~/.gemini/settings.json`, Cursor CLI hooks in `~/.cursor/hooks.json` and an Amp plugin in `~/.config/amp/plugins/berth.ts`. Each event calls `berth hook claude`, `berth hook copilot <event>`, `berth hook cmd <event>`, `berth hook gemini <event>`, `berth hook cursor <event>` or `berth agent-set --surface …`, updating state/detail and recording the provider session id for `--resume` on the next launch. Copilot's `agentStop`, `preCompact` and `sessionEnd` events carry the session id from the first turn end; Command Code's `SessionStart`, Gemini's `SessionStart` and Cursor's `sessionStart` carry it immediately, and Amp's `session.start` supplies its thread id. The provider table now pins resume and bypass flags for Gemini (`--resume`, `--approval-mode=yolo`), Cursor (`--resume`, `--force`) and Amp (`threads continue`, `--dangerously-allow-all`). One socket round trip, so hook latency is negligible.

The wrapper is the recommended default: it makes Tier 2 (and therefore correct restore) universal.

## 7a. Daemon wire (`berthd`, shell-private)

The window attaches to `berthd` on `<runtime>/berthd.sock` (`\.\pipe\berthd-<user>` on
Windows), separate from the automation socket. Same NDJSON envelope, uid check and token
file as the app socket. Clients send `hello` first with their name, version and optional
`protocol`, and require `{protocol: 1, app: "berthd", version}`; the daemon rejects a stated
protocol other than 1 with `unsupported`, and the client treats any mismatch the same way: the
window asks the stale daemon to `shutdown` and starts a replacement. Besides `hello`, `ping`, `spawn`,
`attach`, `detach`, `write`, `resize`, `read_text`, `scrollback`, `pid_info`, `digest`,
`close` and `list` (documented in `docs/16-durability.md`), the daemon exposes
`peek_last_screen {surface_id}` (non-consuming), `take_last_screen {surface_id}` (returns and consumes a screen saved on clean shutdown) and
`shutdown {}` (saves screens only when `--save-screens` was passed, unlinks the socket,
exits). The attach response is one snapshot followed by `output` and `exit` events on the
same connection; when the connection ends, the client tries to start a replacement daemon
and respawn every previously live surface as a fresh shell, never the saved agent argv.
A daemon too old to serve `shutdown` leaves the window on its in-process host
fallback, which is why the wire stays additive and the protocol integer only bumps
for breaking changes.

## 8. CLI surface (thin, protocol-only)

The `berth` binary is a thin client over the methods in §5. `berth --help` lists the current commands and flags, and `berth schema` prints this protocol's generated schema. Each command maps to the methods and envelopes above. The published Rust client crate `berth-client` adds typed hello, capabilities, client, workspace, agent, notification and snapshot calls plus an event stream.

## 9. Compatibility rules

- Protocol 1 is frozen for Berth 1.0. The crate major version and the protocol integer bump together for a breaking change; additive methods and fields do not bump either.
- A client states its protocol in `system.hello`; when present and unsupported, the server returns `unsupported` with `data.supported` and does not downgrade. The daemon `hello` applies the same rule to `DAEMON_PROTOCOL`.
- Deprecations: announce in `system.capabilities.features` for one minor release, then remove.
- JSON Schema for requests/events is generated from the Rust types and shipped in `docs/schema/` so non-Rust clients (Swift, TS, Python) can validate.

## 10. v1 changelog

Protocol 1 was frozen for 1.0.0. From the 0.x draft to this freeze, these additive changes landed without bumping the protocol integer:

- **Identity and negotiation.** `system.hello` takes `client_name`, `client_version` and optional `protocol`; a stated unsupported protocol returns `unsupported` with `data.supported` and never downgrades. `system.clients` returns live connections as `ClientInfo`.
- **Error data.** Error bodies may carry a non-null `data` object; protocol negotiation uses it.
- **Audit.** The server can append one NDJSON record per request to `<logs>/audit.ndjson` (mode `0600` on Unix). It records the client identity, method and outcome, never params, tokens or screen text.
- **Limits.** A per-connection request token bucket (default 100/s, burst 200) and a connection cap (default 32) return `rate_limited`.
- **Transport.** An exclusive endpoint lock owns `<socket>.lock` on Unix or a pipe-derived lock file on Windows; the same-user gate covers Windows named pipes by process-token SID.
- **Events.** `surface.renamed` and `surface.moved` are included in the advertised event list and schema.
