#!/usr/bin/env bash
# Point git at the tracked .githooks dir, so the pre-push gate runs the same
# checks as CI. Run once per clone.
set -euo pipefail

cd "$(dirname "$0")/.."

git config core.hooksPath .githooks
chmod +x .githooks/*
echo "ok: core.hooksPath = .githooks (pre-push runs scripts/preflight.sh)"
