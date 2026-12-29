#!/bin/sh
# Install the sesync package: three binaries and the Claude hook.
#
#   sh install.sh                     install into ~/.local (bin in ~/.local/bin)
#   sh install.sh --prefix DIR        install under DIR
#   sh install.sh --uninstall         remove exactly what install added (your state and archive stay)
#   sh install.sh --no-service        do not register the daemon to start at login
#   sh install.sh --no-build          use already-built release binaries (CI)
#
# Installed:
#   <prefix>/bin/sesync-lock         lock: claim, release, check, sweep, hook
#   <prefix>/bin/sesync-conv         converter between harness formats
#   <prefix>/bin/sesync   sync daemon (--watch) and manage TUI (--tui)
#   <prefix>/share/sesync/hooks/   hook files for each harness
#   <prefix>/share/sesync/MANIFEST final list of what was installed
#
# Needs: cargo (Rust stable). Nothing else. No Python, no Node.
set -eu

ROOT=$(cd "$(dirname "$0")" && pwd)
PREFIX="${HOME}/.local"
UNINSTALL=0
SERVICE=1
NOBUILD=0

while [ $# -gt 0 ]; do
  case "$1" in
    --prefix) PREFIX="$2"; shift 2 ;;
    --uninstall) UNINSTALL=1; shift ;;
    --no-service) SERVICE=0; shift ;;
    --no-build) NOBUILD=1; shift ;;
    -h|--help) sed -n '2,16p' "$0"; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

BIN="$PREFIX/bin"
SHARE="$PREFIX/share/sesync"
MANIFEST="$SHARE/MANIFEST"

if [ "$UNINSTALL" = 1 ]; then
  # Stop the daemon service first, if one was registered.
  if [ -f "$SHARE/service-id" ]; then
    sh "$SHARE/service-stop" 2>/dev/null || true
  fi
  if [ -f "$MANIFEST" ]; then
    while IFS= read -r f; do
      [ -n "$f" ] && rm -f "$f"
    done < "$MANIFEST"
  fi
  # The folder is also the daemon's default state folder: the choices, the shares, and the archive of replaced turns,
  # which can be the only copy of them. install did not write those, so they stay; an empty folder goes.
  rmdir "$SHARE/hooks" 2>/dev/null || true
  rmdir "$SHARE" 2>/dev/null || true
  echo "removed sesync from $PREFIX"
  if [ -d "$SHARE" ]; then
    echo "kept $SHARE: your choices and the archive of replaced sessions. Delete it yourself if you do not want them."
  fi
  exit 0
fi

if [ "$NOBUILD" = 0 ]; then
  command -v cargo >/dev/null 2>&1 || { echo "cargo is required (install Rust stable)" >&2; exit 1; }
  echo "== building"
  for crate in sesync-lock sesync-conv sesync; do
    # The target directory is named, because CARGO_TARGET_DIR or a cargo config may point builds elsewhere.
    (cd "$ROOT/$crate" && cargo build --release --quiet --target-dir "$ROOT/$crate/target")
  done
else
  echo "== using existing release binaries (--no-build)"
fi

mkdir -p "$BIN" "$SHARE/hooks"
: > "$MANIFEST.tmp"

install_file() {
  # install_file <src> <dst> ; records dst in the manifest. The file is copied beside dst and renamed over it, so a
  # binary that is running (a sesync service) is replaced without a "Text file busy" error.
  tmp="$2.new.$$"
  cp "$1" "$tmp"
  chmod 755 "$tmp" 2>/dev/null || true
  mv -f "$tmp" "$2"
  echo "$2" >> "$MANIFEST.tmp"
}

echo "== installing to $PREFIX"
install_file "$ROOT/sesync-lock/target/release/sesync-lock" "$BIN/sesync-lock"
install_file "$ROOT/sesync-conv/target/release/sesync-conv" "$BIN/sesync-conv"
install_file "$ROOT/sesync/target/release/sesync" "$BIN/sesync"
for h in "$ROOT"/hooks/*; do
  [ -f "$h" ] || continue
  install_file "$h" "$SHARE/hooks/$(basename "$h")"
done

if [ "$SERVICE" = 1 ]; then
  # Start the daemon at login, per OS. Each service is recorded in the manifest so
  # --uninstall removes it. Windows is handled by install.ps1 (per-user, no admin).
  case "$(uname -s)" in
    Linux)
      if command -v systemctl >/dev/null 2>&1 && [ "$PREFIX" = "${HOME}/.local" ]; then
        UNIT="${HOME}/.config/systemd/user/sesync.service"
        mkdir -p "$(dirname "$UNIT")"
        cat > "$UNIT" <<EOF2
[Unit]
Description=sesync: keep coding-agent sessions in step across harnesses

[Service]
ExecStart=$BIN/sesync --watch
Restart=on-failure

[Install]
WantedBy=default.target
EOF2
        echo "$UNIT" >> "$MANIFEST.tmp"
        systemctl --user daemon-reload 2>/dev/null || true
        # restart, not only start: after an upgrade the running daemon is still the old binary.
        { systemctl --user enable sesync.service && systemctl --user restart sesync.service; } 2>/dev/null \
          || echo "note: run 'systemctl --user enable --now sesync' to start at login"
        printf '#!/bin/sh\nsystemctl --user disable --now sesync.service 2>/dev/null || true\n' > "$SHARE/service-stop"
        echo "$SHARE/service-stop" >> "$MANIFEST.tmp"
        echo "sesync.service" > "$SHARE/service-id"
        echo "$SHARE/service-id" >> "$MANIFEST.tmp"
      else
        echo "note: no login service registered. Run '$BIN/sesync --watch' to sync."
      fi
      ;;
    Darwin)
      PLIST="${HOME}/Library/LaunchAgents/com.harnesssync.watch.plist"
      mkdir -p "$(dirname "$PLIST")"
      cat > "$PLIST" <<EOF3
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>com.harnesssync.watch</string>
  <key>ProgramArguments</key>
  <array>
    <string>$BIN/sesync</string>
    <string>--watch</string>
  </array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>StandardOutPath</key><string>${HOME}/Library/Logs/sesync.log</string>
  <key>StandardErrorPath</key><string>${HOME}/Library/Logs/sesync.log</string>
</dict>
</plist>
EOF3
      echo "$PLIST" >> "$MANIFEST.tmp"
      launchctl bootout "gui/$(id -u)" "$PLIST" 2>/dev/null || true
      launchctl bootstrap "gui/$(id -u)" "$PLIST" 2>/dev/null || echo "note: run 'launchctl bootstrap gui/$(id -u) $PLIST' to start at login"
      printf '#!/bin/sh\nlaunchctl bootout "gui/$(id -u)" "%s" 2>/dev/null || true\n' "$PLIST" > "$SHARE/service-stop"
      echo "$SHARE/service-stop" >> "$MANIFEST.tmp"
      echo "com.harnesssync.watch" > "$SHARE/service-id"
      echo "$SHARE/service-id" >> "$MANIFEST.tmp"
      ;;
    *)
      echo "note: no login service for this system. Run '$BIN/sesync --watch' to sync."
      ;;
  esac
fi

echo "$MANIFEST" >> "$MANIFEST.tmp"
mv "$MANIFEST.tmp" "$MANIFEST"
echo "== installed. Run: $BIN/sesync --once"
