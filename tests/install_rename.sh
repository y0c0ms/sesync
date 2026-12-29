#!/bin/sh
# Install over a binary that is running. The sesync services keep their binaries open, and a plain `cp` over a
# running executable fails with "Text file busy"; install.sh renames a temp file over the target instead. This copies
# install.sh into a throwaway tree with stand-in binaries, starts a busy copy of an ELF binary (bash) at a target
# path, installs over it, and checks the install succeeded, the new file is in place and the running one still runs.
# Exit 0 only if every step passes. Linux only (it needs a binary that the kernel refuses to overwrite).
set -eu
SRC=$(cd "$(dirname "$0")/.." && pwd)
SB=$(mktemp -d /tmp/sesync-install-rename-XXXX)
BUSY_PID=""
cleanup() {
  [ -n "$BUSY_PID" ] && kill "$BUSY_PID" 2>/dev/null || true
  rm -rf "$SB"
}
trap cleanup EXIT

SLEEP=$(command -v bash)  # an ELF that ignores argv[0] (ubuntu runners have a multi-call coreutils sleep)
ROOT="$SB/root"
PREFIX="$SB/prefix"
mkdir -p "$ROOT/sesync-lock/target/release" "$ROOT/sesync-conv/target/release" "$ROOT/sesync/target/release"
cp "$SRC/install.sh" "$ROOT/install.sh"
# Stand-in release binaries: each is a copy of the system `true` (/bin or /usr/bin: macOS has only the latter), so they
# run and the install can be checked byte for byte. `command -v true` would name the shell builtin, so look on disk.
TRUE_BIN=""
for t in /usr/bin/true /bin/true; do [ -x "$t" ] && { TRUE_BIN=$t; break; }; done
[ -n "$TRUE_BIN" ] || { echo "no true binary found"; exit 1; }
for b in sesync-lock/target/release/sesync-lock sesync-conv/target/release/sesync-conv sesync/target/release/sesync; do
  cp "$TRUE_BIN" "$ROOT/$b"
done

echo "== first install"
sh "$ROOT/install.sh" --no-build --no-service --prefix "$PREFIX" > /dev/null

echo "== a busy binary sits at the target path"
cp "$SLEEP" "$PREFIX/bin/sesync"
"$PREFIX/bin/sesync" -c 'while :; do sleep 1; done' &
BUSY_PID=$!
# Only Linux refuses a write into a running executable (ETXTBSY); macOS allows it, so the precondition is Linux-only.
if [ "$(uname -s)" = Linux ] && cp "$SLEEP" "$PREFIX/bin/sesync" 2>/dev/null; then
  echo "precondition failed: a plain cp over the running binary should be refused"
  exit 1
fi

echo "== install over the busy binary"
sh "$ROOT/install.sh" --no-build --no-service --prefix "$PREFIX" > /dev/null
cmp -s "$ROOT/sesync/target/release/sesync" "$PREFIX/bin/sesync" || { echo "new sesync is not in place"; exit 1; }
kill -0 "$BUSY_PID" 2>/dev/null || { echo "the running binary was stopped by the install"; exit 1; }
echo "running binary still runs (pid $BUSY_PID); the target is the new file"

echo "== no temp files left"
if ls "$PREFIX/bin" | grep -q '\.new\.'; then
  echo "temp file left in $PREFIX/bin"
  exit 1
fi

# Linux: an upgrade restarts the daemon. A stand-in systemctl records what install.sh asks of it.
if [ "$(uname -s)" = Linux ]; then
  echo "== a second install restarts the service"
  mkdir -p "$SB/stub" "$SB/home"
  printf '#!/bin/sh\necho "$@" >> "%s"\n' "$SB/systemctl.log" > "$SB/stub/systemctl"
  chmod 755 "$SB/stub/systemctl"
  for _ in 1 2; do
    HOME="$SB/home" PATH="$SB/stub:$PATH" sh "$ROOT/install.sh" --no-build > /dev/null
  done
  [ "$(grep -c 'restart sesync.service' "$SB/systemctl.log")" = 2 ] || { echo "the running daemon is not restarted"; exit 1; }
fi

echo "== install.sh rename test passed"
