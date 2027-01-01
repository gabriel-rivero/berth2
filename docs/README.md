# Berth documentation

Start here if you are new to the repository. Every document is written for the tree it
describes, so read the date at the top before trusting a version number.

## The contract

| Document | What it answers |
| --- | --- |
| [01-vision.md](01-vision.md) | Who this is for, the principles, the non-goals, what "done" means |
| [03-protocol.md](03-protocol.md) | The socket transport, auth, methods, events, the agent schema and state machine |
| [schema/berth.schema.json](schema/berth.schema.json) | The generated contract. Regenerate with `make schema`; CI fails if it drifts |

## The system

| Document | What it answers |
| --- | --- |
| [02-architecture.md](02-architecture.md) | Process model, layers, Ghostty integration, Rust core, repo layout, budgets |
| [05-build.md](05-build.md) | Toolchains, bootstrap, smoke checklist, known gaps, Ghostty upgrades |
| [config.md](config.md) | Every `config.json` key, font and display scale, socket and env vars, logs |
| [cli.md](cli.md) | `berth` CLI reference: every command, generated usage, examples and environment |
| [10-graphics.md](10-graphics.md) | Terminal graphics: side-channel parser, image store, paint pass |
| [12-windows-default-terminal.md](12-windows-default-terminal.md) | Windows 11 default-terminal handoff: contract and design |
| [07-headless-shell.md](07-headless-shell.md) | The portable PTY host and VT readback |
| [08-minimal-window.md](08-minimal-window.md) | The portable window: text, scrollback, selection, tabs, sidebar |

## State of the project

| Document | What it answers |
| --- | --- |
| [04-roadmap.md](04-roadmap.md) | Milestones with acceptance criteria, kill criteria, what is deferred and why |
| [09-known-gaps.md](09-known-gaps.md) | The honest inventory of what is *not* in the tree |
| [14-swift-shell-parked.md](14-swift-shell-parked.md) | Why the AppKit shell is in maintenance, and the gate before it is deleted |
| [15-install.md](15-install.md) | Installing on Linux: AppImage, Debian, Fedora/RHEL, Arch, dependencies, service entries, uninstall |
| [16-durability.md](16-durability.md) | `berthd` owning the PTYs: the attach wire, adoption, clean shutdown, crash recovery and service entries |
| [17-release.md](17-release.md) | The release runbook: bump, tag, signing secrets, published assets, post-release package updates |
| [18-decisions.md](18-decisions.md) | Index of settled architecture and product decisions and where each is recorded |
| [06-0.9.md](06-0.9.md) | The 0.9 scope and its Instruments trace, kept as a record |

## Teardowns

Read these when you need to know what a competitor actually does, not what its landing page
says. Each one is evidence for an item in [04-roadmap.md](04-roadmap.md).

| Document | What it answers |
| --- | --- |
| [00-cmux-teardown.md](00-cmux-teardown.md) | cmux: features, socket API, integrations, and where it is weak |
| [11-competitive-gaps.md](11-competitive-gaps.md) | The feature matrix against cmux, Ghostty, iTerm2, WezTerm, kitty and Warp |
| [13-herdr-teardown.md](13-herdr-teardown.md) | Herdr: the side-by-side and the behaviours worth taking |

## Contributing and licensing

- [../CONTRIBUTING.md](../CONTRIBUTING.md) — building, testing, what CI runs, commit style.
- [../SECURITY.md](../SECURITY.md) — how to report a vulnerability, and what the local attack
  surface is.
- [../THIRD-PARTY-NOTICES.md](../THIRD-PARTY-NOTICES.md) — every dependency and its license.
  Regenerate with `make notices`.
- [../CHANGELOG.md](../CHANGELOG.md) — release notes for every version. The README no longer
  repeats them.

## Conventions

- GitHub-flavored Markdown, hard-wrapped at ~100 columns, plain declarative prose.
- A numbered prefix (`00`–`18`) means the document is ordered reading; `config.md` and
  `schema/` are references and carry no number.
- When a document states a competitor's behaviour, it names the source and the month. When it
  states our behaviour, it names the file or the command, so a reader can check.
