#!/bin/sh
# The team database backups: a dump that fails, or is cut off half way, is an error and never a backup, and never pushes an
# older good one out. With a throwaway GnuPG home and key; no database.
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)
command -v gpg > /dev/null || { echo "== backup skipped: no gpg"; exit 0; }
D=$(mktemp -d /tmp/sesync-backup-XXXX)
trap 'gpgconf --homedir "$D/gnupg" --kill all 2>/dev/null || true; rm -rf "$D"' EXIT
export GNUPGHOME="$D/gnupg"
mkdir -m 700 "$GNUPGHOME"
fail() { echo "backup: $1" >&2; exit 1; }
gpg --batch --quiet --pinentry-mode loopback --passphrase '' --quick-generate-key operator ed25519 cert,sign 0 2> /dev/null
FPR=$(gpg --list-keys --with-colons operator 2> /dev/null | awk -F: '/^fpr/{print $10; exit}')
gpg --batch --quiet --pinentry-mode loopback --passphrase '' --quick-add-key "$FPR" cv25519 encr 0
gpg --batch --quiet --armor --export "$FPR" > "$D/pub.asc"

pk() { sh "$ROOT/sesync-team/scripts/backup-team-db-pk.sh" "$1" "$FPR" "$D/pub.asc" "$D/out" "$2" > "$D/log" 2>&1; }
kept() { ls "$D/out" | tr '\n' ' '; }
pk "printf 'a whole dump'" 2 || fail "a good dump is refused: $(cat "$D/log")"
GOOD=$(kept)
[ "$(gpg --batch --quiet --pinentry-mode loopback --passphrase '' --decrypt "$D"/out/*.gpg 2> /dev/null)" = "a whole dump" ] || fail "the backup does not decrypt"
for dump in "exit 1" "printf half; exit 1"; do
  for night in 1 2 3; do
    if pk "$dump" 1; then fail "'$dump' was reported as a backup"; fi
  done
  [ "$(kept)" = "$GOOD" ] || fail "'$dump' changed the backups from '$GOOD' to '$(kept)'"
done
if pk "printf x" 0; then fail "keep=0 deletes the backup it just wrote"; fi

# The passphrase script, with a pg_dump that fails half way.
mkdir "$D/bin"
printf '#!/bin/sh\nprintf half\nexit ${DUMP_STATUS}\n' > "$D/bin/pg_dump"
chmod 755 "$D/bin/pg_dump"
echo secret > "$D/pass"
sym() { DUMP_STATUS=$1 PATH="$D/bin:$PATH" TEAM_BACKUP_PASSFILE="$D/pass" sh "$ROOT/sesync-team/scripts/backup-team-db.sh" postgres://x "$D/sym" > "$D/log" 2>&1; }
if sym 1; then fail "a failed pg_dump was reported as a backup"; fi
[ -z "$(ls "$D/sym")" ] || fail "a failed pg_dump left $(ls "$D/sym")"
sym 0 || fail "a good pg_dump is refused: $(cat "$D/log")"
echo "== backup passed"
