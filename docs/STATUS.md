# Status

Snapshot, not truth. When this file disagrees with the code or the tests, the code and the
tests win, and you fix this file. Update it at the end of every work session. The history of
earlier sessions is in `git log`.

## State on 2026-12-04 (machine registry, Phase 1; branch `sesync/machine-registry`)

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

### Tests (2026-12-04, Linux, sandboxed HOME, `TMPDIR=/tmp`)

- `sh build-test.sh`: 1601 passed, 0 failed, 2 ignored.
- Live team suite (`TEAM_REQUIRE_PG=1`, real Postgres and a real `team-server` binary): 1222 passed, 0 failed, 2 ignored.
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
  succeeds (`target/x86_64-pc-windows-gnu/release/sesync.exe`).

### Not verified

- Windows and macOS outside CI: the login-start paths, attach in Windows Terminal, and machine
  prompts/registry pushes from a Windows host.
- A real phone for the newest bridge methods; real Claude, OpenCode or agy resumes.
- A deployed service behind a reverse proxy: WebSocket passthrough is a Phase 3 concern, and the
  TLS cost of one fresh connection per check through an inspecting proxy is unmeasured.
- The Phase 1 end-to-end summary test runs the real router in-process over a real socket (the
  repository's pattern); the `TEAM_SERVER_BIN` lifecycle tests cover the same routes through the
  real binary, but no test deploys the container.

### Not in this phase (design phases 2–5)

Mail, prompts, checks, tickets, presence, the temporary socket and `sesync.mux.v1`, notification
sinks, `mailbox.key`/`kem_pub`, machine revocation (`501 feature_disabled`), the phone app. The
summary is the only thing a machine publishes, and it is sealed with the existing `SR2` format.

### Deliberate deviations from the design

- `SESYNC_CA_FILE` is **refused** with a message naming the variable instead of installing a custom
  root: this release uses the OS certificate store (`native-certs`), and a second TLS configuration
  is not shipped. Silently ignoring the variable would be worse.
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
