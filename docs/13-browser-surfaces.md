# Browser surfaces (portable window)

**Status: parked.** The decision for now is not to build a browser surface. This document
exists so the decision is a measured one and so the work can restart without redoing the
research. The macOS dependency spike is done and passed (§4, §6.1); `wry` renders a page in
a `winit` window for 75–180 MB of helper-process RSS; the spike binary, wry included, is
1.0 MB stripped and there is nothing to install on macOS. What is unproven is the integration inside Berth: focus,
overlays, tab lifecycle and Windows.

ADR A6 in [02-architecture.md](02-architecture.md) still says "no webview anywhere", and
browser panes are still deferred in [04-roadmap.md](04-roadmap.md). Nothing here overrides
those; it records what reopening them would cost.

The scope is `core/crates/berth-gui` only. The Swift AppKit shell is out of scope.

**Reopen when** a real workflow needs a page the OS browser cannot serve while the terminal
keeps focus — for example a dashboard or docs page pinned beside a pane, used daily. Do not
reopen for "open this link in a browser": that is P0 below, costs a day and no memory.

## 1. What "browser surface" can mean

The request covers four different products. They cost different amounts and one of them is
almost free, so name the goal before choosing a renderer.

| Use case | What the user does | Best fit |
| --- | --- | --- |
| **A. Open a link** | clicks a URL in a pane, or asks an agent to open docs | OS default browser |
| **B. Page beside the terminal** | keeps a docs/dashboard/diff page visible while coding | native webview in a tab, or an external window |
| **C. Agent uses the web** | Claude/opencode reads a page, clicks, fills a form, reports back | headless Chrome over CDP, no pane |
| **D. Browser parity with cmux** | cookie import, page automation, accessibility tree, in-pane browser | embedded Chromium-class engine |

Berth's identity argues for A and C first. B is a quality-of-life feature with a large
memory bill. D is the one that costs the most and duplicates a browser the user already
has.

## 2. Constraints the portable window imposes

These are not preferences; they decide which options are even buildable.

- **The window is CPU-painted.** `winit 0.30` + `softbuffer 0.4` + `cosmic-text 0.19`.
  Every pixel is composed in a buffer on the main thread. There is no GPU surface and no
  scene graph to put a web engine into.
- **No GTK.** The portable window deliberately uses the XDG desktop portal through `rfd`
  so the Linux build needs no GTK headers (`berth-gui/Cargo.toml`). Any Linux webview
  built on WebKitGTK reverses that decision and adds a system dependency.
- **One event loop.** A webview must be integrated into winit's loop on the main thread.
  On Linux, GTK owns its own loop; mixing the two is the central technical risk.
- **Memory is a feature.** Measured at 161 MB for eight panes. The competitive analysis
  treats that as an advantage worth not spending ([11-competitive-gaps.md](11-competitive-gaps.md)).
- **The core is UI-agnostic.** `SurfaceKind` is terminal-only today. `SurfaceOps::spawn`
  starts a PTY; a browser has no PTY, no pid and no tty. The domain model needs a branch
  that the headless shell can answer with `unsupported`.
- **Painted overlays sit in the same buffer.** The palette, settings and search panels are
  drawn into the window. A native webview always renders above that buffer, so an overlay
  opened over a browser pane would be hidden unless the webview is hidden first.
- **PNG smoke tests only see the buffer.** `--smoke-png` captures the softbuffer. A native
  webview is a hole in the capture, so browser panes need a defined placeholder for tests.
- **Three platforms, one archive story.** macOS gets WebKit from the OS. Windows may or
  may not have the WebView2 runtime. Linux needs WebKitGTK installed. These are not the
  same packaging problem.

## 3. Options

Versions checked 2026-12-02.

| Option | Crate / mechanism | Portable? | In-app RSS, expected | Bundle / install cost | Effort | Verdict |
| --- | --- | --- | --- | --- | --- | --- |
| **OS browser** | `open` / `xdg-open` / `explorer.exe`, already in `links.rs` | yes | 0 | 0 | ~1 day for a protocol method | **Do first** |
| **OS webview, macOS** | `wry 0.57.x`, WKWebView | macOS only | **75 MB blank, 104 MB site, 180 MB heavy** (measured) | 0 (system WebKit) | 1–2 weeks | **Spike passed**; integration is the work |
| **OS webview, Windows** | `wry` + WebView2 | Windows only | ~120–250 MB (estimate) | 0 if Evergreen runtime present, else ~150 MB fixed | 1–2 weeks + packaging | Viable after a Windows spike |
| **OS webview, Linux** | `wry` + WebKitGTK 4.1 | Linux, but needs GTK | ~150–300 MB | `libwebkit2gtk-4.1` (~100 MB+ installed) | 2–4 weeks, loop risk | **Reject for now** |
| **CEF** | `cef 158.x`, offscreen rendering | yes | ~250–450 MB | ~250–350 MB per platform | 4–8 weeks | **Reject** |
| **Servo** | `servo` crate, `verso` | nominal | high | high | unbounded | **Reject** (no stable embedding API) |
| **HTML subset** | `blitz` / `html5ever` + a renderer | yes | small | small | large | Not a browser: no JS, no real sites |
| **Remote browser** | headless Chrome + WebRTC/VNC frames into a pane | yes | 10–30 MB in-app | user's Chrome | 3–6 weeks | Keep as a fallback idea only |
| **Agent browser** | installed Chrome/Chromium + CDP | yes, no pane | 0 idle, ~100–250 MB while running | uses installed browser | 1–2 weeks | **Do separately** |

`wry` is the only cargo package that renders real sites portably, but it is not a renderer
of its own: it is a thin wrapper over WKWebView, WebView2 and WebKitGTK. Its Linux feature
set (`os-webview`) pulls `webkit2gtk` and `gtk`; those dependencies are target-gated, so a
macOS/Windows-only build does not inherit them. That makes a "macOS and Windows embedded,
Linux external" split technically coherent. It is still a platform split in a product
whose selling point is that the portable shell is the same on all three.

Version pin: `wry 0.57.4`. `wry 0.58` requires Rust 1.92 while the workspace declares
`rust-version = 1.89`, so 0.58 would raise the crate's MSRV. 0.57.4 is the last release
that respects the current floor and it works with `winit 0.30` through
`raw-window-handle 0.6`.

CEF is the only option that gives a consistent engine everywhere and offscreen rendering
that composes naturally with a CPU buffer. It is also the option that turns a 161 MB
terminal into a 400 MB application and a small download into a 300 MB one. That is a
different product.

## 4. Memory: measured on macOS

Measured 2026-12-02 with the spike in §6: `wry 0.57.4`, `winit 0.30.13`, release build,
macOS 27.2, Apple silicon. The number that matters is the whole process group, because
WebKit renders in XPC helpers and the app itself stays small.

| Mode | App RSS delta | New WebKit helpers | Total added |
| --- | --- | --- | --- |
| Window only, no webview | +13 MB | 0 | +13 MB |
| Blank HTML page | +21 MB | 54 MB (3 procs) | **+75 MB** |
| `https://example.com` | +28 MB | 76 MB (3 procs) | **+104 MB** |
| 20k-node table + CPU loop | +26 MB | 154 MB (3 procs) | **+180 MB** |
| Two copies of that page | +27 MB | 290 MB (4 procs) | **+317 MB** |
| Closed after load | +21 MB | 27 MB (GPU only) | **+48 MB** |

Reading of the numbers:

- **Each web process is the cost.** `WebContent` scaled from 27 MB (blank) to 123–133 MB
  (20k nodes). `GPU` stayed 20–35 MB and `Networking` 7–27 MB, per app, not per tab.
- **Closing a tab returns almost everything.** `WebContent` and `Networking` exit; one
  `GPU` helper stays at ~27 MB until the app quits. So per-tab cost is real, but it is not
  permanently additive in the way CEF's is.
- **A loaded page is stable.** The 20k-node page measured 154 MB of helper RSS at 5 s and
  154 MB at 60 s. It does not creep while the app is alive and the page is idle.
- **Shutdown order matters.** Dropping the webview before the process exits returns
  `WebContent` and `Networking` and leaves one ~27 MB `GPU` helper. Letting the app exit
  with the view still alive left a `WebContent` orphan (reparented to launchd) that
  persisted for minutes at 375–414 MB. The GUI must destroy views on quit, not rely on
  process exit.
- **These are helper processes, not `berth-gui`.** A naive `ps` on the app shows ~100 MB
  and looks fine. Budgeting must count the process group or it will miss the whole cost.

Reproduce with `spike/wry-browser` (§6). Windows and Linux are still estimates:

- **WebView2** runs the same multi-process shape through Edge and typically lands in the
  same 100–250 MB band, with its own runtime-presence problem.
- **WebKitGTK** adds the GTK main loop and its own web process; expect the high end.
- **CEF** adds browser, renderer, GPU and utility processes plus a 250–350 MB framework.
- **Headless Chrome** costs the same as a hidden browser while it runs, but nothing when
  it is not. That is the right shape for an agent that uses the web occasionally.

One heavy page costs more than the entire current 161 MB/eight-pane window. A blank or
simple page costs about half of it. Either way this is a per-tab opt-in, not a default,
and it argues against shipping it in the base archive.

## 5. Design if we embed (macOS and Windows first)

### Domain and protocol

1. `SurfaceKind::{Terminal, Browser}` (today only `Terminal`), plus `Surface.url:
   Option<String>`. A browser surface has no `pid`, `tty`, `argv` or `cwd`; it has a URL,
   a page title, and a backend.
2. `surface.create` gains `kind?: "terminal" | "browser"` and `url?`. `state.add_surface`
   branches before it calls `ops.spawn`; browser surfaces are recorded in the core and
   handed to the host.
3. `SurfaceOps` stays terminal-shaped. Add a small `BrowserOps` trait with default
   `unsupported` answers: `create`, `navigate`, `back`, `forward`, `reload`, `read_text`,
   `snapshot` (later), `close`, `focus`, `set_bounds`. `berth-headless` implements none of
   them; `berth-gui` implements them when the webview feature is on.
4. Never create a webview while the state lock is held. Queue a `UserEvent` to the winit
   proxy, the same way `notify_os` does today.
5. New methods: `browser.open` (fire and forget, always available), `browser.navigate`,
   `browser.back/forward/reload`, `browser.state`, and later `browser.read_text` and
   `browser.snapshot`. Events: `browser.title_changed`, `browser.navigation`,
   `browser.load_state`. `system.capabilities` reports `browser` only when the backend is
   compiled and enabled.
6. Browser surfaces appear in `surface.list` and the session, but have no pid: passive
   agent detection and `pid_info` skip them. `surface.send_text` and `send_key` return
   `unsupported` until the page bridge exists.
7. Persistence: `Surface.url` and the page title go into the session snapshot. Restore
   recreates the URL; form state and scroll position do not survive unless the webview is
   kept alive. Do not promise more than the URL.

### Window and paint

1. A `BrowserViews` map keyed by surface id owns one webview per browser surface. Create
   lazily when the tab first becomes active; drop it when the surface closes.
2. On every layout/resize/scroll, compute the pane's content rect (below the tab strip,
   inside the dividers) and set the webview bounds in logical points. On macOS, host it
   in a clipping container view; child views do not clip to an arbitrary pane rect by
   themselves.
3. Paint the pane underneath as usual: theme background, tab strip, focus ring and a
   placeholder card ("Loading", "Opened in your browser", "WebView2 is not installed").
   That keeps `--smoke-png` meaningful and gives Linux/external mode something to show.
4. Hide the webview while any painted overlay (palette, settings, search, picker) is open
   or the pane is not active. Hiding and re-showing is cheaper than converting every panel
   to a native window. Revisit only if the flicker is visible.
5. Focus: clicking the page focuses the webview. Provide one chord (and a toolbar button)
   that returns focus to the terminal, and one that focuses the page. `surface.focus` must
   move native focus too, not just the core's selected surface.
6. A minimal toolbar: back, forward, reload, URL field. It is painted by the existing
   renderer and is part of the pane's chrome. No bookmarks, history or tabs beyond the
   existing tab strip in the first version.

### Security

A browser inside a terminal that holds credentials is a larger attack surface than a
terminal. Defaults:

- Ephemeral data store. No cookies or cache persisted unless `browserDataStore:
  "persistent"` is set.
- Only `http:` and `https:` can be the top-level document. Block `file:`, `javascript:`,
  `data:` and unknown schemes. The check is narrower than `links::is_supported_target`,
  which also allows `mailto:`, `ftp:`, `ftps:` and local paths for the OS handler.
- Deny permission requests (camera, microphone, geolocation, notifications, clipboard
  read) unless a future settings row grants them.
- DevTools and remote debugging off in release builds. No CDP port on localhost.
- No downloads in v1; a download either opens with the OS handler after a prompt or is
  refused.
- The webview never receives `BERTH_TOKEN`, the socket path or the child environment.

### Packaging

- macOS: nothing to ship; WebKit is the OS.
- Windows: check `GetAvailableCoreWebView2BrowserVersionString`; if absent, fall back to
  the external backend with a one-time notice. Do not silently bundle a fixed runtime.
- Linux: build without the feature. `browserBackend=external` is the only mode.
- The base archives keep the feature off until the spike and the first release prove the
  binary size and memory are acceptable.

### Touchpoints

A P0 change touches `core/crates/berth-core/src/router.rs` (the method), `berth-cli` (the
command), `berth-gui/src/main.rs` (palette wiring) and `docs/03-protocol.md`.

The embedded path adds `berth-core/src/model.rs` (`SurfaceKind`, `url`),
`berth-core/src/state.rs` (the branch in `add_surface`), `berth-core/src/lib.rs`
(`BrowserOps`), `berth-gui/Cargo.toml` (optional `wry`, target-gated),
`berth-gui/src/main.rs` (view map, events, focus), a new `berth-gui/src/browser.rs`,
`berth-gui/src/paint.rs` and `ui.rs` (placeholder, tab label, toolbar),
`berth-gui/src/config.rs` (`browserBackend`, `browserDataStore`), the CLI, and the
protocol, config, gaps and roadmap docs.

## 6. Spike

### 6.1 Done: S0, the dependency (macOS)

`spike/wry-browser` is a throwaway bin crate, outside the workspace. It opens one `winit`
window, builds one or two `wry` child webviews, prints the process group after 12 s, and
exits. Run it with `none`, `blank`, `url`, `page`, `two` or `close`.

Results:

| Check | Result |
| --- | --- |
| Builds against the workspace toolchain | yes; under 10 s for a clean release build, 179 crates in tree |
| Stripped binary | 1.0 MB (whole spike binary, including winit) |
| Renders a real site | yes; `example.com` loaded, title callback fired |
| Child webview bounds | yes; `build_as_child(&window)` plus `set_bounds` on resize |
| Two webviews in one window | yes; side by side, independent renderers |
| Memory | §4; 75 MB blank, 104 MB simple site, 180 MB heavy page |
| Teardown | dropping the view returns `WebContent` and `Networking`; one ~27 MB `GPU` helper stays |
| Orphans after exit | none if the view is dropped first; exiting with a live view left a 375–414 MB `WebContent` orphan |

S0 passes. A page inside a `winit` window is cheap to build, small on disk and predictable
in memory, as long as it is one simple page.

### 6.2 Still open

1. **Windows.** Same binary on Windows: WebView2 presence on a clean image, RSS, and
   whether `build_as_child` behaves. One day, or the plan stays macOS-only.
2. **Input and focus inside Berth.** Click to focus the page, keyboard chords, returning
   focus to the terminal, IME. This cannot be answered by the standalone spike because
   Berth's own key handling is what competes for focus.
3. **Overlays.** The palette and settings live in the softbuffer below the native view.
   Confirm hiding the webview while a panel opens is invisible, and the tab strip stays
   clickable.
4. **`--smoke-png`.** Confirm the painted placeholder is captured and the native hole is
   understood.
5. **Crash.** Kill the web process while the app runs and confirm the app does not hang.

### 6.3 S1, the integration spike

One day, in a scratch branch: hardcode a child webview at a fixed rect inside
`berth-gui`, no protocol and no surface model, and answer items 2–5 above.

**Go/no-go:** embed only if one simple page stays under ~120 MB of process-group growth,
the archive grows by less than ~30 MB, input focus is clean, and the overlay workaround is
invisible. S0 already clears memory and size for simple pages; heavy pages exceed the
budget on their own, so the per-tab rule matters.

S0 makes this a defensible feature. What it does not make cheap is the tab strip, focus
arbitration, overlay hiding, session restore and the Linux gap, which is why §7 prices the
real integration at weeks rather than days.

## 7. Order of work if reopened

None of this is scheduled. It is the sequence to follow if the feature comes back, priced
from the spike rather than the estimate.

| Phase | Work | Effort | Ships? |
| --- | --- | --- | --- |
| **P0** | `browser.open` protocol method, `berth open <url>`, palette action, optional Chromium `--app=` mode. Reuse `links::open`. | 1 day | yes, all platforms |
| **P1a** | S0 dependency spike. **Done** (§6.1). | 0.5 day | no |
| **P1b** | S1 integration spike in `berth-gui` (focus, overlays, smoke PNG, crash), plus the Windows check. | 2 days | no |
| **P2** | `SurfaceKind::Browser` + URL + protocol + CLI + placeholder pane with the external backend. This is useful on its own and is the fallback for Linux. | 3–5 days | yes, all platforms |
| **P3** | Embedded macOS backend behind a feature flag. Toolbar, focus, overlays, persistence, tests. | 1–2 weeks | macOS archives, opt-in |
| **P4** | Embedded Windows backend, runtime detection, packaging. | 1–2 weeks | Windows archives, opt-in |
| **P5** | Agent bridge: `browser.read_text`, `browser.snapshot`, click/type via a JS or CDP bridge. Separate from the pane. | 1–2 weeks | optional |

S0 changed the shape of P1: the dependency is proven, so what remains is integration risk,
not "does this build". The remaining P1b is the honest unknown.

P0 is worth doing regardless of the rest: it is the feature most people mean by "open this
in a browser", it has no dependency and no memory cost, and an agent can already call it
through the CLI.

P5 is a different product from P3/P4 and should not wait on them. If the real goal is
"Claude reads the web", headless Chrome over CDP is better than an opaque embedded view:
it exposes the DOM, the accessibility tree and screenshots, and it costs nothing when
idle. It can live behind `berth browser ...` or a hook without touching the renderer.

## 8. Rejected in detail

- **CEF everywhere.** Consistent engine and offscreen rendering, but 250–350 MB of
  framework, a multi-process model to supervise, and a 4–8 week integration. It also
  makes the archive and memory numbers the app's headline, which is the opposite of the
  current positioning.
- **Servo.** Still not a stable embeddable browser; needs a GPU surface and a much
  younger embedding API than the rest of the stack. High risk, no payoff for a terminal.
- **Tauri.** Replaces winit and the renderer with a webview-first framework. That is the
  architecture ADR A6 rejects, and it does not give a browser *pane* anyway.
- **WebKitGTK on Linux.** Reverses the no-GTK decision, adds a large system dependency,
  and puts a second event loop next to winit. The Wayland story is worse than X11. Not
  before there is demand that external mode cannot meet.
- **Remote browser streaming.** Keeps memory out of process but adds capture, encoding,
  input forwarding and latency to a terminal whose selling point is latency. Revisit only
  if a remote-workspace feature exists for other reasons.

## 9. Open questions when reopening

Parked, not answered. These decide the shape if the feature comes back:

1. Which use case is the target: B (page beside the terminal), C (agent web access), or D
   (cmux-style parity)? The plan above optimises for A + C and treats B as optional. The
   spike only proves B is affordable for one simple page.
2. Is a Linux split acceptable? Embedded on macOS and Windows, external on Linux. If not,
   embedded is effectively a CEF project and the cost changes by an order of magnitude.
3. Should the embedded backend be in release archives by default, or opt-in via config and
   a feature flag until it has been used for a few weeks?

Until those are answered, only P0 (external open) is safe work. It is reversible and does
not change the product's memory or dependency story.
