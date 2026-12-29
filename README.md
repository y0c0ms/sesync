# sesync

Keep several AI coding harnesses working on the same conversation.

Project page, with recordings of the TUI, the herdr popup and machine prompts: <https://y0c0ms.github.io/sesync/>.

## What's new in 0.3.0

- **`sesync view`**: one terminal window for the sessions of this computer and of every paired machine, with a list that folds to a rail, tabs, search, mouse and pen support, live reconnect, and clipboard paste.
- **Phone bridge**: the current app speaks the hybrid channel (X25519 + ML-KEM-768, AES-256-GCM); a device that once spoke it is refused the older classical channel, and its token is renewed inside the hybrid connection. Pairing finds a working address, checks the bridge, and names earlier devices with the same name before making a code.
- **Longer chats and more on the phone**: whole-chat search, paged journals for very long sessions (a 200 MB session stays within tens of MB), voice mode both ways, dictation with a fallback server, file and folder transfer, queued prompts while an agent works, session rename/close/resume/delete, and cost questions as a card.
- **Teams**: post-quantum SR3 session records (ML-KEM-768) with `team reseal` and `team close-sr2`, team-bound signed member lists (`SML2`), per-device tokens, and a server whose requests are atomic (a database error is 503 and writes nothing).
- **TUI**: `t` opens the whole conversation full-screen with scroll, search and question jumps; large sessions open at once; dialogs fit small terminals; the Machines tab attaches and queues prompts; the command palette's Files folder chooses where received files go.
- **Installer and CLI**: `install.sh` restarts a running daemon on upgrade and `--uninstall` keeps state and archive; `packaging/place.sh` swaps an installed copy and can go back; `sesync --help` lists every command and errors fit two lines; Windows hooks keep LF line endings.
- **Reliability**: one lock winner among simultaneous claims, the omp lock held to `agent_end`, converter fixes for ordering, parallel tool calls and compaction, and `sesync view`/attach keyboard and size fixes.

See [CHANGELOG.md](CHANGELOG.md) for the full list and upgrade notes.

You can start a conversation in oh-my-pi (omp), continue it in Pi, pick it up in OpenCode, and then resume it in Claude Code. sesync keeps each harness's copy of the conversation in step with the others, and makes sure only one harness writes to a conversation at a time.

## How it works

Three parts cooperate (diagrams of the whole flow, with any harnesses X, Y and Z:
[docs/ARCHITECTURE.md, How the main logic works](docs/ARCHITECTURE.md#how-the-main-logic-works)):

1. **One source, copies elsewhere.** A conversation's source is the harness where it is live; every harness the user chose for it gets a converted copy, called a *mirror*. Answering inside a copy moves the source there (turn-taking), and the other copies follow. Mirrors are derived data, and bytes sesync did not write are archived before anything replaces them.
2. **A converter (`sesync-conv`, Rust).** The omp/Pi journal is the interchange format; the converter reads and writes the OpenCode, Claude Code and Antigravity formats through it. Images are inlined when moved to Pi. Reasoning content is kept for omp, Pi, OpenCode and Antigravity, and dropped for Claude Code, which signs its reasoning blocks and cannot accept ours.
3. **A lock (`sesync-lock`, Rust) and a sync daemon (`sesync`, Rust).** A conversation is locked while a harness is taking a turn. The lock is claimed when the turn starts and released when it ends, so an idle conversation holds nothing. The daemon rebuilds mirrors when their sources change and skips any conversation that is currently locked.

The lock is enforced inside each harness:

| Harness | Hook |
|---|---|
| omp and Pi | `hooks/omp-lock-shim.ts`, a thin omp extension that forwards events to `sesync-lock hook`. Claims on `turn_start` (stops the turn on refusal), holds the claim for the whole run and releases at `agent_end` (unless the run goes on) and at session shutdown. |
| Claude Code | `hooks/claude-hook.sh`, wired to `UserPromptSubmit` (claim, block on refusal) and `Stop` / `SessionEnd` (release). |
| OpenCode | A plugin that claims on `chat.message` and releases on `session.idle` and `session.deleted`. |
| Antigravity CLI (`agy`) | None yet (sesync ships no agy hook). The daemon still claims the conversation's lock for every write, refuses to refresh a copy agy holds open (retried later), and archives any agy turn it would replace. |

A refused claim blocks the prompt and names the holder, so two harnesses never write the same conversation at once. A
prompt sent from a phone is claimed by the bridge before it is typed, and the hooks let it through.

## Layout

```
sesync-lock/   sesync-lock: claim / release / check / resolve / sweep / list
sesync-conv/   sesync-conv: inspect / ids / to-pi / to-omp / to-opencode / to-claude / to-antigravity / from-*
sesync/        the sync daemon and manage TUI
sesync-team/   team sync core (sealed records, leases, member list, the machine registry) and team-server
sesync-protocol/  the machine wire types shared by the service and its clients (serde only)
hooks/         per-harness lock hooks (omp+Pi extension, Claude Code shell hook)
skills/        agent skills (SKILL.md) for models that work through the bridge; copy one into your agent's skills directory
docs/          architecture, status, research notes
```

## Documentation

- [AGENTS.md](AGENTS.md) — how to work in this repo: safety rules, build and test commands,
  module map, invariants.
- [docs/PROTOCOL.md](docs/PROTOCOL.md) — the machine protocol v1: registry, `reach`, the sealed summary.
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) — design, trust model, wire formats, routes,
  persistence.
- [docs/BRIDGE.md](docs/BRIDGE.md) — the phone and machine bridge: commands, settings, protocol, security.
- [CHANGELOG.md](CHANGELOG.md) — what changed in each release, and upgrade notes.
- [docs/STATUS.md](docs/STATUS.md) — last known state, deployment, open decisions.

## Requirements

- Rust (stable), only to build from source.
- The harnesses you want to sync: omp, Pi, OpenCode, Claude Code, Antigravity CLI (`agy`).
  Gemini CLI was retired on 2026-06-18 in favour of Antigravity: sesync moves Gemini-era records
  to a surviving copy on its first start and never touches a Gemini file.

## Install

**From source** (Linux, macOS). Needs only Rust:

```sh
git clone https://github.com/y0c0ms/sesync && cd sesync
sh install.sh                # sesync, sesync-conv and sesync-lock into ~/.local/bin, the hooks into ~/.local/share/sesync
sh install.sh --uninstall    # removes what it added; your choices and the archive stay
```

It also starts `sesync --watch` at login (a systemd user service on Linux, a launch agent on macOS); `--no-service`
leaves that out, and `--prefix DIR` installs elsewhere. On Windows, run
`powershell -ExecutionPolicy Bypass -File install.ps1` (per user, no administrator rights; `-Uninstall`, `-NoService`).

**From a release.** [Releases](https://github.com/y0c0ms/sesync/releases) has archives for Linux x64, macOS arm64 and
Windows x64, with a `SHA256SUMS` file. Check the sum, then put the three programs in `bin/` together in one folder on
your `PATH`. The archives hold no installer, so nothing starts at login: run `sesync --watch` yourself. The Linux
build needs glibc 2.39 or newer (Ubuntu 24.04, Fedora 40, Debian 13); on an older system build from source.

## Configuration

The daemon reads these environment variables. All are optional.

| Variable | Default | Purpose |
|---|---|---|
| `SESYNC_DIR` | `~/.local/share/sesync` | State, locks, logs |
| `OMP_AGENT_DIR` | `~/.omp/agent` | omp data |
| `PI_AGENT_DIR` | `~/.pi/agent` | Pi data |
| `OPENCODE_DB` | `~/.local/share/opencode/opencode.db` | OpenCode database |
| `ANTIGRAVITY_CLI_HOME` | `~/.gemini/antigravity-cli` | Antigravity CLI store (`conversations/<id>.db`) |
| `AGY_BIN` | `%LOCALAPPDATA%\agy\bin\agy.exe`, else `agy` on PATH | Only decides whether Antigravity is offered as a target; never run |
| `SESYNC_CONV` | beside `sesync`, else `~/.local/bin/sesync-conv` | Path to the converter |
| `SESYNC_CONFIG_DIR` | `~/.config/sesync` | Team credentials, device key and admin key |
| `SESYNC_TEAM_URL` | unset | Team server for `team create`/`join`; a joined team remembers its own server |

The full table, including the team trigger and poll settings, is in
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Usage

```sh
sesync --once      # run one sync pass and exit
sesync --watch     # run continuously (SESYNC_POLL seconds apart)
sesync --status    # show current state
sesync --tui       # manage sessions: list, rename, delete
```

The TUI lists sessions with TITLE, MIRRORS, SYNCED, TEAM and UPDATED columns, the harness shown as
omp, pi, claude, opencode or agy. MIRRORS shows each chosen copy: `pi` once it is written, `pi?`
while it waits for its first write, `pi~` while the conversation is open in that harness (the
daemon retries by itself), and `pi!` when its last write failed. SYNCED shows the age of the oldest
good write to every chosen copy (`ok` until that time is known), or `waiting` or `failing`. On a
narrow terminal the columns go in this order: TEAM, UPDATED, MIRRORS, SYNCED. At 120 columns or
more a details pane shows the selected session and, per copy, when it was last written or why it
failed. Below that is the session's conversation, newest at the bottom, updating by itself when
the session changes, so a new message shows up without a key press; shift+up/down or the wheel
over the pane scrolls back through all of it. `t` (or "Show transcript" in the session menu) gives
it the whole screen: your messages, the answers and each tool call on one line, all the way to the
first message. There the wheel (a swipe, through herdr), the arrows, PgUp/PgDn and Home/End scroll,
`←` and `→` jump between your questions, `/` searches the whole conversation with `n` (older) and
`N` (newer), and Esc goes back. A view scrolled back stays where it is while the session grows. Only
the end of a session is read to open it, so one of hundreds of megabytes opens at once. The tab bar says when the daemon last ran a pass and how many copies are in place or
failing. Deleting a session (ctrl+d twice opens a dialog naming what goes and what stays; ctrl+d,
Enter or `y` there deletes) removes its file and its row; its copies in other
harnesses stay and are listed as sessions of their own. A session gone outside sesync (its file
deleted, or its OpenCode row) is listed by its name with `(missing)`, and deleting that row only
forgets it. Emoji and icon glyphs
in titles are left out of the display, because terminals draw them at different widths; the stored
title is unchanged. The mouse selects a row, the wheel scrolls the list (or the preview, over the
details pane), and a double-click works like Enter. Two TUIs can be open at once (two terminals):
each saves only the choices made in it (shares, mirror targets, deletes), so neither overwrites
the other, and each shows the other's choices as soon as the state file changes.

Open in herdr. The session menu's first row, or `o` in the list, opens the selected session in
herdr (a terminal multiplexer for coding agents). If a herdr pane already runs the session, its tab
is focused. Otherwise a new tab opens in the session's own directory and types the harness's resume
command into it: `omp --resume`, `claude --resume <id>`, `opencode --session <id>`. Pi's
`pi --session` is unverified, and Antigravity has no resume command here. Outside herdr the TUI says
so and stays open. To open the TUI as a popup from herdr, with `sesync` on herdr's PATH, add this to
`~/.config/herdr/config.toml`:

```toml
[[keys.command]]
key = "ctrl+alt+s"
type = "popup"
command = "sesync --tui"
description = "sesync: open a session"
width = "90%"
height = "85%"
```

Team commands. `join` and `renew` run on a member's machine; every other command runs on the
admin's machine (the one that created the team, which holds the admin key) and also needs
`SESYNC_ADMIN_TOKEN_FILE`:

```sh
sesync team create <name> [--member <m>]
sesync team invite <name> <member>
sesync team join <name> --member <m>        # a new device waits for the admin; prints its fingerprint
sesync team renew <name>
sesync team roster <name>                   # listed devices and waiting requests, with fingerprints
sesync team sign-keys <name>                # sign the encryption keys devices published (after an upgrade)
sesync team reseal <name> [--dry-run]       # re-seal old records as SR3 (run on a member after upgrading)
sesync team close-sr2 <name>                # refuse SR2 records once none is left (admin, after reseal)
sesync team bind <name> [--yes]             # an older team of an admin with several: sign its list with the team's name
sesync team approve <name> <member> <machine> [--fingerprint <fp>]
sesync team decline <name> <member> <machine>
sesync team revoke <name> <member> <machine>
sesync team remove <name> <member>          # every device of the member; refused until invited again
```

Only the admin admits a device: a join with the team code asks, and `approve` (after comparing the
fingerprint the member reads from their own `join`) signs the device into the member list. The
daemon starts syncing on its own once the device is approved. `revoke` and `remove` take effect at
once and the revoked key is refused at every later join, so nobody re-scans the QR when someone
leaves.

The same work is available in the TUI (`sesync --tui`) on the command list (ctrl+p), with no
environment needed. "Start a team" asks for the team, its members (the people allowed to join,
comma-separated: include yourself to sync this machine too, and invite others later), the admin
token file and the server. An empty field shows a made-up example; it is never used as a value,
so Enter on an empty required field is refused. It then shows the one-time authenticator QR on a screen of its own, black on white, with the
setup key below it for typing. An 80 by 24 terminal holds the code; a smaller one says the size it
needs and shows the key. With `NO_COLOR` set the code is drawn in the terminal's own colours with
the light modules painted, which reads the right way round on a dark terminal. The machine that
started a team remembers it (team, server and token file path in `config/admin/teams.json`), so
"Team members" and "Invite a member" work there from then on, before it joins the team itself.
"Join a team" asks for the server, the team, your member name, this machine's name and the 6-digit
code, and shows the fingerprint to read to the admin. The Team tab shows, per team, where this
machine stands: listed, waiting for the admin with its fingerprint, or refused by the server (the
device was revoked or its member removed) with the server's reason. "Leave a team" removes this
machine's membership: a revoked one, or a join the admin declined (the server answers a declined
key exactly as a pending one, so that join keeps saying it waits). It unshares every session from
that team and takes the sessions only that team's pulls brought over off the Team list (one
another team holds too stays, as that team's copy); the team and its sessions on the server are
untouched. The
same picker can stop managing a team started here. Enter twice confirms. On the Team tab, `i`
imports the selected session into omp, in the folder omp lists for the session's project, unless
omp already holds that session. The share picker also lists a team a session is still shared
with after this machine left it, so that share can be untied.

In the members dialog, `a` approves the selected waiting request, `d` refuses it, `r` revokes a
listed device and `m` removes a member. Every change takes two presses on the same row; moving the
cursor or pressing another key cancels it. Approval sends the fingerprint the member read, so the
server refuses a request that changed. The admin's own key cannot be revoked or removed from the
dialog. `t` switches between teams when more than one is configured.

### Phone and other machines (the bridge)

`sesync bridge serve` lets a phone app (Agent Hub, built on Orca's mobile protocol) and your other machines reach
this machine's conversations: list them, read each transcript, watch and type into its herdr pane, answer
approvals, send files, and start or resume sessions. Pair a phone with `sesync bridge pair`: it finds
this machine's address and shows a QR code. The bridge only accepts paired devices from loopback and private networks by
default, over an end-to-end encrypted channel (hybrid X25519 + ML-KEM-768), and refuses web pages. Defaults and per-machine
values (endpoint, allowlist, the names of a proxy or DNS entry in front of it, push notifications, dictation) live in `~/.config/sesync/bridge/settings.json`.

From a machine that another has granted (the phone's "can see" switch, or a pairing made by hand), `sesync machine`
works with that machine's conversations:

```sh
sesync machine list [<machine>]                         # its conversations and their state
sesync machine attach <machine> <conversation> [--open] # its pane, live in this terminal
sesync machine prompt <machine> <conversation> "<text>" [--open] [--wait]   # a prompt turn; --wait prints the answer
sesync machine read <machine> <conversation> [<count>]  # its last messages
sesync machine send <machine> <file>  /  get <machine> <path>               # files, folders as zip
```

`sesync view` puts them all in one terminal window: a list of the sessions of this computer and of every machine above,
who needs you first, tabs, and the open session live beside it. Ctrl-Space goes to the list and back, a click does the
same, and « folds the list to a narrow rail. Every other key goes to the session.

`prompt` is how an agent on one machine hands work to an agent on another; `skills/prompt-agent-over-bridge` tells
an agent how to use it. Details: [docs/BRIDGE.md](docs/BRIDGE.md).

### List a machine you cannot dial

A machine that accepts no inbound connection — a laptop behind a corporate proxy, a host whose owner opens no port —
can still register with the team service, publish its session list and take prompts. It opens every connection itself.

**Every device in the team can send it prompts.** The machine asks the service for queued prompts (every minute, more
often while an agent works) and types each one into the pane of the conversation it names, as a paired phone would. A
prompt is sealed to the machine and signed, and only a device the team's admin approved is accepted, but that means any
member's: add `machine.team` only on a machine whose agents you would let every member of that team drive. Leave the
entry out and the machine is not registered, not listed, and takes no prompts.

The machine needs a joined team and one settings entry. In `<config>/bridge/settings.json` (default
`~/.config/sesync/bridge/settings.json`):

```json
{ "version": 1,
  "machine": { "name": "laptop-b",
               "team": { "url": "https://team.example.com" } } }
```

Start its bridge as usual (`sesync bridge serve`). It registers itself `outbound-only`, and the watcher pushes a
sealed summary whenever its sessions change. `machine.name` defaults to the hostname; `machine.team.space` and
`machine.team.credential` are only needed when the machine belongs to more than one team.

From any machine in the team:

```sh
sesync machine list                 # saved machines, then the team registry with reach, last seen and summary
```

The TUI's Machines tab (`sesync --tui`, then `m`) shows the same rows: every registered machine, its reach, when it
was last seen, and whether it has pushed a summary yet.

A machine is `outbound-only` until you say otherwise. When its bridge accepts a first connection from outside, it logs a
notice and changes nothing. To let viewers dial it, or to take that back:

```sh
sesync bridge reach two-way --direct-endpoint ws://laptop-b.example:6768
sesync bridge reach outbound-only
```

The service is authoritative either way. `GET /v1/protocol` tells a tool what the service speaks; the route shapes,
codes and limits are in [docs/PROTOCOL.md](docs/PROTOCOL.md).

Inspect the lock and converter directly:

```sh
sesync-lock list                    # held locks
sesync-lock check <session-id>      # exit 0 if free, non-zero if held
sesync-conv inspect <file.jsonl>    # summarise a journal
sesync-conv ids <file.jsonl>        # list session ids in a journal
```

## Caveats

- **Platform status.** CI builds and tests on Linux, macOS and Windows on every pull request. The Windows and macOS login-start paths have only run in CI, not in a real login session yet.
- **Claude Code sources** are converted by `sesync-conv` (`from-claude` and `to-claude`). The Python session-migrate dependency is no longer used.
- **A crashed harness can leave a lock.** Locks record the harness pid and are swept when the daemon starts. Run `sesync-lock sweep` to clear stale locks manually.
- **Lock failure policy.** If `sesync-lock` is missing, the hooks fail open with a notice. The daemon's divergence guard is the backstop.

## Running the tests safely

`sh build-test.sh` and plain `cargo test` never start a real harness CLI (omp, OpenCode,
Claude Code) and never open your real session stores; every test uses a temporary sandbox.

Tests that drive real CLIs are opt-in. Run them only on an isolated machine or container,
with no access to your real session stores or model credentials:

```sh
HS_E2E=1 sh build-test.sh                         # also run tests that start real CLIs
HS_E2E=1 HS_REQUIRE_CLAUDE=1 cargo test --manifest-path sesync/Cargo.toml --test claude_resume
```

## Acknowledgements

Session conversion in `sesync-conv` is inspired by
[session-migrate](https://github.com/xhluca/session-migrate) by Xing Han Lu (xhluca), MIT licence.
The ideas taken from it are:

- one shared event model (message, tool call, tool result, thinking, compaction) that every
  harness is read into and written out of, with calls and results linked by id;
- the native tool-call and thinking shapes it documents for Claude Code, Pi, omp and OpenCode;
- its conversion rules: pair every tool result with its call, never move signed thinking, count
  every dropped item, and never modify the source session.

No session-migrate code is included in sesync; `sesync-conv` is a separate Rust
implementation. Research notes are in [docs/research/session-fidelity.md](docs/research/session-fidelity.md).

## License

MIT. See [LICENSE](LICENSE).
