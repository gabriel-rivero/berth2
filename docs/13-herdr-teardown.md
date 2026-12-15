# Herdr teardown

Working notes for **Berth**. Herdr is the closest public project in shape to Berth: a
terminal workspace for coding agents with a daemon that owns the PTYs, a status sidebar, and
a protocol for driving it. Its UI is more polished than ours and its community surface
(757 layouts, 1507 mods, 1300 people) is far larger, so the useful question is which of its
*behaviours* are not cosmetics and not already a Berth non-goal.

Read 2026-12-05 from the org page, `herdr.dev`, and the `herdr-core` / `herdr-app` READMEs
at `master`. The Berth column is read from source in this tree at 0.26.0. Evidence for the
feature matrix stays in [docs/11-competitive-gaps.md](11-competitive-gaps.md); this file is
the teardown that feeds it.

## 1. What it is

Five repos under `herdrdev`: `herdr` (the original TUI, 54.3k stars), `herdr-app` (the
desktop app, 3.9k), `herdr-core` (the daemon, 1.1k), plus a layout-examples repo and a Nix
flake. Apache-2.0 on the `herdr`, `herdr-core` and `herdr-app` repos; Rust throughout.

The split is the point:

- **`herdr-core` (`hc`) draws nothing.** It runs programs in terminals that outlive your
  viewer, and exposes them over an OpenRPC schema. Use it from a shell, an agent, or your
  own app.
- **`herdr-app` is a client.** A window that arranges terminals; the core runs them. Closing
  the window leaves every terminal running.
- **`herdr` (TUI)** is a separate program with its own server. It does not share agents with
  the app, which they state plainly rather than papering over.

That is the same partition Berth's architecture doc describes (domain core, transport,
server, shells, app-as-daemon-for-v1). Herdr is the proof that the thin-client version
works in shipped software.

## 2. Feature inventory

### Core (`hc`)

- `hc run cargo test` streams output and waits; `hc run --bg --name web bun dev` returns.
- `hc ls`, `hc attach web` (Ctrl+\ detaches), `hc read web --lines 100`.
- A waiting run checks in after 180 s by default and prints the terminal's address so you
  can read it or wait again — no dropped `run`, no orphan process.
- `hc run --keep`: recovery starts a **fresh shell and never reruns the task**; a normal
  exit or explicit kill still ends it. `restore_screen = true` shows the lost program's
  last screen above the new shell, with a divider where it ended, consumed once.
- Default shell is an argv list in `config.toml`; a bad config or an unstartable shell
  reports `config error` / `spawn_failed` and **never silently falls back** to another shell.
- `draft_wait = 60`: sends and parent notes hold while you have an unfinished draft, up to
  60 s after your last key. `notes_quiet = 3` gates parent notes on a quiet pause.
- Agents run agents: children are agents started inside an `hc` terminal. `hc wait
  --children all`, `hc send`, `hc read`; parents get notes when a child needs attention or
  ends; children die with the parent unless `--outlive-parent`.
- `hc machine add` + `hc run --on box --cwd /srv/app`: SSH machines join the same list;
  programs and files stay remote.
- `hc schema` (OpenRPC + JSON Schema), `hc connect` (stdio, including through SSH).

### Status: program-reported only

**OSC 7501, the Program Status Protocol.** A program says `working`, `blocked`, `done` or
`error`; core stores what it reports and **does not guess from screen text or recognize
agent brands**. A program that does not report has no status. One `printf` makes a shell
script an agent:

```
printf '\e]7501;state=blocked:app=my-agent\e\\'
```

**OSC 7577, program resume.** A program tells the terminal how to resume itself (`pi` does).
Panes whose program does not report it come back with a fresh shell.

### App (`herdr-app`)

- **Space** = work on one machine (usually one repo); **tabs** inside a space; split a tab
  into **panes** holding terminals or mod panels. An unnamed space follows its first
  terminal's folder; new tabs start in the focused terminal's folder.
- **Agents sidebar** merges agents from every space into one list: working, blocked
  (waiting for you), done (finished while you were looking elsewhere), idle (not working, or
  a finished agent you have looked at).
- **Peek**: a worker with no pane opens as an overlay on your current tab instead of stealing
  focus; keep it as a tab if you want it. Terminal addresses in text (`t7`, `vps/t7`) are
  Ctrl-/Cmd-clickable to peek at that terminal.
- Config is plain files in `~/.config/herdr-app` with an `AGENTS.md` that explains them to
  your agent: `settings.json`, `keys.json`, `layouts/`, `mods/`, `themes/`. Save a file and
  the window reloads; a broken edit keeps the last good version and reports the error.
- **Layouts** arrange the window; **mods** are small JavaScript programs that draw panels,
  menus and dialogs. Mods are trusted code, not sandboxed. All commands and their keys are
  listed by Ctrl/Cmd+Shift+P.
- Settings → Look adjusts line height, cell width and scroll speed; a layout may override
  them (`terminal_line_height` 0.8–2, etc.).
- Auto-update checks in the background and swaps on quit; telemetry is on by default in
  releases and off in Settings → Privacy.
- `herdr-app --skill` prints the agent guide for driving the window (`ls`, `status`,
  `commands`).
- `scripts/bench.py --set spinners --seconds 20` runs fixed workloads (spinners, eight
  agents with spinning titles) into an artifact folder with counters, and stops its private
  app, terminals and core. `bench_compare.py ghostty` reuses a run for the macOS comparison.

## 3. Side-by-side

| | Herdr | Berth (0.26.0) |
|---|---|---|
| PTY owner | `herdr-core`, app is a client | the app; protocol shaped for `berthd`, not shipped |
| Agent state | `working/blocked/done/idle` (core adds `error`), **program-reported only**, no history | 8 typed states, hooks + passive detection, ordered events, replay |
| Status ingest | OSC 7501, any program, one line | 5 provider hooks + heuristics; no OSC status |
| Resume | OSC 7577 for any program; else fresh shell | per-provider `resume` table (5), plus `hooks` for the session ref |
| Read back | `hc read --lines`, `hc attach` | `berth read --scrollback/--max-bytes`, `berth send`; no attach |
| Delegate | `run --bg` + `wait --children all` + report into parent | `berth run` + `send` + `read` + a harness skill; no `wait`, no parent/child |
| Send vs. typing | `draft_wait` holds the send | types straight into the pane |
| Layouts | files, hot reload, last-good-on-error | `layout.save/open` in memory for the session |
| Machines | SSH machines in one sidebar | non-goal |
| Mobile | iOS/Android clients | non-goal |
| Extension | JS mods, untrusted, no marketplace | non-goal (plugin system) |

Berth is genuinely ahead on the model: herdr refuses to infer and therefore has no history,
no tool state, no staleness escalation, nothing to subscribe to. That is the differentiator
from `01-vision.md` and it should not be traded for parity.

## 4. What Berth should take, ranked

1. **The core owns the PTYs — with herdr's recovery semantics.** This is already 0.18's live
   process durability, and `00-cmux-teardown.md` §8 already argues for `berthd`. What herdr
   adds is the *contract*: recovery starts a fresh shell and never reruns the task; a normal
   exit still ends it; `--keep` is opt-in; a lost program's last screen can be shown above
   the new shell behind a divider and is consumed once. Adopt those rules verbatim; they are
   better specified than anything in `04-roadmap.md` §0.18.
2. **OSC program status into the existing state machine.** Berth's eight states are a
   superset, so this is a new *source*, not a new model: `working → thinking`, `blocked →
   waiting_input` (herdr's "blocked" is Berth's needs-input, not our error-level `blocked`),
   `done → done`, `error → errored`, with `reason: "osc"`. The dispatcher already exists
   (`berth-headless/src/lib.rs` handles `52`; `prompt.rs` handles `133`). This is the single
   biggest adoption unlock: any CLI or script reports for free, against five hooks today.
3. **OSC program resume beside the provider table.** `providers.rs` already models `resume`
   as argv with `{ref}`; an OSC that carries its own resume command generalizes it to
   programs Berth has never heard of, without guessing.
4. **`berth wait` and parent/child links with report-back.** `run --bg` + `wait --children
   all` + notes into the parent's input is what makes delegation work; Berth has the verbs
   but no link between the child and the pane that started it. This is the behaviour that
   makes the typed model pay for itself rather than just look good.
5. **Draft-aware `surface.send_text`.** `berth send` currently types into a pane mid-draft
   and garbles the user's input. A hold-until-quiet with a cap is small and obviously right.
6. **Layouts on disk with hot reload and last-good-on-error**, plus an `AGENTS.md` in the
   config dir that explains the config to an agent. Closes a listed 0.18 gap without opening
   the plugin system.
7. **Peek and short addresses.** An agent with no pane opens as an overlay instead of
   forcing a tab, and `t7` / `vps/t7` are clickable in terminal text. Also worth taking:
   *done collapses to idle once you have looked at it*, which is a cleaner acknowledgement
   than Berth's `agent.ack` clearing attention while leaving the row in `done`.
8. **A bench script.** Fixed workloads (spinners, spinning titles), counters, and a Ghostty
   comparison keep the 161 MB / ~0% CPU budget honest on all three platforms. Berth has the
   budgets and an Instruments trace but no repeatable runner.

## 5. What is polish, not behaviour

The gallery is the visible gap, and it is not the terminal. It is layouts and mods — JS that
draws panels and menus. Copying the look means either shipping a plugin system or hard-coding
a dozen boards, and both lose to "the user's agent writes it". Berth's answer is the typed
event stream plus the harness skill; a dashboard is a subscriber, not a renderer feature.
Do not reopen the plugin decision to chase a screenshot.

## 6. Not ours (see `01-vision.md` §4)

- **SSH machines / remote files / reconnecting** — SSH workspaces are a stated non-goal.
- **Mobile clients** — iOS is a non-goal; herdr's "your phone talks straight to your
  machines" is the thing `03-protocol.md` was designed to *allow*, not to ship.
- **JS mods, menus and dialogs** — plugin marketplaces and custom DSLs are out.
- **Telemetry on by default** — telemetry is a non-goal in `01-vision.md`; do not add it for
  parity.
- **`hc`'s TUI** — a TUI client is explicitly deferred.

## 7. Where this leaves the roadmap

Nothing here changes the order of `04-roadmap.md`. Items 1–6 and 8 land in 0.18 because they
are the same durability and agent-depth work already scheduled there; item 7 is sidebar
polish that rides along with the attention work in the same milestone. The ledger at the end
of `04-roadmap.md` carries a row per item so a missing feature stays a decision, not an
oversight.

### Landed in 0.26.0

- Items 2, 4 and 5 are in: OSC 7501 status and OSC 7577 carriage, `berth wait` with
  parent/child links and `berth report`, and draft-aware `surface.send_text`.

### Landed by 0.31.x

- Items 1, 3 and 6–8 are in: detached `berthd` with fresh-shell crash recovery,
  last-screen divider consumed once and no task rerun; OSC 7577 program resume;
  `layouts.json` with reload/last-good-on-error plus the config-dir `AGENTS.md`
  guide; `Peek` overlay reached by clickable `t7` / `workspace/t7` addresses,
  and `done` collapsing to `idle` once viewed; and `scripts/bench.sh`.
- Item 7's UI half is in the portable window: the settings cog and sidebar toggle ride in
  the footer, and tabs are shaped pills with hover state.
- Item 1 (the core owns the PTYs) did **not** land; durability now has its design doc,
  [16-durability.md](16-durability.md): the daemon owns the PTYs and the screen, the app
  keeps the domain state, and the portable window attaches. This pass deliberately left
  the process model alone. `berth report` and `berth wait` work today because the app
  already owns the PTYs, so nothing here depends on `berthd`.
- Item 6 (layouts on disk) and the peek overlay (item 7's other half) are still open.
- The OSC 7577 body is carried but unverified: the spec's mac-and-token check is not
  implemented, so no resume command is trusted yet.
