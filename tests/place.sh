#!/bin/sh
# packaging/place.sh in a made-up HOME, with a stand-in for systemctl that keeps "active" in files: forward, twice and
# back; a disk that is full; a window closed at each moment; a service that does not start; a kept file that was cut off.
# After every one the services must run, unless they could not start, and then it must say so. Linux only.
set -eu
SRC=$(cd "$(dirname "$0")/.." && pwd)
SB=$(mktemp -d /tmp/sesync-place-XXXX)
trap 'rm -rf "$SB"' EXIT
FILES="bin/sesync bin/sesync-conv bin/sesync-lock lib/sesync-bridge/sesync share/sesync/hooks/claude-hook.sh"
KEPT=.local/share/sesync-before-one

program() { printf '#!/bin/sh\necho "usage: sesync (%s)"\nexit 2\n' "$1"; head -c 300000 /dev/zero | tr '\0' '#'; }
NEW=$SB/new; mkdir -p "$NEW/hooks"
for f in sesync sesync-conv sesync-lock hooks/claude-hook.sh hooks/omp-lock-shim.ts; do program "new $f" > "$NEW/$f"; done
chmod +x "$NEW/sesync"; cp "$SRC/packaging/place.sh" "$NEW/"
(cd "$NEW" && sha256sum sesync sesync-conv sesync-lock hooks/* place.sh > SHA256SUMS)

mkdir "$SB/bin"
cat > "$SB/bin/systemctl" <<'S'
#!/bin/sh
shift; verb=$1; for unit; do :; done; unit=${unit%.service}
echo "$verb $unit" >> "$HOME/calls"
case $verb in
  is-active) [ -f "$HOME/state/$unit" ] ;;
  stop) sleep "${SLOW:-0}"; rm -f "$HOME/state/$unit" ;;
  start) [ "$unit" != "${FAILS:-}" ] || exit 1; touch "$HOME/state/$unit" ;;
esac
S
# The script waits 4 s to see whether a service stays up; here nothing needs that long.
printf '#!/bin/sh\n[ "$1" = 4 ] && exec /usr/bin/sleep 0.2\nexec /usr/bin/sleep "$@"\n' > "$SB/bin/sleep"
chmod +x "$SB/bin/systemctl" "$SB/bin/sleep"

fresh() {
  H=$SB/home; rm -rf "$H"; mkdir -p "$H/state"
  for f in $FILES; do mkdir -p "$(dirname "$H/.local/$f")"; program "old $f" > "$H/.local/$f"; chmod 755 "$H/.local/$f"; done
  touch "$H/state/sesync" "$H/state/sesync-bridge"
}
place() { env HOME="$H" PATH="$SB/bin:$PATH" sh "$NEW/place.sh" "$@" > "$SB/out" 2>&1; }
fail() { echo "FAILED: $1"; cat "$SB/out"; ls -lR "$H/.local" "$H/state"; exit 1; }
sums() { (cd "$H/.local" && sha256sum $FILES); }
is_new() { for f in $FILES; do n=${f##*/}; case $f in *hooks/*) n=hooks/$n ;; esac; cmp -s "$H/.local/$f" "$NEW/$n" || fail "$1: $f is not the new one"; done; }
is_old() { [ "$(sums)" = "$OLD" ] || fail "$1: the old files are not all there"; }
both_run() { [ -f "$H/state/sesync" ] && [ -f "$H/state/sesync-bridge" ] || fail "$1: not both services run"; }
no_parts() { [ -z "$(find "$H" -name '*.sesync-part')" ] || fail "$1: half copies are left"; }
fresh; OLD=$(sums)

echo "== --look changes nothing"
place --look || fail look; is_old look; [ ! -e "$H/$KEPT" ] || fail "look made a folder"

echo "== forward, a second time, back, back again"
place || fail forward; is_new forward; both_run forward; no_parts forward
grep -q "sesync-bridge is active" "$SB/out" || fail "it does not say what runs"
place || fail twice; is_new twice; both_run twice
place --back || fail back; is_old back; both_run back; no_parts back
place --back || fail "back again"; is_old "back again"

echo "== --back starts what did not run"
place; rm -f "$H"/state/*; place --back || fail "back from stopped"; is_old "back from stopped"; both_run "back from stopped"

echo "== no room for a copy: nothing stops, and no cut-off file is a way back"
# A limit on the size of a file stands for the full disk.
for blocks in 1 100 400; do
  fresh
  if (ulimit -f $blocks; place); then fail "full disk"; fi
  is_old "full disk"; both_run "full disk"; no_parts "full disk"
  if grep -q '^stop' "$H/calls"; then fail "full disk: something was stopped"; fi
  place || fail "after the full disk"; is_new "after the full disk"
  place --back || fail "back after the full disk"; is_old "back after the full disk"
done

echo "== the window is closed at any moment"
for after in 0 0.02 0.05 0.1 0.2 0.4 0.6 0.8 1 1.2; do
  for back in "" --back; do
    fresh; if [ -n "$back" ]; then place; fi
    env HOME="$H" PATH="$SB/bin:$PATH" SLOW=0.4 setsid sh "$NEW/place.sh" $back > "$SB/out" 2>&1 &
    pid=$!; /usr/bin/sleep "$after"
    group=$(ps -o pgid= -p "$pid" | tr -d ' ')
    if [ -n "$group" ] && [ "$group" = "$pid" ]; then kill -HUP -- "-$group" 2>/dev/null || :; fi
    { wait "$pid" || :; } 2>/dev/null
    both_run "closed after $after s $back"; no_parts "closed after $after s $back"
    if [ "$(sums)" != "$OLD" ]; then is_new "closed after $after s $back"; fi
    place --back || [ ! -e "$H/$KEPT/sesync" ] || fail "back after a closed window"
    is_old "back after a closed window"
  done
done

echo "== a window that is gone cannot be written to"
fresh; { env HOME="$H" PATH="$SB/bin:$PATH" sh "$NEW/place.sh" 2>&1 || :; } | :
/usr/bin/sleep 1; is_new "no window"; both_run "no window"

echo "== a service that does not start: it says so, the other one runs, --back brings both"
fresh; if FAILS=sesync-bridge place; then fail "a dead bridge is no success"; fi
grep -q "NOT RUNNING: sesync-bridge" "$SB/out" || fail "it does not say that the bridge is down"
[ -f "$H/state/sesync" ] || fail "the daemon was not started"
place --back || fail "back from a dead bridge"; is_old "back from a dead bridge"; both_run "back from a dead bridge"

echo "== a cut-off kept file is refused in both directions"
fresh; place; head -c 1000 "$H/$KEPT/sesync" > "$SB/cut"; cp "$SB/cut" "$H/$KEPT/sesync"
for back in --back ""; do
  if place $back; then fail "a cut-off file was taken for the old one"; fi
  is_new "cut-off kept file"; both_run "cut-off kept file"
done

echo "== a changed file here is refused"
fresh; echo x >> "$NEW/sesync-conv"; if place; then fail "a wrong checksum"; fi; is_old "wrong checksum"; both_run "wrong checksum"
echo "place.sh: all passed"
