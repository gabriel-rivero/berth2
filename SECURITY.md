# Security policy

Berth is a local terminal emulator. It has no account, no cloud service and no telemetry, so
most of the usual SaaS attack surface does not exist. What does exist is a privileged local
process that spawns shells, and a Unix socket (or Windows named pipe) that other local
programs can talk to.

## Supported versions

Only the latest release is supported. Berth is pre-1.0 and ships fixes as patch releases; the
project does not backport to older minors.

| Version | Supported |
| --- | --- |
| latest release | yes |
| anything older | no, upgrade first |

## Reporting a vulnerability

Use **GitHub's private vulnerability reporting**: on the repository, *Security → Advisories →
Report a vulnerability*. That opens a draft advisory only the maintainer can see.

Please do not open a public issue, and do not send a pull request that describes the exploit
before the advisory is published.

Include, as far as you can:

- the version (`berth --version`) and platform, including whether it is the AppKit shell or the
  portable window;
- the smallest reproduction you have, ideally a shell command or a few lines of a script;
- whether the attacker needs to be the same user, a different local user, or remote;
- what you think the impact is: code execution as the user, escaping the sandbox of a pane,
  reading another user's session, denial of service, or information disclosure.

Expect an acknowledgement within a week and a fix or a written decision within thirty days.
Credit is given in the advisory and the changelog unless you ask otherwise.

## The attack surface, in the order it matters

1. **The local control socket.** `berth-server` accepts an authenticated connection over a Unix
   domain socket (or a named pipe on Windows) and can create panes, type into them and close
   them. Authentication is a token file readable only by the owner (`0600`) plus a same-uid socket
   (`0600`); on Windows the pipe name is per user. A peer-SID check is roadmap work for 1.0
   (`docs/04-roadmap.md`), so on Windows the token is the gate today. A bug here is
   "another local user can type into my shell", which is the most serious class in this
   project. Report anything that lets a *different* uid reach a method, or that writes the
   token somewhere world-readable.
2. **The token and the socket path.** The token lives next to the socket in the per-user
   runtime directory. Anything that causes it to be created with a wider mode, logged, or
   copied into a session snapshot is a vulnerability.
3. **The terminal parser.** Berth parses untrusted bytes by definition. A panic in the parser
   is a denial of service; memory unsafety there is worse. Both the `vt100` path and the
   Alacritty path are in scope, as is the graphics side-channel scanner (iTerm2, kitty APC,
   sixel) and the image decoder.
4. **Agent integration.** `OSC 7501` lets a program in a pane announce itself as an agent, and
   `berth report`/`berth send` type into a pane. A sequence that makes one pane's output write
   into another pane, or that escapes quoting when a file drop is pasted, is in scope.
5. **The bundled engine.** Ghostty is vendored and built at a pinned commit. A Ghostty-level
   vulnerability that reaches Berth is reported here and reported upstream; the fix path is a
   pin bump.
6. **The updater and distribution.** The macOS release app embeds Sparkle and checks the signed
   `appcast.xml`; the EdDSA public key is pinned in Info.plist. Branch builds and the portable
   archives carry no updater, and the Windows installer is still unsigned. A supply-chain issue
   in the build or packaging scripts is in scope.

## Out of scope

- Anything that requires an attacker who is already running code as the same user with the
  ability to read the token file. At that point the shell is already theirs.
- Missing security features that are documented as deferred, such as a sandbox per pane.
- Reports produced only by a scanner with no reproduction.
- Social engineering of the maintainer.

## What the project does not do

- No analytics and no crash reporting upload. Release macOS builds check for updates through
  Sparkle; nothing else makes a network call on startup, and `berth` works offline.
- No shell integration that runs without being installed explicitly (`berth hooks install`).
- No reading of files outside the paths documented in `docs/config.md` and the session store.
