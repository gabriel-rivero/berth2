# Browser surfaces (portable window)

Status: exploration and plan, not implemented. This document asks whether the portable
window should grow a web surface, compares the ways to render one, and gives an order of
work with go/no-go gates. It supersedes nothing yet: ADR A6 in
[02-architecture.md](02-architecture.md) still says "no webview anywhere", and browser
panes are still deferred in [04-roadmap.md](04-roadmap.md). Changing either is a
consequence of the decision this document is meant to produce.

The scope is `core/crates/berth-gui` only. The Swift AppKit shell is out of scope.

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
| **OS webview, macOS** | `wry 0.57.x` (0.58 needs Rust 1.92; repo is 1.89), WKWebView | macOS only | ~80–180 MB, page dependent | 0 (system WebKit) | 1–2 weeks | Viable after a spike |
| **OS webview, Windows** | `wry` + WebView2 | Windows only | ~120–250 MB | 0 if Evergreen runtime present, else ~150 MB fixed | 1–2 weeks + packaging | Viable after a spike |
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

CEF is the only option that gives a consistent engine everywhere and offscreen rendering
that composes naturally with a CPU buffer. It is also the option that turns a 161 MB
terminal into a 400 MB application and a small download into a 300 MB one. That is a
different product.

## 4. Memory: what to expect

The numbers in the table are order-of-magnitude estimates from the platform process
models, not measurements on this code base. The spike in §6 measures the macOS case; the
Windows and Linux columns stay estimates until someone runs the same check there.

- **WKWebView** spawns `WebContent`, `Networking` and `GPU` XPC services per app. A blank
  page is cheap (tens of MB); a content-heavy page is not. On the development machine, one
  `WebContent` process measured 259 MB RSS while idle ones sat at 27–46 MB.
- **WebView2** runs the same multi-process shape through Edge. Expect a browser, a GPU, a
  renderer and utility processes.
- **WebKitGTK** adds the GTK main loop and its own web process.
- **CEF** adds Chromium's browser, renderer, GPU and utility processes plus a large
  on-disk framework.
- **Headless Chrome** costs the same as a hidden browser while it runs, but nothing when
  it is not. It is the right cost shape for an agent that uses the web occasionally.

The memory lands in helper processes, not in `berth-gui`'s own RSS. Activity Monitor and
`ps` will show the app as small and the browser helpers as separate processes, so any
budget in this project must count the process group, not the binary.

One embedded browser tab would plausibly cost more than the entire current eight-pane
window. That does not make it wrong; it makes it a per-tab opt-in, not a default, and it
argues against shipping it in the base archive.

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
  which also allows `mailto:` and local paths for the OS handler.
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

## 6. Spike before any implementation

Two days on macOS, plus one day on Windows or a VM. Build a throwaway binary in the
existing workspace behind a non-default Cargo feature; do not merge the webview into
`main` yet.

Measure and report:

1. `wry 0.57.4` on `winit 0.30`: child webview creation, bounds, resize, display scale
   change, window move, and tear-down on close.
2. Incremental RSS for: no webview, one blank page, one heavy page (20k DOM nodes and a
   loop), two tabs. Report app process and each web process separately. Compare against
   the 161 MB/8-pane baseline.
3. Input: clicking into the page, keyboard focus, Cmd/Ctrl chords, returning focus to the
   terminal, IME in a form field.
4. Overlay behaviour: does hiding the webview while the palette opens flicker? Is the tab
   strip still clickable?
5. Binary/archive size delta, and whether the Windows runtime is present on a clean image.
6. Crash/cleanup: kill the web process, close the surface, quit the app. No orphan
   processes.
7. `--smoke-png`: confirm the placeholder is captured and the hole is understood.

**Go/no-go:** embed only if the incremental idle cost for one tab is under ~120 MB, the
archive grows by less than ~30 MB, input focus is clean, and the overlay workaround is
invisible. Otherwise stop at external plus the agent backend.

## 7. Recommended order of work

| Phase | Work | Effort | Ships? |
| --- | --- | --- | --- |
| **P0** | `browser.open` protocol method, `berth open <url>`, palette action, optional Chromium `--app=` mode. Reuse `links::open`. | 1 day | yes, all platforms |
| **P1** | The spike in §6. No user-visible change. | 2–3 days | no |
| **P2** | `SurfaceKind::Browser` + URL + protocol + CLI + placeholder pane with the external backend. This is useful on its own and is the fallback for Linux. | 3–5 days | yes, all platforms |
| **P3** | Embedded macOS backend behind a feature flag. Toolbar, focus, overlays, persistence, tests. | 1–2 weeks | macOS archives, opt-in |
| **P4** | Embedded Windows backend, runtime detection, packaging. | 1–2 weeks | Windows archives, opt-in |
| **P5** | Agent bridge: `browser.read_text`, `browser.snapshot`, click/type via a JS or CDP bridge. Separate from the pane. | 1–2 weeks | optional |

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

## 9. Decisions needed

1. Which use case is the target: B (page beside the terminal), C (agent web access), or D
   (cmux-style parity)? The plan above optimises for A + C and treats B as optional.
2. Is a Linux split acceptable? Embedded on macOS and Windows, external on Linux. If not,
   embedded is effectively a CEF project and the cost changes by an order of magnitude.
3. Should the embedded backend be in release archives by default, or opt-in via config and
   a feature flag until it has been used for a few weeks?

Until those are answered, the only safe work is P0 (external open) and the P1 spike. Both
are reversible and neither changes the product's memory or dependency story.
