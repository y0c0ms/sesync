#!/bin/sh
# sesync lock hook for Claude Code. Runs under bash (Claude Code
# invokes command hooks through /usr/bin/bash on Windows), reads the hook
# payload on stdin, and calls sesync-lock with Claude's own session id. The
# daemon's alias map turns a mirror id into its source id inside sesync-lock.
#
#   UserPromptSubmit  -> claim; on refusal emit {"decision":"block"} so the
#                        prompt is not sent and the user sees who holds it.
#                        A claim by "phone" for this herdr pane is this
#                        prompt's own: the bridge claims before it types and
#                        holds it for the turn.
#   Stop / SessionEnd -> release.
#
# Fail open: if sesync-lock is missing, print a notice as additionalContext and
# let the prompt through. The daemon's divergence guard is the backstop.
#
# Claude Code exports CLAUDE_PID (its own Win32 pid) and CLAUDE_CODE_SESSION_ID
# to hooks, so the lock is tied to the real process and dies with it if
# Claude is killed mid-turn. ($PPID is useless here: it is an MSYS pid of a
# per-hook bash.)

EVENT="$1"
# Find the lock binary: an explicit SESYNC_LOCK, then PATH (sesync-lock or sesync-lock.exe), then the
# per-user default. The installer puts sesync-lock on PATH, so no path is hardcoded here.
if [ -n "${SESYNC_LOCK:-}" ]; then
  HS="$SESYNC_LOCK"
elif command -v sesync-lock >/dev/null 2>&1; then
  HS="$(command -v sesync-lock)"
elif command -v sesync-lock.exe >/dev/null 2>&1; then
  HS="$(command -v sesync-lock.exe)"
else
  HS="$HOME/.local/bin/sesync-lock"
fi
IN=$(cat)
SID=${CLAUDE_CODE_SESSION_ID:-$(printf '%s' "$IN" | sed -n 's/.*"session_id"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -1)}
PID=${CLAUDE_PID:-$PPID}
[ -z "$SID" ] && exit 0

if [ ! -x "$HS" ]; then
  if [ "$EVENT" = "submit" ]; then
    printf '{"hookSpecificOutput":{"hookEventName":"UserPromptSubmit","additionalContext":"sesync: lock binary missing (sesync-lock is not on PATH); this turn is unprotected (install sesync again: https://github.com/y0c0ms/sesync#install)"}}\n'
  fi
  exit 0
fi

case "$EVENT" in
  submit)
    OUT=$("$HS" claim "$SID" claude "$PID" "$SID" 2>/dev/null); RC=$?
    # The daemon, a cleanup and the TUI hold a claim for a moment (one write): wait for them.
    TRIES=0
    while [ "$RC" = 2 ] && [ "$TRIES" -lt 40 ]; do
      case "${OUT%% *}" in daemon|cleanup|tui) ;; *) break ;; esac
      sleep 0.25; TRIES=$((TRIES + 1))
      OUT=$("$HS" claim "$SID" claude "$PID" "$SID" 2>/dev/null); RC=$?
    done
    if [ "$RC" = 2 ]; then
      WHO=${OUT%% *}; REST=${OUT#* }; WPID=${REST%% *}
      # The bridge's claim is for the prompt it typed into one pane; anywhere else it is another writer.
      [ "$WHO" = phone ] && [ -n "${HERDR_PANE_ID:-}" ] && [ "${REST#* }" = "$HERDR_PANE_ID" ] && exit 0
      printf '{"decision":"block","reason":"This conversation is being written by %s (pid %s). Finish the turn there first; this prompt was not sent."}\n' "$WHO" "$WPID"
    fi
    ;;
  stop)
    "$HS" release "$SID" claude "$PID" >/dev/null 2>&1
    ;;
esac
exit 0
