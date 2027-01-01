# Release process

This is the runbook for cutting a Berth release. The version bump, checks and tag
are automated by `scripts/release.sh`; the signing secrets and post-release steps
are manual.

## Before the tag

1. Start from a clean tree on `main` (or the release branch) and run
   `./scripts/preflight.sh`. It runs formatting, clippy, the workspace tests and the
   notices check; on this host it skips the Windows cross-check and Swift tests when
   those toolchains are unavailable.
2. Write the release notes under `## Unreleased` in `CHANGELOG.md`; the script
   refuses to tag an empty section. The commit history is not the changelog:
   describe what a user sees.
3. Bump and tag with `scripts/release.sh X.Y.Z --no-push` (use `--no-build` on a
   host without the local toolchain). The script:
   - bumps `core/Cargo.toml` and every internal path dependency's explicit version;
     `cargo package` uses those pins, so a missed bump breaks publishing;
   - updates `packaging/arch/PKGBUILD` and `PKGBUILD-bin` `pkgver`;
   - dates the changelog section, updates `Cargo.lock`, regenerates
     `docs/schema/berth.schema.json` and `THIRD-PARTY-NOTICES.md`/`LICENSES/`;
   - runs `cargo fmt --check`, the workspace tests and clippy;
   - commits `release: X.Y.Z` and creates the annotated tag `vX.Y.Z`.
4. Inspect the commit, then push `vX.Y.Z` (and `main` if you are on it):
   `git push origin vX.Y.Z` and, when ready, `git push origin main`. The tag push
   starts the release workflow; a branch push alone only runs the normal CI.

## Repository secrets for a full release

The release workflow builds every platform and publishes assets; these secrets
unlock the signed macOS path and Sparkle feed. When a secret is absent the job
warns and still publishes the unsigned/ad-hoc artifacts rather than failing.

| Secret | Used by | Effect |
| --- | --- | --- |
| `DEVELOPER_ID` | macOS package job | Signs `BerthGui.app` and nested binaries with hardened runtime |
| `NOTARY_PROFILE` (or `NOTARY_APPLE_ID`, `NOTARY_TEAM_ID`, `NOTARY_PASSWORD`) | macOS package job | `notarytool` submits and staples the zip |
| `SPARKLE_PUBLIC_KEY` | macOS package job | Embeds Sparkle and pins `SUPublicEDKey` in Info.plist |
| `SPARKLE_PRIVATE_KEY` | macOS package job (`appcast` step) | Signs the release zip's EdDSA signature into `appcast.xml` |

The Windows MSI is not Authenticode-signed; SmartScreen warns on first run. The
portable Linux archives and AppImage carry no updater.

## What the tag publishes

The release job downloads the per-platform artifacts and attaches them with the
release notes and `SHA256SUMS`:

- macOS: `berth-gui-<version>-macos-aarch64.app.zip`, notarized when the secrets
  are set, plus `appcast.xml` when Sparkle signing is configured;
- Linux: `berth-gui-<version>-linux-x86_64.tar.gz` and `-aarch64.tar.gz`,
  `berth-gui-<version>-linux-<arch>.AppImage`, `.deb` (`amd64`/`arm64`) and RPM
  (`x86_64`/`aarch64`);
- Windows: `berth-gui-<version>-windows-x86_64.zip` and
  `berth-<version>-windows-x86_64.msi`;
- Android: `berth-gui-<version>-android-arm64.apk` (debug-signed sideload).

Every archive and installer carries `LICENSE`, `THIRD-PARTY-NOTICES.md` and
`LICENSES/`. Before trusting a release, check that the assets listed above are
present and that `SHA256SUMS` matches the files you download.

## After the release

Run these against the published tag; each needs the release assets to exist:

```sh
packaging/arch/update-checksums.sh X.Y.Z   # both toplevel PKGBUILDs, then commit
scripts/update-homebrew.sh X.Y.Z           # packaging/homebrew/berth.rb
scripts/update-winget.sh X.Y.Z             # packaging/winget/GabrielRivero.Berth.yaml
```

Commit the updated packaging files with `release: update packaging for X.Y.Z`.
For AUR, copy `packaging/arch/PKGBUILD` and `PKGBUILD-bin` into the `berth` and
`berth-bin` AUR repositories, generate `.SRCINFO` with
`makepkg --printsrcinfo > .SRCINFO` in each, and push; this is manual because it
updates an external account. Update the release notes or announce the version
after the signed/notarized assets and package metadata agree.

## Local artifact builds

`scripts/release.sh` can also build for the current host (`--build-only` or a full
run). On macOS that builds both `Berth.app` (parked AppKit shell) and
`BerthGui.app` (shipped portable app) into `~/Downloads`; notarize separately with
`scripts/notarize-gui.sh`. On Linux it builds the tarball, `.deb` and, when
`mksquashfs` is present, the AppImage. On Windows it builds the ZIP and the MSI
when WiX 3.14 is installed. CI remains the source of truth for cross-platform
artifacts.
