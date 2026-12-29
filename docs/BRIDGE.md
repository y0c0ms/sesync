# Phone bridge (`sesync bridge`)

A WebSocket server that lets the Orca-derived Android app (agent-hub) pair with this machine and work
with its sesync conversations: list them, read each transcript, open its herdr pane live, type prompts, answer approvals, send images, start sessions and receive notifications. Phase 2 adds the chat, approval, image, new-session, notification and usage methods.
Phase 1 (agent-hub, native host screens, option A). The app renders the host screens itself; the bridge
serves data RPCs only. Only the `sesync bridge` subcommand runs any of this. The daemon, the TUI and the
team client never load it.

Orca is MIT-licensed (stablyai/orca). Its protocol is read from the source of the Orca phone app
(`mobile/src/transport/*`, `mobile/src/session/*`, `src/shared/rpc-contract/*`,
`src/main/runtime/rpc/methods/terminal/*`). The shared contract with the app is
the section "Wire contract" below and the app's `src/shared/rpc-contract/*`.

## Commands

| Command | What it does |
|---|---|
| `sesync bridge pair [--endpoint ws://HOST:PORT] [--label NAME]` | Pairs a new device. Names the devices that already have this name, each with its ID, its kind (a computer that the phone let in, or a device paired with a code), when it was paired and its last login, and, in a terminal, offers to revoke each. An answer typed before its question does not count. Finds the address, checks that the bridge answers there, and prints the `agenthub://pair?code=` link and its QR code. The device token is in that output and nowhere else. |
| `sesync bridge serve [--listen ADDR:PORT] [--allow CIDR,…] [--herdr-socket PATH] [--ntfy-url URL] [--ntfy-topic NAME] [--ntfy-token-command CMD] [--no-ntfy] [--usage-every SECONDS] [--omp PATH] [--no-usage]` | Serves in the foreground until Ctrl-C. Defaults: `0.0.0.0:6768`, allowed networks loopback, private and shared-VPN ranges, herdr socket `$HERDR_SOCKET_PATH` else `$HOME/.config/herdr/herdr.sock`, ntfy off (topic `agents` once a server is set), plan usage every 600 s from `omp`. |
| `sesync bridge devices` | Lists paired devices: id, kind (`phone` or `machine`), label, how long ago each was paired, and which encryption it uses (see Changing over). Never prints tokens. |
| `sesync bridge revoke <device-id>` | Removes a device. Its token is refused on the next frame, and a connection it has open ends within a few seconds. No restart. |

`--endpoint` is the address the pairing offer tells the phone to dial (`ws://HOST:6768`): the machine's LAN or VPN
address that the phone reaches. With no flag, `endpoint` from the settings file is used. With neither, `pair` lists this
machine's addresses, VPN first, then the home network, without those of containers, clusters and virtual machines
(`phone_address.rs`). It knocks at each on port 6768 as a phone does; the connection comes from that same address, so
it also shows whether the bridge lets that network in. One that works is taken, several are asked about in a terminal
and refused elsewhere, with the commands to choose from. When none works, it says what to run and makes no code. A
named address that does not answer gets a note, not a refusal: a public name may be out of reach from the machine
itself. A QR code that does not fit the window is not drawn; the link is there in any case. Nothing here opens a firewall port: the host's firewall decides what is reachable.

### Settings file

`~/.config/sesync/bridge/settings.json` (the bridge state directory, `$SESYNC_CONFIG_DIR/bridge`) holds this
machine's values, all optional: `endpoint`, `allow`, `hosts`, `ntfyUrl`, `ntfyTopic`, `ntfyTokenCommand`, `whisperUrl`,
`whisperModel`, `whisperLanguage`. A flag wins over the file, and for dictation the `SESYNC_WHISPER_*` variables do
too. An unknown field or broken JSON stops the bridge with the file's name, so a typo never falls back silently.

`hosts` lists the names a client may ask this machine for beside its own addresses, its hostname (also with `.local`) and
loopback: `["sesync.example.net"]`, or `"sesync.example.net:8443"` for one port. A reverse proxy, a DNS name, a port
forward or a container address needs an entry here; anything else is refused with 403 and a line in the log that names it. The
proxy must pass on the name it was asked for (nginx: `proxy_set_header Host $host;`, which is not its default). One that puts the
bridge's own address there gives every app a 403, since the app's `Origin` then names another host than `Host`.
The hosts of `endpoint` and `machine.directEndpoint` count too, and `sesync bridge pair --endpoint ws://NAME` adds the name
by itself. The file is read when an unknown name knocks, so no restart is needed. A sesync from before this key refuses a
file that has it: take it out before going back to an older version.

Version 2 of the file (`"version": 2`) adds the machine's mailbox timing, under `machine`. A file that names
one of these keys while its own `version` is lower is refused, and the error names the key and the version that
introduces it:

| Key | Default | Meaning |
|---|---|---|
| `machine.checkSeconds` | `60` | idle check interval, 30 to 60 (`SESYNC_CHECK_SECONDS`) |
| `machine.busyCheckSeconds` | `10` | check interval while an agent here is working or waiting; `0` turns the heuristic off, otherwise 5 to 60 |
| `machine.fastSeconds` | `3` | check interval for `fastWindowSeconds` after activity, 1 to 60 (`SESYNC_FAST_SECONDS`) |
| `machine.fastWindowSeconds` | `60` | how long fast mode lasts, 1 to 600 |
| `machine.link` | `false` | keep a socket open for a two-way machine behind NAT; stored now, used with the socket (Phase 3). The work machines stay outbound-only |

With no file the defaults are generic: no endpoint, an allowlist of loopback, the three RFC 1918 private ranges and the shared VPN range (`100.64.0.0/10`)
(loopback, the private ranges, the shared VPN range), no ntfy push and no dictation.

```json
{ "endpoint": "ws://10.0.0.3:6768", "allow": "10.0.0.0/24,192.0.2.0/24,127.0.0.0/8",
  "hosts": ["sesync.example.net"],
  "ntfyUrl": "https://ntfy.example.net", "ntfyTopic": "agents", "ntfyTokenCommand": "cat ~/.config/ntfy-token",
  "whisperUrl": "http://10.0.0.3:8080/v1/audio/transcriptions" }
```

`serve` takes the sesync-lock binary and its claim directory from the same environment the daemon uses
(`SESYNC_LOCK`, else the binary beside `sesync`; `SESYNC_LOCK_DIR`, else the stored locks directory). If
the lock binary is not installed, prompts are sent without a claim, as the daemon's own writes are.

`serve` also runs the phase-2 background work. Push needs an ntfy server (`--ntfy-url` or `ntfyUrl`) and a token command (`--ntfy-token-command` or `ntfyTokenCommand`); without both it is off and the log says which is missing. The token command runs once at startup (20 s limit). Its output is the publish token and is never logged; a failure leaves push off and says why. `--no-ntfy` turns push off. Plan usage runs `<omp> usage --json` every `--usage-every` seconds (no model call); `--no-usage` turns it off. `SESYNC_USAGE_FIXTURE=<file>` makes the refresh read that file instead of running omp; the e2e backend uses it. The notification watcher follows herdr's agent-status events (see Notifications).

Exit codes: 0 success, 2 usage, 1 failure (as in `sesync team`).

### Machines: this machine as another machine's client

`sesync machine` uses another machine's bridge the way the phone does, so a machine sees and drives the
conversations of the others.

| Command | What it does |
|---|---|
| `sesync machine add <name> <pairing link>` | Saves a pairing made on the other machine with `sesync bridge pair --endpoint ws://ITS-ADDRESS:6768 --label <this machine>` (the `agenthub://pair?code=` link or the offer JSON), then checks that it answers. A name is 1 to 32 letters, digits, `-`, `_` or `.`; adding it again replaces it. |
| `sesync machine list [<name>]` | For each machine, its conversations as its bridge lists them: state (the open pane's, else `closed`), title, harness, project directory, worktree id. |
| `sesync machine attach <name> <conversation> [--open]` | Mirrors the conversation's pane in this terminal and types into it. The conversation is named by its worktree id, its title (any case), or a part of the title that fits only one; two that fit list their ids. One not open there is refused unless `--open` is given, which resumes it in that machine's herdr first, as the phone's Resume: a bridge that misses an open pane (an older one, or a pane it cannot place) would otherwise start a second agent on a running conversation. Attach draws on the main screen, and the pane's history (the stream's `history` events, see Terminal streams) goes into this terminal's own scrollback, in colour: scroll back as through any output (in a herdr tab, herdr's scrolling). The bridge holds the pane at this window's size while attached (`viewport`, as the phone: full width, nothing cut) and gives it back on every way out; a resized window is followed (`terminal.updateViewport`). When the pane is bigger than the window (somebody else used it last, or herdr has no size override), the status line says first how many columns or rows are cut and how to see them; typing takes the size back. A program that uses the mouse (a spidair pane: the bridge declares its modes, see Terminal streams) keeps its history itself, so there attach reports the mouse and every event goes to the pane (at the pane's own row in a window smaller than the pane): clicks, the wheel, the right button. A left drag is told apart by how it starts, since a pen, a mouse and a touchpad report a swipe and a drag alike (a finger in ghostty reports no motion at all): quickly up or down, it scrolls, one wheel step a row; sideways first, or after holding the button 300 ms, it selects in the pane, and the text the program copies arrives on this machine's clipboard (OSC 52, and `wl-copy` under Wayland), wrapped lines joined, borders and the side panel left out. A selection resting on the first row or the status line scrolls while it rests there. F12 gives the mouse to this terminal (its own selection) and back. The mouse and terminal modes are put back on Ctrl-], on SIGTERM, SIGHUP, SIGINT or SIGQUIT, and when the connection is lost. A lost link (a bridge restart, the network gone, a sleeping laptop: pings unanswered for 20 s) is made again by itself: the last screen stays, the status line says so and for how long, tries come after 1, 2, 4, 8 and then every 15 s (soon after a bridge said `restarting`), keys typed meanwhile are not sent and the status line says that once back, and Ctrl-] leaves at any time. Attach ends only when the pane was closed there, the pairing was revoked, or the user leaves; technical errors go to `attach.log` in sesync's state folder. Opened from the TUI (`--then-list`), the tab then shows the Machines list again with how it ended. Ctrl+V (and an empty paste, a terminal's answer to a picture on the clipboard) pastes the clipboard of this machine, never the other one's: text as a bracketed paste, an image uploaded with `clipboard.startImageUpload`/`appendImageUploadChunk`/`commitImageUpload` (as the phone does) and its path put into the prompt; a clipboard that cannot be read is said and nothing is pasted. A paste from the terminal itself goes to the pane whole. The terminal's cursor is put where the pane's is, with its shape (the stream's `cursor` events; hidden where the window does not show that cell, and with a bridge or herdr that does not report it). Run inside a herdr tab, this is a remote terminal tab. |
| `sesync machine remove <name>` | Forgets the machine here. Its device stays paired there until `sesync bridge revoke` on it. |
| `sesync machine endpoint <name> <ws://address>` / `--clear` | Dials that machine at this address from here instead of the endpoint its pairing or grant names (a tunnel such as wireproxy's `ws://127.0.0.1:16768`). Kept when a phone grant replaces the entry, since the phone only knows the address it dials; `--clear` goes back to the paired endpoint. `list` shows both. |
| `sesync machine send <name> <file or folder>` | Uploads a file (a folder as a zip) into that machine's inbox folder and prints the path it landed at. A name that is taken gets a number; nothing is overwritten. See File transfer. |
| `sesync machine get <name> <path there> [<folder here>]` | Downloads a file, or a folder as a zip, from that machine into a folder here (default: the current directory). Nothing is overwritten. See File transfer. |
| `sesync machine prompt <name> <text> [--conversation <id or title>] [--wait[=<seconds>]]` queues a prompt
for a team machine through the team service's mailbox (Phase 2; see "The mailbox" below). It needs a team on this
machine. The target is the one conversation open on that machine, or the one named with `--conversation`; it is
refused when none or several are open. The machine's mailbox key must verify under its device key in the team's
signed list before anything is sealed. The prompt is typed within one check interval, once, through the phone's turn
rule; `--wait` (default 600 s) prints the outcome from the machine's summary. The older form,
`sesync machine prompt <name> <conversation> <text | ->`, still goes over the phone protocol.

`sesync machine prompt <name> <conversation> <text \| -> [--open] [--wait[=<seconds>]]` | Sends a prompt turn to that conversation's agent: `terminal.send` with `enter`, the phone composer's call, so the other bridge claims the conversation in sesync-lock for the turn, prompts a detected agent through herdr's agent API, and refuses a pane waiting on a question (`agent_waiting_on_prompt`) or a conversation whose pane no longer runs its agent. `-` reads the text from stdin. A closed conversation is refused unless `--open` is given, which resumes it there first (`session.tabs.createTerminal`, as attach `--open`): under its own session, never a fresh one, and refused when its agent already runs there. `--wait` polls `worktree.ps` every 2 s until the agent is no longer `working` and its transcript has an assistant answer newer than the one before the prompt, then prints that answer (`Settled::Answered`); a `blocked` agent or the time limit (default 600 s) exits 1 with what to do. This is how an agent on one machine hands work to an agent on another: `skills/prompt-agent-over-bridge`. |
| `sesync bridge mailbox status` | This machine's KEM key fingerprint, its check timing, link setting, and when it last checked. Reads files only. |
| `sesync bridge mailbox seen` | The prompts this machine finished, oldest first: time, outcome, prompt id (the last 512). |
| `sesync machine read <name> <conversation> [<count>]` | Prints the conversation's last messages (default 10, at most 200), oldest first: role, text, and each tool call by name; tool output is left out. Reads `nativeChat.readSession` by the conversation's journal session id: `worktree.ps` rows carry it as `sessionId` (also for a closed conversation); a bridge too old to list it answers only for an open pane, through `session.tabs.list`. |

`machines.json` sits in `$SESYNC_CONFIG_DIR` (default `~/.config/sesync/`), `0600`, written atomically: it holds
each machine's endpoint, public key and device token (replaced by the one the other machine gives at the first login, see Changing over), and for a granted link the id of its grant (`grantDeviceId`; null for a pairing made by hand) and the local override (`localEndpoint`, absent when none). Attach reads the JSON terminal stream (full repaints), draws each repaint cut to the window with the bottom rows kept and autowrap off (a pane the bridge cannot hold at this window's size is cut at the right), and sends keys as `terminal.send` text, as the phone's terminal keyboard does: Enter there is typing,
not a prompt turn, so it takes no conversation claim. A machine connects with the hybrid handshake (Framing below):
X25519 + ML-KEM-768, AES-256-GCM frames. A bridge that answers with only the legacy channel is refused.

The TUI's Machines tab (`sesync --tui`, reached with tab from Team) lists each saved machine: a header with its endpoint
and either `loading…` or `unreachable: <reason>`, then its conversations (state, title, harness, project). A worker asks
every machine's bridge for `worktree.ps` at once, each with an 8 s timeout, while the tab is shown: every 5 s, and at
once on ctrl+r. The TUI never waits on it. Enter on a conversation opens a herdr tab labelled `<machine> · <title>` that
runs `sesync machine attach <machine> <worktree id>` on it. A closed conversation is not opened by Enter; the status line
says that `o` opens it, and `o` runs the same tab with `--open`. herdr starts a tab with its own environment, so the tab
is given this run's `SESYNC_CONFIG_DIR` (the machines it reads are the same). With no herdr answering, the status line
says so and no tab starts.

### The terminal viewer (`sesync view`)

`sesync view` shows the sessions of this computer and of every computer in `machines.json` in one terminal window: a
list, tabs, and the open session live beside it. It is a client of the bridges like attach (one connection a machine, the
same stream, the same `terminal.send`), so it knows no program by name: what a session shows and does with a key is its
bridge's and its program's matter.

- **One key is the viewer's**, Ctrl-Space unless `sesync view --key NAME` chose another (kept in `viewer.json`). It gives
  the list the keys and takes them back. Every other key reaches the session as the bytes it was, but for Ctrl+V, which
  pastes this computer's clipboard as in attach (a picture is uploaded and its path pasted).
- **In the list:** typing searches title, program, project and computer, and finds conversations that nothing runs, too;
  arrows and Enter open; Ctrl-B folds the list to its rail, Ctrl-F hides it, Ctrl-N starts, Ctrl-R renames, Ctrl-W closes,
  Tab goes to the next tab, Space sends the viewer's own key to the session, Ctrl-D leaves. A click does the same.
- **The rail** is 6 columns: a state sign and two letters of the title for each running session, how many need the user on
  top, how many are not reachable at the bottom. The pointer or the arrows on a line show the full title. The pane is
  sized for the room at once (`terminal.updateViewport`). Below 100 columns the list and the session take turns.
- **Mouse.** A program that uses the mouse (`MOUSE_APP_MODES` at the head of its screen) gets clicks, wheel and drags in
  its own cells, and what it copies comes back (`copy`). For any other the viewer scrolls the history and selects the
  text itself. A selection never leaves the session. There is no key to switch.
- **States** come from `worktree.ps`: `blocked` needs the user, then `working`, `done`, idle. It is asked for every 15 s and
  at once when `agentSession.subscribeStatus` says that something changed. A finished session that was looked at counts as idle.
- **A lost link** is made again by itself, with growing pauses. The last screen stays, grey; what is typed meanwhile is
  never sent. After 45 s the computer is called offline.
- **This computer** needs no pairing by hand: when its own bridge runs, the viewer pairs with it once, as the device
  "sesync view on this computer", and keeps the token in `view-here.json` (`0600`). `sesync bridge revoke` ends it.
- `viewer.json` keeps the key, the list's form and the open tabs. It holds titles and ids, no text of a session.
- **A pen, a finger and the on-screen keyboard** (measured 2026-12-28 on KWin 6.7 with real touch points). Which cell was touched
  is the terminal's to say. A pen, a mouse and a touchpad work in every terminal. A finger works in Konsole: a tap is a click, a
  swipe scrolls. Ghostty 1.3.1 and 1.4.0 report a finger's tap at the place the pointer was last and a swipe not at all, so
  nothing here can tell where it was. The on-screen keyboard makes the window lower and the session follows. It has no Ctrl:
  the list, its rail, tabs, + and × are there to tap; leaving is closing the window, for attach as well.
- Pictures of a session are not carried by the bridge yet, so none are drawn.

It uses two methods that a paired computer was refused before, or that did not exist: `session.pane.close {terminal}` and
`session.rename {worktree, terminal?, title}`. A conversation is renamed in its own source, under its lock, and not while
its agent works (`busy`); a shell's pane gets herdr's own label. A paired computer can type into every pane already, so
neither gives it new power; `session.resume`, `session.delete` and the mirror choice stay the phone's. A bridge from
before answers `forbidden` or `method_not_found`, and the viewer says that sesync there is too old. `worktree.ps` rows
carry `stateSince` for each pane: since when it is in its state, as this bridge saw it.

### Machines the phone grants

The phone decides which machines see each other . In the phone's Settings → Machines, each paired host A has an "A can see" section with one switch per other host B. Switching it on:

1. On B: `machines.grant {label: <A's name>}` → `{deviceId, deviceToken, publicKeyB64}`. B makes a `machine` device labelled with A's name.
2. On A: `machines.accept {name: <B's name>, endpoint, deviceToken, publicKeyB64, grantDeviceId: deviceId}`, with the endpoint the phone dials for B. A saves B in `machines.json` with the grant id, then asks B for `status.get`. `answers` says whether B answered and `error` why not; the phone shows both under the switch. The save stands either way.

Switching it off: `machines.forget {name: <B's name>}` on A (it returns `grantDeviceId`), then `devices.revoke {deviceId: grantDeviceId}` on B when that is not null. A's client is refused on its next frame. A host that is offline shows its section disabled. A bridge that answers `method_not_found` for these methods is one that predates them: the phone says to update sesync on that machine.

A machine's name for another is that machine's `machineName` from `status.get`, cut to the store's rule (`machines::store::sanitize_name`, which the phone mirrors): each character outside `[A-Za-z0-9._-]` becomes `-`, the result is cut to 32 characters, its leading and trailing `-` are trimmed, and an empty result is `machine`. `machines.accept` checks a name against the same rule (`bad_request` otherwise) and does not trust the phone's copy.

A granted machine connects and authenticates as a phone does, with the hybrid handshake and the token in `machines.json`, and reads and drives the bridge the same way. It is refused the five grant methods (`forbidden`): a machine cannot grant or forget a link. Granting a machine a name it already has replaces that entry on A; the earlier grant's device stays on B until the phone revokes it there.

## Files

Under `$SESYNC_CONFIG_DIR/bridge/` (default `~/.config/sesync/bridge/`). The directory is `0700`.

- `server.key`: `0600`. The bridge's X25519 secret, base64. Created on first use, never replaced
  silently (a new key would strand every paired phone). The public key is derived from it.
- `devices.json`: `0600`. Per device: `id`, `label`, `created` (unix seconds), `token_sha256`, and `kind`: `phone` (paired by `sesync bridge pair`) or `machine` (granted by `machines.grant`). A record without `kind` is a phone, so a store written before the field still loads. `unused_tokens` is a second copy of `next_tokens` below, for when that file is lost. Writers take turns through `devices.lock`, two seconds at most.
- `device-channels.json`: `0600`. What the bridge remembers of each device's encryption, by device id: `channel`, the strongest
  one it has used (`legacy` or `hybrid`), `hello_tag` once its hello has named it, `next_tokens`, the SHA-256 of the tokens it was
  given inside v3 and has not used, `token_times`, when each of them was given, `token_renewed` once it uses one (see Changing over), and
  `last_login` (unix seconds, written at most once a minute). A file of its own, because a sesync from
  before v3 for phones writes `devices.json` without the fields it does not know.
  If it is damaged or missing, the legacy channel is closed to everybody and v3 goes on. The next v3 login starts it again and keeps the damaged
  one as `device-channels.damaged`. Every device there then counts as one that has spoken v3, so one whose app or sesync is from before v3 has
  to be updated or paired again; `sesync bridge devices` says "not known since the memory was lost" until a device logs in. A token that a
  device has stored and not used is taken from `devices.json`. If an older sesync has written that file meanwhile, it is not there:
  revoke that device and pair it again. A backup should have this file, `device-hellos` and `devices.json` together, or neither of the first two:
  without both the bridge starts from nothing and the legacy channel is open to each device until its next v3 login.
- `device-hellos`: `0600`. The tags of the last 16384 hellos that named a device, 32 bytes each, so that a recorded hello does not count again after a restart.
- `pins.json`: `0600`. The pinned conversations (`worktree.set`) as `{"pinned":["<worktree id>", …]}`. A
  damaged file fails the next pin write rather than being replaced.

Writes are atomic (temp file, then rename) and created owner-only from the start.

## Pairing offer v2

The offer is the JSON below, encoded as unpadded base64url and carried as `agenthub://pair?code=…`
(the same encoding Orca's `encodePairingOffer` produces under `orca://`). The QR code carries the same
URL. The phone app registers the `agenthub` scheme and still reads `orca://pair?code=` links printed
before this change; `sesync bridge` prints only `agenthub://`.

```json
{"v":2,"endpoint":"ws://10.0.0.3:6768","deviceToken":"<43 chars>","publicKeyB64":"<44 chars>"}
```

- `publicKeyB64` pins the bridge's identity; it is the only server key the phone is given.
- There is no `relay` block and no `scope`: direct offers only.

## Wire protocol

Frames are WebSocket messages. A plaintext frame is JSON. An encrypted text frame is
`base64(nonce ‖ box)`, where `box` is NaCl's `crypto_box` output under
`shared = nacl.box.before(serverPublic, clientSecret)` with a random 24-byte nonce. An encrypted
**binary** frame is the same `nonce ‖ box` without base64: the layout Orca's legacy channel reads with
`openLegacyBinary`, which the direct transport routes to its terminal stream router.

This is the layout of an app from before v3. The app of today and `sesync machine` send the hybrid hello (`"v":3`, see
Framing), and their later frames have that channel's layout; auth and RPCs are the same.

1. Client → `{"type":"e2ee_hello","publicKeyB64":…}` (plaintext). Bridge → `{"type":"e2ee_ready"}`.
2. Client → encrypted `{"type":"e2ee_auth","deviceToken":…}`. Bridge → encrypted
   `{"type":"e2ee_authenticated"}`, or encrypted `{"type":"e2ee_error","error":{"code":"unauthorized"}}`
   and close `4001`.
3. Client → encrypted `{"id","deviceToken","method","params"}`. Bridge → encrypted
   `{"id","ok":true,"result",…}` or `{"id","ok":false,"error":{"code","message"}}`. Each request
   carries the token; it is checked on every frame.
4. A request that opens a stream gets encrypted `{"id","ok":true,"streaming":true,"result":{…}}`
   replies, all with the request's `id`, until `result:{"type":"end"}` or an unsubscribe.

Served methods:

| Method | Result |
|---|---|
| `status.get` | `{runtimeId, appVersion, protocolVersion:3, minCompatibleMobileVersion:2, capabilities:["sesync.file-transfer.v1", …], floatingWorkspaceEnabled:false, hostPlatform, machineName}`. `sesync.chat-search.v1` says `nativeChat.search` and `nativeChat.readHistory` are served (see Search). `sesync.file-transfer.v1` says the `transfer.*` methods are served (see File transfer); the phone offers Send file only when it is listed. The app reads each capability with `includes(<its own string>)`, so this entry changes no other feature. |
| `worktree.ps` | `{worktrees:[…], totalCount, truncated:false}`: one row per sesync conversation, newest first, then one row per pane-only worktree (see Mapping). `status` and `agents` come from the herdr panes running it (see Mapping). Without herdr the rows still load, as not open. `isPinned` is the conversation's pin. |
| `worktree.set` `{worktree, isPinned}` | `{worktree, isPinned}`: pins a conversation. The pin is kept in `pins.json` under the bridge's state directory, never in sesync's store. Any other non-null field is refused as `bad_request`. |
| `repo.list` | `{repos:[…]}`: the conversations' project directories, for grouping. Ids match the rows' `repoId`. |
| `worktree.show` `{worktree}` | `{worktree: row}`: the one `worktree.ps` row the selector names (`id:` optional), a conversation's or a pane-only worktree's, the same fields. `worktree_not_found` when no row is listed for it. |
| `session.tabs.activate` `{worktree, tabId, leafId?, notifyClients?, navigation?, intent?}` | `{tabId, focused:false}` when `tabId` is a terminal of the worktree (its herdr terminal id, as `session.tabs.list` lists it). `tab_not_found` otherwise, which the phone reads as the tab being gone. The bridge does not focus the pane: herdr's focus is the operator's desktop focus, so the tap is acknowledged and the operator's focus stays where it is. |
| `session.tabs.list` `{worktree:"id:<wt>"}` | `{worktree, publicationEpoch, snapshotVersion, tabs:[…], activeTabId, activeTabType}`: one `type:"terminal"` tab per pane running the conversation (see Mapping for what "running" means). Empty when none is open. |
| `session.tabs.subscribe` `{worktree}` | Streams `{type:"snapshot", …tabs}` then `{type:"updated", …tabs}` when the tab list changes. `session.tabs.unsubscribe {worktree, subscriptionId?}` ends it. |
| `terminal.list` `{worktree?, handles?}` | `{terminals:[…], totalCount, truncated:false}`: one row per herdr pane, agent or shell (`handle` = herdr's terminal id, `worktreeId` as in Mapping, `worktreePath` and `cwd` the folder, `agent` the detected agent or null, `status` the agent state, `title`). With `worktree`, only that worktree's panes. Every `handle` listed is accepted by `terminal.read`, `terminal.send`, `terminal.subscribe` and `terminal.clearBuffer`. |
| `terminal.read` `{terminal}` | `{terminal:{handle, status:"running", tail:[…lines], source:"screen", …}}`: the last 200 rows as text. |
| `terminal.subscribe` `{terminal, client:{id}, viewport?, capabilities?}` | The screen, then live changes. See Terminal streams. `terminal.unsubscribe {subscriptionId, client, requestId}` ends it. |
| `terminal.send` `{terminal, text?, enter?, interrupt?, copy?}` | `{send:{handle, accepted:true, bytesWritten, copied?}}`. SGR mouse reports in `text` (a tap, the wheel, a drag) are given in cells; see Pointer input. With `copy:true`, `copied` is the text the program copied when it read this (see Pointer input). A prompt (`text` with `enter:true`) takes the conversation's claim first; see Prompt turns. Approval keys are `text` with `enter:false` (see Approvals). |
| `terminal.clearBuffer` `{terminal}` | `{terminal:{handle, cleared:true}}` after Ctrl-L is sent into the pane. Not a prompt turn, so it claims nothing. |
| `terminal.updateViewport` `{terminal, client:{id}, viewport:{cols,rows}}` | `{updated, applied, cols, rows}`. Holds the pane's PTY at the phone's viewport for this connection (herdr's pane size override), or resizes the hold. `updated:false` when herdr has no size override. |
| `terminal.getAutoRestoreFit` | `{ms}`: the desktop's auto-restore delay (300000). A held size is released on unsubscribe or disconnect, not after this delay. |
| `agentSession.subscribeStatus` | Streams `{type:"snapshot", sessions:[…]}` then `{type:"status", session}` on change: one session per pane running a conversation. |
| `nativeChat.readSession` `{agent, sessionId, limit?, beforeOffset?}` | `{messages, hasMore, beforeOffset?}` (or `{error}`): the conversation's journal from its live window, paged by row cursor. See Chat view. |
| `nativeChat.subscribe` `{agent, sessionId, subscriptionId, limit?, capabilities?}` | Streams `snapshot`, then `appended` or `replacement`, with `error` and `end` as the app reads them. `nativeChat.unsubscribe {subscriptionId}` ends it. |
| `nativeChat.search` `{subscriptionId, query, role?, scope?, agent?, sessionId?, transcriptPath?}` | Streams the messages that hold every word of `query`, over the whole journal of one conversation or of all of them. `nativeChat.unsubscribe {subscriptionId}` stops it. See Search. |
| `nativeChat.readHistory` `{agent, sessionId, limit?, aroundOffset \| beforeOffset \| afterOffset}` | `{messages, hasMore, beforeOffset, hasNewer, afterOffset}`: rows of the whole conversation (not only the live window) around a record, older than it, or newer than it. See Search. |
| `clipboard.startImageUpload`, `appendImageUploadChunk`, `commitImageUpload`, `abortImageUpload`, `saveImageAsTempFile` | Staged images. Commit and save return the path string the app puts in the prompt. See Images. |
| `transfer.inbox`, `transfer.startUpload`, `transfer.appendUploadChunk`, `transfer.commitUpload`, `transfer.abortUpload`, `transfer.startDownload`, `transfer.readDownloadChunk`, `transfer.endDownload` | Any file or folder in or out. See File transfer. |
| `preflight.detectAgents` | A bare array of installed agent ids. |
| `settings.get` | `{settings:{}}`: no default agent and none disabled. |
| `session.tabs.createTerminal` `{worktree, agent}` | `{tab:{type:"terminal", id, terminal, title}}`: for a conversation's worktree, the pane running that conversation (an open one is reused, otherwise it is resumed with the harness's resume command); for a project's worktree, a new tab running the agent with no resume. A project's new tab is listed at once by `terminal.list` and `worktree.ps` under the project id it was asked with, and `terminal` is the handle `terminal.read` accepts. See New sessions. |
| `notifications.subscribe` `{includeDesktopSuppressed?}` | Streams `{type:"ready", subscriptionId, epoch}`, then `{type:"notification", agentState, paneKey, notificationId, …}` frames: `agentState` is `done` for finished and `blocked` for needs input. `notifications.getMissedSince {lastSeenSeq, epoch?}` replays from memory, within the limits in Notifications. See Notifications. |
| `notifications.registerPush`, `unregisterPush` | `{registered:false}`: there is no FCM. |
| `notifications.testPush` | `{accepted:true}`, or `{accepted:false, reason:"unavailable"}` when no `notifications.subscribe` stream is open. A synthetic in-app notification (see Notifications). |
| `accounts.list` | `AccountsSnapshot`. See Plan usage. |
| `accounts.subscribe` | Streams `{type:"ready", subscriptionId, snapshot}`, then `{type:"snapshot", snapshot}` on change. `accounts.unsubscribe` ends it. |
| `files.readDir` `{worktree, relativePath?}` | A bare array `[{name, isDirectory, isSymlink}]`: one directory's entries, directories first. More than 5 000 entries is `directory_too_large`. |
| `files.read` `{worktree, relativePath}` | `{worktree, relativePath, content, truncated, byteLength}`: a text file, cut to 1 MiB (`truncated` says so; `byteLength` is the full size). A binary file is `binary_file`. |
| `files.readPreview` `{worktree, relativePath}` | `{worktree, relativePath, content (base64), isBinary:true, isImage:true, mimeType}` for png, jpg, jpeg, gif or webp up to 2 MiB whose bytes open with that format's signature (a mismatch is `binary_file`). An absolute `relativePath` names an image anywhere on the host instead: a staged upload (the path `clipboard.commitImageUpload` returned) or a picture an agent made and showed in its reply. The path is resolved through `..` and symlinks first; what it reaches must still be an image by extension and signature. The reply has the same shape. |
| `files.resolveTerminalPath` `{worktree, pathText, cwd?}` | `{worktree, relativePath, absolutePath, exists, isDirectory, openTarget?}`: a path a pane printed, resolved inside the project. A file has `openTarget: {kind:"worktree-file", relativePath, absolutePath}`. |
| `files.searchPaths` `{worktree, query?, limit?, excludePaths?}` | `{worktree, files:[{relativePath, basename, kind}], totalCount, truncated}`: project files whose path matches the query, `.gitignore` honoured. `limit` defaults to 16 and tops out at 200. |
| `git.status` `{worktree, includeLineStats?}` | `{entries:[{path, status, area, oldPath?, conflictStatus?, conflictStatusSource?, added?, removed?}], branch?, head?, upstreamStatus?}`. `area` is `staged`, `unstaged` or `untracked`. |
| `git.diff` `{worktree, filePath, staged}` | `{kind:"text", originalContent, modifiedContent}`, `{kind:"binary"}`, or `{kind:"too-large", byteLength}` when a side is over 1 MiB. |
| `git.history` `{worktree, limit?, baseRef?}` | `{items:[{id, parentIds, subject, displayId, author, timestamp}]}`, newest first. `timestamp` is milliseconds; `limit` defaults to 50 and tops out at 200. |
| `git.commitCompare` `{worktree, commitId}` | `{entries:[…]}`: the files one commit changed against its first parent. |
| `git.branchCompare` `{worktree, baseRef}` | `{summary:{baseRef, compareRef, changedFiles, status, baseOid, headOid, mergeBase, commitsAhead, errorMessage?}, entries:[…]}`. `status` is `ready`, `invalid-base`, `unborn-head`, `no-merge-base` or `error`. `compareRef` is the checked-out branch, `HEAD` when detached. |
| `speech.models.list` | `{enabled, selectedModelId, dictationMode:"toggle", models:[{id, label, provider, status:"ready", sizeBytes, progress}]}`: the one whisper model, always ready. See Dictation. |
| `speech.dictation.start` `{dictationId, modelId?}` | `{dictationId, modelId}`. `dictation_already_active` when this phone already holds one. See Dictation. |
| `speech.dictation.chunk` `{dictationId, audioBase64, sampleRate}` | `{dictationId}`: 16 kHz mono PCM, s16le, at most 5 s per chunk. |
| `speech.dictation.finish` `{dictationId}` | `{dictationId, text}`: `[TRANSCRIBED] <text>`, or `""` when nothing was heard: silence, or a phrase the recogniser made up. |
| `speech.dictation.cancel` `{dictationId}` | `{dictationId}`. A no-op unless this phone holds that dictation. |
| `speech.voice.*` | Voice mode. See Voice. |
| `machines.grant` `{label}` | `{deviceId, deviceToken, publicKeyB64}`: a new `machine` device labelled `label` (the granted machine's name for this one), and this bridge's public key. See Machines the phone grants. |
| `machines.accept` `{name, endpoint, deviceToken, publicKeyB64, grantDeviceId}` | `{name, answers, error?}`: saves that machine in this machine's `machines.json`, replacing one of the same name, then asks it for `status.get` over the hybrid handshake (10 s at most). `answers` is false, with `error`, when it does not answer; the save stands. `bad_request` for an invalid name, endpoint or key. |
| `machines.list` | `{machines:[{name, endpoint, grantDeviceId}]}`: the saved machines, never their tokens. `grantDeviceId` is null for a pairing made by hand. |
| `machines.forget` `{name}` | `{grantDeviceId}`: removes that machine; `not_found` for an unknown name. |
| `devices.revoke` `{deviceId}` | `{revoked:true}`: removes a `machine` device; `forbidden` for a phone device, `not_found` for an unknown id. |

Each phone call leaves one line on stderr, so journald shows a failing tap: `sesync bridge: rpc <method> <worktree or terminal> ok|error <code> <ms>ms`. A call that starts a stream is `ok` when the stream starts. No message, prompt or file text is logged; a refusal's own message is logged on its own line, as before.

Every other method, including the structured `agentSession.*` calls (`send`, `currentRequests`, `respondToApproval`, `respondToQuestion`, `create`, `createSupport`) and `worktree.create` and `agent.launch`, answers `error.code: "method_not_found"` with the request's `id`. Terminal-backed chat never calls them: its prompts ride `terminal.send`, its cards ride `interactivePrompt`, and new sessions ride `session.tabs.createTerminal` (the app falls through when `agentSession.create` is refused). Orca reads that as
"not available here" (`isMobileMethodUnavailableError`) and skips the read. Errors the bridge raises:
`bad_request`, `worktree_not_found`, `terminal_not_found`, `herdr_unavailable` (herdr's socket cannot be
reached or a pane's processes cannot be read), `unavailable` (the sesync state cannot be read, a chat's transcript cannot be converted, or the speech server cannot transcribe a dictation),
`send_failed`, `conversation_locked` (a turn holds the conversation; the message names the holder),
`forbidden` (a machine device calls a grant method, or `devices.revoke` names a phone), and `not_found` for an unknown machine name or device id.
`not_running_agent` (the conversation's tab is left with a shell) and `agent_waiting_on_prompt` (the pane is blocked on a prompt), both refused before anything is typed,
`agent_not_started` (a create's agent did not come up),
`invalid_relative_path`, `not_found`, `binary_file`, `file_too_large`, `not_a_file`, `not_a_directory` and
`directory_too_large` (file reads), `not_a_repository`, `git_refused` and `git_failed` (git reads).

Protocol version: the bridge speaks Orca's mobile protocol 3 (`MOBILE_PROTOCOL_VERSION`), and the
phone accepts a host with `minCompatibleMobileVersion` 2 or lower.

## Mapping

| Orca / app | sesync / herdr |
|---|---|
| host | this machine (the bridge) |
| worktree | one sesync conversation: its parent session and that session's mirrors. `worktreeId = <repoId>::<conversation id>`; `repoId = sesync-<hash of the project directory>`, the same id `repo.list` reports; `conversation id = conv-<hash of harness and parent key>`. Both hashes are stable while the parent session's file or store id is. |
| tab / terminal | one herdr pane running the conversation. A pane runs it when its foreground argv carries one of the conversation's session ids as a flag's value (`argv_carries`, the rule "open in herdr" uses), when no foreground argument names any conversation's session and the pane's agent reported one of this conversation's session ids to herdr (`agent.list`'s `agent_session`, as `omp --resume` started from omp's picker does; on Windows compared with `/` and `\` unified and case ignored, since herdr's path is all backslashes and sesync's resume path is mixed), or the bridge opened the pane for it. herdr keeps no report for a spidair pane, so for a spidair pane with none the session is the session file its spidair pane file names (`herdr-panes/<pane>.json` under spidair's state dir, read only when the file is the user's, names the same pane, and its session file sits under spidair's sessions dir: `herdr::spidair_pane_session`). When several conversations claim one pane, the best claim wins: the pane's own session (its argument, its report, or the bridge's owner record: the conversation's parent session) before a mirror copy of it (a copy the conversation keeps in another harness) before a fallback; then a conversation whose harness is the pane's agent before one whose harness is not; then the newer. So a mirror copy never takes a pane from the conversation whose session the pane runs. When no pane does, the pane runs it when the conversation is the one its tab tag or title names. A tab tag is evidence only for the agent that runs the conversation's harness: a tab keeps its tag after its shell started another agent, and a spidair pane in a tab tagged for an omp conversation is not that conversation. The title rule: the pane's agent is the conversation's harness and its terminal title, with the harness's prefix removed (omp `π` then a spinner or `>`; Claude Code a glyph such as `✳`; OpenCode `OC \| `), is the conversation's title, and when several conversations share that title, the one in the pane's foreground directory. Never ambiguous: a conversation a pane already runs directly takes no fallback, and a fallback two panes both fit goes to neither. Handle and terminal id = herdr's `terminal_id`, which stays with the terminal when its pane moves. |
| pane no conversation claims | a pane-only worktree. Its `worktreeId` is the project id the pane was opened for (`session.tabs.createTerminal` on a project), else the project id (`sesync-<hash>`) of its foreground directory, else `pane-<hash of the terminal id>`. `worktree.ps` lists it as a row (`sessionId` and `conversationAgent` null, `displayName` the folder's name), and `session.tabs.list` for that id answers with its panes as tabs. Every herdr pane is listed in `terminal.list`, whether a conversation runs it or not. |
| agent status | herdr `agent_status`: `working` → `working`; `blocked` → `blocked`; `done` → `done`; `idle` or `unknown` → `waiting`. A tab row's `agentStatus` carries that `state`, `paneKey` (`tabId:terminalId`), `terminalHandle`, `agentType` (the conversation's harness), `providerSession.id` (the journal session id `nativeChat` reads by), and `interactivePrompt` when the pane is blocked on a recognised approval or question. Worktree status: working → `working`, blocked → `permission`, done → `done`, otherwise `active`/`waiting`. Session status (`agentSession.subscribeStatus`): working → `working`, blocked → `attention`, idle or done → `idle`, unknown → null. |

## Terminal streams

`terminal.subscribe` sends the screen as herdr renders it (`pane.read`, `source:"visible"`,
`format:"ansi"`, `strip_ansi:false`), with every line break as CR LF.

The size is the pane's real size. The bridge reads it from herdr's `pane.layout` (the rect's width and height) and
announces it with `displayMode:"desktop"`. When the phone sends `viewport` with `terminal.subscribe` and herdr supports
the pane size override, the bridge holds the pane's PTY at the phone's viewport instead, and announces that size in
`displayMode:"desktop"` (the terminal is exact at that size). The hold is one herdr connection per stream key
(`handle:client`), closed on unsubscribing or disconnecting, which clears the size in herdr and gives the pane back to
the desktop. Each new size (`terminal.updateViewport`, and the same size again before a key) goes over a new connection
that replaces the one before: herdr looks at an open one only every 100 ms, and clears only a size no newer one replaced. Without the override, the phone's viewport is not used: the
terminal is shown at the pane's own width and its lines do not wrap at the phone's width. Only when herdr gives no
layout for the pane is the phone's viewport announced, with `displayMode:"auto"`.

**Several viewers.** Each holds its own size (`handle:client`), and the one who used the pane last has it: any input
(`terminal.send`, `terminal.updateViewport`, a tap or the wheel included) sets that viewer's size again, and somebody
at the desktop takes it back by clicking the pane. Nothing is resized without input, so two viewers never fight. A
click or wheel report goes into the pane before the size is set again, since it names a cell of the screen the viewer
saw. When a viewer leaves, the newest size still held takes the pane again (herdr would give it to the desktop).

**Pointer input.** A client sends mouse reports in cells (SGR), as `sesync machine attach` and the phone's terminal
view do. spidair in a herdr pane that knows its size in pixels reads them as pixels, so for a spidair pane the bridge
turns each cell into the middle of that cell in pixels (`bridge/mouse_px.rs`). The cell size is the pane's own, else
the last one seen, else another pane's. Known gap: a spidair started while its pane had no pixel size reads cells, and
herdr does not say which unit a program asked for.

**Copies.** `terminal.send` with `copy:true` (the release that ends a selection drag) returns `copied`: the text put on
this machine's clipboard by that one input, which the client puts on its own (`bridge/copied.rs`, Linux Wayland,
`wl-paste --watch`). What the clipboard held before is never returned (the watch's first report is waited for and
skipped), nor is a password manager's entry. The program's own copy still lands on this machine's clipboard too.

The size is read every second. A change sends the screen again as a resize: in binary mode a SnapshotStart whose meta
has `kind:"resized"`, its chunks and a SnapshotEnd; in JSON mode `{type:"resized", cols, rows, displayMode, serialized}`.
The stream then carries on with repaints from that screen. A screen change read in the tick before a size change still
goes out as a repaint first; a size change never sends a repaint in the same tick.

**Stopping.** On SIGTERM or Ctrl-C the bridge closes every connection with close code 1012 and the reason
`restarting`, so a client says the machine is back in a moment and tries again soon (`sesync machine attach` does).

**Cursor.** `pane.read` has no cursor, so the bridge runs `herdr terminal session observe <terminal> --cols C --rows R`
(`bridge/cursor.rs`): one observer per pane and size, shared by its viewers, ended with the last one, at the pane's
size (it resizes nothing). From each frame it takes the cursor's place, visibility and shape. A JSON client gets
`{type:"cursor", row, col, visible, shape}` (row and col on the pane's screen from 1, shape the DECSCUSR number); a
binary client gets the same as terminal bytes (CUP, DECSCUSR, DECTCEM) after each repaint and whenever it moves. A new
frame also starts a screen read, so a change shows in about 10 ms instead of up to 250; a program that writes all the
time is still read every 250 ms (8 reads at once, then 4 a second). See Typing delay for what is typed. A herdr without `observe` sends no cursor, and nothing else changes. Measured with
herdr 0.9.5: a frame arrives 7 to 21 ms after a key, and carries wide characters and OSC 8 links; the content is still
read with `pane.read`, which needs no terminal emulator here to hold the screen.

**Typing delay.** What a key costs, and why the code is as it is (measured 2026-12-28 on one computer, key into the
viewer's terminal until its echo is there: 175 ms before, 3 ms after, herdr's own client 0.4 to 1 ms):
- herdr 0.9.5 looks for a request right after it accepted a connection, and when nothing is there again only 100 ms later.
  So the request is ready before the bridge connects and is written in the next system call (`herdr::Conn`). A busy
  computer can still lose that race now and then. A call that only reads is then asked a second time after 10 ms; one that
  types never is, since it would be typed twice, and takes 100 ms.
- A key is one call, `pane.send_text`. The pane of the terminal is remembered (`typing_pane.rs`), but only for the herdr
  server that listed it: after a restart herdr gives the old pane ids to other terminals. A closed pane's id is refused,
  not reused (checked with herdr 0.9.5), and the list is then asked again. The viewer's size is set again after the key,
  beside it. The cell size a click or the wheel is counted in is asked at most every 5 s.
- The screen is read, not drawn from the observer's frames: a frame comes 7 to 21 ms after the key, a read has the echo in
  3 ms.
- After an input the pane's viewers read the screen at 1, 3, 7 and 15 ms until it has changed (`stream::LOOKS`), and the
  frames of the next 300 ms start a read each. None of that counts against the 4 reads a second. At most one screen in
  33 ms is sent for inputs (`SCREEN_EVERY`), since a swipe is hundreds of them.
- The pane's size and modes, four calls every second, are read on a thread of their own.
- Both ends of the connection send each frame at once (`TCP_NODELAY`).

With `capabilities.terminalBinaryStream: 1` (what the app sends), the reply is a streamed JSON
`{type:"subscribed", streamId, lines:[], truncated:false, cols, rows, displayMode:"desktop", seq:0}`, then
binary frames tagged with that `streamId`. Each frame is `header ‖ payload`, 16-byte header:

| Offset | Size | Field |
|---|---|---|
| 0 | 1 | kind `0x74` |
| 1 | 1 | version `0x01` |
| 2 | 1 | opcode |
| 3 | 1 | `0x00` |
| 4 | 4 | streamId (u32 LE) |
| 8 | 4 | seq high (u32 LE) |
| 12 | 4 | seq low (u32 LE) |

Opcodes used: `1` Output (UTF-8), `2` SnapshotStart (JSON meta `{kind:"scrollback", cols, rows, displayMode, truncated:false, truncatedByByteBudget:false, seq}`),
`3` SnapshotChunk (UTF-8), `4` SnapshotEnd (empty). Text is cut into pieces of at most 48 KiB on character
boundaries. Snapshot = SnapshotStart, its chunks, SnapshotEnd. A change is an Output carrying the full
repaint `ESC[H ESC[2J` followed by the new screen, so no row from the previous frame survives.

Without the capability the same screen goes as JSON: a `scrollback` result with `serialized`, then
`{type:"data", chunk}` events, each a full repaint. A phone without the capability is served either way.

**History.** The stream also carries the pane's history, the rows herdr keeps above the screen (`pane.read` "recent"
with colours, at most 1000 rows with the screen), so the client can scroll back; only at the pane's real size
(`displayMode:"desktop"`). Binary: every snapshot (`scrollback` and `resized`) is the history, one row per line, then
the screen; the phone resets its terminal for a snapshot, so the history scrolls into its scrollback (5000 rows) and
the screen stays in view. When the first row of the screen changes, the bridge reads the history again and finds the
rows after the last 12 it sent (`HistoryMark`; three screens first, then all 1000); those rows lead the next Output,
drawn from the top of a screen cleared with `ESC[H ESC[J` and scrolled off by line feeds at the bottom row, then the
repaint. JSON: `{type:"history", lines:[…]}` events, oldest first, at most 48 KiB of rows each, after the
`scrollback` result and before the repaint they left. Limits: rows lost when herdr's history is cleared or rewrapped
are sent again in full (a client may show some twice); more than 1000 rows between two reads (250 ms) lose the
oldest; a run of 12 identical rows can hide new rows that repeat it.

The stream ends with `{type:"end"}` when the pane is gone or the stream is unsubscribed. Dropping the
connection stops its streams.

Orca's flow control (Ack) is for its multiplexer, which the phone does not use. Input from the phone
goes through `terminal.send`, not binary Input frames. The pane is held at the phone's viewport while the phone views it, when herdr has the size override (see above).

### Why polling

herdr's `pane.updated` does not fire when a pane's output changes (checked against herdr 0.9.1: output
from `pane.send_keys` and `pane.send_text` produced no event). `pane.output_matched` fires only when a
matching line appears, and an events connection fixes its pane set when it opens, so it cannot follow
panes that come and go. The bridge therefore polls: a screen every 250 ms (sent only when it changed),
the tab and status lists every second, and the conversation list from disk every 5 seconds. A pane listing reuses
each pane's processes, the agents' reported sessions and the tab labels for up to 5 s while the pane's listed fields
(id, tab, agent, foreground directory) are unchanged (`herdr::ProcessMemo`), so a tick costs about two herdr
requests, not two plus one per pane.
herdr's `pane.agent_status_changed` is not used for screens, but it is used for notifications (see Notifications), so no turn is missed between samples.

## Prompt turns

A `terminal.send` with text and `enter:true` is a prompt. Before the text is typed, the bridge claims the
conversation in sesync-lock (`claim <conversation> phone <bridge pid> <pane>`), the way a harness turn
does, so the TUI, the daemon and the other harnesses cannot write the same conversation at once.

- A claim another harness holds refuses the prompt with `conversation_locked`, naming the holder
  (`claude 4242`). Nothing is typed.
- A second prompt to the same pane while the bridge's own turn runs (its agent has been seen `working` or
  `blocked`) is typed and queued by the harness behind it, under the same claim. A prompt to another pane of that
  conversation is refused the same way. One whose agent has not started (a model `/switch`, a `/login`, a turn the provider refused at
  once) is taken over by the new prompt under the same claim; the old turn's watcher stands down. Before this, a
  `/switch` held the conversation for 15 s and the phone's next message came back "Message not sent".
- A pane with a detected agent gets the prompt through herdr's `agent.prompt` (text, then Enter, as one
  ordered submission). Any other pane gets the text, then `enter`.
- The claim is released when the agent is seen `working` or `blocked` and then `idle` or `done`. A
  prompt the agent never acts on releases after 15 s. Every turn releases by 30 min at the latest, so a
  stuck pane cannot lock a conversation. The release is `release <conversation> phone <bridge pid>`.

Other input (`text` without `enter`, `interrupt`, `clearBuffer`) is not a turn and is not claimed. `interrupt` sends
`ctrl+c`; `terminal.clearBuffer` sends `ctrl+l`.

Slash commands go through the same path: omp runs `/switch <model>` (fuzzy id or `provider/id`) and `/login
<provider>` typed this way, as from its own keyboard (checked against the e2e sandbox's omp: `/switch fake/fake-32k`
sent as the phone's chat does, `\x15` to clear the line and then the text with `enter`, changed the model).
`/login` shows its authorization link and code prompt only on the terminal screen.

Every refused request is logged as `bridge: <method> refused: <code>: <message>` (the bridge's own wording,
never the prompt), so a "Message not sent" on the phone can be traced.

## Framing

There are two channels. **Hybrid** (protocol v3) is the one of the app and of `sesync machine`. **Legacy** is Orca's, for an app
from before v3; it is closed to a device as soon as that device has spoken v3 once.

### Hybrid (protocol v3)

`sesync/src/bridge/hybrid.rs` and `e2ee.rs` here, `mobile/src/transport/bridge-e2ee-v3-session.ts` in the app. This text is the
protocol; `sesync/tests/fixtures/hybrid/vectors.json` pins every byte of it, the app has the same file, and both sides
test against it. `SESYNC_WRITE_VECTORS=1 cargo test --lib the_shared_vectors` writes it anew after a change.

1. Client → plaintext `{"type":"e2ee_hello","v":3,"publicKeyB64":…,"mlkemEncapsulationKeyB64":…,"deviceTagB64":…}`: a fresh X25519
   key, a fresh ML-KEM-768 encapsulation key, and the device tag (below).
2. Bridge → plaintext `{"type":"e2ee_ready","v":3,"mlkemCiphertextB64":…}`: it encapsulates to that key. Or
   `{"type":"e2ee_error","message":…}` and a close, for a key that is none or an address that is refused.
3. Both sides now hold two secrets: `x`, X25519 between the client's fresh key and the bridge's pinned key (the one in the
   pairing link), and `k`, the ML-KEM shared key. An `x` of zeros is refused.
   - `transcript = SHA-384(client X25519 public ‖ bridge X25519 public ‖ encapsulation key ‖ ciphertext)`
   - `prk = HKDF-SHA384-Extract(salt = "sesync bridge v3: X25519 + ML-KEM-768, HKDF-SHA384, AES-256-GCM", x ‖ k)`
   - `client→bridge key = Expand(prk, "client to bridge" ‖ transcript, 32)`, `bridge→client key = Expand(prk, "bridge to client" ‖ transcript, 32)`
4. Every later frame is `counter ‖ AES-256-GCM(plaintext) ‖ tag`: an 8-byte big-endian counter, 1 for the first frame of each
   direction and one more for each next, and a 16-byte tag. The GCM nonce is four zero bytes and the counter; there is no
   associated data. A text message carries it in base64, a binary message as it is; both kinds share one counter.
5. The receiver opens only the next frame. A WebSocket loses and reorders nothing, so a frame that is changed, cut, repeated,
   early or after a missing one means that somebody on the path touched the stream: the receiver closes the connection
   (the bridge with 1002) and the client connects again with new keys. Whether a message is text or binary is not sealed. A
   text message is always a JSON object and a binary one never begins with `{`, so the app also closes at a message that was
   turned into the other kind; the bridge takes only text.
6. Client → sealed `{"type":"e2ee_auth","deviceToken":…}`, bridge → sealed `{"type":"e2ee_authenticated"}`, or a sealed
   `e2ee_error`: `unauthorized` and close 4001, or `unavailable` and close 1013 when the bridge cannot read its files, also
   for a token it does not know while what it remembers is damaged, and when the device has too many new tokens that it has
   not used (see Changing over). `message` says which. Only the
   sealed `unauthorized` ends a pairing. An answer that does not open, or a bare close code, can come from anybody on the path: the
   client connects again, slower each time.
7. A client that can store a new token adds `"renewsToken":true` to its login. The answer then has `"newDeviceToken":…`, a different one at
   each login, until the client uses one of them (see Changing over). A client with several connections may store such a token only in place of
   the one *that login* was made with: if that has been replaced meanwhile, the new one may be dead already.

A hello with any other `v` gets an `e2ee_error`, never the legacy channel; no `v` at all is a legacy hello, and `"v":2` see below.

**The device tag** is `HMAC-SHA256(key = SHA-256(device token), "sesync bridge v3: who knocks" ‖ client X25519 public ‖
encapsulation key)`. It says which paired device knocks before the login, so that a paired device gets in while its address is
refused (see Security). It is optional, it is no login, and it names nobody to a listener: the keys in it are new each time. The bridge
takes each tag once (it remembers the last 16384, also over a restart), so a hello that was copied on the path names nobody. It
opens no channel in any case, since the copier lacks the keys.

**Secrets in memory.** Both sides wipe the X25519 and ML-KEM secrets and what is derived from them as soon as the keys are made, and
the keys at the end of a connection. Not reached: the copies inside `ring`, and those a JavaScript engine makes. A crash can
write memory to the system's core dumps, `server.key` with it: set `LimitCORE=0` in the bridge's systemd unit.

### Legacy

Orca's: the wire protocol above. X25519 and XSalsa20-Poly1305 (NaCl), no counter. An app from before v3 dials Orca's v2 framing
first; this bridge does not speak it and closes with 4001 before `e2ee_ready`, after which that app sends the legacy hello.

### Changing over

No new pairing: v3 uses the key and the token of the pairing a phone already has.

- **The bridge** writes down for each device the strongest channel it has logged in over
  (`device-channels.json`). A token whose device
  has spoken v3 is refused over legacy, at login (`hybrid_required`) and on every frame, so an old connection of that device
  ends within a few seconds, with its streams, even if it sends nothing. An old app works until its device has spoken v3; going back
  to one after that needs a new pairing. If the login cannot be written down (a full disk, a wrong owner, a lock that is held),
  the device still gets in and the log says so; the legacy channel stays open to it until a login is written down.
- **A new token.** Every login before v3 sent the token over X25519 alone. Who recorded one and breaks X25519 one day reads that
  token, and v3 would take it. So at a v3 login a device gets a new token, inside v3. It stores it, then uses it; the first use
  ends the old one everywhere. Until then the old one is good: if the answer is lost, or the device cannot store it, nothing is lost.
  Each login is given a different one, and the first one used ends all the others. So of two who hold the same old token, say
  the owner and somebody who photographed the pairing code, only one stays in once either of them uses his new token, which the app does as soon as
  it has stored it. If the thief says nothing, the owner's first use shuts him out. If the thief is first to use his, the owner's phone is refused, and he
  sees it. **Then revoke that device before you pair again: a new code alone leaves the thief in.** The app says so, and
  `sesync bridge pair` names the devices of the same name and offers to revoke them.
  A device may have 32 tokens that it has not used. The next login pushes out the oldest, so many logins never leave anybody on the
  first token. But a token younger than five minutes is never pushed out: while all 32 are that young, a login with the first token is
  refused (`unavailable`, try again later). So nobody can push out the token that the owner's phone has just stored, however often he
  logs in. A phone that takes longer than five minutes to use its token can still lose it to such a flood. The price: who has the pairing code and logs in
  32 times before the owner's phone does keeps it waiting, for as long as he goes on. He gains nothing by it, since he could use
  his own new token at once, and revoking the device ends both. A login with a token that was given is never refused for this.
  The bridge's sealed answer says why. `sesync machine` shows it. The app (up to 0.0.83) does not: it goes on trying to connect,
  and its connection log says only "The computer said: unavailable. Trying again". So look at `sesync bridge devices` or the bridge's
  log when a phone does not get in.
  `sesync machine` asks for no new token while it cannot write its list (a full disk), nor for ten minutes after it failed to store one,
  so an honest computer does not fill the 32 places. The app waits ten minutes too, since 0.0.80.
  `sesync bridge devices` and the log say when 32 are unused, because an app uses its new one at once. The times are this computer's clock: one
  that is set forward makes tokens older than they are; one that is set back makes them young again, for five minutes at most.
  What this does not cover: an app or a sesync that asks for no new token (from before this) shares its first one with whoever has it. A pairing code is
  dead as soon as a device that was paired with it uses its new token; until then it works for whoever has it. A renewed token that comes over the legacy channel after all (an app from before
  v3 on the same phone) is refused there and replaced at the next v3 login. An app or a
  sesync from before this keeps its first token until it is updated; `sesync bridge devices` says so. What was *said* over the old channel
  stays readable to who recorded it; no new token changes that.
- **The app** dials v3 first. It falls back only when the computer answers with an older channel, and only when this phone
  has never spoken v3 with that computer's key; it remembers that across restarts.
- **The first contact** is the one moment when somebody on the path could make both sides believe that the other is old. So
  the bridge says `"speaks":[3]` in the sealed answer to a legacy login. An app that speaks v3 and reads that knows that its v3 hello was
  broken on the way: it drops the connection before the first request and never falls back again.
- `sesync bridge devices` and the app (Settings → Machines → Encryption) show which channel is used.

| | Bridge from before v3 | Bridge of today |
|---|---|---|
| **App from before v3** | legacy | legacy, until that device has spoken v3 |
| **App of today** | legacy, unless this computer has spoken v3 to this phone | v3 |

## Threats

Who could attack the link between a client (the phone, or `sesync machine`) and the bridge, what they could do before the
phone spoke the hybrid channel and the bridge checked who knocks, and what they can do now. "Network" is anyone on the
path: the Wi-Fi, a router, a reverse proxy, a CDN that ends the TLS.

| Who | What | Before | Now |
|---|---|---|---|
| Network, listening today, a quantum computer later | reads recorded sessions | the phone's channel was X25519 only: readable once X25519 breaks | X25519 **and** ML-KEM-768 must both break; the ML-KEM key is fresh per connection |
| Network, live | replays, reorders or drops a frame ("press Enter" twice, an old answer) | the legacy box has a random nonce and no counter: a replay or a swap within a connection was accepted | each direction counts its frames; anything but the next frame ends the connection |
| Network, live | plays a whole recorded connection back | the older channel: accepted, its lines were typed again | v3: refused, its keys are fresh on both sides. The older channel: a shared secret logs in once (the gaps are under Security) |
| Network, live | cuts a frame short or changes it | refused (Poly1305) | refused (AES-256-GCM), and the connection ends |
| Network, live | answers in the bridge's place | cannot: the key in the pairing link is pinned | the same. The pin is X25519, so this holds while X25519 does (see "What ML-DSA would add") |
| Network, live | downgrade: makes both sides use the legacy channel | there was nothing better to fall from | the bridge remembers a device that spoke v3 and refuses it the legacy channel; the app remembers a computer that did and never falls back; on the first contact the bridge says inside the sealed legacy reply that it speaks v3, so a stripped hello is noticed before any request is sent |
| Network, listening before v3, a quantum computer later | reads the device token out of an old login and uses it | works for as long as the pairing | that token is dead since the device got a new one inside v3 |
| Network, live | answers a login with garbage or with "unauthorized", so that the app gives its pairing up | three times were enough | the app believes only the computer's sealed word, and goes on trying |
| Somebody with a stolen device token | uses it | worked, over either channel | refused over the legacy one once that device spoke v3. Over v3 a token from before the device got its new one is dead when the device uses that; if the thief uses his new one first, the owner's phone is refused and he notices. The token the device uses now works until it is revoked |
| Somebody who was revoked | keeps a stream open and only listens, or keeps a long request running | went on receiving until the bridge was restarted | the connection ends within a few seconds in both cases |
| A web page open in a browser on this network | opens a WebSocket to the bridge | the upgrade was accepted; the page still lacked a token, but held a connection and could try | refused before the upgrade (403): its `Origin` is not the bridge's own address |
| A web page with a DNS name that points at this machine (DNS rebinding) | the same, with an `Origin` that matches | accepted | refused (403): the `Host` it asks for is no address of this machine and not in `hosts` |
| Anyone who reaches the port | guesses tokens | hopeless (256 random bits), but free and unlimited | the answer to a wrong token comes later each time; after 20 failures the address is refused for 10 minutes |
| Anyone who reaches the port | opens connections and leaves them open | each one was kept for 10 s, junk frames kept it for good, and the upgrade itself had no limit | each step before the login has 10 s in all; at most 192 waiting connections per address and 384 together, the oldest goes first |
| Anyone who reaches the port | sends a large or strange message before the login | up to 1 MiB each; one of 38 KB overflowed the parser's stack and ended the bridge (RUSTSEC-2026-0650) | 32 KiB in all before the login, and a parser without that hole |
| A stranger behind the same proxy as the owner | gets the proxy's address refused, to lock the owner out | no refusals existed | a hello can prove, once, that it comes from a paired device; such a hello is let in while its address is refused, and a good login ends the refusal. Loopback is never refused |
| A stranger behind the same proxy as the owner | floods the bridge with connections, to push the owner's out before he has logged in | no limit, so memory ran out instead | a connection that has named a paired device has a place of its own. Until its hello is here it needs one round trip: that is safe up to 192 new connections per round trip, about 600 a second for a phone 300 ms away. More than that is the proxy's to stop |
| Who reads the log | finds a token or a key in it | neither is logged | the same; names from the network are cut and escaped before they are logged |

Not covered: a stolen, unlocked phone (revoke it: `sesync bridge revoke`), another program running as the same user on
this machine (it can read `server.key`), traffic analysis (sizes and times of frames are visible), and somebody who can cut
the connection (they can always do that). `server.key` is long-lived: who steals it can read what was recorded over the legacy
channel, and old v3 recordings are then protected by ML-KEM alone.

## Security

- **Crypto.** A recorded session needs both the X25519 and the ML-KEM secret to read, and the ML-KEM one is fresh per
  connection. WireGuard, if the link runs inside it, does not change this: its handshake is classical (X25519) unless a
  pre-shared key is set, so what crosses only WireGuard can be recorded today and read once X25519 breaks. The same holds
  for TLS of a proxy without a post-quantum key exchange. v3 does not depend on either.
- **What ML-DSA would add.** The bridge proves who it is only by its pinned X25519 key. Somebody who can break X25519 *while a
  phone connects* could compute that key from the public one in the pairing link and answer in the bridge's place, read the
  device token, and then use it. ML-KEM does not help there, since anyone can encapsulate. An ML-DSA-65 key pinned beside the X25519 one, and
  a signature over the transcript in `e2ee_ready`, would close that: the attacker would have to break both. It would cost
  about 3.3 KB per handshake, a public key of 1952 bytes that no longer fits a QR code (its hash would, with the key sent in the
  handshake), and a way to give the hash to phones that are already paired. It protects nothing that is recorded today, so it
  can wait until such a computer is near. Not built.
- **A recorded connection of the older channel is not accepted a second time.** The bridge brings nothing fresh to the legacy handshake,
  so the same hello always gives the same keys. A shared secret therefore logs in once (`legacy-hellos`, 16 bytes of its hash for
  each login, kept across restarts), and a frame opens once in its connection. It is the secret and not the client key, because other
  keys give the same secret: the top bit of an X25519 key is ignored, and a point of small order can be added to it. An app of that time
  makes a new key for each connection.
  Two gaps are left, both only for a device that has never spoken v3. A login that is not in the file can be played back once: one made
  with a sesync from before 28 December 2026 (also while `place.sh --back` was in force), one that could not be written down (a full disk; it is remembered until the
  bridge stops), and one that was cut off on the way and never arrived. An update of the app or the sesync on that device closes them. The hybrid channel needs neither: its keys are fresh on both sides and its frames are counted.
- **Pairing is the trust decision.** Whoever can read the offer can pair. Show the QR only to the
  phone being paired. Revoke with `sesync bridge revoke`.
- **A paired phone can type into your agents.** `terminal.send` writes text and Enter into the herdr
  panes that run your conversations, and `agent.prompt` submits prompts to their agents. Treat a paired
  phone as a keyboard on this machine's agent sessions. The conversation claim stops a phone from writing
  while the TUI or another harness is mid-turn, but it does not stop a phone from typing when they are idle.
- **Tokens:** 256 random bits; stored as SHA-256; compared in constant time; checked on every
  frame, and every 2 seconds while a connection is open, so a revoked device also loses the streams it only listens to.
- **Network:** a peer outside the allowlist is dropped at accept, before any protocol bytes. Only
  IPv4 is bound. An IPv4-mapped IPv6 peer is checked against the same list.
- **Web pages and names** (`upgrade_check.rs`). The upgrade is refused (403) when its `Origin` is not the address the request itself
  asks for, or when its `Host` is no name of this machine (its addresses, its hostname, loopback, `hosts` in the settings).
  React Native sends the bridge's own address as `Origin`, `sesync machine` sends none.
- **Failed attempts** (`door.rs`). A wrong token, a broken hello and a refused upgrade count for the address they come from. The
  first three are answered at once, each later one twice as late, up to 4 s. After 20, none more than 10 minutes after the one before,
  the address is refused for 10 minutes, with a line in the log. A good login forgets the failures. While an address is
  refused, a hello whose device tag names a paired device goes on, so a stranger behind the same proxy cannot lock the owner
  out. As long as some paired device has never sent a tag (an app or a sesync from before it), a hello without one goes on
  too and its token decides: revoke devices you no longer use, or a refusal stays a slow-down. Loopback is never refused.
- **Waiting connections** (`door.rs`). At most 384 connections that have not logged in, 192 per address. One more shows out the one that
  has waited longest at the busiest address; it is never the newcomer that is refused. A connection whose hello named a paired
  device does not count: it has one of 16 places of that device, which strangers cannot take. Behind a proxy that everybody shares, limit
  new connections there as well (nginx: `limit_conn`, `limit_req`).
- **Limits:** 32 KiB in all before the login (`login_budget.rs`), 1 MiB messages after it; the upgrade, the hello and the login have 10 s each. A legacy
  frame that does not decrypt is dropped without a reply; on the hybrid channel it ends the connection. Terminal snapshots and frames are 48 KiB
  pieces; a screen is at most the pane's visible rows.
- **What a paired phone can read:** conversation titles, harness names, project directory paths, and
  the visible screen and last 200 rows of each pane that runs a conversation. Read-only, it can also
  read the files under each conversation's project directory and that repository's git status, diffs,
  history and branch comparisons (see Files and source control), and any PNG, JPEG, GIF or WebP image on the
  host by its absolute path (see Images). Nothing else from the session stores is
  sent. Its only writes are `server.key`, `devices.json`, `device-channels.json`, `device-hellos`, `legacy-hellos`, `pins.json`, `machines.json` (the grants, see Machines the phone grants),
  the sesync-lock claims for prompt turns, and the upload staging.
- **Notifications and push.** The ntfy publish token is read once at startup and held in memory; it is never logged or written. Publishing is best effort on a detached thread: a failure is logged without the token and never blocks a notification.
- **Uploads.** Staged images live under `$SESYNC_CONFIG_DIR/bridge/uploads/<conversation>/` (directory `0700`, files `0600`), at most 20 MB decoded per image, and must start with a PNG, JPEG, GIF or WEBP signature. An upload that is refused or idle for 5 minutes is removed.
- **File transfer.** A paired phone or machine can **read any file or folder on this host by its path** (`transfer.startDownload`) and **write any file into the inbox folder** (`transfer.startUpload`). That is the same reach as typing into a shell here, which the first bullet already grants, so it adds no new trust, but it is a file-sized way to use it. Uploads stay inside the inbox (the name is cut to its last component and nothing is overwritten); downloads are not confined, as with images. On Unix the inbox is `0700` and its partial files `0600`. Windows has no such permission bits here (`restrict` is a no-op), so the inbox and `transfer.json` keep the permissions the user profile gives them, and the inbox folder is as private as the folder you choose.
- **Approval keys.** A paired phone can answer an approval by typing its key into the pane (`terminal.send` with `enter:false`): the same reach as typing into the pane.
- **A paired phone decides which machines see each other.** `machines.grant`, `machines.accept`, `machines.forget` and `devices.revoke` link this machine to another machine's bridge, or take the link back. A granted link is a `machine` device on this bridge: the other machine reads and drives this bridge as the phone does (every method but the grant ones), and its token stops working on its next frame when the phone takes the link back. A machine device is refused the grant methods (`forbidden`), so a granted machine cannot give access to a third. Only a phone's `machines.accept` writes a machine's entry into `machines.json`.
- **Not done yet:** per-device permissions beyond the device kind (a phone has every method above; a machine device has them all but the grant methods),
  audit logging beyond connect/refuse lines, a revocation UI, key rotation for `server.key`, and a
  read-only mode.

## Files and source control (read-only)

The file explorer, file previews, terminal file links, the `@` file search and the Changes and Commits tabs read the conversation's project directory, the `dir` the conversation records. Every path the phone names is checked twice: lexically (no absolute path, except an image's, see Images; no `..`, no NUL byte, no `.git` component), then again after symlinks are followed (a link that leaves the project, or points into `.git`, is `invalid_relative_path`). The check lives in `confine.rs`. `.git` is never listed or read, because its config can hold remote credentials.

Caps: a text file is read up to 1 MiB and marked `truncated` when cut; an image preview is at most 2 MiB; a directory lists at most 5 000 entries (more is `directory_too_large`, never a silent cut); `files.searchPaths` walks at most 50 000 entries and returns `limit` rows.

Git runs only through one runner (`git.rs`). Its allowlist is the verbs `status`, `diff`, `log`, `show`, `merge-base` and `rev-parse`, each with the read-only options the code lists: for example `--porcelain=v2 -z --branch` for status, `--no-ext-diff --no-textconv` for diff, and `--no-show-signature` for log and show, so a repository's own signature settings never run gpg. Any other verb, and any other option (`--output`, `--ext-diff`, `--textconv`, `-c`, `--git-dir`), is refused as `git_refused` before git starts. A revision from the phone is 1 to 255 characters from `[A-Za-z0-9._/@+-]` with no leading `-` and no `..`; a commit id is 40 or 64 hex digits; paths follow `--`. git runs with `-c core.fsmonitor= -c core.hooksPath=/dev/null` and `GIT_OPTIONAL_LOCKS=0`, with `GIT_DIR` and `GIT_WORK_TREE` removed from its environment, a 10 s limit and an 8 MiB output cap.

Apart from pins, `terminal.clearBuffer` (Ctrl-L into the pane) and the pane size hold of `terminal.subscribe` and `terminal.updateViewport`, none of these methods writes.

## Chat view

The chat screen for a terminal-backed agent reads the conversation's journal, not the pane. `nativeChat.readSession` and `nativeChat.subscribe` take the journal session id from the tab's `agentStatus.providerSession.id` (for omp and Pi, the session file path, which `omp --resume` takes). omp and Pi journals are read in process: the window starts at the last compaction's kept entry, and the compaction shows as a system line. Tool calls and their results are linked by call id, thinking is shown as text, and an image is a label (its bytes never go on the wire). Claude and OpenCode are converted first, by the converters the daemon uses: a Claude transcript by `sesync-conv from-claude`, an OpenCode session by `opencode export` run in the session's project directory and then `sesync-conv from-opencode`. The converted copy is kept under `<bridge state dir>/transcripts/` (owner-only), one per source state, named by the conversation and a digest of the source's stamp (a file's size and change time, or the store's own counts for the session). A read converts only when the stamp moved, and older copies are removed. A subscription rebuilds the copy once the stamp has held still for a poll (one second), or at most every five seconds while it keeps moving; conversions run one at a time. A harness whose source cannot be stamped answers `unavailable`. Paging uses a row cursor: `beforeOffset` is a record's position in the file. A subscription checks the file's length and modification time each second; a grown window is `appended`, a moved one is `replacement`.

**Cost.** No read holds the journal (`bridge/journal_index.rs`). The first read of a chat passes over the file once, a line at a time, and keeps where each record lies and what it hangs on; then only the records of the page are read. The maps of the last four journals are kept (64 bytes a record), so an older page reads its own records, and a message that arrives reads what was added. A record read through a kept map is checked against it: when a harness wrote the file anew, the map is made again. `sesync/tests/bridge_chat_budget.rs` holds the real bridge to a budget on a made-up session of 200 MB: 64 MB of memory at the peak, the file read once for the open, at most a fiftieth of it for each page or new message, and processor time.

A reply that ended in a provider error (`stopReason:"error"`) shows why: `Model call failed (<provider>/<model>):
<the provider's message> (HTTP <status>)`, as a system line when the reply has no content, or after its text. Before
this, such replies were dropped, so a session whose login had expired showed nothing in the chat while every
prompt failed (2026-10-31: `invalid_grant` on refresh, then "Your credit balance is too low" from the API-key
fallback, three times, visible only in the terminal).

Composer prompts are `terminal.send` (see Prompt turns). The app sends them with bracketed paste already applied.

## Search

The phone's chat search (`bridge/search.rs`, `bridge/journal_index.rs`). Both methods read only the journals of conversations the catalog lists, resolved as `nativeChat.readSession` resolves them, on the paired connection; no port is added. A machine device may use them, as it may read the chat. Neither the query nor a hit is logged: the call line names only the method and its outcome.

`nativeChat.search` params: `subscriptionId` (the unsubscribe token), `query` (at most 200 characters are used), `role` `"mine"` (default) or `"all"`, `scope` `"chat"` (default, needs `sessionId`) or `"machine"`. Every word of the query must be in the text, in any order, without case or accents (`sessao` finds `sessão`). `rank` is 2 when the words stand in the text as typed and in a row, 1 when each word is there as typed, 0 when only the folded form matches.

- `mine`: only the prose of messages with the role `user` that the user typed. Left out: wakes (`[wake] `), bridge notices (`[gh-bridge]`, `[agent-bridge]`), away mode's reminders, engine restart lines, the loop, stall and provider guards, and the turns a harness injects (`<system-reminder>` and the like, which the chat does not show either). The note on attached images and voice mode's note and tag are cut off before matching.
- `all`: every row the chat shows: the user's, the agent's text and thinking, notices, and tool calls and results (`tool: true` when the words are found only with the tool's text).

The whole active branch is searched, not only the live window after the last compaction. The stream sends:

| Frame | Fields |
|---|---|
| `started` | First. A client that replays the subscription after a reconnect starts its list over here. |
| `hits` | `hits: [{id, offset, role, mine, tool, at, rank, snippet}]`, newest first; `offset` is the row's `transcriptOffset`, `at` milliseconds, `snippet` at most 180 characters around the match. With `scope:"machine"`, also `chat: {sessionId, transcriptPath, worktreeId, title, agent, updated, open, handle}` (one frame per conversation with a hit) and `more`, the hits of that chat not sent. |
| `progress` | `scope:"machine"` only: `{searched, chats}`. |
| `done` | `{total, sent}` (`machine` also `chats`, `skipped`: conversations whose journal could not be read). |
| `error` | `{message}`: the conversation or its journal cannot be read. |
| `end` | Last. |

Limits: in one chat at most 200 hits of each rank are sent (the newest), and `total` counts them all; across chats at most 5 per chat and 300 in all. Conversations are searched newest first, and those a converter must read first (Claude, OpenCode) come last.

**Cost.** A search runs on its own thread, so the connection serves other requests meanwhile, and a new search stops the connection's earlier ones. The journal is read a line at a time: only each record's position and parent link are kept, and a line is parsed only when it can hold the words. Measured on a 182 MB spidair session (49 855 records): a search of one chat 0.4 to 1 s with the bridge's peak resident memory under 30 MB.

`nativeChat.readHistory` takes one cursor, a row's `transcriptOffset`: `aroundOffset` (half of `limit` before it), `beforeOffset` or `afterOffset`. It returns rows as `readSession` does, over the whole active branch, read without loading the file. `limit` as `readSession`'s.

## Approvals

When herdr reports a pane `blocked`, the bridge reads its last 60 screen lines and recognises the harness's prompt. omp and OpenCode approval and question screens are captured in `sesync/tests/fixtures/approvals/`. The tab row then carries `agentStatus.interactivePrompt` as a JSON string: `{"approval":{"tool","summary"}}` for an approval, or `{"questions":[…],"toolName"}` for a question. The keys are typed into the pane: approve is Enter (`\r`) and deny is Esc, both sent by the app through `terminal.send` with `enter:false`. Claude Code is not recognised: fake-model cannot speak the Anthropic API, so its prompt format is unverified here.

## Cost questions

spidair asks before it re-reads a cached chat: the cache expired (`idle`), the engine was updated (`update`), or the thinking level changes on a model with no cache-safe switch (`thinking`). These are the engine's own dialogs. A released build (0.2.11-quota) leaves the pane `idle` in herdr while one is open, and main reports `blocked`. So the bridge does not rely on herdr: it reads the visible screen of every spidair pane and accepts a question only as a whole dialog at the bottom (rule, question, the three known choices, the `↑↓ navigate` hint, rule).

While one is open the pane is `blocked` everywhere (tab rows, worktree `permission`, notifications: "Agent needs input"), prompts are refused with `agent_waiting_on_prompt`, a voice turn and its conversation claim stay open, and `agentStatus.interactivePrompt` is

```json
{"money":{"id":"idle:1798288370000","kind":"idle","title":"…","cost":"Costs about $0.90 (about 150k tokens).","alone":"It waits for you. Nothing is sent until you answer.","costUsd":0.9,"askedAt":1798288370000,"aloneAfterMs":null,"choices":[{"label":"Send as is","action":"send"},{"label":"Compact first, then send","action":"compact"},{"label":"Cancel (keep the prompt in the editor)","action":"keep"}]}}
```

`aloneAfterMs` is set when the screen says the engine answers by itself after that long without a key. The price is the screen's; a pane too narrow to show it is priced from the session file (the last request's tokens at the rate its cache writes were billed). An app that does not know `money` shows no card and types nothing.

`session.answerQuestion {terminal, questionId, choice}` answers with the choice's index. The bridge reads the screen again, moves the highlight, reads it once more and only then presses Enter. `question_gone` (answered on the computer or by the engine), `question_changed` and `not_taken` are refusals; with the first two nothing was chosen. Screens of each question at 150 and 50 columns from both engines are in `sesync/tests/fixtures/money/`.

The notification watcher looks at spidair screens every 2 s, because a question opens and closes with no herdr event.

## Images

`clipboard.startImageUpload {expectedBase64Length}` returns `{uploadId}`. `appendImageUploadChunk {uploadId, offset, contentBase64}` must arrive in order (`offset` equals the bytes so far), at most 512 Ki base64 characters per chunk. The total is limited to 24 Mi base64 characters and 20 MB decoded. `commitImageUpload` returns the staged absolute path as a string, which the app inserts into the prompt as `@path`. omp expands that into an image input, so the model request carries an image part (fake-model counts these as `images`). `saveImageAsTempFile {contentBase64}` does the same in one call. The app's clipboard params carry no `worktree`, so uploads stage under `_unscoped`. The chat shows a staged image again in its history by reading that absolute path with `files.readPreview`.

An agent shows a picture it made as markdown, `![alt](/abs/path.png)`, usually outside the project (`/tmp`, another repository). The chat reads such a path with `files.readPreview` too, so the image itself shows in the reply. This reaches images anywhere on the host on purpose: a paired phone already types into shells here (see Security), so an image adds no reach, while every file that is not an image by extension and signature stays refused.

## File transfer

Any file or folder moves in both directions over the same link, for a phone or a `sesync machine` client. Code: `bridge/transfer.rs` (the bridge) and `machines/send.rs` (the client).

**The methods are `transfer.*`, not `files.*`, on purpose.** Orca's own runtime already has `files.commitUpload`, a worktree-scoped rename taking `{worktree, tempRelativePath, finalRelativePath}`. A phone talks to Orca hosts and to this bridge, so a bridge method of the same name with other params would answer an Orca-shaped call with a confusing validation error, or run the wrong thing. The bridge's pre-existing read-only `files.readDir`, `files.read`, `files.readPreview`, `files.resolveTerminalPath` and `files.searchPaths` keep Orca's names and shapes because they match them.

- **Upload, client to this machine.** `transfer.startUpload {name, expectedBase64Length?}` returns `{uploadId}`. `transfer.appendUploadChunk {uploadId, offset, contentBase64}` must arrive in order (`offset` counts base64 characters), at most 512 Ki characters per chunk. `transfer.commitUpload {uploadId}` returns `{path, name, bytes}`. `transfer.abortUpload {uploadId}` drops it. The file lands in the **inbox folder** under its name cut to the last path component (no `..`, no separators, no leading dot, control characters and `:*?"<>|` replaced). A name already there is never overwritten: the new file is `name (1).ext`, `name (2).ext`, and so on. The partial file is `.<id>.part`, removed on any refusal and after 5 minutes idle. At most 8 uploads at once; at most 2 GiB per file.
- **Download, this machine to the client.** `transfer.startDownload {path}` takes any file or folder path on this host (a leading `~/` is the home directory) and returns `{downloadId, name, bytes}`. A folder is zipped first, entries under `<folder>/`, deflate, **symlinks left out** so a link cannot pull in a file from elsewhere; the zip is staged in `bridge/transfer/` (`0600` on Unix) and removed when the download ends. `transfer.readDownloadChunk {downloadId, offset}` returns `{offset, contentBase64, done}`, 384 KiB per chunk. `transfer.endDownload {downloadId}` forgets it. A path that does not exist is `not_found`; a device or socket is `bad_request`; over 2 GiB is `file_too_large`.
- **Inbox folder.** `transfer.inbox` returns `{path}`. It is `inbox` in `$SESYNC_CONFIG_DIR/transfer.json`, default `~/sesync-inbox` (on Windows `%USERPROFILE%\sesync-inbox`), created `0700` when missing on Unix. The bridge reads the file on every upload, so a change applies at once. Change it in the TUI's command palette (ctrl+p, Files folder, Enter, type a folder, Enter): the folder must be absolute, creatable and writable, or it is refused and the old one stays.
- **Client.** `sesync machine send <name> <file or folder>` uploads into that machine's inbox (a folder is zipped here first, symlinks left out, in an owner-only temp file removed afterwards) and prints where it landed. `sesync machine get <name> <path there> [<folder here>]` downloads into a folder here (default: the current directory) and never overwrites. The grant direction matters: `send` and `get` dial the **other** machine's bridge, so each works only toward a machine this one has a link to.

## Dictation

The mic in the native chat composer (Dictate, to the right of the attachment "+") records 16 kHz mono PCM and streams it as `speech.dictation.chunk` calls. `speech.dictation.finish` wraps the recording as a WAV and posts it to the whisper server that `~/.local/bin/dictate-toggle.sh` uses: llama-swap's OpenAI-compatible `/v1/audio/transcriptions`, with the multipart fields `file`, `temperature=0.0`, `model`, `language`, `response_format=verbose_json` and, when set, `prompt`. When it does not answer, `whisperFallbackUrl` is asked once. The transcript comes back as `[TRANSCRIBED] <text>`; the app inserts it into the composer and never sends it.

Configuration, read from the environment of `sesync bridge serve`: `SESYNC_WHISPER_URL` (else `whisperUrl` in the settings file; with neither, dictation is off: `speech.models.list` answers `enabled: false` and a start is refused with `dictation_unavailable`), `SESYNC_WHISPER_MODEL` (default `whisper-gpu`) and `SESYNC_WHISPER_LANGUAGE` (default `auto`). A transcription may take 60 s, as the script's `curl -m 60` allows.

Limits and lifetime: one dictation per phone connection; a second `start` on that connection is `dictation_already_active`, and a `start` from another connection replaces the one held. A chunk is at most 5 s, and a recording at most 5 minutes: the chunk that would pass 5 minutes is refused and the app cancels. Audio stays in memory only. `finish`, `cancel` and the connection's close drop it, and nothing is written to disk.

Errors: `bad_request` for malformed chunks and `No audio captured` when finish holds no audio; `unavailable` with the reason when the speech server is unreachable, answers an HTTP error, times out, or replies without `text`; `dictation_stream_not_started` and `dictation_owner_mismatch` when a chunk or finish does not match the held dictation. Nothing heard is `text: ""`, which the app reports.

Nothing heard: a recording whose loudest tenth of a second is below -66 dB is not sent to the speech server at all (a switched-off microphone gives zeros, a quiet room about -80 dB). A stock phrase that recognisers write for silence and noise ("Thank you.", "Obrigado", the subtitle credits) counts as nothing heard when the recording never gets louder than -45 dB or the server gives one of its words a probability below 0.5: for three seconds of zeros whisper.cpp answers " Thank you." with 0.24 for its first word, and a `no_speech_prob` of 0, which is why that field is not used. Each finished dictation leaves one line on stderr with its length and level, never its sound or words: `bridge: dictation: 3.5 s, loudest -31 dB, average -44 dB: transcribed` (or `nothing heard`, `silent, not transcribed`, `the speech server failed`).

`speech.models.list` does not probe the speech server: an unreachable server surfaces at `finish`. `speech.dictation.setup`, `speech.models.download` and `speech.models.delete` stay unserved (`method_not_found`); the mic path never calls them. Client: `mobile/src/hooks/use-mobile-dictation.ts`.

## Voice

`speech.voice.*` lets the phone talk to an agent and hear it answer (`sesync/src/bridge/voice.rs`, `spoken.rs`, `spoken_lines.rs`, `speech.rs`, `opus.rs`). The phone reaches the speech servers only through its paired connection: no speech port is opened to a network, the audio is sealed like every other frame, and there is no new key exchange. `status.get` lists `sesync.voice.v1`. What the user said is held in memory only, and dropped with the utterance, the session or the connection. The sound of the last 96 sentences read aloud stays in memory, so that one that is asked for again (a lost connection, "repeat") is there at once. No text is logged.

Configuration, from the environment of `sesync bridge serve`, else the settings file, else the default:

| Environment | Settings file | Default | Meaning |
|---|---|---|---|
| `SESYNC_WHISPER_URL`, `_MODEL`, `_LANGUAGE` | `whisperUrl`, … | see Dictation | The recogniser, shared with dictation. |
| `SESYNC_WHISPER_FALLBACK_URL` | `whisperFallbackUrl` | none | Asked once when the first one does not answer. |
| `SESYNC_WHISPER_PROMPT` | `whisperPrompt` | none | Names the recogniser would mishear. |
| `SESYNC_TTS_URL` | `ttsUrl` | none | An OpenAI-compatible speech server (`/v1/audio/speech` with `response_format: pcm`, 24 kHz, as Kokoro-FastAPI). With none, the phone uses a voice of its own. |
| `SESYNC_TTS_MODEL`, `SESYNC_TTS_VOICE`, `SESYNC_TTS_VOICE_PT` | `ttsModel`, `ttsVoice`, `ttsVoicePt` | `kokoro`, `am_michael`, `pm_alex` | The voice for Portuguese answers, and the one for every other language. |

| Method | Reply |
|---|---|
| `speech.voice.info` | `{version, stt:{available, model}, tts:{available, voice, voicePt, voices}, codecs, sampleRate}` |
| `speech.voice.open` `{voiceId, warm?}` | An event stream, one per connection. It begins with `ready` (`version` 2 since 26 Dec 2026), loads the recogniser and wakes the speech server (`warm:false` does not). Both are woken again by the first packet of a sentence after a long pause. |
| `speech.voice.phrases` `{voiceId, phrases:[{text, language}], speed?}` | `{accepted}`. The sound of what the phone itself may say, one `phrase` event (`{text, codec, rate, packets}`) each, after any answer that is being read. The phone keeps it: it can say "the connection is gone" without one. Version 2. |
| `speech.voice.audio` `{voiceId, utterance, seq, codec, packets}` | `{next}`. Opus (or `pcm16`) packets, base64, 16 kHz mono, while the user still speaks. `seq` counts the calls of one utterance from 0: one sent twice is taken once, after a missing one nothing is taken, and `next` is the call wanted. After a lost connection the phone sends the utterance again from 0. |
| `speech.voice.pause`, `speech.voice.resume` `{voiceId, utterance}` | The user stopped, perhaps for a breath: what is there is transcribed at once and sent as `partial`. `resume` forgets it. |
| `speech.voice.finish` `{voiceId, utterance, calls}` | `{accepted}`, or `{accepted:false, next}` when calls are missing. The text comes as `final`; after a `pause` it is usually there already. |
| `speech.voice.cancel` `{voiceId}` | The utterance is dropped unheard. |
| `speech.voice.speak` `{voiceId, speech, text, language, voice?, speed?, codec?, first?, skip?}` | At most 1200 characters, read aloud after what waits, sentence by sentence; the first is cut at its first pause, unless `first:false` says that it goes on a line. `skip`: as many packets of it are at the phone already (version 2). |
| `speech.voice.hush` `{voiceId}` | Stops speaking and forgets what waits. |
| `speech.voice.follow` `{voiceId, turn, terminal, sessionId, speak?, byLine?, after?, since?, ago?, told?}` | `{accepted, after, since}`. Watches the answer to the prompt that is sent next, see Spoken lines. `after`, `since` and `told` (`{<line>: pieces}`, or a number without `byLine`) go on with a turn followed before the connection was lost; `ago` (ms since the prompt was sent) does when even the first reply was lost. |
| `speech.voice.close` `{voiceId}` | Ends the stream. |

### Spoken lines

The phone asks the agent to begin each answer with a line `SPOKEN: …`. An answer can have several messages, with tool calls between them, and so several lines. A line is told as `answer` events: `{turn, line, from, upTo, pieces, text, language, complete}`, each with the sentences (`pieces`) that are new in it, which are the line's sentences `from` to `upTo` without those that were told in this answer before (an agent may say its line again at the end). `line` names it: the timestamp of the message it answers, a point, and its place among the lines of that answer.

Who wrote a text decides whether it is a line, never where it stands on the screen. There are two sources, and the name of a line is the same in both, so what was told from one is not told again from the other:

- the journal, which has a message when it is finished. Only what was written since the `follow` is read, from the place in the file where the last look ended;
- spidair (since `engine/spoken-live`, 26 Dec 2026) writes the line of the answer under way to `$XDG_STATE_HOME/spidair/herdr-spoken/<pane>.json` while it grows, so its first sentence is told before the written part is there. The file counts only when it is the user's own, names this session, and its message was sent after the `follow`.

`asked` (`{turn}`) comes once the agent has the message, so a phone whose `terminal.send` was cut off knows whether to send it again.

Only answers to a message that begins with `[voice]` have lines, also after a word of the agent's own program (a loop guard) or a finished job. An answer whose last message has none, and no other of its messages either, is cut down to its first sentences (line `….s`). A `follow` sent while an answer is still coming goes on with that answer's lines, too. `turn-end` comes when the agent has stopped, 0.2 s after the last message, or 1.5 s when it is not in the journal yet. With `byLine` the watch goes on after it, so that what the agent says later by itself is told, too, until the next `follow`.

With `byLine` the sound of each piece is made when the piece is told, and sent when the phone asks for it with `speak`: the phone alone decides what is read. Without it, as phones before 0.0.77 expect, the pieces of all lines are read aloud unasked, as one speech named `turn`.

### Finding out what was played

The bridge writes one line on stderr for each step, with the phone's ids, times and lengths, never the words; the phone keeps the same ids in its own log (Settings, Voice mode, Copy the voice log):

```text
bridge: voice phone-x: u7 heard, 3400 ms of sound, 11 words, model 380 ms, early true, waited 0 ms
bridge: voice phone-x: t8 line 1798291785949.0 from engine, pieces 0..1 at 812 ms
bridge: voice phone-x: t8/1798291785949.0 32 characters, skip 0, sent, 2380 ms of sound, after 310 ms
bridge: voice phone-x: t8 ended after 12120 ms, lines=1
```

Events on the stream: `ready {stt, tts}`, `warm {state: loading\|ready\|failed, ms}`, `partial {utterance, text, language}`, `final {utterance, text, language, timings:{audioMs, waitMs, modelMs, early, fallback}}`, `heard-error {utterance, message}`, `audio {speech, seq, sentence, codec, rate, packets, text?, synthMs?}` (24 kHz, 60 ms a packet), `spoken {speech}` once per `speak` or per followed piece, `speak-error {speech, message}`, `answer {turn, line, from, upTo, text, pieces, language, complete}`, `asked {turn}`, `phrase {text, codec, rate, packets}` and `turn-end {turn, answered}`. A request never waits for a model: the server reads one request of a connection at a time, so everything slow answers here.

**The spoken line.** See Spoken lines above. An answer without one is cut down by rules: its first three plain sentences, with code, tables and lists named instead of read. A turn that stops on a cost question stays open until it is answered.

## New sessions

At its start `serve` widens its own PATH (`program_folders.rs`): the login shell's folders, then `~/.local/bin`, `~/.bun/bin`, `~/.npm-global/bin` and `~/.cargo/bin`, because a service starts with a short one. A refusal for a missing agent names the folders that were looked in. `preflight.detectAgents` lists the agents on PATH from the table in `start.rs` (claude, omp, opencode, pi, antigravity as `agy`, and spidair). herdr has no `spidair` agent kind, so spidair has no `agent.start` kind: its program is typed into the tab's shell instead (`pane.send_text` `spidair`, then Enter). `session.tabs.createTerminal {worktree, agent}` has two cases, decided by the worktree id:

- **A conversation's worktree** (a `worktree.ps` row, `<repo>::conv-…`) resumes the conversation the way "Open in herdr" does (`herdr_open::open_with_focus`, with focus left alone). A pane herdr already lists as running the conversation is reused. Otherwise a tab runs the harness's resume command (`omp --resume <session>`, `claude --resume <id>`, `pi --session <session>`, `spidair --session <session>`), so the conversation's own journal grows. The reply is the pane herdr lists as running it, once herdr reports its agent up (not `unknown`), so a prompt sent after the reply is not lost in the agent's start-up screen. `agent` may be omitted or must equal the conversation's harness (`conversationAgent` on the row); any other agent fails with `bad_request` before anything opens. `cwd` is refused. A tab left with an idle shell (the agent quit) gets the resume command typed into that shell. With no workspace left in herdr, a workspace opens in the conversation's directory. A resume that never lists its pane within 10 s closes the tab it made and fails with `agent_not_started`. A conversation this host does not list (a copy on another host) fails with `worktree_not_found`, "not on this machine", and nothing opens.
- **A project's worktree** (no conversation; the selector is a repo id) opens an unfocused herdr tab in the project's directory and starts the agent fresh, with no resume argument: `agent.start` for an agent herdr knows, or for spidair its program typed into the shell as `spidair` and Enter. A plain shell when no agent is named. The pane is recorded against the project's id, which no conversation has, so no conversation lists it.

Chat sends (`terminal.send` with `enter`) are refused with `not_running_agent` when the pane's tab carries a conversation's tag but no agent runs in it (the agent quit and the shell is left), and with `agent_waiting_on_prompt` when herdr reports the pane `blocked`. Nothing is typed in either case. A conversation's pane is listed only while its foreground argv carries the session's id (or its tab's tag names it), never by a record kept by the bridge, so a terminal id herdr reuses after a restart belongs to no conversation.

## Notifications

A watcher keeps one herdr events connection (`events.subscribe`) for pane-list events and for `pane.agent_status_changed` of the panes that can change status (an agent runs, or herdr reports a status), and observes every status change as it arrives, before any re-read of the pane list, so a turn is seen however short it is (a re-read can already show the turn over). It reads the pane list again on a pane-list event, on a status move, and every 30 s as a safety net; a title or agent change re-places the pane without a read. It re-reads the conversations every 5 s only while an agent pane runs. A pane whose argv changes with no pane or status event is placed at the next 30 s read. Per pane, `working` → `idle` or `done` is finished, and any change into `blocked` that was not already blocked is needs input. The first observation of a pane records it and raises nothing. Events carry a sequence number and the process's epoch. The in-app stream sends `{type:"notification", source:"agent", title, body, worktreeId, paneKey (the terminal id), notificationId "<epoch>:<seq>", notificationSeq, notificationEpoch, agentState ("done" or "blocked"), emittedAt}`; the body is the conversation's title. The last 200 events stay in memory for `getMissedSince`. With push enabled, each event is also published on a detached thread to `<ntfy url>/<topic>` with `Authorization: Bearer`, the headers `Title` ("Agent finished" or "Agent needs input"), `Priority` (3 or 4) and `Tags`. Dismissal is not implemented: `dismissedPushes` is always `[]`. Pushes are deduplicated: one event kind on one pane goes to ntfy at most once per 60 s, and the in-app stream and the history keep the same count (a repeat within 60 s is not raised at all: no sequence number, no push, no frame). Every push carries `Cache: no`: ntfy keeps a message for its cache window (12 h by default) and sends it to every subscriber that joins later, so a reinstalled app or a new subscription is not shown the pushes it missed as a burst. Cache only stops new messages from being kept; a message already kept stays until its window ends. A refusal (HTTP 429 or a failed request) holds every push: for the `Retry-After` the server sends, else 1 s doubling per refusal in a row up to 15 min. One line is logged per hold, not per failed push, and a push that goes through clears the hold. A new `notifications.subscribe` gets no history: it receives only the events raised after it attached. A catch-up (`notifications.getMissedSince`) is bounded: a cursor is trusted only when it names this process's epoch and a `lastSeenSeq` above zero. A trusted cursor gets the events after it, with repeats of one kind on one pane collapsed to the latest. Any other cursor (none, zero, or an earlier process's) gets only the events of the last 5 minutes, and of those the latest per worktree: a phone that was away or was reinstalled is never shown the history as a burst of notifications.

`notifications.testPush` sends one synthetic frame, `{type:"notification", source:"test", title:"Test notification", notificationId:"test:<epoch>:<n>"}`, to every open `notifications.subscribe` stream. It is not kept in the history, takes no sequence number and never goes to ntfy. The reply is `{accepted:true}`, or `{accepted:false, reason:"unavailable"}` when no stream is open.

## Plan usage

`accounts.list` and `accounts.subscribe` answer the app's `AccountsSnapshot`: the `claude` and `codex` account lists and the `rateLimits.claude|codex.{session,weekly}` bars (`usedPercent`, `windowMinutes`, `resetsAt` in ms or null). The bridge maps `omp usage --json` to it: the 5-hour window is the session bar and the 7-day untiered window the weekly bar; Anthropic is `claude`, OpenAI Codex is `codex`. Every login is also an inactive row. omp does not say which login is the system default, so with exactly one login for a provider that login's usage also fills `rateLimits.claude` (or `codex`), the bars the app draws for the system default; with several logins those stay null and the app shows no default bars. Nothing else from the report is shown. A failed refresh keeps the last good snapshot, and a subscriber gets a frame only when the usage changes. The bridge never sends provider credentials to the phone. Verified live against the e2e fixture (one login: `rateLimits.claude.session.usedPercent` 25).

## Session data

`worktree.ps` and `repo.list` read the listing the TUI uses (`manage::list_groups`) on the saved
`state.json`, read-only, through each harness's own cwd or store row, and resolve each conversation's
herdr session identifiers through the harness's resume command. It does not run the daemon's save-time
steps, so a session the TUI hides only in memory can show here until the daemon next saves. The catalog keeps what
it read between builds and reads again only what moved: each journal's title by the file's size and mtime
(`TitleCache`), each store's rows by its files' stamps (`Harness::rows_stamp`; OpenCode's database, `-wal` and
`-journal`, so an idle bridge no longer opens the database and rewrites its `-shm`), and each project folder. A file
replaced with the same size and mtime is seen at its next change. On Linux with glibc the bridge sets `mallopt`'s
mmap threshold to 128 KiB, so the large title-read buffers go back to the system instead of staying in the heap
(idle RSS about 10 MB).

## Herdr access

The bridge talks to herdr over its Unix socket: one JSON request per line, one reply line per request,
each request on its own connection (herdr closes a request connection after its reply; only an events connection
stays open), 5 s timeout. The socket is `$HERDR_SOCKET_PATH`, else
`$HOME/.config/herdr/herdr.sock`; `--herdr-socket` overrides it. Methods used: `pane.list`, `pane.get`,
`pane.process_info`, `pane.read`, `pane.send_text`, `pane.send_keys`, `agent.prompt`, `agent.list` (the session each agent reported, read only when an agent pane is listed), `tab.list` (tab labels, read only when an agent pane is listed, for the tag rule), and `pane.layout` (the pane's size, for `terminal.subscribe` and the size checks). The bridge never
creates, closes, or resizes panes. Verified against herdr 0.9.1 (protocol 22):

- `pane.read` with `format:"ansi"` returns CRLF line endings and the colour codes herdr keeps.
- `pane.send_keys` takes names such as `enter`, `ctrl+c`, `esc`, `space`; `pane.send_text` types raw text.
- `pane.process_info` reports each foreground process's `argv`; a pane started with `sh … --resume <id>`
  reports that argv while the shell's loop runs.
- Real agent detection (`agent`, `agent_status`) needs a recognised agent binary; the tests use a shell
  stand-in, so `agent.prompt` and the status mapping for detected agents are covered by unit tests only.

## Verification

Run with a sandboxed HOME, as `AGENTS.md` requires.

```sh
cd sesync
SB=$(mktemp -d)
env HOME="$SB" CARGO_HOME="$HOME/.cargo" RUSTUP_HOME="$HOME/.rustup" cargo test --lib bridge
env HOME="$SB" CARGO_HOME="$HOME/.cargo" RUSTUP_HOME="$HOME/.rustup" cargo test --test bridge
env HOME="$SB" CARGO_HOME="$HOME/.cargo" RUSTUP_HOME="$HOME/.rustup" cargo test --test bridge_resources
```

The live tests in `tests/bridge.rs` (`a_prompt_typed…`, `an_approval_card…`, `an_uploaded_image…`, `a_new_agent_tab…`, `finished_and_needs_input…`) need herdr and omp on PATH and a fake-model build: `FAKE_MODEL_BIN`, or the static build in the sibling `sesync-wt-fake-model` worktree. Each skips with a note when they are missing.

- `src/bridge/*`: unit tests for the herdr reply and pane parsing, the conversation id and worktree
  mapping, the tab, terminal and status shapes, the binary frame codec and 48 KiB chunking, the
  stream registry, the prompt claims (against a stand-in sesync-lock script, including a holder being
  named and a timed release), the RPC dispatch against canned herdr answers, the pane fallback rules (the tag, the title and directory, ambiguity, and that an argv or owner match is never overridden), and the chat conversions (cached per source state, replaced when it moves, owner-only).
- `src/bridge/pins.rs`: pins survive a reload, the file is owner-only, a damaged file fails the write and is left alone, `isPinned` must be a boolean, and no other field is accepted. `rpc.rs` tests: the pin shows on the worktree row, `terminal.clearBuffer` sends Ctrl-L and reports a missing pane, write verbs and unserved methods answer `method_not_found`, and every read method is routed. `notify.rs`: a test push reaches a live stream, is kept out of the history, and is refused with no stream.
- `src/bridge/devices.rs`: a token's kind, a record without `kind` loads as a phone, an unknown kind denies every token, the machine-only revoke refuses a phone and an unknown id. `src/bridge/grants.rs`: grant, accept (saved even when the machine does not answer), forget (returns the grant id), list (no tokens), refusals of bad names, endpoints and keys. `rpc.rs`: a machine device is refused the five grant methods and a phone is not. `machines/store.rs`: the grant id round-trips and an older `machines.json` loads, and `sanitize_name` always passes the name rule. `tests/bridge.rs` `a_phone_grants_a_machine_a_link_and_taking_it_back_stops_that_link`: two in-process bridges, grant, accept, A's machine client reads B, a machine device is refused over the wire, forget and revoke, and the same client is refused.
- `src/bridge/search.rs`: folding, ranking, snippets, what counts as the user's, escaped text, and a journal with a compaction, an abandoned branch, tool rows and an automatic message. `tests/bridge.rs` `a_search_finds_the_whole_conversation…`: over the encrypted link, one chat and every chat, `mine` and `all`, `readHistory` around, after and before a hit from before the compaction, and the refusals.
- `src/bridge/dictation.rs`: the WAV and multipart shapes, the owner and lifetime rules, every refusal (oversize chunk and recording included), and the whisper outcomes (success, HTTP error, no `text`, timeout, unreachable). `tests/bridge.rs`: a dictation round trip over the encrypted link, a 503 and an oversize chunk, and a timeout. One `#[ignore]`d test hits the live server with `SESYNC_LIVE_WAV`.
- `src/bridge/confine.rs`, `files.rs`, `git.rs`: the path confinement (`..`, absolute paths, NUL, `.git`, a symlink that leaves the project or enters `.git`), the size caps, the `.gitignore`-honouring search, the git allowlist (every other verb and each unlisted option is refused before git starts, and a write verb leaves the repository unchanged), and reads of real files and a real `git init` repository in a sandbox. `rpc.rs` also runs a live repository through dispatch.
- `src/bridge/e2ee.rs` pins the NaCl framing against a tweetnacl vector (both directions, and the
  server public key derivation).
- `tests/bridge.rs` drives a real loopback WebSocket server with a Rust client: hello, auth, status,
  `method_not_found`, bad token, revocation, v2 fallback, allowlist, the real `StateCatalog` over an
  omp fixture, and `worktree.ps` with and without herdr. Its last test starts a real `herdr server` in a
  sandboxed HOME (skipped with a message when herdr is not on PATH), runs a shell stand-in agent whose
  argv carries the session id, and then, over the encrypted link: lists the conversation, its tab and
  terminal, reads the screen, subscribes with the binary stream (the snapshot must show `hello`), types
  `ping` with Enter and reads the echo `got: ping` back as an Output frame, subscribes again with the
  JSON events, unsubscribes, and reads the status stream.
- `tests/bridge.rs` (Claude and OpenCode chats): a Claude transcript and an OpenCode store in a sandboxed HOME, with a fake `opencode` CLI that answers only from the session's directory and a fake herdr socket, are opened over the encrypted link. Tabs list, `nativeChat.readSession` reads both, a turn appended to the transcript and a row added to the store arrive on `nativeChat.subscribe`, and `terminal.send` reaches each pane as `agent.prompt`. `tests/opencode_export.rs` checks the export runs from the session's project directory.
- `tests/bridge_resources.rs` starts the built `sesync bridge serve` with no phone connected and asserts
  its resident memory is under 20 MB (measured 12–13 MB across runs).
- Phase 2 (`tests/bridge.rs`, live): a prompt typed into a live omp pane reaches `nativeChat.readSession`; an approval card denies without writing and approves by running the tool; an uploaded image reaches the model request log as an image part; a created tab is listed; finished and needs-input notifications reach the in-app stream and a local ntfy stand-in. Unit tests cover the transcript window and paging, the approval recognisers against the captured screens, upload staging and limits, the notification transitions and the ntfy request, the usage mapping, and the new RPC shapes.
- `fork/e2e/backend.sh up|down <stateDir>` (orca-phone) starts the same stack for the emulator suite and writes `<stateDir>/env`.

Interop with Orca's own TypeScript (`tools/bridge-interop`): it copies the Orca files it needs
(pairing codec and schema, compat gate, host status schema, method-unavailable rule, mock E2EE
framing) and runs 13 checks against a live bridge. It predates the phase-1 methods and does not cover
the terminal stream.

```sh
SB=$(mktemp -d)
env HOME="$SB" ./target/debug/sesync bridge pair --endpoint ws://127.0.0.1:6768 --label interop | grep '^url:'
env HOME="$SB" ./target/debug/sesync bridge serve --listen 127.0.0.1:6768 &   # stop it by PID afterwards
cd tools/bridge-interop && npm install && ORCA_PHONE_DIR=/path/to/orca-phone npm run interop -- "agenthub://pair?code=…"
```

Not verified here: a real phone, the emulator run (orca-phone `fork/e2e`), a live `omp usage --json` run, Claude Code approvals, and real ntfy delivery.

### The mailbox (Phase 2)

`sesync bridge serve` on an `outbound-only` machine with a team runs a check loop. It never holds a connection:
every interval it posts `/v1/machines/check` with the envelopes it finished since its last check, and gets up to
eight sealed prompts back in order. Each one is opened with the machine's keys (the device's ML-KEM-768 key and its device box key: the keys its
member-list entry publishes), its signer must be a device in the team's signed list, and it is applied
once:

- **Typed through the phone's rule.** The conversation's pane gets the text and Enter (`rpc::submit_prompt`), and
  the conversation is claimed in sesync-lock for the turn. A conversation another turn holds is refused: the outcome
  is `locked`, and nothing is typed over it.
- **Outcomes.** `sent`, `not_open` (no running pane for the conversation), `not_running` (the agent quit and the shell
  is left), `waiting` (the pane is waiting on a question), `locked`, `expired`, `refused` (wrong machine or space, not
  a listed signer, empty text, or no Enter), `failed`. The outcome is recorded in `mailbox-seen.json` before the
  envelope is acked, and the newest 32 ride in the next summary (`acks`), so a viewer sees what became of its prompt.
- **At most once.** The ledger remembers the last 512 prompt ids; a redelivered envelope is acked and not typed again.
  A prompt is noted there before it is typed, so one cut off by a crash is not typed again either: its outcome is
  `failed`, though it may have reached the pane. An outcome is final: a `failed` prompt is not retried by the machine.

The interval is 60 s when idle, 10 s while an agent here works or waits, and 3 s for a minute after a prompt
arrives or while the service reports more mail waiting. Each wait varies by up to ±10 % so machines do not check in
step. A failed check keeps its acks for the next one.

A prompt is sealed to the machine with `v3seal`, a post-quantum hybrid: the viewer's fresh X25519 key and a fresh
ML-KEM-768 key, against the machine's pinned X25519 key and its mailbox ML-KEM-768 key; the keys come from the
handshake's derivation (HKDF-SHA384, the handshake label), and the payload is AES-256-GCM. The plaintext is a JSON
prompt signed by the sender's Ed25519 device key (classical, not ML-DSA) over its header, target, text and the envelope's own ephemeral keys.
Envelopes are padded to a kilobyte. The byte format is pinned by the shared vectors in
`sesync/tests/fixtures/v3seal/vectors.json`, which the app implements against.

The device's KEM public key is published as `kem_pub`, signed by the device key (`kem_sig`). A viewer seals only to the
key the admin-signed list carries for that device: `sesync team sign-keys <team>` signs a published key into the list,
after checking its signature. So the service cannot substitute it. Removing a device from the team drops every envelope it sent and every envelope queued for it.

`sesync bridge mailbox status` and `seen` show what this machine has done; `sesync machine prompt <machine> <text>`
queues from another machine.

