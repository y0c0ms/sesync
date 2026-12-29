# AGENTS.md

How to work in this repo without breaking it. Read this first, then
[`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) for the design and
[`docs/STATUS.md`](docs/STATUS.md) for the last known state. STATUS is a snapshot, not truth:
when it disagrees with the code or the tests, the code and the tests win, and you fix STATUS.

## What this is

sesync keeps one conversation in sync across harnesses (omp, Pi, Claude Code,
OpenCode, Antigravity CLI) on one machine, and across machines for a team. The team server stores sealed
records only; it can check who wrote what and refuse a write, but it cannot read a session.
One harness writes a conversation at a time, enforced by a lock.

## Hard safety rules

1. **Never run a real harness CLI** (omp, Pi, OpenCode, Claude Code, Antigravity `agy`) as part of
   development or testing, except in a throwaway container with `HS_E2E=1`. Tests that do
   run CLIs are opt-in for that reason.
2. **Never read or write the operator's real session stores**: `~/.omp`, `~/.pi`,
   `~/.claude`, `~/.gemini` (Antigravity's store lives there), `~/.local/share/opencode`, or anything under `~/.local/share/sesync`.
   Tests must use paths under a temporary directory.
3. **Sandbox `HOME` for every test run**, and pass the real toolchain paths through, because
   cargo and rustup live in the real home:

   ```sh
   SB=$(mktemp -d /tmp/sesync-test.XXXX)
   env HOME="$SB" CARGO_HOME="$HOME/.cargo" RUSTUP_HOME="$HOME/.rustup" cargo test
   ```

   The right-hand `$HOME` is expanded by the calling shell before `env` overrides it.
4. **Kill processes by PID only.** Never `pkill -f sesync`, `pkill cargo`, or similar.
5. **Never commit, amend, push, or open a PR unless the operator explicitly asks.** Work is
   delivered as a green working tree plus a report.
6. **Never touch a deployed team server or its database** from a development session.
7. **Never log or commit secrets**: tokens, device keys, admin keys, credentials, master
   keys. Session content is as sensitive as the token: never paste it into a log or report.
8. **Never weaken or delete an assertion to get a green suite.** Fix the code, or report the
   failure with the exact error.

## Build and test

There is no root Cargo workspace. Each crate is its own workspace.

```sh
sh build-test.sh                 # every crate, the safe default
```

Per crate (all tests sandbox their own paths; a sandboxed HOME is still recommended):

```sh
cd sesync-protocol && env HOME="$(mktemp -d)" CARGO_HOME="$HOME/.cargo" RUSTUP_HOME="$HOME/.rustup" cargo test
cd sesync-lock  && env HOME="$(mktemp -d)" CARGO_HOME="$HOME/.cargo" RUSTUP_HOME="$HOME/.rustup" cargo test
cd sesync-conv  && env HOME="$(mktemp -d)" CARGO_HOME="$HOME/.cargo" RUSTUP_HOME="$HOME/.rustup" cargo test --release
cd sesync       && env HOME="$(mktemp -d)" CARGO_HOME="$HOME/.cargo" RUSTUP_HOME="$HOME/.rustup" cargo test
cd sesync-team  && env HOME="$(mktemp -d)" CARGO_HOME="$HOME/.cargo" RUSTUP_HOME="$HOME/.rustup" cargo test
```

### Live team tests

Some sesync tests start the real `team-server` process and a real Postgres. They are the
acceptance gate for any team wire change.

```sh
# 1. The tests launch this binary; rebuild it after every sesync-team change.
cd sesync-team
env HOME=/tmp CARGO_HOME="$HOME/.cargo" RUSTUP_HOME="$HOME/.rustup" \
    CARGO_TARGET_DIR=/tmp/opencode/target-e2e cargo build --bin team-server

# 2. Postgres for the tests (throwaway container, never a deployed database).
podman start tsv-ses-pg   # 127.0.0.1:55437, user postgres, password test

# 3. Run the acceptance suite.
cd ../sesync
SB=$(mktemp -d)
env HOME="$SB" CARGO_HOME="$HOME/.cargo" RUSTUP_HOME="$HOME/.rustup" \
    TEAM_TEST_PG="postgres://postgres:test@127.0.0.1:55437/postgres" \
    TEAM_SERVER_BIN=/tmp/opencode/target-e2e/debug/team-server \
    TEAM_REQUIRE_PG=1 cargo test
```

`TEAM_REQUIRE_PG=1` makes a skipped database test a failure. Each test creates its own
schema and drops it; nothing touches a deployed `team` database.

Real-CLI tests (omp, OpenCode, Claude Code) never run by default. Only in an isolated
machine or container, with no access to real session stores or credentials:

```sh
HS_E2E=1 sh build-test.sh
```

## Repo map

| Path | What it is |
|---|---|
| `sesync-lock/` | Lock binary: claim/release/check/resolve/sweep/list. State is one file per conversation under `~/.local/share/harness-sync/locks` (default) or `SESYNC_LOCK_DIR`. |
| `sesync-conv/` | Converter binary: omp/Pi journal ⇄ OpenCode/Claude Code/Antigravity. One shared event model, calls and results linked by id. |
| `sesync/` | The daemon, sync pass, and manage TUI. |
| `sesync-team/` | Shared team core (device keys, signed list, sealed records, leases, service, the machine registry) **and** the `team-server` binary. `sesync` depends on it by path, so both sides use one implementation. |
| `sesync-protocol/` | The machine wire protocol, version 1: request/reply types, error codes and limits, `serde` only. `sesync` and `sesync-team` both depend on it, so the registry routes cannot drift from their client. The shapes are in `docs/PROTOCOL.md`. |
| `hooks/`, `packaging/`, `install.sh`, `install.ps1` | Harness hooks, packaging, installers. `packaging/place.sh` swaps the files of a Linux install and goes back (`tests/place.sh`). |
| `docs/` | Architecture, status, research notes. |

`sesync/src` modules, by role:

- **Harnesses**: `harness` holds the `Harness` trait and its registry (`ALL`, `get`), one module
  per harness (`omp`, `pi`, `claude` with `compaction`, `opencode` with `store` and `rename`,
  `antigravity` with `store`), the JSONL helpers they share (`journal`) and the retired ones
  (`retired`). Nothing outside `harness` names a harness. A store harness implements `rows_stamp` (the stamps of its
  store's files) so a reader can keep its rows until they move (`manage::StoreRows`); OpenCode does, the others return None.
- **Local pipeline**: `scan`, `pass`, `mirror` (with `CopyHashes`, the run's content hashes by file identity),
  `mirror_write`, `mirror_cleanup`, `turn`, `prompts`, `lock`, `archive`, `archive_store`.
- **TUI**: `tui`, `app`, `ui`, `keys`, `palette`, `form`, `theme`, `session_cols` (columns,
  `display_safe`), `manage`, `members` (members dialog state), `team_actions` (the network work
  behind the team dialogs, run on worker threads), `chat` (the
  highlighted session's conversation: the paged readers, the view's scroll and search, the drawing of
  one message, and the worker thread that reads), `title_worker` (the list's titles, read on a worker thread;
  the cache is `manage::TitleCache`), `qr`, `clipboard`, `remote`, `remote_http`, `herdr_open` (the
  herdr CLI behind "Open in herdr").
- **Team client**: `team_cli` (admin commands), `team_join`, `device_keys`, `sealed`,
  `team_pull_verified` (the live pull), `team_watch`, `team_push`, `team_sync` (trigger),
  `team_pass` (daemon pass), `team_backoff`, `team_import`, `state`, `turns` (completed turns and the comparison).
- **HTTP**: `http_agent` — the one TLS configuration every `ureq` call uses (the platform's
  certificate store, read once on first use). No module builds its own agent without it.
- **Phone bridge** (`bridge/`, only `sesync bridge …` runs it; protocol, pairing and security in
  `docs/BRIDGE.md`, flows in `docs/PROCESSES.md`): `server` (WebSocket, allowlist, E2EE handshake),
  `e2ee` (the channel: Orca's NaCl framing, or AES-256-GCM after the hybrid handshake), `hybrid` (X25519 +
  ML-KEM-768 handshake for sesync clients), `net` (allowlist), `rpc` (the served methods), `catalog` (conversations
  by project directory, read-only), `devices` (hashed device tokens, each a `phone` or a `machine`), `grants` (the `machines.*` RPCs and `devices.revoke`: the phone decides which machines see each other), `offer` (pairing offer v2), `keys`, `legacy_hellos` (the phone connections served, so none is played back),
  `herdr` (socket client; `ProcessMemo` keeps a listing's process reads while the panes are unchanged), `typing_pane` (the pane a key goes to, without a listing), `terminals`, `stream` (live terminal screens and the pane history behind them), `transcript` (chat view),
  `turns` (prompt claims), `start` (new sessions), `approvals`, `notify`, `ntfy`, `usage`, `files`, `git`,
  `pins`, `confine`, `uploads`, `dictation`, `voice` (voice mode: speech both ways while the user still speaks), `spoken` (what of an
  answer is said aloud), `opus`, `testkit`, `cli`.
- **Machines** (`machines/`, only `sesync machine …` runs it; commands in `docs/BRIDGE.md`): this machine as a
  client of other machines' bridges, speaking the phone's protocol. `store` (`machines.json`, owner-only; each entry's grant device id and local endpoint override, which a grant replacing the entry keeps; the name rule and `sanitize_name`),
  `client` (hello, auth, sealed RPCs), `attach` (a remote pane mirrored in this terminal), `tab` (the TUI's Machines tab: rows and the refresh worker; its state is `app/machines_tab.rs`), `cli`.
- **Terminal viewer** (`view/`, only `sesync view` runs it; docs/BRIDGE.md, "The terminal viewer"): `model` (what is known and what a
  key or click does, no I/O), `draw` (list, rail, tabs, session, dialogs), `pane` (a session's screen, history, scrolling and
  selection), `cells` (rows with colours), `input` (the viewer's key, mouse, pastes), `dialog`, `link` (the connection to one
  bridge), `here` (this computer's own bridge), `memory` (`viewer.json`).
- **Test-only today** (do not wire new features to these without a decision): `team_pull`
  (superseded by `team_pull_verified`), `team_conflict`, `divergence`,
  `harness::claude::compaction`.

`sesync-team/src` modules: `membership` (device keys, admin-signed list), `signed_records`
(record format v2), `session_keys` (data keys, wraps, session AEAD), `wrap`, `spaces`,
`auth` (tokens), `totp` (join), `lease`, `service` (rules), `http` (routes), `server`,
`pg` (store), `backup`, `metrics`.

## Invariants that must never regress

Each one has a test; if you change the area, keep the test and add one for the new edge.

| # | Invariant | Enforced in |
|---|---|---|
| 1 | The server never receives or parses session plaintext. | sealed push only, `server.rs`, DB-plaintext tests |
| 2 | One writer per conversation; the write must carry the exact granted lease version. | `lease.rs`, `service.rs::put_sealed_leased` |
| 3 | A record's sequence is its lease version and never goes down; a reader refuses a sequence below its floor. | `signed_records.rs`, `State::team_seen`, `team_pull_verified.rs` |
| 4 | A record is bound to its space, conversation and list version; moving or replaying it breaks the signature. | record v2 header + signature |
| 5 | Trust is anchored at join: the pinned admin key is the only thing that can widen the member list. A fetched list is re-verified on every use, must name this team inside the signed bytes, and is compared by its signed version. A join waiting for the admin holds the pinned key and no list. | `sealed::Trust`, `team_join`, `team_watch` |
| 6 | Only the admin admits: the admin-signed list is the roster, and every new version is built on the admin's machine from the list it verified, plus approved keys, minus revoked ones. Nothing joins by being enrolled; a new key waits as a request and its token opens no member route. | `team_cli` (approve/revoke/remove), `Service::enrol`, `Service::authenticate`, `tests/membership_admission.rs`, `team_lifecycle_e2e.rs` |
| 6a | The team code admits nothing by itself: it asks to join or re-authenticates a listed key bound to that machine. A join is signed by the private key of the entry it presents, checked before the code. A listed machine's key is never replaced through a join, a revoked or declined device is refused at every join, whatever KEM key its entry then carries, and a removed member is refused until invited again. | `Service::enrol`, `http::enrol` (`membership::enrol_message`), `Service::publish_trust_list`, tombstones |
| 6b | List versions only increase, and storing one applies it at once: dropped keys are tombstoned and their machines unbound. | `Service::publish_trust_list`, `/admin/list` |
| 6c | The roster stays inside the team: names, machines, requests and fingerprints only on `/admin/roster`; a member gets the signed key list on `/list`; a pending or revoked device gets no list, no ids, no records. | `http::roster`, `Service::authenticate` |
| 7 | Only marked sessions are pushed; a session is never pushed by accident. | `team_push::push_marked`, `State::marked` |
| 8 | Mirrors are derived data: never a source, never synced as a conversation. A copy recorded on any source counts, OpenCode ids included. | `State::mirror_keys`, `State::is_recorded_mirror`, `is_mirror` |
| 9 | The user's chosen mirror targets are the only places the daemon writes; empty means nowhere. | `Source::chosen_targets`, `mirror_write.rs` |
| 10 | Local writes happen only while holding the conversation lock; a locked conversation is skipped. Every copy's id aliases to the conversation's stable id, so a turn in any copy and the write share one lock. | `lock.rs`, `lock::write_alias`, `mirror_write.rs` |
| 11 | The canonical team copy is always the omp/Pi journal format, whatever harness it came from. | `team_sync::canonical_for_source` |
| 12 | A team push is considered only after the source is quiet: 20 s local, 120 s team (configurable). | `scan.rs`, `team_sync::is_due` |
| 13 | The change check hashes the plaintext, never the sealed bytes (sealing is randomized). | `team_sync::push_due` |
| 14 | Device keys, credentials and the admin key are owner-only files (`0600`); the admin private key never leaves its machine. | `device_keys.rs`, `team_join.rs`, `team_cli.rs` |
| 15 | A conversation's source moves only on a user prompt in a copy newer than every prompt of the source; changed bytes alone never promote. | `turn.rs`, `prompts.rs`, `Harness::newest_prompt` (each harness's prompt reader) |
| 16 | Bytes sesync did not write are never replaced or deleted without a verified archive copy; an archive failure refuses the write. An empty conversation never replaces a copy. | `mirror_write::preserve_foreign`, `archive_store::keep_before_replace`, `scan::journal_has_messages` |
| 17 | A merge never brings back an entry the daemon removed or the user deleted: the daemon adopts only keys it never held, the TUI saves only entries it created, and a session deleted in the TUI is forgotten by both (`deleted`) once it is gone. | `State::seen_keys`, `State::save_user`, `App::absorb_daemon_state`, `State::forget_deleted` |
| 18 | An OpenCode replace is proven importable in a throwaway store before the real session is deleted. | `harness::opencode::store::install_opencode` |
| 19 | A copy is all of its files: an Antigravity conversation is `<id>.db` plus `<id>.db-wal` (agy's live turns sit in the WAL). Change detection, fingerprints, archives and removal cover both, and sesync never creates `-wal`/`-shm` next to agy's file. | `mirror::copy_files`/`copy_hash`/`copy_stamp`, `Harness::files_of`, `harness::antigravity::store::read_only` |
| 20 | A retired harness (Gemini CLI) is only released, never deleted: its sources move to a surviving copy with the same conversation id, its targets and copies are dropped from the records, its files stay on disk. | `State::retire_harness`, `harness::RETIRED`, `bin/sesync.rs::release_records` |
| 21 | No glyph whose width terminals disagree on reaches the screen (emoji, variation selectors, private-use icons): session text is drawn through `display_safe`, and the finished frame is scrubbed, so one title cannot shift or garble the rest of the screen. | `session_cols::display_safe`, `session_cols::is_unsafe_glyph`, `ui::scrub_unsafe_glyphs` |
| 22 | The TUI never blocks on the network, a conversion or reading conversations: team calls, the conversation on screen and the list's titles run on worker threads and their answers are applied between frames. Listing reads file sizes and change times only; a title comes from the saved cache or the daemon's record until the worker has read it. | `team_actions`, `bin/sesync.rs::TeamJobs`, `request_team_pull`, `chat::worker::Worker`, `title_worker::Worker`, `manage::list_groups_deferred` |
| 23 | Every file sesync writes into a harness (a mirror, an imported team session) is filed where that harness lists the conversation's project. The folder rules are read from each harness's own source and live twice, in `harness/journal.rs` (`pi_bucket`, `omp_bucket`) and `sesync-conv/src/journal.rs`: change both together, and ship `sesync` and `sesync-conv` together (a mismatch makes every copy misplaced, so it is rewritten on every pass). | `journal::pi_bucket`/`omp_bucket`, `Harness::misplaced`, `Harness::folder_for_cwd`, `App::import_team_session` |
| 23a | A request to the team server is one transaction, and a database error anywhere in it is answered 503 with nothing written: a failed write never reads as done, a failed read never as "not there". | `Service::transact`, `pg.rs` (`noted`), `sesync-team/tests/store_failures.rs` |
| 24 | A team this machine can no longer use is never a dead end: a pull the server refuses says so (the team's card, the status line, the daemon log), never reads as an empty team, and "Leave a team" removes a revoked, removed or declined membership with its shares, or a team managed here. | `PullOutcome::error`, `team_actions::leave`, `App::left_team` |
| 25 | Two TUIs never overwrite each other's choices: a save writes only the shares and chosen targets changed in that process since it last read or wrote the file, a re-read takes every other choice from the file, and deletes are only ever added. | `State::user_base`, `State::save_user`, `State::absorb_user_choices`, `App::save_user`, `App::absorb_daemon_state` |
| 26 | A member-list change never hides a shared conversation for good: each machine re-seals, under the current list, every unchanged shared conversation whose stored record its own signature proves it wrote, once per list change; it never re-seals a record someone else wrote last, and never on the word of an unverified header. | `team_sync::needs_reseal`, `signed_records::authorship`, `State::team_list` |
| 27 | A team copy is never overwritten by a machine that lacks its completed turns: the push reads the stored copy under the lease, and writes only when this machine is the same or ahead of it (or the user chose "keep mine" for the exact copy they reviewed). Behind, diverged and unverifiable copies are held, and the hold is recorded. Change is judged on completed turns, never bytes or file times. | `team_sync::push_due`, `team_sync::check_stored`, `turns::compare`, `State::team_conflict`, `State::team_force`, `tests/team_sync.rs` (`a_behind_machine_never_replaces_newer_turns`, `a_diverged_copy_is_never_written_over`), `tests/turns.rs` |
| 28 | A copy written to a message-based harness (Claude Code, OpenCode, Antigravity) fits that harness's window: the compaction note and the newest whole turns, cut at a user turn so no tool call is split from its result, or the write is refused and the existing copy stays. The fit applies to the live window only; omp and Pi copies are whole files and are not fitted. | `Journal::fit`, `cut_points` (`sesync-conv/src/fit.rs`), `window::flags` (`sesync/src/harness/window.rs`), `sesync/tests/context_fit.rs` |
| 29 | A divergence choice never loses a copy: every choice except "decide later" keeps both turn histories reachable. Take theirs archives and reads back the replaced bytes before the file changes, refuses when the copy is no longer the one reviewed, keeps this machine's version as a fork, and records the replacement (`State::superseded`) before the change, so a turn-taking mirror answered at or before it is dropped, never promoted over the team copy. Keep mine pushes only the exact turns and team record reviewed. Forks install into omp. | `App::confirm_resolve`, `App::write_fork`, `App::run_pending_replace`, `team_import::replace_confirmed`, `State::supersede`, `turn::promote_changed`, `tests/team_divergence.rs` (`take_theirs_keep_mine_here_...`, `a_claude_mirror_answered_before_take_theirs_is_not_promoted_back_over_the_team_copy`) |
| 30 | The machine registry stores no session text, and a summary's version only moves forward: a stale, replayed or clock-skewed push is refused. A machine registers only under its own device box key, and an operator's `reach` is never moved by the machine's own report. | `sesync-team/src/registry.rs`, `Service::register_machine`/`put_summary`/`set_reach`, `sesync-team/tests/registry.rs`, `sesync/src/bridge/push.rs` |
| 31 | A queued prompt is typed at most once, and only into a pane the turn rule allows. The envelope opens only with this machine's device box key, is refused unless its signer is a listed device and its space and machine are this machine's, and an applied id is never applied again (the ledger notes it before typing and records the outcome before the ack, so a crash in between types nothing twice). A conversation another turn holds is refused, never typed over. The service stores the envelope, never opens it. | `bridge::mailbox::Applier`, `bridge::mailbox::Ledger`, `bridge::v3seal::open`, `rpc::submit_prompt`, `service.rs::queue_mail`/`check`, `sesync/tests/mailbox_live.rs`, `sesync/tests/mailbox_crash.rs`, `sesync-team/tests/mailbox.rs` |
| 32 | A recorded phone connection that the bridge has written down is not accepted again: over v3 never, and over the older channel its shared secret (not the client key, which has several spellings) authenticates once, across restarts; a frame opens once in its connection. Not covered, for devices that never spoke v3: a login the file does not have (`docs/BRIDGE.md`, Security). A revoked device is cut off within seconds, also when it only watches. | `bridge::legacy_hellos`, `bridge::e2ee::Channel::open`, `bridge::server::admit`, `sesync/tests/bridge.rs` (`a_recorded_phone_connection_played_back_types_nothing`, `a_recorded_phone_connection_under_another_spelling_of_its_key_types_nothing`, `a_revoked_phone_that_only_watches_a_terminal_is_cut_off`) |
| 33 | Of any number of claims at once exactly one wins, on a free conversation and on a stale one, and a harness whose claim is refused does not run its turn. A `phone` claim is the prompt of the one herdr pane it names and stops nothing there; an omp run holds its claim from the first model call to `agent_end`. | `sesync-lock/src/main.rs::guard`, `hooks/`, `sesync-lock/tests/lock.rs`, `tests/hooks.sh` |
| 34 | The terminal viewer acts on what the user sees: what is typed, clicked or pasted while a computer does not answer is never sent later, and a key typed with the one that closed the list does not reach the session. A selection never leaves the session. | `view::link::keep` (orders of a lost link are dropped), `App::typed`, `App::keys`, `view/link_tests.rs`, `view/model_tests.rs` |
| 35 | What is typed reaches only the terminal it was typed for. The pane remembered for a terminal counts only while the herdr server that listed it runs (the socket file tells): a herdr started again gives the same pane ids to other terminals. A call that types is never sent a second time because its answer is late. | `bridge::typing_pane`, `herdr::server_name`, `herdr::READS`, `typing_pane.rs` tests (`a_pane_id_another_herdr_gives_to_another_terminal_gets_nothing`), `herdr.rs` (`a_read_that_came_too_late_is_asked_again_and_a_key_never`) |

## Change recipes

**A team wire or record-format change** (highest risk: both sides must agree)

1. Change the shared crate (`sesync-team`) first; it is the single implementation.
2. If the record layout changes, do not edit magic `SR2` in place: use a new magic and keep
   the old-format refusal explicit. There is no production data to migrate, so a clean
   refusal is the migration.
3. Update the server route/handler and the client in the same commit-sized change.
4. Rebuild `team-server` (see above), update the live end-to-end test, then run **both**
   full suites.
5. Update `docs/ARCHITECTURE.md` (wire formats) and `docs/STATUS.md`.

**A membership change** (who may join, approve, revoke): the diagrams and the rules in
`docs/ARCHITECTURE.md` "Team membership and revocation" are the contract. Change them in the same
change as the membership code (`service.rs` enrol/settle/publish, `team_cli` roster commands,
`team_join` waiting), or do not change the behaviour.

**A new TUI mode**

1. Add a `Mode` variant in `app.rs`; dispatch it in the key handler.
2. Keep handlers pure where possible; terminal I/O stays in `ui.rs` (`draw_*`).
3. Add the draw function and register it in the draw match; keep the footer hint strings.
4. Add a test that drives key events and asserts state, not pixels (`tests/session_menu.rs`
   is the reference).

**A new harness or mirror target**

Prerequisite: `sesync-conv` converts it (`from-<id>` into the canonical journal, `to-<id>` back,
and a retitle verb if its title lives outside the conversation file). sesync then needs one
module and nothing else:

1. Write `sesync/src/harness/<id>.rs`, or `harness/<id>/mod.rs` when it carries its own store or
   CLI code, implementing `Harness`. Required: `id`, `icon`, `locate` (its own environment
   variables, with defaults), `present`, `newest_prompt` (turn-taking), `to_journal`, `id_in`,
   `install`, `rename`. A file harness adds `sessions` and `title`, plus `files_of`/`side_files`
   when a conversation is more than one file and `placed_by_cwd`/`misplaced` when copies are
   filed by project. A database harness returns `Kind::Store` and adds `rows`, `row_title`,
   `fingerprint`, `export`, `remove`, `copy_exists`. The TUI's conversation view (`chat`) reads
   the canonical journal from `to_journal` by default; override it when the store can be read a
   part at a time directly (a large transcript, a database). `harness/journal.rs` has the JSONL helpers.
2. Declare it in `harness/mod.rs` and list it in `ALL` (the picker's order).
3. Test its own reads and writes under `sesync/tests/` with a fake CLI and the real converter;
   never the real CLI. Stage the fake with `fake_cli::stage` (`sesync/tests/support/fake_cli.rs`), never by
   writing a script and `chmod`-ing it: a test that execs a file it just wrote races every forking test
   thread into ETXTBSY ("Text file busy").

The scan, turn-taking, mirror writes and cleanup, the team push, and the TUI's list, picker,
titles, renames, icons and the conversation view all come from the registry.

**Retiring a harness** (as Gemini CLI on 2026-06-18): delete its module and its `ALL` entry,
and add a `Retired` entry (its id and the shape of its conversation files) to
`harness::RETIRED`. Every load and merge already releases what an older run recorded for it
(`State::retire_harness`). Never delete its files.

**A new environment variable**

1. Read it with a safe default; a bad value must never panic the daemon.
2. Add it to the environment table in `docs/ARCHITECTURE.md`.
3. If it changes behaviour on a timer, add a pure function with tests (see `team_backoff.rs`).

## Handoff discipline

At the end of a work session, update `docs/STATUS.md`: what changed, suite counts, what is
deployed where, what is blocked, and the next action. Keep it under a screen. The next model
should be able to start from `AGENTS.md` → `ARCHITECTURE.md` → `STATUS.md` without reading
the git log.
