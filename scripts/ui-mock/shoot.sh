#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Screenshot the app's main screens (production frontend build, mocked IPC) at
# the app's 1200x800 window and at its 800x600 minimum, light and dark.
#
#   scripts/ui-mock/shoot.sh <out-dir>     # needs playwright-cli + python3
#
# Use it for before/after visual checks: launching the real debug app on a dev
# Mac that already has Kerveros keychain items blocks on a keychain prompt (see
# CLAUDE.md), so this is the reliable way to see every screen.
set -euo pipefail
OUT_ARG="${1:?usage: shoot.sh <out-dir>}"
mkdir -p "$OUT_ARG"
OUT="$(cd "$OUT_ARG" && pwd)"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$HERE/../.."

npm run build >/dev/null
npx vite preview --port 4173 --strictPort --host 127.0.0.1 >/dev/null 2>&1 &
PREVIEW=$!
SCRIPT="$(mktemp -t kerveros-shoot.XXXXXX)"
trap 'kill $PREVIEW 2>/dev/null || true; rm -f "$SCRIPT"; playwright-cli -s=kerveros-ui close >/dev/null 2>&1 || true' EXIT
for _ in $(seq 1 50); do curl -sf -o /dev/null http://127.0.0.1:4173/ && break; sleep 0.2; done

python3 - "$HERE" "$OUT" "$SCRIPT" <<'PY'
import json, sys
here, out, script = sys.argv[1:4]
mock = open(f"{here}/mock-ipc.js").read()
tmpl = open(f"{here}/shoot.tmpl.js").read()
open(script, "w").write(tmpl.replace("__MOCK__", json.dumps(mock)).replace("__OUT__", out))
PY

playwright-cli -s=kerveros-ui open about:blank >/dev/null
playwright-cli -s=kerveros-ui --raw run-code --filename="$SCRIPT"
echo "screenshots in $OUT"
