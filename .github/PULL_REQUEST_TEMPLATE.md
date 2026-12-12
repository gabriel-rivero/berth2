## What this changes

<!-- One paragraph. If it fixes a bug, say what the wrong behaviour was. If it adds a feature,
     name the roadmap row that owns it (docs/04-roadmap.md) — an unowned feature is a review
     problem, not a feature. -->

## Evidence

<!-- The command you ran, the number you measured, or the test you added. Screenshots for
     anything visual, with the platform named. -->

```
```

## What I did not test

<!-- Windows? The Wayland path? A Retina display? Say it here rather than letting a reviewer
     find it. "Not tested on Windows" is a fine answer; silence is not. -->

## Checklist

- [ ] `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` and
      `cargo test --workspace` pass in `core/`.
- [ ] `make schema` produces no diff in `docs/schema/`, and the bindings are regenerated if the
      protocol changed.
- [ ] The document the change invalidates is updated: `09-known-gaps.md`, `config.md`,
      `03-protocol.md`, or the roadmap row.
- [ ] No new dependency without a license that `deny.toml` allows; `make notices` was run if
      the lockfile changed.
- [ ] The AppKit shell still builds, or the change is explicitly portable-only (it is in
      maintenance: fixes and build health, no new features).
