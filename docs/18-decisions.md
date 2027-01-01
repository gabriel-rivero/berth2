# Decision records

Berth keeps its architecture decisions as prose sections in the documents below
rather than as separate numbered files. Each row is a decision that is settled, the
place that records it, and the short form for linking from a review or an issue.

| Decision | Where it is recorded |
| --- | --- |
| One Rust core owns state; every shell is a client of the same protocol | [02-architecture.md](02-architecture.md) |
| The portable window is winit + softbuffer + cosmic-text, with no GPU backend in 1.0 | [02-architecture.md](02-architecture.md), [08-minimal-window.md](08-minimal-window.md), [10-graphics.md](10-graphics.md) |
| A detached `berthd` owns PTYs across window restarts and updates | [07-headless-shell.md](07-headless-shell.md), [16-durability.md](16-durability.md) |
| Session history stores snapshots, not replayable structural events | [03-protocol.md](03-protocol.md) |
| The socket protocol is frozen at v1; breaking changes bump the major version; negotiation never downgrades | [03-protocol.md](03-protocol.md) |
| Local IPC is a Unix socket or per-user Windows named pipe, with an ownership lock, peer-user check, per-client identity, audit trail, rate limit and connection cap | [03-protocol.md](03-protocol.md), [04-roadmap.md](04-roadmap.md) |
| Notifications are delivered per platform with a click route back to the workspace/pane/surface | [09-known-gaps.md](09-known-gaps.md) |
| The AppKit shell is parked in maintenance; `berth-gui` is the shipped macOS app (notarized, Sparkle, Homebrew) | [14-swift-shell-parked.md](14-swift-shell-parked.md), [04-roadmap.md](04-roadmap.md) |
| Windows 11 default-terminal handoff and elevated panes stay after 1.0 | [12-windows-default-terminal.md](12-windows-default-terminal.md), [04-roadmap.md](04-roadmap.md) |
| Distribution artifacts carry `LICENSE`, `THIRD-PARTY-NOTICES.md` and `LICENSES/`; Rust dependencies stay within the `deny.toml` allow list | [CONTRIBUTING.md](../CONTRIBUTING.md), [README.md](../README.md) |
| `config.json` keeps unknown keys and old 0.x files; session snapshots migrate in `berth-core` | [config.md](config.md) |

When a decision changes, update the document that records it and this row in the
same change; a new decision gets a row before it spreads into code.
