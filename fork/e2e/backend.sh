#!/bin/sh
# agent-hub end-to-end backend (owned by the bridge: BridgeP2).
#
#   backend.sh up   <stateDir>   start everything; write <stateDir>/env (sh-sourceable)
#   backend.sh down <stateDir>   stop the PIDs in <stateDir>/env and delete the sandboxes
#   backend.sh close-tab <stateDir>   close the herdr tab holding the e2e conversation's pane
#   backend.sh journal <stateDir>     print the sandbox's one omp session file (fails unless exactly one)
#
# `up` starts a sandboxed herdr server, a fake-model, omp with the conversation `e2e-chat` open in a
# live pane (printing $E2E_SEED_TEXT), a fake whisper server, and the phone bridge on loopback. Nothing here reads or
# writes the operator's HOME, herdr server, session stores or credentials; every model call goes to fake-model.
#
# Inputs (environment): E2E_SEED_TEXT (letters and spaces; default 'agenthub seed pane output').
# Needs on PATH: herdr, omp, base64, sed, find, python3. Builds: SESYNC_BIN (default
# $BRIDGE_REPO/sesync/target/debug/sesync), FAKE_MODEL_BIN (default the static fake-model build).
set -eu

BRIDGE_REPO=${BRIDGE_REPO:-$HOME/projects/sesync-wt-phone-bridge}
FAKE_MODEL_REPO=${FAKE_MODEL_REPO:-$HOME/projects/sesync-wt-fake-model}
SESYNC_BIN=${SESYNC_BIN:-$BRIDGE_REPO/sesync/target/debug/sesync}
FAKE_MODEL_BIN=${FAKE_MODEL_BIN:-$FAKE_MODEL_REPO/fake-model/target/x86_64-unknown-linux-musl/release/fake-model}

# The fixed names the Detox specs use. Changing one means changing fork/e2e/ too.
NOTIFY_TEXT=e2e-chat                       # the conversation's title, which is its notification body
REPLY_TEXT='e2e reply ok'                  # what fake-model answers to every ordinary prompt
APPROVAL_PROMPT='e2e approve please'       # arms the approval scenario: a bash call that needs approval
SEED_TEXT=${E2E_SEED_TEXT:-agenthub seed pane output}
NEW_TAB_TEXT='agenthub new tab marker'    # printed by the omp that a new tab starts (see up())
# Wide two-column markdown table with one long second-column cell; the table spec reads TABLE_CELL from the env file.
TABLE_PROMPT='e2e table please'            # arms the table scenario: its reply is the markdown table
TABLE_CELL='Fit mode wraps this long second column onto several lines so every word stays visible on the phone without scrolling'
TABLE_REPLY="| Setting | Description |\n| --- | --- |\n| Column layout | ${TABLE_CELL} |\n| Scrolling | Only code that cannot wrap keeps a horizontal scroll. |"
# Ask prompt arms omp's ask tool with a single-select question; its answer's follow-up is ASK_REPLY.
ASK_PROMPT='e2e ask please'
ASK_REPLY='e2e ask followup'
# Draw prompt: the reply shows two pictures by their absolute host paths, outside the project, as an agent shows
# what it made. Both are one paragraph (`![a](x)\n![b](y)`); the spec finds them by their alt text.
DRAW_PROMPT='e2e draw please'
DRAW_ALTS='e2e drawing one|e2e drawing two'
PIXEL_PNG_B64='iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg=='

die() {
  echo "backend.sh: $*" >&2
  exit 1
}

# The sandbox every herdr, omp and sesync process here runs in: its own HOME, no proxy to anything real.
sandboxed() {
  env -i HOME="$HOME_SB" XDG_CONFIG_HOME="$HOME_SB/.config" XDG_DATA_HOME="$HOME_SB/.local/share" \
    XDG_STATE_HOME="$HOME_SB/.local/state" XDG_CACHE_HOME="$HOME_SB/.cache" PATH="$PATH" SHELL=/bin/sh \
    TERM=xterm-256color HTTP_PROXY=http://127.0.0.1:9 HTTPS_PROXY=http://127.0.0.1:9 \
    NO_PROXY=127.0.0.1,localhost OLLAMA_HOST=http://127.0.0.1:9 "$@"
}

# wait_for <seconds> <what> <command...>: poll every 0.2 s until the command succeeds.
wait_for() {
  limit=$(($1 * 5))
  shift
  what=$1
  shift
  i=0
  while ! "$@" >/dev/null 2>&1; do
    i=$((i + 1))
    [ "$i" -le "$limit" ] || die "timed out waiting for $what"
    sleep 0.2
  done
}

# Write the fake-model scenario: the approval prompt triggers one bash call, a tool result gets a plain
# answer, an image reference and every other prompt get the fixed reply.
write_scenario() {
  cat >"$1" <<EOF
rules:
  - name: approval
    match: '$APPROVAL_PROMPT'
    reply: {tool_call: {name: bash, arguments: {command: "printf approved > e2e-approved.txt"}}}
  - name: ask-single
    match: '$ASK_PROMPT\\s*$'
    reply: {tool_call: {name: ask, arguments: {questions: [{id: color, question: "Which color?", options: [{label: Red, description: warm}, {label: Green}, {label: Blue}], recommended: 1}]}}}
  - name: ask-single-followup
    match: '$ASK_PROMPT\\s*$'
    when: tool_result
    reply: {text: "$ASK_REPLY"}
  - name: after-tool
    when: tool_result
    reply: {text: "finished"}
  - name: image
    match: '\\.png'
    reply: {text: "$REPLY_TEXT"}
  - name: table
    match: '$TABLE_PROMPT\\s*$'
    reply: {text: "$TABLE_REPLY"}
  - name: draw
    match: '$DRAW_PROMPT\\s*$'
    reply: {text: "Here it is:\\n\\n![e2e drawing one](${1%/*}/fixtures/e2e.png)\\n![e2e drawing two](${1%/*}/fixtures/e2e.png)"}
  - name: reply
    reply: {text: "$REPLY_TEXT"}
EOF
}

# omp's models for the sandbox: the fake provider alone, with image input on its model.
write_models() {
  mkdir -p "$HOME_SB/.omp/agent"
  cat >"$HOME_SB/.omp/agent/models.yml" <<EOF
providers:
  fake:
    baseUrl: http://127.0.0.1:$1/v1
    api: openai-completions
    apiKey: fake-key-not-a-secret
    authHeader: true
    discovery:
      type: openai-models-list
      injectV1: false
    modelOverrides:
      fake-32k:
        input: [text, image]
EOF
  # The bridge's resume passes no --model, so omp's default role is the fake model too.
  cat >"$HOME_SB/.omp/agent/config.yml" <<EOF
modelRoles:
  default: fake/fake-32k
EOF
}

# The plan-usage report the bridge reads instead of running omp (SESYNC_USAGE_FIXTURE).
write_usage() {
  cat >"$1" <<'EOF'
{
  "generatedAt": 1790000000000,
  "reports": [
    {
      "provider": "anthropic",
      "fetchedAt": 1790000000000,
      "limits": [
        { "id": "anthropic:5h", "label": "Claude 5 Hour",
          "scope": { "provider": "anthropic", "windowId": "5h", "shared": true },
          "window": { "id": "5h", "label": "5 Hour", "durationMs": 18000000, "resetsAt": 1790003600000 },
          "amount": { "used": 25, "limit": 100, "remaining": 75, "usedFraction": 0.25, "remainingFraction": 0.75, "unit": "percent" },
          "status": "ok" },
        { "id": "anthropic:7d", "label": "Claude 7 Day",
          "scope": { "provider": "anthropic", "windowId": "7d", "shared": true },
          "window": { "id": "7d", "label": "7 Day", "durationMs": 604800000, "resetsAt": 1790500000000 },
          "amount": { "usedFraction": 0.5, "unit": "percent" },
          "status": "ok" }
      ],
      "metadata": { "source": "ratelimit-headers", "accountId": "acct-e2e-1", "email": "e2e@example.com" }
    }
  ]
}
EOF
}

# The first pane of the workspace herdr just created, from `herdr pane list`.
first_pane() {
  sandboxed herdr pane list 2>/dev/null | sed -n 's/.*"pane_id":"\([^"]*\)".*/\1/p' | head -n 1
}

# Whether herdr reports omp in a pane and idle: the TUI is up and ready for input.
omp_idle() {
  sandboxed herdr pane list 2>/dev/null | grep -q '"agent":"omp".*"agent_status":"idle"'
}

# Every process `up` starts is written to <stateDir>/pids the moment it exists, so `down` can stop it even
# when <stateDir>/env was never written (a failed `up`).
record_pid() {
  printf "%s='%s'\n" "$1" "$2" >>"$state/pids"
}

# Stop every PID recorded in <stateDir>/pids or <stateDir>/env, and wait for each to exit.
stop_recorded() {
  pids=$(cat "$1/pids" "$1/env" 2>/dev/null | sed -n "s/^[A-Z_]*_PID='\([0-9][0-9]*\)'\$/\1/p")
  for pid in $pids; do
    kill "$pid" 2>/dev/null || true
  done
  for pid in $pids; do
    i=0
    while kill -0 "$pid" 2>/dev/null && [ "$i" -lt 50 ]; do
      i=$((i + 1))
      sleep 0.1
    done
    kill -9 "$pid" 2>/dev/null || true
  done
}

# A failed `up` stops what it started: nothing is left running behind a backend that never came up.
UP_STATE=""
UP_DONE=0
on_exit() {
  if [ "$UP_DONE" = 0 ] && [ -n "$UP_STATE" ]; then
    down "$UP_STATE" >/dev/null 2>&1 || true
  fi
}
trap on_exit EXIT

# The bridge's whisper server: each request gets the same transcript and adds a line to whisper-requests.
write_whisper() {
  cat >"$1" <<'PY'
import http.server
import json
import os
import sys

STATE = sys.argv[1]
REPLY = json.dumps({"text": " hello from the fake whisper "}).encode()


class Whisper(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        if self.path != "/v1/audio/transcriptions":
            self.send_error(404)
            return
        length = int(self.headers.get("Content-Length", "0"))
        self.rfile.read(length)
        with open(os.path.join(STATE, "whisper-requests"), "a") as log:
            log.write(f"{length}\n")
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(REPLY)))
        self.end_headers()
        self.wfile.write(REPLY)

    def log_message(self, *args):
        pass


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Whisper)
print(f"port={server.server_address[1]}", flush=True)
server.serve_forever()
PY
}

up() {
  state=$1
  mkdir -p "$state"
  state=$(cd "$state" && pwd)
  [ ! -e "$state/env" ] && [ ! -e "$state/pids" ] || die "$state already holds a backend: run 'backend.sh down $state' first"
  UP_STATE=$state
  HOME_SB=$state/home
  mkdir -p "$state/project" "$HOME_SB/.config/herdr" "$state/config" "$state/fixtures"
  [ -x "$SESYNC_BIN" ] || die "no sesync binary at $SESYNC_BIN (set SESYNC_BIN or build the bridge)"
  [ -x "$FAKE_MODEL_BIN" ] || die "no fake-model binary at $FAKE_MODEL_BIN (set FAKE_MODEL_BIN)"

  # omp wrapper, first on PATH for everything this backend runs: on a terminal it prints the new-tab
  # marker, then execs the real omp. The New tab sheet's agent start is what the marker proves.
  REAL_OMP=$(command -v omp) || die "omp is not on PATH"
  mkdir -p "$state/bin"
  cat >"$state/bin/omp" <<EOF
#!/bin/sh
[ -t 1 ] && printf '%s\n' '$NEW_TAB_TEXT' && printf '%s\n' '$NEW_TAB_TEXT' >>'$state/omp-launches'
exec '$REAL_OMP' "\$@"
EOF
  chmod +x "$state/bin/omp"
  PATH="$state/bin:$PATH"

  # fake-model: every model call of every sandboxed agent lands here.
  write_scenario "$state/scenario.yaml"
  "$FAKE_MODEL_BIN" --listen 127.0.0.1:0 --scenario "$state/scenario.yaml" --log "$state/requests.jsonl" \
    >"$state/fake-model.out" 2>&1 </dev/null &
  FAKE_MODEL_PID=$!
  record_pid FAKE_MODEL_PID "$FAKE_MODEL_PID"
  wait_for 15 "fake-model" grep -q 'port=' "$state/fake-model.out"
  fake_port=$(sed -n 's/.*port=\([0-9][0-9]*\).*/\1/p' "$state/fake-model.out" | head -n 1)
  write_models "$fake_port"

  # The bridge's transcription server; its URL goes to the bridge below and its requests to whisper-requests.
  write_whisper "$state/fake-whisper.py"
  python3 "$state/fake-whisper.py" "$state" >"$state/whisper.out" 2>&1 </dev/null &
  WHISPER_PID=$!
  record_pid WHISPER_PID "$WHISPER_PID"
  wait_for 15 "the fake whisper server" grep -q 'port=' "$state/whisper.out"
  whisper_port=$(sed -n 's/^port=\([0-9][0-9]*\)$/\1/p' "$state/whisper.out" | head -n 1)
  WHISPER_URL="http://127.0.0.1:$whisper_port/v1/audio/transcriptions"

  # herdr: a sandboxed server, with omp's integration so omp panes report blocked for approvals.
  env -i HOME="$HOME_SB" XDG_CONFIG_HOME="$HOME_SB/.config" XDG_DATA_HOME="$HOME_SB/.local/share" \
    XDG_STATE_HOME="$HOME_SB/.local/state" XDG_CACHE_HOME="$HOME_SB/.cache" PATH="$PATH" SHELL=/bin/sh \
    TERM=xterm-256color HTTP_PROXY=http://127.0.0.1:9 HTTPS_PROXY=http://127.0.0.1:9 \
    NO_PROXY=127.0.0.1,localhost OLLAMA_HOST=http://127.0.0.1:9 \
    herdr server >"$state/herdr.log" 2>&1 </dev/null &
  HERDR_PID=$!
  record_pid HERDR_PID "$HERDR_PID"
  wait_for 15 "the sandboxed herdr server" test -S "$HOME_SB/.config/herdr/herdr.sock"

  # The conversation: its first turn is the notification title, so the journal's title is e2e-chat.
  (cd "$state/project" && sandboxed omp -p --model fake-32k --no-title --no-lsp "$NOTIFY_TEXT" >/dev/null) \
    || die "omp could not write the conversation"
  sandboxed herdr integration install omp >/dev/null || die "herdr could not install omp's integration"
  journal=$(find "$HOME_SB/.omp/agent/sessions" -name '*.jsonl' | head -n 1)
  [ -n "$journal" ] || die "no omp journal under $HOME_SB/.omp/agent/sessions"

  # The live pane runs the conversation's omp with its session in argv. omp's TUI draws over anything
  # printed before it starts, so the seed text is typed into its composer once omp reports idle: on
  # screen, and never submitted, so the journal is untouched.
  sandboxed herdr workspace create --cwd "$state/project" --label e2e-chat --no-focus >/dev/null \
    || die "herdr could not create the workspace"
  wait_for 20 "the workspace's pane" test -n "$(first_pane)"
  pane=$(first_pane)
  sandboxed herdr pane run "$pane" \
    "omp --resume $journal --model fake-32k --no-title --no-lsp --approval-mode always-ask" \
    >/dev/null || die "herdr could not run omp in the pane"
  wait_for 60 "omp to be ready in the pane" omp_idle
  sandboxed herdr pane send-text "$pane" "$SEED_TEXT" >/dev/null || die "herdr could not type the seed text"

  # The bridge: paired for the emulator (10.0.2.2 is the host from inside the emulator).
  PORT=${E2E_BRIDGE_PORT:-$((30000 + $$ % 20000))}
  env -i HOME="$HOME_SB" PATH="$PATH" SESYNC_CONFIG_DIR="$state/config" \
    "$SESYNC_BIN" bridge pair --endpoint "ws://10.0.2.2:$PORT" --label e2e-phone >"$state/pair.out" \
    || die "sesync bridge pair failed"
  # The bridge prints agenthub:// since the release line (older builds printed orca://); the app routes agenthub.
  PAIR_URL=$(sed -n -E 's#^url: *(orca|agenthub)://#agenthub://#p' "$state/pair.out")
  [ -n "$PAIR_URL" ] || die "the pairing offer has no url"
  DEVICE=$(env -i HOME="$HOME_SB" PATH="$PATH" SESYNC_CONFIG_DIR="$state/config" \
    "$SESYNC_BIN" bridge devices | sed -n 's/^\([^ ]*\)  .*/\1/p' | head -n 1)

  write_usage "$state/usage.json"
  env -i HOME="$HOME_SB" PATH="$PATH" SESYNC_CONFIG_DIR="$state/config" \
    SESYNC_LOCK="$state/no-sesync-lock" SESYNC_LOCK_DIR="$state/locks" SESYNC_USAGE_FIXTURE="$state/usage.json" \
    SESYNC_WHISPER_URL="$WHISPER_URL" SESYNC_WHISPER_MODEL=whisper-gpu \
    "$SESYNC_BIN" bridge serve --listen "127.0.0.1:$PORT" --allow "127.0.0.1/32,10.0.2.0/24" \
    --herdr-socket "$HOME_SB/.config/herdr/herdr.sock" --no-ntfy \
    >"$state/bridge.log" 2>&1 </dev/null &
  BRIDGE_PID=$!
  record_pid BRIDGE_PID "$BRIDGE_PID"
  wait_for 15 "the bridge" grep -q listening "$state/bridge.log"

  printf '%s' "$PIXEL_PNG_B64" | base64 -d >"$state/fixtures/e2e.png"
  {
    printf "PAIR_URL='%s'\n" "$PAIR_URL"
    printf "BRIDGE_PORT='%s'\n" "$PORT"
    printf "E2E_STATE_DIR='%s'\n" "$state"
    printf "E2E_SEED_TEXT='%s'\n" "$SEED_TEXT"
    printf "E2E_CONVERSATION_PANE='%s'\n" "$pane"
    printf "E2E_REPLY_TEXT='%s'\n" "$REPLY_TEXT"
    printf "E2E_NOTIFY_TEXT='%s'\n" "$NOTIFY_TEXT"
    printf "E2E_APPROVAL_PROMPT='%s'\n" "$APPROVAL_PROMPT"
    printf "E2E_IMAGE_PATH='%s'\n" "$state/fixtures/e2e.png"
    printf "E2E_NEW_TAB_TEXT='%s'\n" "$NEW_TAB_TEXT"
    printf "E2E_TABLE_PROMPT='%s'\n" "$TABLE_PROMPT"
    printf "E2E_TABLE_CELL='%s'\n" "$TABLE_CELL"
    printf "E2E_ASK_PROMPT='%s'\n" "$ASK_PROMPT"
    printf "E2E_ASK_REPLY='%s'\n" "$ASK_REPLY"
    printf "E2E_DRAW_PROMPT='%s'\n" "$DRAW_PROMPT"
    printf "E2E_DRAW_ALTS='%s'\n" "$DRAW_ALTS"
    printf "E2E_REVOKE_CMD='%s'\n" "HOME=$HOME_SB SESYNC_CONFIG_DIR=$state/config $SESYNC_BIN bridge revoke $DEVICE"
    printf "HERDR_PID='%s'\n" "$HERDR_PID"
    printf "FAKE_MODEL_PID='%s'\n" "$FAKE_MODEL_PID"
    printf "BRIDGE_PID='%s'\n" "$BRIDGE_PID"
    printf "WHISPER_PID='%s'\n" "$WHISPER_PID"
    printf "SESYNC_WHISPER_URL='%s'\n" "$WHISPER_URL"
    printf "SESYNC_WHISPER_MODEL='%s'\n" whisper-gpu
    printf "E2E_WHISPER_REQUESTS='%s'\n" "$state/whisper-requests"
  } >"$state/env"
  UP_DONE=1
  echo "backend up: $state (bridge port $PORT)"
}

# Stops everything the backend recorded, whether or not `up` finished, and deletes its sandboxes.
down() {
  state=$1
  HOME_SB=$state/home
  if [ -S "$HOME_SB/.config/herdr/herdr.sock" ]; then
    sandboxed herdr server stop >/dev/null 2>&1 || true
  fi
  stop_recorded "$state"
  rm -rf "$state/home" "$state/project" "$state/config" "$state/locks" "$state/fixtures"
  rm -f "$state/env" "$state/pids" "$state/scenario.yaml" "$state/requests.jsonl" "$state/fake-model.out" \
    "$state/herdr.log" "$state/bridge.log" "$state/pair.out" "$state/usage.json" "$state/whisper.out" \
    "$state/whisper-requests" "$state/fake-whisper.py"
  echo "backend down: $state"
}

# close-tab <stateDir>: closes the tab holding the e2e conversation's pane, as the phone sees a closed conversation.
close_tab() {
  state=$1
  [ -f "$state/env" ] || die "no backend env at $state/env"
  HOME_SB=$state/home
  pane=$(sed -n "s/^E2E_CONVERSATION_PANE='\([^']*\)'.*/\1/p" "$state/env")
  [ -n "$pane" ] || die "$state/env has no E2E_CONVERSATION_PANE"
  tab=$(sandboxed herdr pane list 2>/dev/null | grep "\"pane_id\":\"$pane\"" \
    | sed -n 's/.*"tab_id":"\([^"]*\)".*/\1/p' | head -n 1)
  [ -n "$tab" ] || die "herdr has no open tab for pane $pane"
  sandboxed herdr tab close "$tab" >/dev/null || die "herdr could not close tab $tab"
  echo "closed tab $tab"
}

# journal <stateDir>: prints the sandbox's omp session file; fails unless there is exactly one.
journal_file() {
  state=$1
  HOME_SB=$state/home
  files=$(find "$HOME_SB/.omp/agent/sessions" -name '*.jsonl' 2>/dev/null || true)
  count=$(printf '%s' "$files" | grep -c . || true)
  [ "$count" -eq 1 ] || die "expected one omp session file under $HOME_SB/.omp/agent/sessions, found $count"
  printf '%s\n' "$files"
}

case ${1:-} in
  up) [ -n "${2:-}" ] || die "usage: backend.sh up <stateDir>"; up "$2" ;;
  down) [ -n "${2:-}" ] || die "usage: backend.sh down <stateDir>"; down "$2" ;;
  close-tab) [ -n "${2:-}" ] || die "usage: backend.sh close-tab <stateDir>"; close_tab "$2" ;;
  journal) [ -n "${2:-}" ] || die "usage: backend.sh journal <stateDir>"; journal_file "$2" ;;
  *) die "usage: backend.sh up|down|close-tab|journal <stateDir>" ;;
esac
