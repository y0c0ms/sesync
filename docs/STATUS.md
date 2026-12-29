# Status

Snapshot, not truth. When this file disagrees with the code or the tests, the code and the
tests win, and you fix this file. Update it at the end of every work session. The history of
earlier sessions is in `git log`.

## State on 2026-12-29 (public v0.3.0 release)

| Item | What changed |
|---|---|
| **Release metadata** | Version `0.3.0` in all five crates, path deps and Cargo.lock files; `CHANGELOG.md`; README, docs/PROTOCOL.md, site (version from `sesync/Cargo.toml`) for what is new since 0.2.0. `site/polish` (dd38ed2a) and `cli/readable-output` (23a4afdb) merged, and `4e150731` (the phone caret) on top; `sesync --help` also names `view`. |
| **Tests (debug, sandboxed HOME)** | Before the last two fixes: protocol 11, lock 25, conv 142, team 276, sesync 1705 passed, 6 ignored; the only failure was `a_flood_from_the_owners_address_does_not_keep_him_out`, now fixed below. With the final test changes: `tests/bridge.rs` 61 passed on 4 cores (`taskset -c 0-3`), including the rewritten flood test (5/5 alone, about 1 s), and `tests/tui_pty.rs` 4 passed. The flood test now fills the door and completes the owner's hello before the second wave, one connection at a time (no wall-clock race), raises the test process's file-handle limit, and checks that recorded hellos cannot take the named places; removing the named-place protection makes it fail. `tui_pty.rs` uses the platform's `O_NONBLOCK` value (Linux `0o4000`, Darwin/BSD `0x4`), drains the screen while writing keys, and bounds every wait, pty write and child wait. The memory test measures `RssAnon` and passes. Earlier scripts passed: `hooks`, `install_rename`, `backup`, `place`, `install_package` (copy) and the v0.2.0 update. |
| **Builds** | Linux debug all crates built (tests and binaries run); Linux release built (`sesync-lock`, `sesync-conv`, `sesync`); Windows cross `cargo check --target x86_64-pc-windows-gnu --bins` passed for all five crates. The Windows release package and installer trial run on a private `windows-latest` runner (result in the handover).  Every `ci.yml` job has `timeout-minutes: 40`, so a hang cannot run for hours. |
| **Bridge default** | Live `bridge serve` on `0.0.0.0:17678` with no settings logs allowed networks of loopback, RFC 1918 private ranges and the shared VPN range (no public network); a stranger outside them is dropped before the WebSocket upgrade (`a_peer_outside_the_allowlist_gets_no_protocol_bytes` passes), and inside them still needs a paired device and hybrid login. Binding stays `0.0.0.0` for LAN phones; a public host should bind 127.0.0.1 or firewall it. |
| **install.ps1** | Both `install.ps1` and `tests/install_package.ps1` parse under PowerShell 7.4.6; the Windows package and installer trial run on a private `windows-latest` runner (fresh install, update from v0.2.0, `--help`, `--status`, `view --help`, uninstall keeps state; result in the handover). |

## State on 2026-12-28, night (typing delay; branch `sesync/one-latency`, in `sesync/one`, not installed)

| Item | What changed |
|---|---|
| **Typing in `sesync view`, attach and the phone** | 175 ms at the median, now 3 (one computer). Four causes: herdr's 100 ms poll for a late request, the same poll on the connection that holds a size, the reads per second a stream allows itself also for what is typed, and TCP holding small frames back. `docs/BRIDGE.md`, Typing delay. |
| **A key is one call to herdr** | Its pane is remembered while that herdr runs (`typing_pane.rs`, rule 35 in `AGENTS.md`); the cell size of a click is asked every 5 s, not at each; the viewer's size is set again beside the key. |

Measured in pseudo-terminals with a herdr and a bridge of their own, 200 keys each: `sesync view` and attach, `cat` and real spidair, 2.0 to 2.7 ms at the
median, 95 % within 3.8; with 40 ms of network 43 ms. A bridge whose pane writes all the time: 0.4 % of a core (0.3 before).
Tests (Linux, live herdr 0.9.5, `TEAM_REQUIRE_PG=1`): 2,153 passed, 1 failed, 6 ignored, and one more test since, which passes. The one,
`an_idle_bridge_stays_under_its_resident_memory_budget`, counts code pages of the debug program: a freshly copied file is over the budget with the code before
this too; the release program uses 10 MB. `a_flood_from_the_owners_address_does_not_keep_him_out` failed on this computer in other runs, with and without this change.
Not tried: a real phone, a real Ghostty, typing on a real Windows. Next: the operator installs it. Local echo in the viewer (step 3) is not needed for these numbers.

## State on 2026-12-28, evening (what the review of `sesync/one` found; branch `sesync/one-fix`, in `sesync/one`, not installed)

| Item | What changed |
|---|---|
| **Replay over the older channel** | `legacy-hellos` holds a hash of the shared secret, not of the client key, which has several spellings. What is still not covered: `docs/BRIDGE.md`, Security. |
| **`sesync machine`** | Asks for a new token only while its list can be written, and not for ten minutes after a failed save. |
| **`packaging/place.sh`** | In the repo now, with `tests/place.sh`. Copies and checks before it stops, starts both services on every exit, says whether they run. |

Tests (Linux, sandboxed HOME, live herdr 0.9.5, `TEAM_REQUIRE_PG=1`): 2,141 passed, 0 failed, 6 ignored, all crates; `tests/hooks.sh`, `install_rename.sh`,
`backup.sh`, `place.sh` pass. On the release file: the reviewers' scripts and the app code of 0.0.79 to 0.0.83. `place.sh` also with the real systemd
(units of its own). Not repeated on this file: attach and view in a real terminal. Next: the operator installs it (phone, PC, tablet, work PC).
Left: the app does not show the bridge's reason for `unavailable`.

## State on 2026-12-28 (one line; before the review; branch `sesync/one`, not installed)

The branches below are joined here: `sesync/viewer`, `attach-scroll-sesync` (with `scroll-sesync`, `fix/high-1` to `-6`,
`fix/read-1` and the review fix e25b70fe), `bridge/chat-memory`, `bridge/hub-crypto-5`. One program for every computer.

| Where two lines did the same | Kept |
|---|---|
| Waiting connections, revoked watchers, slow logins | The bridge's door (four reviews), not the 32 places of the fixes line. Added to it: a client key of the older channel logs in once (`legacy-hellos`), and a repeated frame is not opened. |
| Two programs writing one file | `bridge/file_lock.rs`, which gives up after 2 s; `lock_beside` waited without end and is gone. |
| The end of a chat | The paged reader (`journal_index.rs`), with the rule of `harness::journal::active_leaf`, which it did not have. |
| The spoken line | From the journal only, so the comparison with the screen's drawing went. |

Found and mended here: `sesync view` kept a session's old height when its window got lower (the on-screen keyboard).

**Order of upgrade:** `docs/STATUS.md` below, 2026-12-24: the team server first. A new program with an older server reads and
renews; approve, revoke and a new join wait for the server. The server that is deployed (31a88c9) refuses the `SR3` records every
program since 2026-12-06 writes, so sharing does not work there with any of them.

Tests (2026-12-28, Linux, sandboxed HOME, live herdr 0.9.5, `TEAM_REQUIRE_PG=1`): 2,138 passed, 0 failed, 6 ignored, all crates; `tests/hooks.sh`,
`install_rename.sh`, `backup.sh` pass. On the release file: crash-before-login, the scripts of the fourth review, attach as the tablet uses
it (26 checks, also old program with new bridge and the reverse), real spidair, omp, Claude Code and OpenCode, the app code of 0.0.81 and 0.0.82.
The Windows programs were only started under Wine.

Left: `bridge/agy-resume` is not in yet. The join in the login (`server.rs`) and `hub-crypto-5` have had no review by somebody else.
Not in: `cli/readable-output`, `tests/audit-on-high-6`. Two readers index journals (`chat/journal.rs`, `bridge/journal_index.rs`).

## State (new tokens of the phone bridge; branch `bridge/hub-crypto-5`, in `sesync/one`, not installed)

| Item | What changed |
|---|---|
| **Unused tokens** | One younger than 5 minutes is never pushed out. While all 32 of a device are that young, a login with its first token is refused (`unavailable`, 1013). `token_times` in `device-channels.json`; an unknown time counts as "given now". |
| **First use of a token** | `take_new_token` says what happened (now, before, gone). A token that ended in that moment is refused, and the log says so. |
| **`bridge pair`** | Each earlier entry of the same name shows its ID, kind, pairing and last login. Answers typed before a question are dropped. |
| **Price** | Whoever has the pairing code and fills the 32 places before the owner's phone logs in keeps it waiting until the device is revoked. |

Next: an independent review, then a build after sesync-0080. The app does not show its own device ID yet.

## State on 2026-12-28 (a long chat is paged; branch `bridge/chat-memory`, in `sesync/one`)

| Item | What changed |
|---|---|
| **Memory of a chat** | `nativeChat.readSession`, `nativeChat.subscribe` and `nativeChat.readHistory` read a journal through `bridge/journal_index.rs`: one pass keeps where the records lie, then only the page is read. The maps of the last four journals are kept and extended, so an older page and a new message no longer read the file. Frames and cursors are unchanged. |
| **Budget** | `tests/bridge_chat_budget.rs`: the real bridge, a made-up session of 200 MB, one open, ten pages, three new messages. Debug build before: 785 MB at the open and 1.9 GB at the end, 2.1 GB read for ten pages. After: 33 MB and 47 MB, 1.6 MB read. |
| **Not changed** | Claude, OpenCode and Antigravity chats are converted first, and `sesync-conv` holds the whole session while it does (its own process, once per source state). |

## State on 2026-12-27 (`sesync view`, the terminal viewer; branch `sesync/viewer`, in `sesync/one`, not installed)

On `bridge/hub-crypto-3` with the six attach commits of `attach-scroll-sesync` on top. New: `sesync/src/view/` and `sesync view`
(docs/BRIDGE.md, "The terminal viewer"). `sesync --tui` and `sesync machine attach` are unchanged.

| Item | What changed |
|---|---|
| **Viewer** | Layout A: list, tabs, the open session; the list folds to a rail of 6 columns, remembered. Key Ctrl-Space, a setting. |
| **Bridge** | `session.rename`; `session.pane.close` is open to a paired computer too; `worktree.ps` rows carry `stateSince`. A bridge from before works, without rename and close. |
| **Client** | Of the errors a login ends with, `unavailable` no longer reads as a refused pairing. |

Tried live in a real Ghostty against two bridges with their own herdr: real omp, Claude Code, OpenCode and nvim in a container with a
scripted model, real spidair, shells. Not run: macOS, Windows, a tablet with a pen, a real slow line. Left: pictures of a session
(the bridge does not carry them), a new session in a folder no conversation was ever in on a computer without any conversation.

Tests (2026-12-28, Linux, sandboxed HOME, no team Postgres): `sesync` 1557 passed, 1 failed; the 717 library tests also on the release
build. The one, `a_phone_lists_subscribes_types_into_and_watches_a_live_herdr_pane` (`tests/bridge.rs`), wants the layout's size for a
pane that the bridge holds at the phone's; it and `stream.rs` are the same on `bridge/hub-crypto-3`. Not run here: the suites of the other
crates (unchanged), `TEAM_REQUIRE_PG`. OpenCode starts no selection on a list number, in herdr alone as well.
Next: the operator tries it, then the branch joins the line of card attach-merge.
## State on 2026-12-26 (the whole conversation in the TUI; branch `scroll-sesync`, on top of `fix/read-1`)

The details pane and `t` ("Show transcript") show all of a session instead of its last 20 messages or the raw file:
`sesync/src/chat/` reads it from the end, indexes it only when the view goes back, and holds some hundreds of messages.
Scroll with the wheel, arrows, PgUp/PgDn, Home/End; `←`/`→` jump between the user's questions; `/`, `n`, `N` search all
of it; a view scrolled back does not move when the session grows. crossterm now
builds with `use-dev-tty`: its default reader left all but 1 KiB of a burst of wheel events unread until more input. `preview.rs` and `Harness::recent_messages` are gone
(`Harness::chat` replaces them). Design notes: `docs/ARCHITECTURE.md` "The conversation in the TUI".

Measured on a generated 160 MB journal (70,580 messages): end read in 2 ms, index 180 ms, 28 MB resident after a search.
Tests: daemon 1454 passed, 6 ignored (one is the 160 MB timing). Team-server tests needing Postgres were not set up.
Tested in a pty with sandbox sessions only. Not run: macOS, Windows, a real herdr swipe, a real OpenCode or Antigravity store.
Not installed. Left: on a narrow screen the list's tab bar is still cut at the right, as before.

## State on 2026-12-24 (the high findings of the full code read; branches `fix/high-1` to `fix/high-6`, one on top of the other)

On top of `bridge/voice-mode` merged with `review/sesync-2026-12` (`fix/high-base`).

| Branch | What changed |
|---|---|
| `fix/high-1-team-server` | One request is one transaction; a database error anywhere in it is 503 and writes nothing. A token from before a machine's last join is refused. `/admin/list` takes 1 MiB. A listing reads record headers only. CI runs every database test. |
| `fix/high-2-team-client` | A member list names its team inside the signature (`SML2`), and is compared by its signed version. Every HTTP call uses the platform's certificate store and proxy. The bridge follows the renewed token and the current member list, and goes on after a lost summary reply. The newest of several teams' copies is told by its turns. |
| `fix/high-3-bridge` | git reads a project inside a repository from the project's folder. An approval card shows every row of the command, or there is no card. A session an agent runs outside herdr is not deleted. A running omp is not matched to another omp's copy. A folder that holds the bridge's state zips without its own zip. |
| `fix/high-4-tui` | A dialog acts on the session it was opened for. "Take theirs" is refused when this copy changed since it was compared. A turn that went on is ahead, not diverged. A store session's copy that failed is tried again. |
| `fix/high-5-converter` | OpenCode parts keep their order; text that opens with `<` is kept unless it is one of Claude's own wrappers; every result of parallel calls is on the active branch; the turns an OpenCode compaction kept are in the live window; the fit counts only what a copy holds. |
| `fix/high-6-scripts` | Uninstall keeps the state and the archive. A failed database dump is never kept as a backup. Every daemon a test starts has a home of its own. |

**Order of upgrade:** team server first, then the admin's machine, then the members. An older server refuses an `SML2`
list, and an older client reads one as malformed and stays on the list it holds. An admin with several teams from before
runs `sesync team bind <name>` once for each.

Tests (2026-12-24, Linux, sandboxed HOME, `TEAM_REQUIRE_PG=1` with a throwaway Postgres and a freshly built `team-server`):
protocol 9, lock 23, sesync-conv 133, daemon 1375, team-server 267. One daemon test (`tests/bridge.rs`,
`a_phone_grants_a_machine_a_link_...`) timed out in the full run on a busy machine and passed five times out of five on its own.
Each fix has a test that fails on the code before it, except the new member list's effect on a summary (the interface
changed). `cargo check` for Windows passes. Not run: CI, macOS, the real harness CLIs.

Left: the bridge registers with the team once, at the start of `bridge serve`, so a service that is down then keeps the
team side off until a restart. Claude's `preservedMessages` after a compaction (no real transcript to read it from). A copy
another omp made within two minutes of this one's start, when that other omp has already quit, is still taken for this
one's. A revoked device is cut off within 2 s, or when a request it had running ends.

## State on 2026-12-23 (code review; branch `review/sesync-2026-12`, not merged)

| Item | What changed |
|---|---|
| **Hooks** | The omp extension stops a turn whose claim is refused (it had ignored the answer since the Node hook was retired). Both hooks let a prompt through that the bridge claimed as `phone`; the Claude Code hook blocked it. |
| **Windows archive** | v0.2.0's `claude-hook.sh` has CRLF line endings and fails in bash. `.gitattributes` keeps `hooks/*` and `*.sh` LF; `release.yml` and the Windows CI job refuse a hook with CRLF. The next release carries the fix. |
| **Lock** | Claim, release and sweep run under one file lock (`<locks>/.guard`): two claimers could both be told they won. |
| **Bridge** | A recorded phone connection cannot be played back (`legacy-hellos`), a revoked device that only watches is cut off, an unauthenticated peer is dropped after 10 s per step, and a queued prompt cut off by a crash is not typed twice. |
| **Device key** | Processes that start together make one key, not one each. |
| **Team service** | Revoked and declined devices are recognised by their signing and box keys, a team with a trust root refuses a plaintext `/record`, a lease key cannot collide between teams, and token signatures are compared in constant time. No schema change. |
| **Docs** | README: how to install, and that every device of a team can prompt a machine registered with it. |

Tests (2026-12-23, Linux, sandboxed HOME, `TEAM_REQUIRE_PG=1` with a throwaway Postgres and a freshly built `team-server`):
protocol 9, lock 23, sesync-conv 128, daemon 1308, team-server 255; 0 failed. `tests/hooks.sh` and
`tests/install_rename.sh` pass. Each behaviour fix has a test that fails on v0.2.0, except the token comparison and `install.ps1` (parsed, not run). The three `tests/bridge.rs` tests that failed
here before: the herdr one expected the layout's size for a pane held at the phone's viewport, and is corrected; the two
that run the real omp now need `HS_E2E=1`, as every other test that starts a harness does, and were not run.

Open, for a decision: whether any device of a team should be able to prompt a machine registered with it, or only the
devices of that machine's member; ML-DSA signatures; the phone's channel (classical until the app speaks the hybrid
hello); TLS to the team server (`rustls` with `ring` offers no ML-KEM key exchange).

## State on 2026-12-15 (v0.2.0 release; branch `v0.2.0-prep`)

| Item | What changed |
|---|---|
| **Version** | `0.2.0` for the five crates (`sesync`, `sesync-conv`, `sesync-lock`, `sesync-protocol`, `sesync-team`) and their path dependencies. The release is a tag `v0.2.0`; `release.yml` builds and publishes it. |
| **`state.json` on Windows** | `State::save` tries the rename over `state.json` again, for about one second, when Windows answers access denied, sharing violation or lock violation (5, 32, 33). A reader that holds the file open (the `/resume` sesync tab) no longer makes the save fail or hides the tab. Any other error is returned at once. Tests: `state::tests` (three: a busy replace is retried, a replace that stays busy gives up after its last try, a non-busy error is not retried). |
| **Lock files** | `serde_json` 1.0.154 to 1.0.157 (RUSTSEC-2026-0649, -0650, -0659) and `serde` 1.0.229 to 1.0.230 (the 1.0.229 crates were yanked). `cargo audit --deny warnings` had failed on `main` since 2026-12-07 in four lock files; this clears it. Lock files only, no source change. |

Not done: `machines.json` for the peer names in spidair's `/resume` tab (#34 follow-up). sesync writes `machines.json` only for bridge pairings, and that file holds device tokens; a team-shared session has no sharer name in sesync's state. Writing names into the pairing file, or another file for them, is a decision left open.

### Tests (2026-12-15, Linux)

- `sh build-test.sh` stops at `bridge` (`tests/bridge.rs`): `a_phone_lists_subscribes_types_into_and_watches_a_live_herdr_pane`, `an_approval_card_denies_without_running_and_approves_by_running_the_tool` and `finished_and_needs_input_reach_the_app_stream_and_the_ntfy_topic` fail on this machine. The same three fail with `src/state.rs` reverted to `main`, so they are not caused by this change.
- The full `cargo test --no-fail-fast` of `sesync`: 485 lib tests pass, and `bridge::dictation::tests::an_unreachable_server_is_reported` failed once under load and passed alone three times (a port race, not this change). Every other test binary passes.
- `sesync-team`, `sesync-conv`, `sesync-lock` and `sesync-protocol`: pass.

## State (bridge chat mapping; branch `bridge/chat-mapping`, PR open, not merged)

| Item | What changed |
|---|---|
| **Pane mapping** | A tab's Open-in-herdr tag is evidence only for the agent that runs the tagged conversation's harness. A spidair pane in a tab that once opened an omp conversation was shown as that omp conversation ("omp: Main agent", "can't find this conversation"). Now it is a pane-only worktree, shown as `spidair`. Several claims on one pane: the pane's own session before a mirror copy before a fallback, then the harness equal to the pane's agent, then the newer (`terminals::claim_rank`). |
| **`worktree.show`** | The `worktree.ps` row of the selector (conversation or pane-only); `worktree_not_found` otherwise. Was `method_not_found` (47 calls in the live log). |
| **`session.tabs.activate`** | `{tabId, focused:false}` for a terminal of the worktree; `tab_not_found` otherwise. Does not focus the pane (the desktop focus is the operator's). Was `method_not_found` (8 calls). |
| **Notifications burst** | The ntfy publish sends `Cache: no` (ntfy otherwise keeps each push 12 h and sends it to every new subscriber). A catch-up with an untrusted cursor (none, zero, or another process's epoch) returns only the last 5 minutes, the latest per worktree. A trusted cursor's repeats collapse to the latest per (kind, pane). The in-app stream applies the 60 s (kind, pane) dedupe too (`Hub::raise`). |
| **Suites** | `sh build-test.sh` passes: protocol 9, lock 22, sesync-conv 128, daemon 1275, team-server 244; 0 failed. |

Not verified: the operator's live catalog with the bridge restarted (the diagnosis read the real state from a copy and the live herdr socket, read-only). The spidair pane's own session (bab93cd6) is not visible to the bridge: its process argv is the bare `spidair` and spidair reports no session to herdr, so that pane stays a pane-only worktree until spidair names its session. The 43 notifications: the bridge sends no history on subscribe (tested); the likeliest source is ntfy's cache of the pushes sent before #72, which the app reads on a new subscription. To confirm: count the cached messages on the topic (`GET <ntfy>/<topic>/json?poll=1&since=all`, with the token).

## State (bridge machine-page fixes; branch `bridge/machine-page-fixes`, not merged)

| Item | What changed |
|---|---|
| **Every herdr pane listed** | `terminal.list` (no selector) returns every pane, agent or shell, each with its worktree id, folder, agent and state. A pane no conversation claims is a pane-only worktree (`terminals::Place`, `pane_worktree_id`): `worktree.ps` lists it and `session.tabs.list` answers with its panes. `terminal.read`/`send`/`subscribe` accept every handle returned. |
| **Folder-started panes** | A tab from `session.tabs.createTerminal` on a project appears at once under the project id it was asked with, with its agent status. |
| **ntfy flood** | Pushes are deduplicated per event kind and pane for 60 s, and a refusal holds all pushes for `Retry-After` (else exponential, up to 15 min); one failure line per hold (`ntfy::Pusher`). The in-app stream is not deduplicated. |
| **RPC log** | One stderr line per phone call: method, worktree or terminal, `ok`/`error <code>`, ms. |
| **Suites** | `sh build-test.sh`: 1667 passed, 0 failed. |

## State on 2026-12-05 (the mailbox, Phase 2; branch `sesync/mailbox`, not merged)

| Area | State |
|---|---|
| **Mailbox (new, Phase 2)** | A viewer queues a sealed prompt for an outbound-only machine (`sesync machine prompt <machine> <text>`, `--conversation`, `--wait`). The service holds it (caps, dedupe, expiry, rates; a removed device's mail is dropped). The machine's check loop (60 s; 10 s while an agent works or waits; 3 s fast mode) opens it with its device box key, checks the signer is a listed device, and types it once through the phone's turn rule. The outcome (`sent`, `locked`, `not_open`, …) is recorded before the ack and carried in the next summary. The live suite (`sesync/tests/mailbox_live.rs`, real team-server and Postgres) proves exactly-once typing and the held-turn refusal. |
| **Envelope (`v3seal`)** | ML-KEM-768 with the handshake's derivation, AES-256-GCM, a signature inside the sealed plaintext. Shared vectors: `sesync/tests/fixtures/v3seal/vectors.json`. |
| **Config** | `version: 2`. New keys `machine.checkSeconds`, `busyCheckSeconds`, `fastSeconds`, `fastWindowSeconds`, `link` (default off). A key that needs a later version is refused with its name. |
| **Commands** | `sesync bridge mailbox status|seen`. The phone's two-operand `sesync machine prompt` is unchanged. |
| **Reach** | An inbound connection is a notice and never flips `reach` to two-way (§13.1 #2). Only an operator action does. |
| **Deviation** | v3seal opens with the device box key, which Phase 1 publishes as `box_pub`. Design §6.2 named `server.key`, which is never published. |
| **Verified 2026-12-06 (branch head: this commit)** | `sh build-test.sh` passes (all four crates): protocol 9, lock 22, sesync-conv 128, daemon 1291, team-server 251. With `TEAM_TEST_PG` and `TEAM_SERVER_BIN` set (`TEAM_REQUIRE_PG=1`): sesync 1291 passed in 124 test binaries; sesync-team 251 passed. New this phase: `sealed_client` SR3 and SR2-transition tests (3), `team_reseal` 6 (fake server), `sr2_closed` 4 and the Postgres restart test (sesync-team), `close_sr2` parse 1, `session_sr3` and `session_vectors` shared vectors (2), `team_reseal_live` 1 (the real team-server: close refused, reseal, read back, close, 426). |

### Remaining gaps, named (not silently skipped)

1. **Summary wrap, option A: built (2026-12-05).** Summary records are `SR3`: the data key is wrapped per listed device
   to its ML-KEM-768 key (SHA-384, AES-256-GCM). Every device's entry carries its KEM key (1248 bytes; legacy 64-byte
   entries still parse). Shared vectors: `sesync-team/tests/fixtures/sr3/vectors.json`, opened by both crates.
   **Upgrade note (format change for existing teams):** after this build, each device makes its KEM key on its first
   start and publishes it at its next registration. The admin then runs `sesync team sign-keys <team>` once, which
   signs every published key into the list (checked against the device's signature). Until then a machine's summary
   push is refused, naming the device with no KEM key, and viewers refuse an `SR2` summary.
2. **Session records, option B (Phase 2b): built (2026-12-06).** New team session records (push, leases, `/record`) are
   `SR3` (ML-KEM-768 per listed device, the same container and binding); a device without a KEM key is refused by name,
   with no classical fallback. `SR2` still opens for reading during the transition. `sesync team reseal <team>
   [--dry-run]` re-seals each stored `SR2` record as `SR3` (member-side, under the lease, resumable). `sesync team
   close-sr2 <team>` (admin) closes the team once no `SR2` record is left: then an `SR2` write is refused with `426`.
   The close refuses while any `SR2` record remains. Schema 4 (`sr2_closed` table) on Postgres.
   Design §11 Phase 2b; §13.1 #5 B. **Operator sequence after the upgrade:** every machine upgrades; a member runs
   `sesync team reseal <team>` (`--dry-run` first); when it reports every record SR3, the admin runs `sesync team close-sr2 <team>`.
3. **TUI "queue a prompt" row: built.** `p` on the Machines tab opens a prompt line for the selected conversation's
   machine; enter queues it on a worker thread (the TUI never waits on the network), and the answer shows between frames.
   It sends to the selected row's conversation (its worktree id, which the summary carries as the session id), and the
   end-to-end test `mailbox_live::a_prompt_typed_in_the_tui_is_queued_and_typed_once_into_its_pane` drives it through
   the team server to the target's pane.
4. **Admin revoke** (`POST /v1/admin/machines` with `action: "revoke"`) still answers `501`. Removing the device from
   the team is the revocation, and it drops that machine's mail.
5. **`sesync-protocol`** is not published (§13.1 #7).

## State on 2026-12-04 (machine registry, Phase 1; branch `sesync/machine-registry`, merged with the v0.1.0 release line)

### What works

| Area | State |
|---|---|
| Sync between harnesses | omp, Pi, OpenCode, Claude Code and Antigravity CLI (`agy`) copies kept in step; turn-taking moves the source to the harness answered in; bytes sesync did not write are archived before a copy is replaced. |
| Lock | `sesync-lock` claims per turn through the omp/Pi extension, the Claude Code hook and the OpenCode plugin; agy has no hook (the daemon still claims for its own writes). |
| TUI (`sesync --tui`) | Sessions, Team and Machines tabs; command palette (ctrl+p, also the inbox folder for received files); share picker; divergence dialog with five choices; "Open in herdr" (`o`). Runs as a herdr popup too. |
| Teams | Sealed records on a team server (`sesync-team`, Postgres); join by 6-digit code, admin approval by fingerprint, revoke, leave. A behind copy is caught up by "take theirs" without writing a fork. |
| Phone bridge | `sesync bridge serve` speaks the Agent Hub app's (Orca-based) protocol: conversation list, transcripts, live terminal, prompts, approvals, images, file transfer, dictation (optional whisper server), ntfy push (optional), plan usage. Settings in `<bridge dir>/settings.json`. |
| Machines | `sesync machine add/list/attach/prompt/read/send/get/endpoint/remove`: one machine drives another's conversations through its bridge, once the phone (or a manual pairing) grants it. |
| **Machine registry (new, Phase 1)** | `sesync bridge serve` registers this machine with the team service (`/v1/machines/register`), reports `reach` (first non-loopback inbound connection, or `sesync bridge reach` as the operator), and pushes a sealed, signed session summary when its sessions change (`/v1/machines/summary/put`). `sesync machine list` and the TUI Machines tab read `/v1/machines/list` and the summary version: an `outbound-only` machine a viewer cannot dial is listed with its last-seen and "no summary yet" or its version. No route can type, attach or deliver anything. |
| Service schema | A versioned migration runner (`schema_migrations`, `PgStore::migrate`) that applies steps in order and refuses a database newer than the binary; new `machines` and `summaries` tables. |
| Wire contract | New crate `sesync-protocol` (serde only) shared by service and client; `/v1/protocol` declares `features: ["registry","summary"]`; coded errors (`bad_reach`, `bad_key`, `stale_summary`, `no_summary`, …). Documented in `docs/PROTOCOL.md`. |
| **Windows UI fixes (2026-12-04)** | A session whose first turn pasted a block is no longer titled `<attachment>`: the shared journal title rule skips markup, and everything inside a markup block, and refuses a name record that is only markup (`<attachment>`), so the title comes from the first line someone typed. A turn that is **only** a pasted block (a handoff pasted through omp's large-paste menu, nothing typed outside it) is named after the block's first non-empty line, with a leading markdown heading marker dropped, so a row that showed "untitled" gets a name; only an empty block stays "untitled". Store roots are joined from whole components, so the preview's File line shows native separators (`…\.omp\agent\sessions\…` instead of `…\.omp/agent/sessions\…`) on Windows; the same one-line fix covers the Pi, spidair and OpenCode defaults and the state directory. |

### Tests (2026-12-04, Linux, sandboxed HOME, `TMPDIR=/tmp`)

- `sh build-test.sh`: 1610 passed, 0 failed, 2 ignored.
- Live team suite (`TEAM_REQUIRE_PG=1`, real Postgres and a real `team-server` binary): 1231 passed, 0 failed, 2 ignored.
- Windows cross-build after the merge: `cargo build --release --target x86_64-pc-windows-gnu --bins`
  succeeds (`sha256 b4697f85fe598d80f8501a5d47520e88eb9b4967e90799c1e11a9bb5b6363f6c`).
- `cargo audit --deny warnings` and `cargo deny check` are clean on all five lock files. Getting
there meant: the yanked `pin-project-lite` 0.2.18 and `sha2` 0.11.2 bumped to 0.2.19 and 0.11.3; the
unmaintained `rustls-pemfile` gone, because `ureq`'s `native-certs` feature (which reads the store
through it) is replaced by `http_agent`, the same platform store through `rustls-native-certs` 0.8;
and RUSTSEC-2026-0620 (`curve25519-dalek` 4.1.3, pinned by `crypto_box` 0.9) accepted with its
reason in `deny.toml` and `sesync/.cargo/audit.toml` / `sesync-team/.cargo/audit.toml`, tracked in
[#1](https://github.com/y0c0ms/sesync/issues/1) — everything here is x-only multiplication, which
the advisory excludes, and its AVX-512 backend is nightly-only, while these crates build on stable.
`sesync`'s own X25519 multiplication moved to `curve25519-dalek` 5.1, past the patch.
- An idle `sesync bridge serve` measures 18712 kB resident (budget in `tests/bridge_resources.rs` now
  24 MB: 18428 kB locally and 20768 kB on the GitHub runner crossed the old 20 MB line, which the
  registry client and rustls for `wss://` machines account for as code pages, not idle work).
- The merge with the v0.1.0 release line kept the release line's security bumps (rusqlite 0.43,
  zip 9, `url`, `rustix`) and its macOS `SO_RCVTIMEO` fix, and the branch's `sesync-protocol`
  crate; the tree was reviewed for a public release (no private addresses, hostnames, tokens or
  operator paths: grep plus gitleaks, whose only hits are test fixtures and lock checksums).
- Since the last snapshot (the pasted-block title fallback): `sesync/tests/titles.rs` gains
  `a_turn_that_is_only_a_wrapped_block_is_named_by_the_blocks_first_line` (the session seen on
  Windows: an `<attachment>` block holding a `# Handoff: …` heading, nothing typed outside it),
  `an_empty_wrapped_block_leaves_the_session_unnamed` and
  `the_block_line_is_used_only_when_nothing_was_typed_outside_it`;
  `sesync/tests/title_worker.rs` gains `a_row_left_untitled_by_the_older_block_rule_is_read_again`
  (the title cache is format version 3, so a row the older rule left "untitled" is read again).
- The two Windows UI fixes before this one: `sesync/tests/titles.rs` gains four cases
  shaped like a real omp journal (a wrapped paste with the operator's question under it; a turn
  that is only the block; the next turn supplying the name; a name record holding the marker),
  `sesync/src/harness/mod.rs` gains `every_store_root_is_joined_from_whole_components`, and
  `sesync/tests/title_worker.rs` gains `a_cache_written_by_an_older_rule_is_discarded_and_its_files_read_again`
  (format version 2, so a name read by the older rule is read again rather than shown).
- New: `sesync-protocol` unit tests; `sesync-team/tests/{registry,summary,migrate,v1_http}.rs`
  (rules, coded routes, admin route, migration runner against real Postgres); `sesync` tests
  `machine_registry.rs` (fake HTTP: header, retry, protocol, `bridge reach`), `registry_e2e.rs`
  (real router, two devices, one outbound-only machine, sealed summary opened by a viewer),
  `doc_examples.rs` (the docs' JSON decodes and the README config loads strictly),
  `registry_restart_live.rs` (kill and restart the real `team-server` on a throwaway Postgres
  schema: the stored summary survives, an old version is refused, an unchanged restart re-pushes
  nothing), and unit tests for settings, the summary fingerprint, the pusher's debounce/dirty retry
  and the reach tracker.
- Windows cross-build: `cargo build --release --target x86_64-pc-windows-gnu --bins` in `sesync/`
  succeeds (`target/x86_64-pc-windows-gnu/release/sesync.exe`); the 2026-12-04 UI builds are
  `sha256 be117f4f4d6849e203294fbb36f6e25c052a7c0576999b6e521dacbe80d2f27e` (the markup and path
  fixes) and `sha256 2920274e288f4f02364005b7b07115c829cf7dc48c1bcc6071cba3f39214c568` (the
  pasted-block title fallback), both copied by hand to the Windows machine.
- CI (`.github/workflows/ci.yml`) builds and tests Linux and macOS on pushes to `main` and on pull
  requests, runs the team server against a real Postgres, and builds plus smoke tests Windows;
  `audit.yml` runs `cargo audit`.

### Published

- GitHub release `v0.1.0`: Linux x64 (built in a Debian 12 container, glibc 2.36 or newer,
  smoke-tested on Ubuntu 24.04) and Windows x64 (cargo-xwin, smoke-tested under Wine) archives with
  `SHA256SUMS`, packaged the way `release.yml` does. No macOS archive: at the time of the release
  GitHub Actions was not running for this repository, so `release.yml`, `ci.yml` and `pages.yml`
  were driven by hand.
- Project page `https://y0c0ms.github.io/sesync/`: served from the `gh-pages` branch (a build of
  `site/`) until Actions runs; then switch Pages to "GitHub Actions" and `pages.yml` deploys it.
- The GIFs are recorded by `site/demo` (see `make-demo.sh`'s header).

### Not verified

- Windows and macOS outside CI: the login-start paths, attach in Windows Terminal, and machine
  prompts/registry pushes from a Windows host.
- A real phone for the newest bridge methods; real Claude, OpenCode or agy resumes.
- A deployed service behind a reverse proxy: WebSocket passthrough is a Phase 3 concern, and the
  TLS cost of one fresh connection per check through an inspecting proxy is unmeasured.
- The Phase 1 end-to-end summary test runs the real router in-process over a real socket (the
  repository's pattern); the `TEAM_SERVER_BIN` lifecycle tests cover the same routes through the
  real binary, but no test deploys the container.
- The Windows path guard (`every_store_root_is_joined_from_whole_components`) only separates the two
  spellings where '\' is the separator, and the `sesync` lib test target does not build for
  `x86_64-pc-windows-gnu` (unix-only test code elsewhere in `src/bridge`), so it runs on
  Linux/macOS CI and its Windows verdict was checked by hand under wine.
- The two Windows UI fixes before the pasted-block fallback were confirmed from a Windows
  screenshot and the build; no session was re-read on Windows after them (that needs a harness
  store on that machine). The pasted-block fallback is held to a journal shaped like a real omp
  session (an `<attachment>` block holding a `# Handoff: …` heading) as a test fixture; the Windows
  verdict on a real store is still to be taken.

### Next action

`sesync/machine-registry` is merged into `main` (pull request #67, merge commit `5fe53fdd`, all
five CI jobs green, the branch also pushed to the private remote), and `main` carries the v0.1.0
release line. Still to be confirmed on a real Windows machine: copy the build carrying the
pasted-block fallback (sha256
`2920274e288f4f02364005b7b07115c829cf7dc48c1bcc6071cba3f39214c568`), start it once, and check that
the handoff-only session is listed by its heading instead of "untitled".

### Not in this phase (design phases 2–5)

Mail, prompts, checks, tickets, presence, the temporary socket and `sesync.mux.v1`, notification
sinks, machine revocation (`501 feature_disabled`), the phone app. The
summary is the only thing a machine publishes, and it is sealed with the existing `SR2` format.

### Deliberate deviations from the design

- `SESYNC_CA_FILE` is **refused** with a message naming the variable instead of installing a custom
  root: this release uses the operating system's certificate store (`http_agent`, through
  `rustls-native-certs`), and a second TLS configuration is not shipped. Silently ignoring the
  variable would be worse.
- The client's retry waits are fixed (200/500/1000/1800 ms), not full-jitter: deterministic attempt
  counts are what the test asserts. Jitter arrives with the check loop (Phase 2), where many
  machines share one service.
- `machine.catalogRefreshMs` drives the summary pusher; the notification watcher keeps its own
  `CATALOG_REFRESH` (5 s), because it is about herdr events, not summary freshness.
- `sesync bridge serve` registers at startup once; a refused registration logs and leaves local
  clients working. A later re-registration on a feature change is Phase 2.

### Open decisions (from the design, §13)

- The default check interval and whether an automatic `reach` flip is wanted at all (Phase 1 keeps
  one non-loopback connection as the proof, and `operator` sticky).
- Whether the permanent `link` should exist; whether a per-machine viewer deny list is wanted.
- The summary's classical data-key wrap as the package's stated posture.
- Publishing `sesync-protocol` to crates.io, and a config `version` bump for every new key.
- An agy lock hook, once agy exposes turn events.
