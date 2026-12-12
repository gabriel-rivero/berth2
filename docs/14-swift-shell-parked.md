# The Swift/AppKit shell — parked

Decision 2026-12-12, at 0.30.0. Companion to [04-roadmap.md](04-roadmap.md), which now
carries "The Swift/AppKit shell — parked" and the matching coverage-ledger row.

## The fact this starts from

The AppKit shell passed its proof of concept. It is the tree where Ghostty's emulation,
rendering and input were proven against real use, where the workspace shape and the typed
agent layer were first wired end to end, and it is still the only macOS build with
Ghostty-grade VT. Nothing here says it failed. It says it succeeded and then stopped being
where the project's future spends its hours.

Two shells divide every feature, every bug and every release note. The competitor used as
the comparison (Warp, 84 crates, ~1.9 M lines of Rust, one UI framework across three
platforms, `wgpu` in the app and in `crates/warpui`) avoided that division entirely — its
cost is a large custom UI framework, not two products wearing one name.

## The three options, priced

| option | what it buys | what it costs | verdict |
| --- | --- | --- | --- |
| **Keep growing it** | macOS users keep the best VT in the repo | Every feature lands twice; parity drift is permanent; the portable window never becomes the default | rejected |
| **Document as inactive, keep fixing** | The reference renderer stays buildable and honest; the macOS story does not regress; cheap | The tree still carries the Swift code and its docs | **chosen** |
| **Delete now** | Half the surface area, one build path, no drift | Loses Ghostty-grade VT on macOS on day one; loses the comparison that keeps the portable window honest | deferred, behind a gate |

**Archive-only** (a `swift-shell-final` tag with the code removed and a note) is not a
fourth option in practice: the code is already in git history, so a tag plus this document
is exactly what "document as inactive" means. Removing the directory buys nothing until
the portable window is the macOS default — and at that point it is the gate below, not a
cleanup.

## What "maintenance" means, concretely

Allowed:
- build fixes (toolchain, Xcode, Ghostty upgrade churn),
- security fixes,
- fixes for data loss, crashes, or a broken release already on the channel,
- the small parity items already scheduled for 1.0 that only exist in AppKit
  ([09-known-gaps.md](09-known-gaps.md)).

Not allowed:
- new features,
- new config keys that only AppKit reads,
- porting a portable-window feature *up* into AppKit "for symmetry",
- protocol changes that are not already in `berth-server`.

The shell is done when the 1.0 macOS list in [04-roadmap.md](04-roadmap.md) closes: search,
tab rename/reorder/overflow, group UI, geometric focus, terminal accessibility, and its
socket moved onto `berth-server` so peer-uid and the token file apply there too.

## The gate before deleting it

Delete the Swift shell only when **all** hold:

1. `berth-gui` is the default macOS app (Apple Silicon, macOS 14+), not an archive.
2. The portable window passes the AppKit-only list in [09-known-gaps.md](09-known-gaps.md):
   search, rename/reorder/overflow, groups, geometric focus, accessibility.
3. Two weeks of daily use on the portable window with no regression in the three defects
   that already hurt once (split-resize loop, detection deadlock, 1x display scale).
4. The parked shell has needed **no more than one fix a month** for a quarter — see the new
   kill criterion in the roadmap.
5. A tag (`swift-shell-final`) and a paragraph in `docs/README` explain where the code went
   and why, so a reader who arrives from an old release note is not left guessing.

When the gate opens, deleting is a one-commit change: remove `app/`, drop it from the
workspace and CI, and keep the tag. Until then, deleting is subtraction for its own sake.

## What a reader loses if the shell is deleted

- The only in-tree implementation of the protocol against a *foreign* renderer (Ghostty
  drives emulation, rendering and input). Every portability assumption in
  [03-protocol.md](03-protocol.md) was first tested there.
- A second consumer of the socket in a different language (Swift), which is the cheapest
  proof that the protocol is not accidentally Rust-shaped.
- The comparison that catches portable-window regressions: the same workload on the same
  machine, two renderers.

The first is worth keeping even parked. That is the whole argument for this document.
