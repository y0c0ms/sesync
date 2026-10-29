#!/usr/bin/env bash
# Agent Hub Android E2E: builds the E2E APKs, boots the agenthub-e2e emulator, starts the fixture backend, runs the
# Detox specs in mobile/e2e, and stops what it started, by PID, on every exit path.
#
#   fork/e2e/run.sh build              AGENTHUB_E2E=1, x86_64, FORK_REF (fork/android/build.sh build)
#   fork/e2e/run.sh emulator up|down   boot / stop the agenthub-e2e emulator (PID in $E2E_STATE_DIR/emulator.pid)
#   fork/e2e/run.sh backend up|down    fixture backend: delegates to fork/e2e/backend.sh (owned by BridgeP2)
#   fork/e2e/run.sh test [spec...]    detox test -c android.emu.release on the FORK_REF snapshot (all specs, or the given ones)
#   fork/e2e/run.sh all                build, emulator up, backend up, test; the down steps always run
#
# backend.sh contract: `up <stateDir>` writes <stateDir>/env (shell-sourceable; PAIR_URL, BRIDGE_PORT, PIDs) and
# `down <stateDir>` stops it. run.sh exports E2E_SEED_TEXT to `up`; the fixture pane must print that text.
#
# Environment:
#   FORK_REF                 commit to build and test (default: phase2)
#   AGENTHUB_ANDROID_CACHE   cache root shared with fork/android/build.sh (default: ~/.cache/agenthub-android)
#   E2E_STATE_DIR            emulator pid, backend env and pids, logs (default: $CACHE/e2e)
#   E2E_SHOT_DIR             screenshots (default: ~/projects/agent-hub-notes/e2e-phase2)
#   E2E_SEED_TEXT            text the fixture pane prints; the terminal spec OCRs it (default: agenthub seed pane output)
#   ANDROID_HOME             Android SDK (default: ~/Android/Sdk)
set -euo pipefail

SELF="$(readlink -f "${BASH_SOURCE[0]}")"
HERE="$(dirname "$SELF")"
REPO="$(git -C "$HERE" rev-parse --show-toplevel)"

FORK_REF="${FORK_REF:-phase2}"
AVD=agenthub-e2e
ARCH=x86_64
CACHE="${AGENTHUB_ANDROID_CACHE:-$HOME/.cache/agenthub-android}"
STATE="${E2E_STATE_DIR:-$CACHE/e2e}"
SHOT_DIR="${E2E_SHOT_DIR:-$HOME/projects/agent-hub-notes/e2e-phase2}"
SEED_TEXT="${E2E_SEED_TEXT:-agenthub seed pane output}"
SDK="${ANDROID_HOME:-$HOME/Android/Sdk}"
EMULATOR="$SDK/emulator/emulator"
APK_DIR="$CACHE/dist/android-$ARCH/e2e"

# Set only when this invocation started the process, so teardown never stops something it did not start.
EMULATOR_STARTED=0
BACKEND_STARTED=0

log() { printf '[e2e] %s\n' "$*" >&2; }
die() { printf '[e2e] ERROR: %s\n' "$*" >&2; exit 1; }

usage() {
  sed -n '2,15p' "$SELF" >&2
  exit 2
}

require_tools() {
  local tool
  for tool in adb tesseract magick setsid pgrep git; do
    command -v "$tool" >/dev/null || die "$tool not found on PATH"
  done
}

# The snapshot fork/android/build.sh exports for FORK_REF: $CACHE/work/<commit sha>.
snapshot_dir() {
  local sha
  sha="$(git -C "$REPO" rev-parse --verify --quiet "${FORK_REF}^{commit}")" \
    || die "FORK_REF=$FORK_REF does not resolve in $REPO"
  echo "$CACHE/work/$sha"
}

# ---- build ----

cmd_build() {
  AGENTHUB_ANDROID_ARCHS="$ARCH" AGENTHUB_E2E=1 FORK_REF="$FORK_REF" "$REPO/fork/android/build.sh" build
}

# ---- emulator ----

emulator_pid() {
  [[ -f "$STATE/emulator.pid" ]] && cat "$STATE/emulator.pid"
  return 0
}

# Waits for sys.boot_completed. Fails fast if the emulator process exits first.
wait_for_boot() {
  local pid="$1" deadline=$((SECONDS + 300))
  until [[ "$(adb shell getprop sys.boot_completed 2>/dev/null | tr -d '\r')" == 1 ]]; do
    kill -0 "$pid" 2>/dev/null || die "emulator exited before boot; see $STATE/emulator.log"
    ((SECONDS < deadline)) || die "emulator did not finish booting within 300s; see $STATE/emulator.log"
    sleep 3
  done
  log "emulator $AVD booted"
}

cmd_emulator_up() {
  [[ -x "$EMULATOR" ]] || die "emulator not found at $EMULATOR (set ANDROID_HOME)"
  local old pid
  old="$(emulator_pid)"
  if [[ -n "$old" ]] && kill -0 "$old" 2>/dev/null; then
    die "emulator already running (pid $old); stop it with: fork/e2e/run.sh emulator down"
  fi
  mkdir -p "$STATE"
  # setsid makes the emulator a session and process-group leader (pgid = pid), so teardown can stop its qemu child.
  setsid "$EMULATOR" -avd "$AVD" -no-window -no-audio -no-boot-anim -gpu host -no-snapshot-save \
    >"$STATE/emulator.log" 2>&1 &
  pid=$!
  echo "$pid" >"$STATE/emulator.pid"
  EMULATOR_STARTED=1
  log "emulator $AVD started (pid $pid, log $STATE/emulator.log)"
  wait_for_boot "$pid"
}

cmd_emulator_down() {
  local pid
  pid="$(emulator_pid)"
  if [[ -z "$pid" ]]; then
    log "no emulator pid recorded in $STATE"
    return 0
  fi
  if kill -0 "$pid" 2>/dev/null; then
    log "stopping emulator (pid $pid and its process group)"
    kill -TERM -- "-$pid" 2>/dev/null || kill -TERM "$pid" 2>/dev/null || true
    local deadline=$((SECONDS + 60))
    while pgrep -g "$pid" >/dev/null 2>&1 && ((SECONDS < deadline)); do
      sleep 1
    done
    if pgrep -g "$pid" >/dev/null 2>&1; then
      log "emulator still running after 60s; killing pid $pid's process group"
      kill -KILL -- "-$pid" 2>/dev/null || kill -KILL "$pid" 2>/dev/null || true
    fi
  fi
  rm -f "$STATE/emulator.pid"
  EMULATOR_STARTED=0
}

# ---- backend (fork/e2e/backend.sh, owned by BridgeP2) ----

backend_script() {
  [[ -x "$HERE/backend.sh" ]] || die "fork/e2e/backend.sh is missing or not executable (owned by BridgeP2)"
  echo "$HERE/backend.sh"
}

cmd_backend_up() {
  local script
  script="$(backend_script)"
  mkdir -p "$STATE"
  BACKEND_STARTED=1
  E2E_SEED_TEXT="$SEED_TEXT" "$script" up "$STATE"
  [[ -f "$STATE/env" ]] || die "backend.sh up did not write $STATE/env"
  log "backend up (env $STATE/env)"
}

cmd_backend_down() {
  "$(backend_script)" down "$STATE"
  BACKEND_STARTED=0
  log "backend down"
}

# ---- test ----

cmd_test() {
  local work mobile
  work="$(snapshot_dir)"
  mobile="$work/mobile"
  [[ -d "$mobile" ]] || die "no snapshot at $mobile; run: fork/e2e/run.sh build"
  [[ -f "$APK_DIR/agenthub-e2e.apk" && -f "$APK_DIR/agenthub-e2e-androidTest.apk" ]] \
    || die "E2E APKs missing in $APK_DIR; run: fork/e2e/run.sh build"
  [[ -f "$STATE/env" ]] || die "no backend env at $STATE/env; run: fork/e2e/run.sh backend up"

  # Shell-sourceable by contract: values are single-quoted by backend.sh.
  set -a
  # shellcheck disable=SC1091
  . "$STATE/env"
  set +a
  [[ -n "${PAIR_URL:-}" ]] || die "PAIR_URL is not set by $STATE/env"

  # Host install into the snapshot. The builder's frozen install reuses the same node_modules.
  if [[ ! -x "$mobile/node_modules/.bin/detox" ]]; then
    log "installing mobile dependencies on the host (frozen lockfile)"
    (cd "$mobile" && npx -y pnpm@12.14.0 install --frozen-lockfile)
  fi

  mkdir -p "$SHOT_DIR" "$STATE/logs"
  export ANDROID_HOME="$SDK" ANDROID_SDK_ROOT="$SDK" PATH="$mobile/node_modules/.bin:$PATH"
  export E2E_STATE_DIR="$STATE" E2E_SHOT_DIR="$SHOT_DIR" E2E_SEED_TEXT="$SEED_TEXT" E2E_APK_DIR="$APK_DIR"
  log "detox test (log $STATE/logs/detox.log)"
  (cd "$mobile" && node_modules/.bin/detox test -c android.emu.release "$@") 2>&1 | tee "$STATE/logs/detox.log"
}

# A failed run's backend logs, copied before `backend down` deletes them (a chat-send timeout on 2026-10-29
# could not be diagnosed afterwards). The last five are kept, under $STATE/failed-<UTC time>.
keep_failure_logs() {
  local dir f
  dir="$STATE/failed-$(date -u +%Y%m%dT%H%M%SZ)"
  mkdir -p "$dir"
  for f in bridge.log herdr.log fake-model.out requests.jsonl whisper.out whisper-requests pair.out logs/detox.log; do
    [[ -e "$STATE/$f" ]] && cp -p "$STATE/$f" "$dir/" 2>/dev/null
  done
  log "failed run: backend logs kept in $dir"
  ls -1d "$STATE"/failed-* 2>/dev/null | sort | head -n -5 | xargs -r rm -rf --
}

# ---- all ----

# Runs on every exit (success, failure, INT, TERM): tears down only what this invocation started.
cleanup() {
  local rc=$?
  trap - EXIT
  if ((BACKEND_STARTED)); then
    ((rc == 0)) || keep_failure_logs
    (cmd_backend_down) || log "backend down failed; check $STATE/env"
  fi
  if ((EMULATOR_STARTED)); then
    (cmd_emulator_down) || log "emulator down failed; pid in $STATE/emulator.pid"
  fi
  # A stale adb fork-server inherits the lock fd and holds ~/.cache/agenthub-android/e2e.lock for later runs.
  adb kill-server >/dev/null 2>&1 || true
  exit "$rc"
}

cmd_all() {
  require_tools
  trap cleanup EXIT
  trap 'exit 130' INT TERM
  cmd_build
  cmd_emulator_up
  cmd_backend_up
  cmd_test
}

main() {
  # Any run leaves no adb server behind (see cleanup); split subcommands only get this adb guard.
  trap 'adb kill-server >/dev/null 2>&1 || true' EXIT
  case "${1:-}" in
    build) cmd_build ;;
    emulator)
      require_tools
      case "${2:-}" in
        up) cmd_emulator_up ;;
        down) cmd_emulator_down ;;
        *) usage ;;
      esac
      ;;
    backend)
      case "${2:-}" in
        up) cmd_backend_up ;;
        down) cmd_backend_down ;;
        *) usage ;;
      esac
      ;;
    test)
      require_tools
      cmd_test "${@:2}"
      ;;
    all) cmd_all ;;
    *) usage ;;
  esac
}

main "$@"
