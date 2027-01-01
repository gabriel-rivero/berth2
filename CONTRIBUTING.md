# Contributing to Berth

Berth is MIT-licensed and contributions are welcome. This file is the shortest path from a
clone to a green build, followed by the conventions that keep the tree reviewable.

## Before you start

- Read [docs/01-vision.md](docs/01-vision.md) for what the project is *not* trying to be, and
  [docs/09-known-gaps.md](docs/09-known-gaps.md) for what is deliberately missing.
- Read [docs/04-roadmap.md](docs/04-roadmap.md) before proposing a feature: if the work is
  listed as deferred, the reason is written down and a PR that ignores it will be closed with
  a link to that row.
- For anything larger than a bug fix, open an issue first. The roadmap is one developer's
  evenings, and an unrequested refactor costs a week of review.

## Building and testing

The Rust half builds on Linux, macOS and Windows with no GPU. The AppKit shell needs macOS.

```sh
make test-core     # rust core + transport + server, any platform
make cli           # the `berth` binary
make gui           # the portable window (winit + softbuffer + cosmic-text)
make bootstrap     # macOS + Xcode only: build the pinned GhosttyKit
make app           # macOS: bundle and launch the AppKit shell
```

Two rules that are easy to miss:

- **Do not install Rust crates into a shared toolchain.** The workspace pins its own versions;
  a stray `cargo install` that upgrades `av`, `numpy`-style transitive pins, or the MSRV breaks
  `cargo test --workspace` in ways that look like your bug.
- **`core/` and `app/` are different toolchains.** `cargo` never builds the AppKit shell, and
  `swift build --package-path app` needs the Rust static library first (`make core-lib`).

## What CI runs

`.github/workflows/ci.yml` is the definition of "green". It runs, per platform:

| Job | Checks |
| --- | --- |
| `core` | `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test --workspace` |
| `core` (Linux) | one rendered frame under Xvfb and one under headless Weston, kept as artifacts |
| `core` (Linux) | generated Swift bindings and `docs/schema/berth.schema.json` match the Rust source |
| `license` | `cargo-deny`: no GPL/AGPL-only dependency, every crate declares a license |
| `portable` | release build of `berth-gui` + `berth-cli`, packaged per platform |
| `app` | Ghostty engine, Swift build and test, bundle self-containment, plist metadata |

Run the same checks locally before pushing:

```sh
cd core && cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
make schema && git diff --exit-code docs/schema
cargo deny --manifest-path core/Cargo.toml check
```

## Commits and pull requests

- **Conventional commits**: `feat(scope): …`, `fix(scope): …`, `docs: …`, `test: …`,
  `chore: …`, `release: …`. The changelog is generated from them, so a commit that says
  "misc" produces a changelog line that says "misc".
- **One concern per commit.** A formatting sweep inside a behaviour change makes the diff
  unreviewable.
- **State the evidence.** "Fixes the flicker" is not a commit message; "fixes the pane flicker
  by publishing the frame after the PTY read, measured with `scripts/perf-trace.sh`" is.
- **Say what you did not test.** If Windows was untested, put it in the PR description. A
  reviewer who discovers it later trusts the next PR less.
- Update the document that the change invalidates: `09-known-gaps.md` when a gap closes,
  `config.md` when a key is added, `CHANGELOG.md` is generated and not hand-edited.

## License of contributions

Berth is MIT. By opening a pull request you agree that your contribution is licensed under the
same MIT terms (inbound = outbound); no CLA and no DCO sign-off is required. If your employer
holds rights to your work, get their permission before contributing.

If you add a dependency, check `deny.toml`: MIT, Apache-2.0, BSD, ISC, Zlib, MPL-2.0 and
Unicode-3.0 are allowed; a GPL/AGPL-only crate is not. Run `make notices` so
`THIRD-PARTY-NOTICES.md` stays current.

### SPDX headers

Source files in this repository do not carry per-file SPDX license identifiers. The root
`LICENSE` (MIT) covers all project source unless a file says otherwise. Vendored or
third-party code keeps its upstream license files and any existing SPDX headers; new
third-party files go under `LICENSES/` (or their own subdirectory) and are recorded in
`THIRD-PARTY-NOTICES.md` by `make notices`/`scripts/notices.py`. Do not strip an
upstream SPDX header to make a file look first-party. The trademark note is in
[TRADEMARK.md](TRADEMARK.md).

## Asking questions

Open an issue with the `question` label. Security problems go to
[SECURITY.md](SECURITY.md), not to the issue tracker.
