#!/usr/bin/env bash
# Local stand-in for the CI `core` job: fmt, clippy, tests, and a Windows
# cross-check. The cross-check compiles `cfg(windows)` code; it cannot run the
# Windows test binaries.
#
# Usage: scripts/preflight.sh [--strict]
#   --strict  fail when the Windows cross-check cannot run, instead of warning
set -uo pipefail

cd "$(dirname "$0")/.." || exit 1

STRICT=0
for arg in "$@"; do
  case "$arg" in
    --strict) STRICT=1 ;;
    -h|--help)
      sed -n '2,8s/^# \{0,1\}//p' "$0"
      exit 0
      ;;
    *)
      echo "preflight: unknown option: $arg" >&2
      exit 2
      ;;
  esac
done

WIN_TARGET="x86_64-pc-windows-msvc"
FAILED=()
SKIPPED=()

# A Berth pane exports these and `data_dir()` honors them, which changes what
# the tests see. CI runs them unset.
BERTH_ENV=(BERTH_DATA_DIR BERTH_SOCKET_PATH BERTH_TOKEN BERTH_TOKEN_FILE
  BERTH_PROTOCOL BERTH_SURFACE_ID BERTH_WORKSPACE_ID BERTH_AGENT_ID)

clean_env() {
  local args=() key
  for key in "${BERTH_ENV[@]}"; do args+=(-u "$key"); done
  env "${args[@]}" "$@"
}

run_step() {
  local name="$1"
  shift
  echo "==> $name"
  if "$@"; then
    echo "ok: $name"
  else
    echo "FAILED: $name" >&2
    FAILED+=("$name")
  fi
}

skip() {
  echo "skipped: $1 ($2)" >&2
  SKIPPED+=("$1")
}

# --- format, lint and the suite on this host -----------------------------
run_step "fmt" bash -c 'cd core && cargo fmt --all --check'
run_step "clippy" bash -c 'cd core && cargo clippy --workspace --all-targets -- -D warnings'
run_step "test" clean_env bash -c 'cd core && cargo test --workspace'
run_step "notices" python3 scripts/notices.py --check
run_step "cli docs" python3 scripts/cli_docs.py --check

# --- compile the Windows side --------------------------------------------
# Returns 3 when the check cannot run (no target, no cargo-xwin); any other
# nonzero means the cross-check ran and the workspace does not compile there.
windows_check() {
  if ! rustup target list --installed 2>/dev/null | grep -qx "$WIN_TARGET"; then
    echo "the $WIN_TARGET target is not installed:" >&2
    echo "  rustup target add $WIN_TARGET" >&2
    return 3
  fi
  if ! command -v cargo-xwin >/dev/null 2>&1; then
    echo "cargo-xwin not found: cargo install cargo-xwin" >&2
    return 3
  fi
  (cd core && cargo xwin check --target "$WIN_TARGET" --workspace --all-targets)
}

echo "==> windows check ($WIN_TARGET)"
windows_check
status=$?
if [ "$status" -eq 0 ]; then
  echo "ok: windows check"
elif [ "$status" -eq 3 ] && [ "$STRICT" -eq 0 ]; then
  skip "windows check" "target or cargo-xwin missing"
elif [ "$status" -eq 3 ]; then
  FAILED+=("windows check (cannot run)")
else
  echo "FAILED: windows check" >&2
  FAILED+=("windows check")
fi

# --- the macOS app, when this machine can build it -----------------------
if [ "$(uname -s)" = "Darwin" ] && [ -d vendor/ghostty/macos/GhosttyKit.xcframework ] \
  && command -v swift >/dev/null 2>&1; then
  run_step "swift test" swift test --package-path app
else
  skip "swift test" "no macOS app toolchain or engine on this host"
fi

# --- verdict --------------------------------------------------------------
echo
if [ "${#FAILED[@]}" -gt 0 ]; then
  echo "preflight: ${#FAILED[@]} step(s) failed:" >&2
  printf '  - %s\n' "${FAILED[@]}" >&2
  exit 1
fi
if [ "${#SKIPPED[@]}" -gt 0 ]; then
  echo "preflight: passed, with gaps CI still covers:" >&2
  printf '  - %s\n' "${SKIPPED[@]}" >&2
  exit 0
fi
echo "preflight: clean"
