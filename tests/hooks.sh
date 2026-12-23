#!/bin/sh
# The harness hooks against the built sesync-lock: a conversation another harness holds stops the turn, a free one and
# one the phone bridge claimed for this very prompt do not. The omp extension runs under node when node can load it.
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)
D=$(mktemp -d /tmp/sesync-hooks-XXXX)
trap 'rm -rf "$D"' EXIT
export SESYNC_LOCK_DIR="$D/locks"
SESYNC_LOCK=${SESYNC_LOCK:-$ROOT/sesync-lock/target/release/sesync-lock}
[ -x "$SESYNC_LOCK" ] || (cd "$ROOT/sesync-lock" && cargo build --release --quiet)
export SESYNC_LOCK
CONV=00000000-0000-4000-8000-000000000001
fail() { echo "hooks: $1" >&2; exit 1; }
hold() { rm -rf "$SESYNC_LOCK_DIR"; [ -z "$1" ] || "$SESYNC_LOCK" claim "$CONV" "$1" $$ t > /dev/null; }

claude() { echo '{}' | CLAUDE_CODE_SESSION_ID=$CONV CLAUDE_PID=$$ sh "$ROOT/hooks/claude-hook.sh" submit; }
hold omp;   claude | grep -q '"decision":"block".*omp' || fail "Claude Code sends a prompt while omp writes the conversation"
hold "";    [ -z "$(claude)" ] || fail "Claude Code is blocked on a free conversation"
hold phone; [ -z "$(claude)" ] || fail "Claude Code blocks the prompt the phone bridge typed"

cat > "$D/drive.mjs" <<'JS'
const { default: extension } = await import(process.argv[2]);
const on = {};
extension({ on: (event, handler) => { on[event] = handler; } });
let turn = "runs";
const ctx = {
  sessionManager: { getSessionFile: () => `/s/2026_${process.argv[3]}.jsonl` },
  abort: () => { turn = "stopped"; },
  ui: { notify: (text) => console.log(text) },
};
await on.turn_start({}, ctx);
console.log(turn);
JS
cp "$ROOT/hooks/omp-lock-shim.ts" "$D/shim.mts"
omp() { node "$D/drive.mjs" "$D/shim.mts" "$CONV" 2>/dev/null; }
if node -e 'process.exit(process.features.typescript ? 0 : 1)' 2>/dev/null; then
  hold claude; OUT=$(omp); echo "$OUT" | grep -q '^stopped$' || fail "omp runs a turn while Claude Code writes the conversation"
  echo "$OUT" | grep -q "claude (pid $$)" || fail "omp does not say who holds the conversation"
  hold "";     [ "$(omp)" = runs ] || fail "omp stops a turn on a free conversation"
  hold phone;  [ "$(omp)" = runs ] || fail "omp stops the turn the phone bridge typed"
  echo "== hooks passed"
else
  echo "== hooks passed (omp extension skipped: no node that loads TypeScript)"
fi
