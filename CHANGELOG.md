# Changelog

## 0.3.0 — 2026-12-29

### New

- **`sesync view`**: a terminal viewer for the sessions of this computer and every computer in `machines.json`. A searchable list (folding to a six-column rail), tabs, and the open session live beside it. `Ctrl-Space` gives the list the keys and takes them back; every other key goes to the session. Mouse, pen, wheel and touch work as far as the terminal reports them; a lost link reconnects without sending keys typed meanwhile; `Ctrl+V` pastes this computer's clipboard.
- **Phone bridge hardening**: phones that speak protocol v3 use the hybrid channel (X25519 + ML-KEM-768 handshake, AES-256-GCM frames with counted frames), and a device that once spoke v3 is refused the older classical channel. At the first v3 login a device receives a new token inside the hybrid channel, and the old one stops working when the new one is used. A recorded connection of the older channel is accepted once at most. Login and unauthenticated peers are bounded before any work.
- **Pairing**: `sesync bridge pair` finds the machine's usable address, knocks at it as a phone would, and says what to run when none works. It names earlier devices with the same label (kind, pairing age, last login) and offers to revoke them. `sesync bridge devices` shows readable pairing age and each device's encryption.
- **Phone and machine features**: whole-chat search (`nativeChat.search`, `nativeChat.readHistory`), paged journals (long sessions stay within a small memory budget), voice mode both ways over the paired connection, dictation through Whisper with a fallback URL, file and folder transfer, clipboard images, cost questions as a card, session rename/close/resume/delete, queued prompts while an agent works, approval cards that show the whole command, and terminal viewport/mouse/pixel input handling.
- **Teams**: SR3 session records sealed to each listed device's ML-KEM-768 key (`sesync team reseal`, `sesync team close-sr2`), member lists that name their team inside the signature (`SML2`) and are compared by signed version, per-device tokens, and a team server where one request is one transaction (a database error is 503 with nothing written). Revoked and declined devices are refused at every join.
- **TUI**: the whole conversation in the preview and on `t` (scroll, search with `/`, `n`, `N`, jump between questions, stays put while the session grows). Only the end of a session is read to open it, so very large sessions open at once. Dialogs fit a small terminal; the Machines tab can attach or queue a prompt; the command palette's Files folder chooses the received-files folder.
- **CLI**: `sesync --help` lists every command and each command group has `--help`; usage mistakes print two lines; `sesync --status` explains an empty list at a terminal while scripts still read empty output; Machines tab says `idle` and `needs you` instead of the bridge's `waiting`/`blocked`.
- **Installer**: `install.sh` restarts the running daemon on upgrade; `--uninstall` keeps state and archive; `install.ps1` stops on a failed build. `packaging/place.sh` swaps an installed Linux copy after checking it and can go back with `--back`.
- **Site**: readable on a phone, captions render their markup, and the version shown comes from `sesync/Cargo.toml`.

### Fixed

- Lock: one winner among simultaneous claims, the omp claim is held to `agent_end`, and the phone claim passes only in its own pane.
- Converter: no turn, result or part is lost or reordered; parallel tool results stay on the active branch; OpenCode compaction keeps the live turns; the context fit counts only what the copy holds; damaged lines, missing blobs, hostile headers and reused call ids no longer stop or misplace a copy.
- Team client/server: member-list replay and re-join, pinned reach, lost summary replies, database failures, token scope and hash parsing.
- Bridge: a project's own files are read from the project folder; approval cards show every row of a command; a session an agent runs outside herdr is not deleted; a running omp is not matched to another omp's copy; a folder holding the bridge state zips without its own zip.
- TUI/daemon: a dialog acts on the session it was opened for; `take theirs` is refused when the copy changed; a failed copy backs off; save and delete are atomic enough for two TUIs; Windows `state.json` replace retries.
- Converter/AGY: a conversation agy has open is not replaced on Linux/macOS.
- Converter: a stale WAL beside an agy conversation no longer blocks a refresh on macOS; the CI live-test job builds the debug lock binary those tests use.
- Hooks: `claude-hook.sh` and shell hooks keep LF line endings on Windows; a refused claim stops an omp turn.

### Upgrade notes

- **Team server first**, then the admin's machine, then members. A member runs `sesync team reseal <team>` after upgrading; when it reports every record SR3, the admin runs `sesync team close-sr2 <team>`. An admin with teams created before member lists named their team runs `sesync team bind <name>` once per team.
- **Phones**: an app that speaks protocol v3 uses the hybrid channel automatically. An older app keeps working over the legacy channel until that device has logged in once with a v3 app; after that the legacy channel is refused for it. Update the app or pair it again.
- **Linux installs**: run `sh install.sh` again; it now restarts the running service. On a one-machine deployment where the install script may rewrite service settings, `sh packaging/place.sh` swaps binaries and can go back with `--back`.
- **Windows**: run `install.ps1` again; the hooks now have LF line endings.

## 0.2.0 — 2026-12-15

- Windows `state.json` replace retries, dependency security bumps, and the release publishing fix.

## 0.1.0 — 2026-11-08

- First public release: converter, lock, sync daemon, TUI, team sync, phone bridge phase 1 and the machine registry.
