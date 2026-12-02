# wry browser spike

Throwaway crate that answers one question: does `wry` render a real page inside a `winit`
window cheaply enough to be worth integrating? It is not a workspace member and it is not
part of Berth. The findings live in [../../docs/13-browser-surfaces.md](../../docs/13-browser-surfaces.md).

## Run

```sh
cd spike/wry-browser
cargo build --release
./target/release/wry-browser-spike blank   # empty page
./target/release/wry-browser-spike url     # https://example.com
./target/release/wry-browser-spike page    # 20k DOM nodes plus a CPU loop
./target/release/wry-browser-spike two     # two heavy pages side by side
./target/release/wry-browser-spike close   # load, drop the view, report after teardown
./target/release/wry-browser-spike none    # window only, the baseline
```

Each run prints app RSS before and after, the WebKit helper processes it spawned, and
their combined RSS. It exits after 12 s by default; `SPIKE_SECONDS=60` keeps it alive
longer and prints a sample every 5 s. `close` drops the view at 10 s and reports at 22 s.

## Result (macOS 27.2, Apple silicon, wry 0.57.4, winit 0.30.13)

| Mode | App delta | New helpers | Total |
| --- | --- | --- | --- |
| none | +13 MB | 0 | +13 MB |
| blank | +21 MB | 54 MB | +75 MB |
| url | +28 MB | 76 MB | +104 MB |
| page | +26 MB | 154 MB | +180 MB |
| two | +27 MB | 290 MB | +317 MB |
| close | +21 MB | 27 MB | +48 MB |

`WebContent` is the tab cost: 27 MB blank, 123 MB for the heavy page, stable from 5 s to
60 s. `GPU` (~24 MB) and `Networking` (7–27 MB) are per app. Closing a tab returns
everything except one ~24–27 MB `GPU` helper.

Shutdown order matters: drop the webview before the process exits. Exiting with a live view
left a `WebContent` orphan that persisted for minutes at 375–414 MB.

## Why 0.57

`wry 0.58` requires Rust 1.92; the workspace declares `rust-version = 1.89`. Do not bump
this pin without bumping the floor.
