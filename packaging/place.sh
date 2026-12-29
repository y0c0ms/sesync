#!/bin/sh
# Puts this sesync into place on a Linux computer that already has one, and can go back.
#   sh place.sh          check the files, keep the old ones, put the new ones in, start the daemon and the bridge
#   sh place.sh --back   put the kept ones back, start the daemon and the bridge
#   sh place.sh --look   only say what it would do
# Everything is copied and checked before anything stops. From then on a closed window or Ctrl-C no longer ends it, and
# both services are started again however it ends. It changes no settings, no service files, no pairings and no sessions.
# (install.sh would write sesync.service anew and lose your settings in it, so do not use that for this update.)
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
BIN=$HOME/.local/bin
SHARE=$HOME/.local/share/sesync
LIB=$HOME/.local/lib/sesync-bridge
KEEP=$HOME/.local/share/sesync-before-one
PART=.sesync-part   # the end of a copy's name until it is whole and checked
WHAT=${1:-}
case "$WHAT" in ''|--back|--look) ;; *) sed -n '2,8p' "$0"; exit 2 ;; esac

# A window that is gone must not end this in the middle: what cannot be shown is not shown.
trap '' PIPE
say() { echo "$*" 2>/dev/null || :; }
give_up() { say "$1" >&2; exit 1; }

# where-it-goes | file here | name in the kept folder
list() {
  echo "$BIN/sesync|sesync|sesync"
  echo "$BIN/sesync-conv|sesync-conv|sesync-conv"
  echo "$BIN/sesync-lock|sesync-lock|sesync-lock"
  if [ -f "$LIB/sesync" ]; then echo "$LIB/sesync|sesync|bridge-sesync"; fi
  for h in claude-hook.sh omp-lock-shim.ts; do
    if [ -f "$SHARE/hooks/$h" ]; then echo "$SHARE/hooks/$h|hooks/$h|$h"; fi
  done
}
units() { for s in sesync-bridge sesync; do if systemctl --user cat "$s.service" >/dev/null 2>&1; then echo "$s"; fi; done; }

# A copy beside its place, whole and written to the disk, still under another name.
copy() { cp -p "$1" "$2$PART" && cmp "$1" "$2$PART" && sync "$2$PART"; }
# A kept file counts only with the checksum that was taken when it was kept.
whole() { [ -f "$KEEP/$1" ] && [ -f "$KEEP/$1.sha256" ] && (cd "$KEEP" && sha256sum -c --status "$1.sha256") 2>/dev/null; }

LIST=$(list)
READY=      # the places a checked copy waits beside
STOPPED=    # set from the moment a service may be down
SWAPPED=

start_all() {
  for s in $UNITS; do
    systemctl --user reset-failed "$s.service" >/dev/null 2>&1
    systemctl --user start "$s.service"
  done
  # One that ends right after its start is started again and again by systemd, and is "active" in between.
  sleep 4
  DOWN=
  for s in $UNITS; do
    again=$(systemctl --user show -p NRestarts --value "$s.service" 2>/dev/null)
    if systemctl --user is-active --quiet "$s.service" && [ "${again:-0}" = 0 ]; then say "$s is active"; else DOWN="$DOWN $s"; fi
  done
}

finish() {
  code=$?
  set +e
  trap - EXIT; trap '' HUP INT TERM
  if [ -n "$STOPPED" ]; then start_all; fi
  while IFS= read -r to; do if [ -n "$to" ]; then rm -f "$to$PART"; fi; done <<EOF
$READY
EOF
  rm -f "$KEEP"/*"$PART"
  if [ -z "$STOPPED" ]; then
    if [ "$code" != 0 ]; then say "Nothing was changed and nothing was stopped: sesync runs on as before." >&2; fi
    exit "$code"
  fi
  if [ -z "$SWAPPED" ]; then
    say "NOT DONE: not every file was put in place. Run the same command again." >&2; code=1
  elif [ "$WHAT" = --back ]; then say "The old sesync is in place again."
  else say "The new sesync is in place. The old files are in $KEEP; sh place.sh --back puts them back."; fi
  if [ -n "$DOWN" ]; then
    code=1
    say "NOT RUNNING:$DOWN" >&2
    for s in $DOWN; do say "  why:       journalctl --user -u $s -n 20" >&2; say "  try again: systemctl --user restart $s" >&2; done
    if [ "$WHAT" != --back ]; then say "  go back:   sh place.sh --back" >&2; fi
  fi
  exit "$code"
}

if [ "$WHAT" = --back ]; then
  [ -f "$KEEP/sesync" ] || give_up "Nothing is kept in $KEEP."
else
  (cd "$HERE" && sha256sum -c --quiet SHA256SUMS) || give_up "A file here is not what it should be. Nothing was changed."
  # It says how it is used and ends with an error: what counts is that it starts.
  case "$("$HERE/sesync" --help 2>&1)" in usage:*) ;; *) "$HERE/sesync" --help 2>&1 | head -3 >&2; give_up "This sesync does not run here. Nothing was changed." ;; esac
fi
systemctl --user show-environment >/dev/null 2>&1 || give_up "systemctl --user does not answer: run this logged in as yourself. Nothing was changed."
UNITS=$(units)
if [ "$WHAT" = --look ]; then
  while IFS='|' read -r to from _; do echo "would put $from to $to"; done <<EOF
$LIST
EOF
  for s in $UNITS; do echo "would stop $s and start it again"; done
  exit 0
fi

trap finish EXIT
trap 'exit 1' HUP INT TERM
mkdir -p "$KEEP" "$BIN"
exec 9>"$KEEP/.lock"
flock -n 9 || give_up "Another place.sh is at work."

# 1. Keep the old files. The first ones kept stay: a second run must not keep the new files as the old ones.
if [ "$WHAT" != --back ]; then
  while IFS='|' read -r to _ name; do
    if [ ! -f "$to" ]; then continue; fi
    if [ -e "$KEEP/$name" ]; then
      whole "$name" || give_up "$KEEP/$name cannot be the way back: it is not whole, or was not kept by this place.sh. Rename that folder and run this again."
      continue
    fi
    copy "$to" "$KEEP/$name" || give_up "Could not keep $to (is the disk full?)."
    (cd "$KEEP" && sha256sum "$name$PART" | sed "s/$PART\$//" > "$name.sha256$PART" && sync "$name.sha256$PART")
    mv -f "$KEEP/$name.sha256$PART" "$KEEP/$name.sha256"
    mv -f "$KEEP/$name$PART" "$KEEP/$name"
    whole "$name" || give_up "$KEEP/$name was not written as it should be (is the disk full?)."
  done <<EOF
$LIST
EOF
fi

# 2. Copy what comes in beside its place.
while IFS='|' read -r to from name; do
  if [ "$WHAT" = --back ]; then
    if [ ! -e "$KEEP/$name" ]; then continue; fi
    whole "$name" || give_up "$KEEP/$name is not whole, so it is not put back."
    from=$KEEP/$name
  else
    from=$HERE/$from
  fi
  READY="$READY$to
"
  copy "$from" "$to" || give_up "Could not copy to $to (is the disk full?)."
  if [ "$WHAT" != --back ]; then chmod 755 "$to$PART"; fi
done <<EOF
$LIST
EOF

# 3. Stop, rename, start. Only renaming is left, which needs no room; `finish` starts the services.
trap '' HUP INT TERM
STOPPED=yes
for s in $UNITS; do
  say "stopping $s (up to 15 seconds)"
  systemctl --user stop "$s.service"
done
while IFS= read -r to; do
  if [ -z "$to" ]; then continue; fi
  mv -f "$to$PART" "$to"
  say "in place: $to"
done <<EOF
$READY
EOF
SWAPPED=yes
