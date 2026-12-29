# Architecture

Read [AGENTS.md](../AGENTS.md) first. This document explains the design; it is not a tutorial
for users (see [README.md](../README.md)). When this document and the code disagree, the code
and the tests are right; fix this document.

## The three layers

1. **Local sync.** A conversation has one canonical source on disk (an omp/Pi journal, a
   Claude transcript, an Antigravity conversation database, or an OpenCode database row). The daemon detects changes, converts the
   canonical session into each *chosen* harness, and writes mirrors. Mirrors are derived data.
   A lock makes sure only one harness writes a conversation at a time.
2. **Team sync (client).** A user *marks* a session. After it has been quiet, the daemon builds
   the canonical omp/Pi journal for it, takes a server lease, seals the journal to the team's
   devices, signs the record, and pushes it. A pull lists the team's conversations, fetches
   records, and accepts only those that pass every check. Import (writing a pulled session into
   a local harness) is always a confirmed, separate action.
3. **Team server.** Stores opaque sealed records, issued tokens, leases and the admin-signed
   member list. It enforces write authorization and one-writer-at-a-time, but it never holds a
   key that can open a session and never parses plaintext.

```
harness stores ── scan ──> State ── mirror_write ──> other harness stores
                              │
                              │ marked + quiet + canonical
                              v
                       lease acquire ──> seal ──> POST /record/sealed ──> team-server
                                                                             │
                       TUI / daemon pull <── verify <── POST /record/sealed/read
```

## How the main logic works

X, Y and Z stand for any harness. The logic below is the same for every one of them; what
differs per harness is only *how* a copy is read and written:

- **Storage:** one file per conversation (written to a temp file, then renamed into place), or
  a database behind the harness's own CLI (imported, after the import is proven in a throwaway
  store).
- **Identity:** an id in the file name, the file stem, or a row id; sesync keeps whatever id
  a copy already has.
- **Workspace:** the folder or project bucket a harness lists a conversation under, derived from
  the conversation's working directory.
- **Title:** a slot in the file, an appended record, a side file, or a store column.
- **Locking:** a harness with a hook claims its turn; one without relies on the write refusal
  ("in use") and the archive.

### One conversation, one source, copies where the user chose

```mermaid
flowchart LR
    subgraph HX["Harness X: where the conversation is live"]
        S[("source")]
    end
    subgraph D["sesync daemon, every few seconds"]
        R["read X's own format"] --> J["canonical journal<br/>live window since the last compaction"]
        J --> WY["write Y's own format"]
        J --> WZ["write Z's own format"]
    end
    subgraph HY["Harness Y: chosen target"]
        CY[("copy")]
    end
    subgraph HZ["Harness Z: chosen target"]
        CZ[("copy")]
    end
    S --> R
    WY --> CY
    WZ --> CZ
    J -. "only when shared with a team" .-> T[("team server<br/>sealed records only")]
```

Nothing is written to a harness the user did not choose for that conversation, and a copy is
never treated as a source of its own.

### One daemon pass

```mermaid
flowchart TD
    A["merge the user's choices from state.json<br/>only entries the daemon never held"] --> B["collapse leftover tangles<br/>two entries that copy each other"]
    B --> C{"did the user answer<br/>in any copy?"}
    C -->|yes| P["that copy becomes the source<br/>see turn-taking"]
    C -->|no| S
    P --> S["scan every harness store<br/>recorded copies are skipped"]
    S --> U["drop the copies of targets<br/>the user un-ticked"]
    U --> Q{"for each source:<br/>changed and quiet?"}
    Q -->|no| SV
    Q -->|yes| CV["convert X to the canonical journal"]
    CV --> E{"does it hold a user or<br/>assistant message?"}
    E -->|no| F["write nothing, count a failure<br/>the retry backs off"]
    E -->|yes| WR["write every chosen target<br/>see writing a copy"]
    WR --> SV["merge the user's choices again<br/>save state.json atomically"]
    F --> SV
```

A pass does no work for what did not change. Each session file is stat'ed once per pass. A copy's content hash is
kept for the daemon's run, keyed by the file's identity (size, mtime in ns and inode), and dropped for copies a pass
did not see (`mirror::CopyHashes`), so an unchanged session is read once per run, not every 5 s. A subagent transcript
is archived once per change, streamed (`archive::pack_file`), not read whole every pass. `state.json` is written
(temp file, fsync, rename) only when its bytes change. Measured on a real workstation's data, an idle pass went from 0.107 to
0.004 CPU-s; with large subagent transcripts (4 × 28 MB, 1 × 340 MB) from 2.86 CPU-s and 432 MB peak RSS to 0.0035 CPU-s
and 15 MB. The first pass after a start hashes and archives everything once.

### Writing a copy into Y

```mermaid
flowchart TD
    A["write X's conversation into Y"] --> L{"claim the conversation lock"}
    L -->|"a turn is running somewhere"| R["skip, retry next pass"]
    L -->|claimed| I{"is a copy in Y<br/>already recorded?"}
    I -->|yes| K["keep its id: replace it in place"]
    I -->|no| N["mint the id from the conversation id"]
    K --> O{"are Y's bytes exactly<br/>what sesync last wrote?"}
    O -->|yes| H
    O -->|"no: the user's own conversation,<br/>a change in Y, an older record"| AR["archive a verified copy first"]
    AR -->|"archive failed"| RF["refuse the write, retry later"]
    AR -->|kept| H
    N --> H{"how does Y store conversations?"}
    H -->|"one file each"| FW["convert, temp file,<br/>atomic rename"]
    H -->|"a database behind a CLI"| DB["prove the import in a throwaway store,<br/>then delete and import for real"]
    FW --> REC["record what was written<br/>and the lock alias of the copy's id"]
    DB --> REC
```

### Turn-taking: the user answers in a copy

```mermaid
sequenceDiagram
    actor U as User
    participant Y as Harness Y (copy)
    participant D as sesync daemon
    participant X as Harness X (source)
    participant Z as Harness Z (copy)
    U->>Y: types a prompt in the copy
    Y->>Y: stores it with the current time
    D->>Y: next pass: the copy's fingerprint moved
    D->>Y: newest prompt in Y?
    D->>X: newest prompt in X?
    alt Y holds a prompt newer than every prompt in X
        D->>D: Y becomes the source, X becomes a copy
        D->>X: archive X's bytes, rewrite X from Y under the same id
        D->>Z: rewrite Z from Y
    else no newer prompt: a rename, resume bookkeeping, a stale record
        D->>D: remember the new fingerprint, X stays the source
    end
```

Every copy sesync writes carries the source's own timestamps, so a copy can only get ahead of
its source by somebody typing into it. When several copies were answered, the newest prompt
wins.

### The life of a copy

```mermaid
stateDiagram-v2
    [*] --> NotChosen
    NotChosen --> Written: user ticks Y, the next pass writes it
    Written --> Written: the source changed, rewritten in place
    Written --> Touched: Y changed bytes without a new prompt
    Touched --> Written: next write, old bytes archived first
    Written --> Source: the user answered in Y
    Touched --> Source: the user answered in Y
    Written --> Deleted: Y un-ticked and its bytes are exactly sesync's
    Touched --> Released: Y un-ticked, the bytes are not sesync's
    Released --> [*]: stays as a session of its own
    Deleted --> [*]
```

### One lock per conversation, whichever copy is live

```mermaid
sequenceDiagram
    participant HY as Harness Y hook
    participant L as sesync-lock
    participant D as sesync daemon
    Note over D,L: every write records the alias: copy id -> conversation id
    HY->>L: claim the copy's own id (a turn starts in Y)
    L->>L: follow the alias to the conversation id
    L-->>HY: granted
    D->>L: claim the conversation id (before rewriting Y)
    L-->>D: refused, held by Y
    D->>D: skip, retry next pass
    HY->>L: release (the turn ended)
```

### Sharing with a team

```mermaid
sequenceDiagram
    participant A as Device A (harness X)
    participant S as Team server
    participant B as Device B (harness Y)
    A->>A: shared conversation quiet for the team period
    A->>A: canonical journal, sealed once per member device
    A->>S: take the write lease, push record n+1
    S->>S: stores sealed bytes it cannot open
    B->>S: pull (renews its token first when it is about to run out)
    S-->>B: sealed record and the admin-signed member list
    B->>B: check signature, list version, sequence above its floor
    B->>B: unseal, show it, import into harness Y on request
```

After a list change (approve, revoke, removal), a record sealed under the older list is refused by
every reader, and a new member was never one of its recipients. Its author re-seals it:

```mermaid
sequenceDiagram
    participant A as Device A (wrote record n)
    participant S as Team server
    participant N as Device N (added in v+1)
    Note over A,N: the admin publishes list v+1
    N->>S: pull
    S-->>N: record n, sealed under v
    N->>N: refused: sealed under an older list, not shown
    A->>S: next pass: fetch list v+1, read its stored record back
    A->>A: the record's own signature proves A wrote it, sealed under v, sequence at or above the floor
    A->>S: push record n+1: the same content sealed under v+1, once per list version
    N->>S: pull
    S-->>N: record n+1
    N->>N: unseal and show it
    Note over A,S: a record someone else wrote last is left to that author; a device that is off re-seals when it runs again
```

### Team membership and revocation

This is the contract for who is in a team. It changes in the same change as the code that
implements it (AGENTS.md rule).

- **The admin-signed list is the roster, and only explicit admin decisions change it.** Every new
  version is built on the admin's machine from the last list it verified, plus devices it
  approves and minus devices it revokes. Nothing joins by being enrolled.
- **The team code proves that someone was given the authenticator, nothing more.** With it a
  device can ask to join and re-authenticate its own listed key. A new key always waits for the
  admin; a listed machine's key is never replaced through a join; a revoked key and a removed
  member are refused at the door. So nobody re-scans a QR when someone leaves.
- **A join is signed by the key it presents.** The device signs the space, member, machine, code
  and its entry with its own private key, so knowing a listed machine's name and public keys
  (every listed device sees them) gets nobody a token for that machine.
- **The roster stays inside the team.** Member and machine names, pending requests and
  fingerprints are admin-only. A listed device fetches only the signed key list it needs to seal
  and verify. A pending or revoked device gets no list, no conversation ids and no records.
- **A list change reaches what was already shared.** Readers refuse a record sealed under an
  older list, so after every new version each device re-seals its own unchanged shared records
  under it, once per version. A device re-seals only records whose signature proves it wrote
  them; nobody re-seals another device's record.

```mermaid
stateDiagram-v2
    [*] --> Pending: joins with the team code and a new key
    Pending --> Listed: admin approves, fingerprint checked
    Pending --> Declined: admin declines
    Pending --> [*]: request expires unanswered
    Listed --> Listed: renews inside the 7-day window, or joins again with the same key
    Listed --> Revoked: admin revokes the device or removes its member
    Declined --> [*]: this key is refused at every later join
    Revoked --> [*]: this key is refused at every later join
    note right of Pending
        token issued, but every data route refuses it:
        no roster, no conversation ids, no records
    end note
    note right of Revoked
        a new key from the same person starts again at Pending;
        a removed member is refused until invited again
    end note
```

```mermaid
sequenceDiagram
    participant N as New device
    participant S as Team server
    participant A as Admin machine
    N->>S: join: team code, member, machine, device keys, all signed by the device key
    S->>S: signature and code ok, key not listed: record a pending request
    S-->>N: token and admin key, no roster
    N->>N: show its fingerprint, wait
    A->>S: pending requests (admin only)
    S-->>A: member, machine, fingerprint, age
    A->>A: compare the fingerprint with the member, out of band
    A->>A: sign list v+1 = verified list v + this key
    A->>S: publish v+1
    S->>S: store v+1, bind the machine to the key
    N->>S: fetch the roster
    S-->>N: signed list v+1
    N->>N: verify with the pinned admin key, start syncing
    Note over S,N: members re-seal their own shared records under v+1 on their next pass, so N can read what was shared before it joined
```

```mermaid
sequenceDiagram
    participant A as Admin machine
    participant S as Team server
    participant R as Revoked device
    participant M as Other members
    A->>A: sign list v+1 = verified list v minus the key (or all keys of a removed member)
    A->>S: publish v+1
    S->>S: store v+1, tombstone the removed keys, drop a removed member, unbind their machines
    R->>S: any data call with its old token
    S-->>R: refused: not in the current list
    M->>S: fetch the roster
    S-->>M: signed list v+1
    M->>M: seal new records only to v+1, refuse records signed by removed keys
    M->>S: re-seal their own unchanged shared records under v+1, once
    R->>S: join again with the team code, same key
    S-->>R: refused: this device was removed
    R->>S: join again with a new key
    S->>S: a pending request, nothing more
    Note over A,S: only an explicit approve lets it back in
```

```mermaid
flowchart LR
    C["admin: create the team<br/>admin key, authenticator QR and setup key"] --> I["admin: invite a member"]
    I --> J["device: join with the 6-digit code"]
    J -->|"5 wrong codes"| LK["that member is locked for 15 min"]
    J -->|"code ok, new key"| PD["pending: no roster, no data"]
    PD -->|"admin approves, fingerprint checked"| L["listed: signed into the next list version"]
    J -->|"code ok, key already listed"| L
    L -->|"under 1 h left, inside the 7-day window"| RN["silent renewal"]
    RN --> L
    L -->|"7-day window over"| J
    L --> SY["push and pull sealed records"]
    L -->|"admin revokes the device or removes the member"| RV["revoked: refused at once,<br/>this key never joins again"]
```

## Harnesses

Everything sesync knows about one harness lives in its module under `sesync/src/harness/`,
behind the `Harness` trait. The rest of sesync (the scan, turn-taking, mirror writes and
cleanup, the team push, the TUI) asks the registry (`harness::ALL`, `harness::get`) and never
names a harness: outside `harness/`, no production code contains a harness id.

| Module | Harness | Kind | Store (default; override) |
|---|---|---|---|
| `omp.rs` | omp | files | `~/.omp/agent/sessions/<bucket>/<ts>_<uuid>.jsonl`; `OMP_AGENT_DIR` |
| `pi.rs` | Pi | files | `~/.pi/agent/sessions/<bucket>/<ts>_<uuid>.jsonl`; `PI_AGENT_DIR` |
| `claude/` | Claude Code | files | `~/.claude/projects/<bucket>/<uuid>.jsonl`; `CLAUDE_CONFIG_DIR` |
| `opencode/` | OpenCode | store | `~/.local/share/opencode/opencode.db`, read-only, and the `opencode` CLI; `OPENCODE_DB`, `OPENCODE_BIN` |
| `antigravity/` | Antigravity (`agy`) | files | `~/.gemini/antigravity-cli/conversations/<id>.db` plus its WAL; `ANTIGRAVITY_CLI_HOME`, `AGY_BIN` |
| `window.rs` | shared | | the context window of each message-based target and the `--context-*` flags of a copy (see "Context fit") |
| `retired.rs` | Gemini CLI | retired | released at load, never deleted |

The trait, by what sesync does with a harness:

| Need | Methods |
|---|---|
| Name it | `id`, `label` (sessions list, at most 8 cells), `icon` (picker), `kind` |
| Find it | `locate` (its own environment variables), `present` (offered as a target) |
| List and read files | `sessions_dir`, `sessions`, `subagents`, `files_of` and `side_files` (a conversation of several files), `title`, `title_stamp`, `cwd`, `placed_by_cwd` and `misplaced` |
| List and read a database | `rows`, `row_title`, `fingerprint`, `export`, `remove` |
| Move a conversation | `to_journal`, `install`, `mirror_id`, `id_in`, `copy_exists` |
| Follow the user | `newest_prompt` (turn-taking), `rename` |
| Read it | `chat` (the conversation a part at a time, for the TUI) |
| Resume it | `resume_argv` (the resume command, the conversation's identifier last), `project_dir` (where it starts; `cwd` by default) |

**Titles.** A journal's name comes from its newest name record, then its header, then the
first line of user text someone typed: markup is skipped, and so is everything inside a markup
block, because omp writes a pasted block as `<attachment>`, the text, `</attachment>` and its own
interface shows it collapsed to a marker. A name that is only markup is no name either. A turn
that is only a pasted block names the conversation after the block's first non-empty line, with a
leading markdown heading marker and the whitespace around it dropped: an operator who pastes a
handoff and types nothing still gets a name, cut to 80 characters like every other title. Only a
block with no line at all leaves the conversation "untitled"; the file name is never used.

**Store paths.** A harness root is joined from whole components (`home.join(".omp").join("agent")`),
never from a literal that carries a separator (`home.join(".omp/agent")`): the literal keeps its
'/'. Windows then shows a mixed path (`C:\Users\u\.omp/agent/sessions\…`), which the preview's
File line prints verbatim. `harness::tests::every_store_root_is_joined_from_whole_components`
holds every harness to it.

**The conversation in the TUI** (`src/chat/`). The details pane and the whole-screen view (`t`)
show all of a session: the user's messages, the answers, each tool call on one line, with thinking
and tool output left out. A `ChatSource` reads it on the chat worker's own thread:

- `tail` reads only the end of the file, so a session of hundreds of megabytes is on screen at once.
- `index`, asked for only when the view leaves the end (or searches), reads the file once and keeps
  an offset, an id and a kind per record (some 40 bytes); later it reads only what was appended. A
  file rewritten rather than appended to is indexed again.
- `load` reads the messages around the screen by offset. The view holds at most some hundreds.

omp, Pi and spidair journals are trees, so what is shown is the path from the newest record to the
root: turns left behind by going back are not shown, and a compaction is one line with the older
turns still above it. Claude's transcript is read in file order without its meta, subagent and
summary records. OpenCode is read from its database; Antigravity from a converted copy, made again
when the conversation changes. The scroll position is a message and a line in it, or "the end":
what is added below never moves a view scrolled back. The worker checks the session's stamp
(`mirror::copy_stamp`, or the store fingerprint) under once a second. The converter's output is
captured, never printed onto the screen.

### What the TUI reads, and when

Opening the TUI never reads every conversation. The list is built from the folder listing and
file sizes and change times alone: a row's title comes from the title cache the previous run
saved (`titles.json` beside `state.json`, valid while the file's size and change time match),
else the last title read for it, else the name the daemon recorded, else "untitled". A worker
(`title_worker::Worker`) reads the remaining titles, rows on screen first, and the list updates
as they arrive; the cache is saved when the worker is idle and on quit. Only the highlighted
session's conversation is read, by the chat worker.

```mermaid
sequenceDiagram
    actor U as User
    participant T as TUI thread
    participant C as titles.json
    participant W as title worker
    participant P as chat worker
    participant F as session files
    U->>T: sesync --tui (in a terminal, or a popup such as herdr's)
    T->>U: "Reading sessions…"
    T->>C: load the saved titles
    T->>F: list folders, size and change time only
    T->>U: the list: saved title, else the daemon's, else "untitled"
    T->>W: titles of changed or unknown files, rows on screen first
    W->>F: read each title (head, and the tail back to a rename)
    W-->>T: title read
    T->>U: the row updates
    U->>T: highlights a session
    T->>P: that session only
    P->>F: read the end of it
    P-->>T: the newest messages
    U->>T: scrolls back, or searches
    T->>P: index, then the messages around the screen
    T->>C: save, when the worker is idle and on quit
```

Every conversation crosses harnesses as one canonical journal (the omp/Pi format):
`to_journal` makes it from the source (`sesync-conv from-<id>`, or nothing when the source
already is one), and `install` writes it into each chosen target (`sesync-conv to-<id>`). The
same journal is what the team push seals.

**Adding a harness**, once `sesync-conv` converts it: write `harness/<id>.rs` (or
`harness/<id>/` when it carries its own store or CLI code) implementing `Harness`, declare it in
`harness/mod.rs`, and list it in `ALL` (the picker's order). **Removing one**: delete its module
and its `ALL` entry, and add a `Retired` entry to `harness::RETIRED`; the next load releases its
records (see "Retired harness" below). Both were checked on 2026-10-21 against a copy of the
crate: with `harness/opencode/` deleted and a throwaway `dummy` harness added (Pi's layout under
`~/.dummy`: one new file and two changed lines in `harness/mod.rs`), the library and the daemon
compiled with no other change, and a `--once` pass mirrored an omp session into `~/.dummy` and
recorded the copy and its sync time.

## Context fit

A copy written for a message-based harness (Claude Code, OpenCode, Antigravity) must fit that
harness's context window. Before this rule the live window was written as it was: an omp session
compacted to about 30k tokens was once exported to OpenCode as 3.4M, and a Claude transcript of
millions of tokens was copied whole into omp.

**What is kept.** `sesync-conv` builds the copy from the live window (the active branch cut at
the last compaction, `Journal::messages`), in `sesync-conv/src/fit.rs`:

1. The note, first: the compaction summary when the conversation was compacted, and a line saying
   that turns were left out when the fit cut some.
2. The newest user turns that fit, oldest first. A cut falls only on a user message, and only
   where every tool result after it answers a call after it, so a call and its result always
   travel together. A user message sent between a call and its result is not a cut point.
3. When the note and the newest valid turn alone do not fit, the fit refuses. `sesync-conv` exits
   with `context fit for <target>: ... nothing was written`; sesync reports it as a mirror failure
   (`sesync-conv to-<id> failed: ...`), and the copy already in the store is left alone.

**Budget.** `limit = window x share - overhead`. Defaults: share 0.75 and overhead 16384 tokens
(the target's own prompt, tool definitions and reply). The converter takes `--context-window`,
`--context-share` and `--context-overhead`; sesync passes them, and a run without
`--context-window` assumes 128000.

**Estimate.** No tokenizer is loaded. A string costs `ceil(bytes / 3)` tokens (only its content:
record keys and the envelope are not counted, since the target does not show them to the model),
an image the larger of two bounds read from its header (see "Attachments"; 1600 when the header cannot
be read), and each message 8. Bytes per token are about 4 for English prose and about 3 for code and
JSON, so the estimate errs high. An image the copy withholds costs its note instead. Every converter
run prints what the fit did: `fit: <target>: kept K of N user turn(s), ~A of ~B estimated tokens (limit L)`.

**Where the window comes from** (`sesync/src/harness/window.rs`, first match wins):

| Source | Window | Origin |
|---|---|---|
| `SESYNC_CONTEXT_WINDOW_<TARGET>` | any | operator override for one target (`CLAUDE`, `OPENCODE`, `ANTIGRAVITY`) |
| `SESYNC_CONTEXT_WINDOW` | any | operator override for every target |
| OpenCode: `provider.<p>.models.<m>.limit.context` | the model's own | OpenCode's config, `opencode.json` or `opencode.jsonc` under `$XDG_CONFIG_HOME/opencode` (else `~/.config/opencode`), for the provider and model the journal's last assistant turn names. Comments are stripped; a file that does not parse is skipped |
| Claude: 200000 | Anthropic's standard window for the Claude models Claude Code runs | built-in `TABLE` |
| Anything else: 128000 | the smallest window in the table | `CONSERVATIVE_WINDOW`. Antigravity has no config to read, and its Gemini models are larger, so its large conversations are cut sooner than needed until an override is set |

The model reaches the window lookup through the journal: omp and Pi name it on each assistant
turn, `from-opencode` keeps `provider` and `model`, and `from-claude` keeps `model`.

**Sources record their compactions.** Claude Code writes a `system` record with
`subtype: "compact_boundary"` and a user record with `isCompactSummary: true` that holds the
summary. `from-claude` turns that summary into a compaction record, so the live window starts at
it. OpenCode writes a user message with a `compaction` part and, after it, a finished assistant
message with `summary: true`; `from-opencode` turns the summary into a compaction record and drops
the marker. The first turn OpenCode kept in full (`tail_start_id` on the marker) becomes `firstKeptEntryId`, so the live
window starts there. Both journals keep the turns before the compaction, for copies that keep the whole
file. `from-claude` also emits a user's tool results before the text in the same record (the order
Claude's API requires), and no longer links a result to itself: the self-link broke the live
chain of any transcript with such a record.

**omp and Pi are not fitted.** `to-pi` and `to-omp` copy the whole journal, archive included.
What the omp binary shows (read from its embedded strings; no model was called, and omp was not
run): before each prompt, `runPrePromptCompactionIfNeeded` compares the session's token count
with a threshold (a token count, a percentage, or the window less a reserve) and runs an
auto-compaction when it is crossed. The summary input is rendered under frame budgets (`maxFrames`
80), with snapcompact as the fallback, which can fail with "kept history alone exceeds the context
budget". So a stored session over its window is expected to compact before the next prompt. Not
verified: that an omp copy of several million tokens resumes cleanly. That needs a real resume, so
no omp opt-in ships. If an over-window omp resume is seen to fail, the fit can be applied to omp by
writing a fitted journal (a compaction record plus the kept turns) from `to-omp` and `to-pi`.

**Where it is checked.** `sesync-conv/src/fit/tests.rs`: long omp, Claude and OpenCode sessions
through every message-based target, the cut rule at every position, both refusals, a budget that
fits without a cut, and image-heavy windows (whole turns with their images, the estimate from a
known size, a withheld image costing its note). `sesync-conv/src/attach/tests.rs`: header sizes,
tokens, limits, notes, the round trips, and the tool-result, URL, OpenCode file and many-image
cases. `sesync/tests/context_fit.rs`: the daemon's own install path through the real converter.
`sesync/src/harness/window.rs`: the window rules and the OpenCode config reader.

## Attachments

A copy written for a message-based target carries an image as that target's own image block when
the target takes it. Anything it does not carry leaves a text note **in the same message, at the same
position**, so the reader sees that something was there. The note is ordinary text, so every
converter and target carries it. The counters of each converter still count what was dropped.
Code: `sesync-conv/src/attach.rs` (the one decision, `judge`, plus the note format, limits, header
sizes and token bounds); tests in `sesync-conv/src/attach/tests.rs`.

**The note.** `[attachment not carried: <name> (<mime>, <size>) — <reason>; kept in the source session]`.
The name is the source's own `filename` only. A path or a URL is never written, because a path can hold
private directories and a URL a query. Sizes are decimal (`1.2 KB`, `5 MB`). Never content.

**What is not carried, and what leaves a note:**

| Attachment | Source | Target | Note reason |
|---|---|---|---|
| File, path, http URL, non-image data URL | OpenCode `file` part | all | kept in the source session |
| Image by URL, or by Files API id | Claude `image` source `url` / `file` | all | kept in the source session |
| Image with no bytes, or a blob reference the journal does not hold | any | all | the journal holds no bytes / only a blob reference |
| Image with no inline bytes, file or thumbnail | Antigravity user step | all | the conversation holds no bytes for it |
| Image whose base64 does not decode | any | Antigravity | its base64 data does not decode |
| Image over a target limit (below) | any | that target | over the limit; kept in the source session |
| Tool-result image | any | Claude, OpenCode, Antigravity | this copy does not carry tool-result images (Antigravity: no slot for them) |
| Image in a reply (assistant turn) | any | Claude, Antigravity | the planner step has no slot for images |

OpenCode carries an image in a reply as a file part, as it does a user image.

**Limits**, checked on the image's base64 text (`attach::CLAUDE`, `OPENCODE`, `ANTIGRAVITY`):

| Target | Bytes per image | Pixels per side | Rule | Source (checked 2026-10-26) |
|---|---|---|---|---|
| Claude | 5 MB base64 | 8000 | above 20 images in one request, 2000 | Claude vision docs, "Request limits": 10 MB on the API, 5 MB on Bedrock, 8000 px, the 2000 px rule above 20 images (`platform.claude.com/docs/en/build-with-claude/vision`) |
| OpenCode | 5 MB base64 | 8000 | none | OpenCode sends to whichever provider the session uses; the copy keeps to the smallest documented limit (Claude on Bedrock) |
| Antigravity | 20 MB base64 | none | none | Gemini: "inline image data limits your total request size ... to 20MB" (`ai.google.dev/gemini-api/docs/image-understanding`); no per-image pixel limit documented |

Claude runs on Bedrock too, so the copy keeps to Bedrock's 5 MB. The Claude 2000 px rule applies to
every image of a request above 20 images, and the copy is one request, so the writer counts the
user images it carries (`attach::carried_count`) and withholds only the ones above 2000 px when the
count exceeds 20. The request-size limit (32 MB on Claude's standard endpoints) applies to the whole
request, not to one image, and is **not** enforced: the fit budgets tokens, not bytes.

**Image tokens** (`attach::image_tokens`). The estimate is the larger of two upper bounds, read from the
image's header (PNG, JPEG, GIF, WebP; `attach::dims`):

- Claude: one token per 28 x 28 pixel patch, `ceil(w/28) * ceil(h/28)`, capped at 4784, the
  high-resolution tier (Claude 4.7 and later). The standard tier caps at 1568. The copy does not
  know which model resumes it, so the larger cap is used. Downscaling only lowers the count, so this
  bounds the cost after any resize.
- OpenAI tiles (`gpt-4o` family, `detail: high`): scale to fit 2048 px, scale the shorter side to 768
  px, then `85 + 170` per 512 px tile.

A header that cannot be read costs 1600 (`FALLBACK_IMAGE_TOKENS`). Examples: 1920 x 1080 costs 2691,
1000 x 1000 costs 1296, 100 x 100 costs 255. The patch rule is the one the current Claude documentation
gives; an earlier `w x h / 750` estimate is superseded.

**Round trips.** `to-claude`, `to-opencode`, `to-antigravity` and their `from-*` readers carry a user
image's bytes, MIME type, turn and place among the text byte for byte (checked in
`attach/tests.rs`: omp to Claude to OpenCode and back, and omp to Antigravity and back). Antigravity
stores an image apart from the text, so it keeps the order of the images, not their place among the
text.

**Real data** (read-only check, 2026-10-26, the five omp sessions with images, copies written to a
temp dir with `--context-window 100000000`): the user-turn images carried into each copy equal the
images the source holds on its live branch, in count and in the SHA-256 of their bytes, for both
Claude and OpenCode. Tool-result images (27 in two sessions) are not carried by either target and
leave a note. Images on inactive or archived branches are not in the live window and are not copied.

**Not carried, and why it is still open.** Tool-result images could be carried into a Claude copy
(its `tool_result` content takes images); they are noted for now. The request-size limit is not
enforced (see above).

## Local sync

- Each file harness lists its conversations (`Harness::sessions`) and each database harness its
  rows (`Harness::rows`, one read per pass). `scan` decides whether a source changed and is
  quiet enough (`SESYNC_QUIET`, default 20 s; `MIN_BYTES`; `SESYNC_MAX_AGE_DAYS`, default 14).
- A chosen mirror target with no mirror forces a pass. When a write keeps failing (an empty
  stub session, a conversion error), retries back off (`scan::mirror_demand`,
  `scan::mirror_retry_due`): the quiet period after the first failure, doubling to a 10-minute
  cap; a changed file and a successful pass reset it. The TUI shows a chosen target with no
  file as `pi?` (pending) or `pi!` (failing) in the MIRRORS column.
- Mirror **placement** follows the source session's own project directory, not the target
  store's layout, by each harness's own folder rule, read from its source: Pi files a project
  under `--<absolute path>--` (pi-coding-agent 1.1 `getDefaultSessionDirPath`: one leading
  separator dropped, `/`, `\` and `:` made '-'); omp under `-tmp-<relative>` for a cwd in the
  temp root, `-<relative>` in the home (`-SkillsOutlie` for `~/SkillsOutlie`, computed from the
  real home `Env.home`, not the store's parent), else Pi's absolute form (oh-my-pi 18.12
  `getDefaultSessionDirName`); Claude buckets are separator-replaced absolute paths. The rules
  live twice, in `harness/journal.rs` (`pi_bucket`, `omp_bucket`) and in the converter that
  writes the copies; they change together. The cwd is read from the source's head
  (`Harness::cwd`, `journal::cwd_from_head`). A recorded mirror is stale (`scan::mirror_stale`)
  when the target says it is misplaced (`Harness::misplaced`: its bucket disagrees with that
  cwd), the file is gone, or, for a database harness, its id is absent from the rows the scan
  read; the next pass rewrites it, and `mirror_write::record_mirror` replaces the record,
  deleting the superseded file only when it is unchanged (the install itself replaces an older
  file with the same id in the folder it writes to, after the archive kept it if sesync had not
  written it; a superseded file already gone leaves no key). Before 2026-10-21 Pi copies, and omp
  copies of a temp-root or outside-home project, went to a folder named by a wrong rule
  (`-<absolute>-`), which their harness never lists for the project; those copies are moved this
  way on the first pass of a fixed daemon.
- A source's identity is `(fmt, key)`. omp and Pi both use the journal format; their `key` is
  the session id. OpenCode's `key` is its session id (`ses_...`); its display title is
  recorded in `Source::title` at scan time because the source does not carry one on disk.
- `mirror_write` is the only writer. It claims the conversation lock (`with_claim`), then hands
  the canonical journal to the target's `Harness::install` (omp, Pi and Claude through
  `journal::install`, agy through `antigravity::store::install_antigravity`) and records a
  created file in `State::mirror_keys` so the daemon never mistakes a mirror for a source. A
  source that is not a journal is converted first by its own harness (`Harness::to_journal`:
  `sesync-conv from-claude`, `from-antigravity`, an OpenCode export): a raw transcript or
  database must never be copied through to another harness.
- The OpenCode target is an import, not a file: `opencode::store::install_opencode` converts the same
  journal to an import bundle (`sesync-conv to-opencode`) and runs `opencode import` with the
  conversation's directory as the working directory, so the session lands in the right project.
  `opencode import` conflict-ignores existing message ids, so the writer deletes the previous
  mirror id first (`opencode session delete`); the deterministic id
  (`opencode::mirror_opencode_id`) makes that a replace, never a duplicate. The import is not
  atomic (it writes the session row, then stops at the first message it rejects), so the
  bundle is first imported into a throwaway store (`XDG_*` pointed at scratch) and only a
  bundle that imports there may delete and replace the real session. The delete runs in the
  directory the store keeps the session under (`opencode::store::session_directory`), since
  `opencode session delete` only finds a session from inside its own project; the import runs in
  the conversation's own directory, so a copy never stays in a wrong project. The mirror
  record carries the session id instead of a path and a content fingerprint
  (`opencode::store::content_fingerprint`) as its `installed_hash`; the id is not added to
  `mirror_keys` (that set names files, and a session id in it could hide a real OpenCode
  session from the scan).
- **Mirror ids are minted from the conversation's stable id, not from the moving source key**
  (`Source::conv`: the uuid/ses id of the store copy that started the conversation). A
  turn-taking promotion changes the source key; a key-derived id would mint a new copy in
  every other store and leave the old ones behind. A copy already recorded keeps the id it has
  (`mirror_write::recorded_id`), so each store's copy is replaced in place for the
  conversation's lifetime, including the old source a promotion demoted, which keeps the id its
  harness has always known it by.
- **Bytes sesync did not write are never replaced without a verified archive copy**
  (`mirror_write::preserve_foreign`, `archive_store::keep_before_replace`). `installed_hash`
  means "what sesync wrote": a file's sha256, an OpenCode copy's content fingerprint, empty
  when the bytes are not sesync's (the demoted original of a promotion, a record of an older
  binary). Before a write replaces a copy whose current content differs, the bytes (an
  `opencode export` for a store copy) go to `<state>/archive/<conversation>/<name>.<ms>.hsar`,
  read back and compared; if that fails, the write is refused and retried later. A journal with
  no user or assistant message never replaces any copy (`scan::journal_has_messages`).
- **Turn-taking** (`turn.rs`): a mirror is a copy, but the user may answer in the copy's
  harness. An answer is a user prompt in the copy newer than every prompt of the source
  (`Harness::newest_prompt`; sesync's own compaction note and
  command wrappers are not prompts). Every copy sesync writes carries the source's own
  timestamps, so changed bytes alone (a rename, resume bookkeeping, an older write, a state
  record that fell behind) never move the source. Detection costs one stat per recorded mirror
  per pass (`Mirror::edit_stamp`); the prompts are read only when the fingerprint moved, and
  for OpenCode only when the row's `updated` passed `Mirror::target_updated`. The newest answer
  wins (ties break by harness name), the copy becomes the session's source (the main harness
  moves) and the same pass rewrites every other configured copy from it without the quiet
  window. The old source becomes the copy in its own harness with an empty `installed_hash`.
  Leftover tangles (entries recording each other as mirrors) are collapsed to the most recently
  turned entry before any copy is checked, so a stale entry cannot turn the conversation back.
  Resurrection is closed at every merge point: the daemon adopts from disk only keys it never
  held (`State::seen_keys`) that are no copy anywhere (`State::is_recorded_mirror`); the TUI
  prunes sources the daemon removed and its `save_user` adds only entries it created itself
  (`tui_created`); the scan and the session list never treat a recorded copy as a source.
- **The user's choices merge per key.** Shares, chosen targets and deletes are written by any
  TUI (two can be open at once) and read by the daemon. A TUI keeps the choices as it last read
  or wrote them (`State::user_base`); its save writes only the conversations and sessions whose
  choice differs from that (the ones changed in it), and everything else keeps what the file
  holds (`State::save_user`). When the file changes, the TUI takes the file's choice for every key
  it has not changed since (`State::absorb_user_choices`), so it shows the other TUI's choices; a
  choice changed in both, the last save wins. Deletes are only ever added, so both sides' markers
  are kept. The daemon never changes a choice; it takes them whole from the file before each pass
  and again just before it saves (`State::absorb_user_edits`).
- **One lock per conversation, whichever copy is live.** Every write claims the conversation's
  stable id, and every copy's own session id (and the source's, when it differs) is aliased to
  it in `<locks>/map/<id>` (`lock::write_alias`), which `sesync-lock` follows one hop. A turn
  inside any copy and the daemon's write of that copy contend for the same lock. Aliases are
  written only when the lock binary is present.
- The Antigravity CLI (`agy`, which replaced Gemini CLI on 2026-06-18) keeps one SQLite
  database per conversation, `$ANTIGRAVITY_CLI_HOME/conversations/<id>.db` (default
  `~/.gemini/antigravity-cli`), its title in `annotations/<id>.pbtxt`, and a summary cache
  sesync never writes. `sesync-conv to-antigravity` builds the database aside and publishes it
  atomically as `<id>.db` (the id is `mirror_uuid(conv, "antigravity")`, then the recorded
  stem), replacing an existing copy in place; when agy holds the copy open the converter
  refuses with "in use" and leaves it intact, which is a normal retry. Because the agy harness
  lists the same directory for sources, the mirror path **is** added to `mirror_keys`. agy is in WAL mode:
  a turn typed while agy runs lives in `<id>.db-wal` until agy exits, so one helper
  (`mirror::copy_files`, `copy_hash`, `copy_stamp`, `copy_mtime`, `remove_copy`) makes the
  scan's stamp and hash, turn-taking's fingerprints, `preserve_foreign`'s archive and cleanup
  cover the database and its WAL together. The prompt reader (`antigravity::store::newest_prompt`:
  the newest USER_INPUT step, type 14, timed by StepMetadata field 1) opens the database
  read-only without creating `-wal`/`-shm` next to agy's file (`antigravity::store::read_only`:
  read-only with WAL and index present, `immutable=1` without a WAL, else a scratch copy).
  Titles come from the annotations file, else agy's cached summary title (read only); a TUI
  rename runs `sesync-conv antigravity-retitle`, whose exit 2 means agy shows the name after
  it restarts. Whether agy is installed (the picker offer) is decided by `AGY_BIN`, else
  `%LOCALAPPDATA%\agy\bin\agy.exe`, else `agy` on PATH; sesync never runs agy.
- **Retired harness: Gemini CLI.** `State::retire_harness` runs for every `harness::RETIRED` entry at every
  load and merge (daemon, `sesync mirrors`, TUI reloads). A Gemini source is re-keyed to its
  best surviving copy (in `harness::ALL` order: omp, Pi, Claude, OpenCode, Antigravity; the copy must
  exist and not already be a source), keeping its conversation id, title and shares; its
  chosen targets lose `gemini` and the new format, its mirrors lose the new format's record.
  With no surviving copy the entry is dropped. Every other source releases `gemini` from its
  choices and mirrors, and `mirror_keys` forgets Gemini paths. No Gemini file is ever touched.
- **`Source::chosen_targets` is the complete write policy.** Empty (the default) means the
  daemon writes nowhere. The TUI picker sets it per session; it never offers the session's own
  format, and it only offers harnesses installed on the machine.
- Mirrors are rebuilt when the canonical source changes; a locked conversation is skipped, not
  queued. Un-choosing a target deletes the copy only when it provably holds what sesync wrote
  (file hash, OpenCode fingerprint) and its source is present; otherwise the record is released
  and the copy stays, as a session of its own.

## Team lifecycle

- **Create** (`sesync team create`): generates the admin Ed25519 key (kept on the operator's
  machine at `<config>/admin/device.key`, mode 0600), creates the space, signs member list v1
  (the admin key alone), and prints a one-time TOTP URI. The admin private key never goes to the
  server.
- **Join** (`sesync team join`, the TUI's "Join a team"): the member proves the TOTP and sends its
  device's public keys with the device's signature over `membership::enrol_message` (space,
  member, machine, code, entry; length-prefixed). Once the team has an admin key, `/enrol`
  checks that signature against the entry's own signing key before the code: no signature is
  400, a signature that does not verify is 403 with no token, and neither spends the code or
  counts as a wrong attempt (`http::enrol`). Nothing about the machine is stored before the code
  is confirmed. Then, by the key: a revoked or declined key gets 403 "this device was removed from
  the team" and no token; a key in the current list bound to this machine for this member is
  re-authenticated (200, token, admin key and signed list), and a listed key no machine holds yet
  is bound to this machine the same way; a listed key bound to another machine (or member)
  gets 409; a new key under a machine name bound to a listed key gets 409 "machine name already
  in the team" and nothing changes, so the real device keeps working; any other new key records
  or refreshes a join request (member, machine, entry, time; at most 3 per member and 20 per team,
  429 beyond; expires after 7 days) and gets 202 `status: pending` with a token, the admin key and
  the device fingerprint, and no list. A pending machine is never bound, so every member route
  refuses its token. The credential (under `~/.config/sesync` or `SESYNC_CONFIG_DIR`) holds the
  token, the machine id, the server it was joined on and the pinned admin public key, plus the
  signed list once the device is listed. That pinned key is the trust root: it is the only thing
  that can widen who this device accepts. Five wrong codes lock joining for 15 minutes, both on
  the machine and for the member whatever machine name the next attempt uses.
- **Waiting** (`team_join::check_approval`): a credential with an admin key and no list waits.
  The daemon's team step and the TUI's pull ask `/list`; 403 means still waiting (the daemon logs
  "waiting for the admin to approve <machine> (fingerprint ...)" once per team per run); 200 is
  the admin's approval, and the list, verified with the pinned admin key, is stored and the team
  syncs from the same step. A token that ran out while waiting is renewed first.
- **Roster** (`sesync team roster`): `/admin/roster` returns the signed list and its version, the
  member and machine bound to each listed key, the open requests with their entries, and `kem_pending`: each listed
  legacy entry whose machine has published a KEM key. The CLI verifies the list with the admin key on this machine and
  shows fingerprints it computes itself, and says when KEM keys are waiting.
- **Close SR2** (`sesync team close-sr2 <name>`): the admin's close of a team's classical records, after
  `sesync team reseal <name>` (member-side) has re-sealed them. See PROTOCOL.md "Session records and the SR2 close".
- **Sign keys** (`sesync team sign-keys <name>`): for each pending key, checks `kem_sig` under the entry's own signing
  key and the key's size, then signs list v+1 with the entry extended by its KEM key. Nothing is signed unless every
  pending key checks. The admin's own entry is upgraded the same way.
- **Bind** (`sesync team bind <name> [--yes]`): signs a list from before lists named their team again, with the same
  devices and the name. Every other change names the team by itself. Only an admin with several teams is asked to run it,
  after looking at the devices, because one admin key signs all of them and the old layout does not say whose list it is.
- **Approve, revoke, remove** (`sesync team approve|revoke|remove`): each builds list v+1 from
  the list v the CLI just fetched and verified with its own admin key (never from what devices
  sent at join), signs it on the admin machine and posts it to `/admin/list`. Approve adds the
  requested key, after checking `--fingerprint` when given (a mismatch signs nothing); revoke
  drops one machine's key; remove drops every key of a member and names the member in
  `removed_members`. The admin's own key is never dropped. Storing the list applies it: a key it
  drops is tombstoned and its machine unbound (the token is refused at once, the key never joins
  again), a key it adds binds the machine that asked for it, and a removed member leaves the
  member set, so `join` refuses them until `invite` adds them again. Revocation narrows the
  recipient set on the next seal.
- **Decline** (`sesync team decline`): `/admin/decline` drops the request and tombstones its key.
- **Renew** (`sesync team renew`): renews a token while the enrolment is inside its window and
  the device is listed; after that the TOTP is needed again, and that code-confirmed join starts
  a new 7-day window. A token names a machine, not a key: with a trust root, one issued before the
  machine's last code-confirmed join is refused on every route, so a device that was revoked or declined does not
  come back when its machine name is approved for another device (`Service::device_listed`). The daemon (each team step) and the TUI (before a manual pull) renew any
  token that runs out within an hour, so a team keeps syncing past its first day without a
  manual renew.
- **Upgrade of an existing team**: the first membership action on a team with a trust root
  (join, roster, decline, a list change) turns every machine binding whose key the current list
  does not name into a join request dated then, not a tombstone; bindings to listed keys stay. No
  member re-scans anything. A team created without an admin key (no trust root) keeps the legacy
  rule: the code alone admits, with no requests, approvals or tombstones.

Membership levels: the server's admin token authorizes `/admin/*`; a device token
(machine-scoped) authorizes member routes only while the machine is bound to a key the current
signed list names. A write also needs the record signed by a device the current list names.

## Completed turns (what team sync compares)

A conversation is compared with its team copy by its **completed turns**, never by its bytes or
file times (`sesync/src/turns.rs`). A turn is one user message and everything the assistant did
in answer to it: text, tool calls and their results. It is completed when it ends with an
assistant message that has no tool call (the final answer). A prompt still waiting for a reply, a
reply still running tools, and an aborted or failed reply with no content are not turns yet.

The turn hash is taken over normalized content, so one conversation hashes the same whichever
harness it was read through:

- **Kept:** the role sequence; text parts of user and assistant messages; tool calls by name and
  arguments (a non-object argument compares as `{"input": v}`, as `sesync-conv` writes it); tool
  results by their text, parts joined by a newline; a result counts only when it answers a call
  seen earlier and not answered yet.
- **Dropped:** ids, parent ids, timestamps, usage, model, stop reasons, thinking blocks and their
  signatures, images, and any text that is blank or starts with `<`. The `<` rule is how a Claude
  transcript marks wrappers and reasoning (`sesync-conv from-claude` drops them, or keeps reasoning
  as a `<prior_reasoning>` text), so both sides drop it and a copy that went through Claude stays
  equal. A prompt that starts with `<` is therefore not a turn of its own; its reply joins the turn
  before it.
- **Active branch:** the chain from the last message record in the file, followed by `parentId`,
  through every record. It is **not** cut at a compaction: archived turns stay in the file, and a
  copy made before the compaction still compares as a prefix.

`compare(local, team)` is the longest common prefix of the two turn lists:
`Identical`, `Ahead(n)` (local has n more), `Behind(n)` (the team copy has n more), or
`Diverged { common, local_new, team_new }` (neither is a prefix of the other). A `fingerprint` of
a turn list changes exactly when its completed turns change.

```mermaid
flowchart LR
    J["journal bytes<br/>(omp/Pi form)"] --> P["active chain<br/>message records only"]
    P --> N["normalize: text, calls, results<br/>drop ids, times, thinking, '<' text"]
    N --> T["completed turns<br/>hash each"]
    T --> C{"compare with<br/>the team copy's turns"}
    C -->|same list| I["Identical"]
    C -->|local is a prefix| A["Ahead n"]
    C -->|team is a prefix| B["Behind n"]
    C -->|neither| D["Diverged: common, both new parts"]
```

Known limits, all of them safe (a difference is reported, never written over): a conversation
compacted in omp and copied through Claude loses its archived turns on the Claude side, so it
compares as diverged; images and tool-call ids are not compared; a text part that a converter
rewrites in another way than the rules above would show as a change.

## Push path (exactly what runs)

1. `State::shares` holds the sessions the user shared with a team. Nothing else is eligible.
2. The canonical journal is built (`team_sync::canonical_for_source`: the omp/Pi file as it is, or
   converted: `sesync-conv from-claude` for Claude, `from-antigravity`, and `opencode export` +
   `sesync-conv from-opencode`). Its **completed turns** are parsed and fingerprinted
   (`turns::turns_of`, `turns::fingerprint`). When the bytes equal the recorded push bytes
   (`State::team[].hash`), the recorded fingerprint is used without parsing again.
3. A session with no completed turn yet is not sent (`TeamPass::waiting_for_turn`).
4. Migration: a session whose recorded push has no fingerprint (a state file from before turns) and
   whose bytes still equal the recorded hash records its fingerprint and sends nothing. No mass
   re-push on upgrade.
5. Due: the turns differ from the recorded fingerprint, the source has been quiet for
   `SESYNC_TEAM_QUIET` (default 120 s), and no held conflict (`State::team_conflict`) applies to these
   exact turns. Metadata appended to a journal, a trailing prompt and a reply still running tools
   never make a session due. `team_sync::is_due` is the pure rule.
6. `team_push` takes the conversation's lease. Then the guard (`team_sync::check_stored`) reads the
   stored record under the lease and compares its turns with this machine's:
   - nothing stored: push;
   - the stored copy opens (`sealed::open_stored_for_writer`: this machine's own records under any
     member list, anyone else's under the current verified list) and `turns::compare` says
     **Identical**: nothing is written, the fingerprint is recorded;
   - **Ahead** (the stored copy is a prefix of this machine's): push, as the next sequence, even if
     the stored sequence is newer than the last one this machine accepted;
   - **Behind** (this machine's turns are a prefix of the team copy) or **Diverged**: nothing is
     written. `State::team_conflict` records the reason, and pushes for these turns stay paused until
     the local turns change or the user decides (the TUI shows it);
   - the stored copy cannot be opened or read as a journal: nothing is written; the conflict says why
     (`unverified`), never the content.
   - **Keep mine** (`State::team_force`): the user chose to push this machine's copy over the team's.
     It applies only to the exact local turns and the exact stored sequence the user reviewed. Any
     other stored sequence leaves the guard above in charge, so a decision made about an older team
     copy never overwrites a newer push.
7. The record is sealed for the listed devices (`sealed::seal_for_devices`) under the lease version,
   which is its sequence, and written (`HttpTeam::put`, `POST /record/sealed`). The server checks the
   token, the exact lease version, the signature, the author's place in the current list and that the
   sequence equals the version, then stores the bytes. Sealing is randomized, so the change check
   never hashes sealed bytes.
8. On success `State::team[]` records the bytes hash, the push time, the list version and the turn
   fingerprint, and the conflict is cleared. A check that found the copy identical records the
   fingerprint and bytes without a push time.

```mermaid
flowchart TD
    A["shared session: quiet, turns changed"] --> H{"held for these turns?"}
    H -->|yes| P["paused: nothing read, nothing written"]
    H -->|no| L["take the lease"]
    L --> R{"stored copy?"}
    R -->|none| W["seal and write"]
    R -->|opens| C{"compare the completed turns"}
    R -->|"cannot open or read"| U["nothing written<br/>conflict: unverified, with the reason"]
    C -->|identical| I["nothing written<br/>fingerprint recorded"]
    C -->|"local is ahead"| W
    C -->|"team is ahead or diverged"| B["nothing written<br/>conflict recorded, pushes paused"]
    K["keep mine, for the reviewed<br/>local turns and team sequence"] -.-> W
```

## Pull path (exactly what runs)

1. `POST /sessions` returns conversation ids and, when the stored bytes carry one, each
   conversation's current record sequence. That number is advisory only: it can save a fetch,
   never authorize an accept.
2. The client skips a fetch only when it has a persisted floor and the advertised sequence is
   not above it. No floor, or no advertised number, means fetch.
3. `POST /record/sealed/read` returns the stored record bytes.
4. `open_record` checks, in order: v2 magic, parse, expected space, expected conversation,
   list version not below the reader's verified list, author listed in that list, signature,
   and sequence at or above the reader's floor. A failure is counted and dropped; it is never
   shown.
5. `team_pull_verified` merges accepted sequences upward into `State::team_seen`. The floor
   only ever rises. A record below it is a rollback and stays refused.
6. The daemon only displays what passed. Writing a pulled session into a harness is an
   explicit user action (`team_import`, an `i` key press from the TUI): the journal is written,
   as it is, into the first harness that keeps journals (omp), in the folder that harness lists
   for the cwd the session's header records (`Harness::folder_for_cwd`; the home when there is
   none), as `<start time>_<id>.jsonl`, created exclusively; an id the harness already holds is
   refused.
7. A listing the server refuses (a revoked device, a removed member) is reported with the
   server's reason (`PullOutcome::error`): the daemon logs it, the TUI shows it in the status
   line and on the team's card, and the pull never reads as an empty team. "Leave a team"
   (`team_actions::leave`) removes the credential, which is the only way out of a declined join:
   the server answers a declined key as it answers a pending one.
8. The TUI's Team tab is one list: one row per conversation this machine shares or the team holds
   (`app/team_tab.rs`). Each row's state comes from the completed turns the comparison read
   (`team_compare`, a worker; the TUI never reads a conversation itself), and is drawn as one marker:
   `=` in step, `↑` waiting to push (this machine has completed turns the team lacks), `↓` behind (the
   team has more) or not here (the team holds it and this machine does not), `≠` diverged (neither copy
   is a prefix), `•` shared by this machine with nothing to send yet, or still being compared. A `•`
   before the marker means this machine shares it. Columns: title, state, harness, project folder, LATEST
   BY (`this machine`; a teammate's device fingerprint from the verified list; `member@machine` for the
   admin when a roster read this run maps it), and UPDATED. The title takes the remaining width and
   carries the short id only when two titles are equal. The TUI pulls without a ctrl+r: at start, on
   opening the tab when its last pull is over 30 s old (`TEAM_LIST_FRESH`), and when the daemon's state
   shows a push newer than any it had (`App::absorb_daemon_state`).
9. Enter on a `≠` or `↓` (held here) row opens the divergence dialog: both copies' new turns after
   their common history, side by side when wide and stacked when narrow. Five choices. Every choice but
   "decide later" keeps both histories: the continued side keeps the conversation id, and the other side
   is a fork, a new omp session (forks install into omp, the first native journal harness).
   - Take theirs, keep mine here: the team copy replaces the session (the old copy is archived and read
     back first; `State::superseded` is written before the file changes); this machine's version is a
     fork titled "<title> (mine, forked)", not shared.
   - Take theirs, keep mine on team: as above, and that fork is shared with the team as its own conversation.
   - On a **behind** copy (this machine's turns are a prefix of the team copy: the conversation went on and was
     closed on another machine), both "take theirs" choices catch it up: the team copy replaces it (archived first,
     as above) and no fork is written or shared, because this copy has no turns of its own to keep. The dialog says
     so. "Open in herdr" refuses a copy the Team tab shows behind until it is caught up, so a resume never starts
     from the older turns and the next turn never diverges.
   - Keep mine, keep theirs here: this machine's copy is pushed over the team copy (`State::team_force`,
     for the exact turns and team record reviewed); the team's version is a fork titled
     "<title> (<who>, forked)", not shared.
   - Keep mine, keep theirs on team: as above, and the team's fork is shared with the team as its own conversation.
   - Decide later (or esc): nothing moves; pushes stay paused until the turns change.
   Take theirs needs a file-backed omp or Pi journal as the local copy. The bin runs the replacement after
   the key, with the state saved first and under the conversation's claim (`App::run_pending_replace`).
   A turn-taking mirror of the replaced copy cannot undo it: a copy's answer typed at or before the
   replacement is superseded and dropped by `turn::promote_changed`; answers after it still count.
10. Pulls the TUI makes on its own and the daemon's push are unchanged.

```mermaid
sequenceDiagram
    actor U as User
    participant T as TUI
    participant F as state.json
    participant D as daemon
    participant S as Team server
    U->>T: m on a session (share it)
    T->>F: save the share
    T->>U: Shared from this machine: waiting for the daemon
    D->>F: next local pass reads the share
    D->>D: shares changed: team step now, backoff reset
    D->>S: push (once the session is quiet)
    D->>F: record the push
    T->>F: reads the daemon's state (about once a second)
    T->>U: on the team, pushed just now
    T->>S: pull, because a newer push appeared
    T->>U: On the team: the copy, from this machine
```

## The machine registry (Phase 1)

A machine's own bridge protocol lets a viewer that can *dial* it list and drive its sessions. The
registry is the other half of that story: a machine that cannot accept an inbound connection (a
laptop behind a corporate proxy, a machine on a network whose owner opens no port) still registers
itself with the team service and publishes a sealed list of its sessions, so a viewer can see it and
say so. This is the whole of Phase 1: read-only listing, no prompts, no terminal, no socket.

The components and their boundaries:

| Piece | Where | Role |
|---|---|---|
| wire types | `sesync-protocol/` (new crate, serde only) | protocol version, request/reply structs, error codes, limits. Shared by the service and the client so they cannot drift |
| service rules | `sesync-team/src/registry.rs`, `Service::{register_machine, machines, machine, set_reach, put_summary, summary}` | the reach state machine, the device-key check, the summary version guard |
| service HTTP | `sesync-team/src/http.rs`, `server.rs` | the `/v1/…` routes, thin calls into `Service`, coded refusals |
| service schema | `sesync-team/src/pg.rs` | a versioned migration runner (`schema_migrations`) and the `machines` and `summaries` tables |
| client | `sesync/src/machines/registry.rs` (`Registry`, `TeamConfig`, `TransportError`) | the registry client; one place for the retry rule, the scheme check and the protocol header |
| TLS | `sesync/src/http_agent.rs` | the one configuration every `ureq` call uses: the platform's certificate store, read once on first use, no client certificate. `SESYNC_CA_FILE` is refused because a second configuration is not shipped |
| summary | `sesync/src/bridge/summary.rs`, `push.rs` | build the session list, fingerprint it, seal and sign it, push when it changed |
| reach | `sesync/src/bridge/reach.rs`, `server.rs`, `cli.rs` | record the first non-loopback inbound connection; `sesync bridge reach` writes the settings and reports `operator` |
| viewer | TUI Machines tab, `sesync machine list` | read `GET /v1/machines/list` and each machine's summary version |

`reach` is one field with three sources. A machine registers `outbound-only` by default; its first
accepted non-loopback inbound connection flips it to `two-way` (`reach_source: "inbound"`); the
operator can pin either value (`sesync bridge reach`, or `/v1/admin/machines`), and a pinned value
is sticky. Loopback never counts: a bridge listening on `127.0.0.1` for debugging must not relabel
a machine nothing can dial. **Nothing about correctness depends on `reach`**: it selects a preferred
transport and the machine's timing, and a mislabelled machine still works.

The summary is one sealed, signed `SR3` record per machine (conversation `machine:<id>`, sequence =
version). The machine builds JSON — the sessions' ids, titles, harnesses, pane states and update
times — seals it for every device in the admin-signed list (the data key is wrapped to each device's ML-KEM-768
key: SHA-384 KDF, AES-256-GCM), signs it with its own device key, and posts it. A device with no KEM key in the list
refuses the seal, naming it; an `SR2` summary is refused as the classical wrap. The service stores bytes it cannot open and enforces one rule: the version must move
forward. A viewer opens it with its own device key against the trust root it pinned at join, so the
service can neither read nor forge it. The machine remembers the version and fingerprint the service
already holds across a restart (`Pusher::resume_from`), so a restart neither rewrites version 1 nor
re-pushes an unchanged list.

The directory rules and the JSON shapes are in [PROTOCOL.md](PROTOCOL.md); the design, including the
mailbox and socket that are *not* in this phase, is `sesync-machines.md` §4 and §12.

## Trust model

What the server can do: refuse writes, withhold records, return an old record, or lie about
the sequence list. What it cannot do: read or forge a session, add a device to the list, make
a client accept an author that the pinned list does not name, or roll a client below its
floor. The pinned admin key is the root; the server merely stores the admin's signature.
Every use re-verifies the list: `Trust::verifier()` parses and checks the signature before
any seal or open, so a fetched list can only narrow or widen within what the admin signed.

The client trusts the *newest* verified list it has seen (`fetch_and_verify` refuses a lower
version) and keeps it: every pull and every push step stores a newer verified list in the
credential (`team_join::ratchet_list`, `TeamWatch::keep_newer_lists`), so the list held only moves
forward and, after a revoke, no server can hand this machine back a list that still names the
revoked device, across restarts too. Until 2026-10-21 the credential kept the list from its
approval, so "a lower version" was measured against that one. A writer whose list is behind the
server's will have its record refused: it must refresh before sealing. This is deliberate, so a
device cannot seal under a list that already revoked someone.

A list change re-seals unchanged records. Readers refuse a record sealed under a list older than
theirs (`RecordError::StaleList`), and a device added to the list was never a recipient of the
records sealed before it, so after any approve, revoke or removal every stored record is unreadable
until it is sealed again. Content pushes alone would leave a quiet conversation hidden for good. So
each push step also asks, once per conversation and list version (`TeamPush::list`), whether an
unchanged shared conversation needs it. It takes the conversation's lease first and reads the stored
record back under it (`team_sync::needs_reseal`); it re-seals the same content under the current list
only when the record's own signature proves this machine wrote it (`signed_records::authorship`, which
needs no list and also refuses a sequence below this machine's floor, so a forged header or a replayed
older record of its own cannot trigger it) and it is sealed under an older list. A push another member
lands after an earlier read is therefore seen, not replaced. A record written last by someone else gives
the lease back without a write, so an older copy never replaces newer content; that author re-seals it,
and until that machine runs again its records stay unreadable. The daemon logs `N re-sealed under the
current member list`.

Admission. The team code is a shared secret, so the server never admits on it: a code holder can
ask to join and re-authenticate a key the admin already listed, nothing more. A new key waits as a
request until the admin's CLI signs it into the next list; a listed machine's key cannot be
swapped through a join; a revoked or declined key is tombstoned and refused at every join. Names,
machines, requests and fingerprints are served only on `/admin/roster`; a member fetches only the
signed key list on `/list`, and a pending or revoked device gets no list, no conversation ids and
no records. The admin CLI builds every new list from the list it verified with its own key, so a
server that lied in the roster could at worst hide a request or misname a machine: it cannot add
a key, and the CLI refuses to drop the admin's own key whatever name the server gives it. A join
must be signed by the private key of the entry it presents, so a code holder who copies a listed
device's public entry gets 403 and no token; one who presents a key of their own under a listed
machine's name gets 409. A captured join is worthless once its code is spent, and the code is
one-use per machine.

## Wire formats

### Record v2 (`sesync-team/src/signed_records.rs`)

```
"SR2" or "SR3" | author(32) | list_version(8) | sequence(8)
      | space_len(2) | space | conv_len(2) | conversation
      | sig(64) | content
```

All integers big-endian. `sig` is Ed25519 over every byte except the 64 signature bytes.
`sequence` is the lease version. A record that starts with neither magic is refused as
`UnsupportedFormat`; v1 is not converted. There is no production v1 data. The magic names the wrap: `SR3` (ML-KEM,
below) for every new record, `SR2` (classical `session_keys` wrap) read only. `open_record` opens both for a session;
`open_summary_record` opens `SR3` only and refuses `SR2` as the classical summary.

### Summary record v3 (`sesync-team/src/kem_wrap.rs`, `signed_records.rs`)

The record container with magic `SR3`. Its content is `count(4) | count × (fingerprint(8) | ML-KEM-768 ciphertext(1088)
| wrapped data key(48)) | body`: one encapsulation per listed device, the wrap key from HKDF-SHA384 (the salt names
the format; the info binds the device fingerprint and the ciphertext), the data key sealed with AES-256-GCM under it,
and the body is the session AEAD under the data key. Used by session records and summaries alike; `open_record` and
`open_summary_record` both open it.

### Member list (`sesync-team/src/membership.rs`)

```
body = "SML2" | u32 space_len, space | u64 version | u32 count | { u32 len, entry } * count
signed list = u32 body_len, body | u32 sig_len, Ed25519 signature over body
```

The team is inside the signed bytes, because one admin key signs every team made on its machine. A list without
`"SML2"` and the space is the layout before 2026-12-24. It is read, never taken as a new list: the server refuses to
publish one (400), and a member goes on with the one it holds, but shares nothing under a newer one until the admin has
signed it again (`team_watch::accept_list`). The version a client compares is the signed one, never the number in the reply.
Upgrade the server first: an older server reads an `SML2` list as malformed and refuses it.

### Member-list device entries (`sesync-team/src/membership.rs`)

A device entry is its signing key (32), its box key (32), and, for a device with a KEM key, its ML-KEM-768 public key
(1184). The length is the version: 64 bytes is a legacy entry (no KEM key), 1248 is current. Both parse for the box
key (`entry_box`); only the current one carries a KEM key (`entry_kem`, `Verifier::kem_keys`). The admin re-signs a
legacy entry with its KEM key appended (`sesync team sign-keys`); `same_device` treats the two as one device.

### Record content (`sesync/src/sealed.rs`)

```
u32 wrap_count | { u32 device_len, device(32), u32 sealed_len, sealed } * wrap_count | body
body = codec(1) | data
codec 0x00 = stored, 0x01 = zstd
```

Wraps are `crypto_box` sealed boxes: the per-record random data key, sealed to each listed
device's X25519 box key. The body is ChaCha20-Poly1305 with associated data

```
u64 space_len | space | u64 conv_len | conversation | u64 sequence
```

so a body cannot be moved to another space, conversation or sequence even inside a valid
signature. Max session size: 64 MiB before compression and after decompression; decompression
is chunked with a bounded window, so a crafted record cannot exhaust memory. zstd level 3;
if compression does not shrink the session, the codec byte says stored.

### Member list (`sesync-team/src/membership.rs`)

The admin signs a versioned list of device entries, each a device's Ed25519 signing key and
X25519 box key (64 bytes); it names no member or machine (those stay server-side, admin-only).
The server refuses a list version that does not increase. Clients verify the signature against
the pinned admin key on every use. See the module for the exact encoding. A device's fingerprint
is the first 8 bytes of SHA-256 over its entry, as hex in four groups of four
(`membership::fingerprint`, e.g. `a1b2-c3d4-e5f6-a7b8`), shown alike by the server, CLI and TUI.

## Persistence

Client state (`<SESYNC_DIR>/state.json`, default `~/.local/share/sesync/state.json`):

| Key | Meaning |
|---|---|
| `sources` | per `(fmt,key)`: `conv`, `last_seen_change`, `last_hash`, `failures`, `last_failure`, `mirrors`, `chosen_targets`, `title`, `turn_at`. A file written before 2026-10-31 may carry `last_stamp`; it is ignored |
| `sources[].sync` | per chosen copy: `{ok_at, problem, problem_at}`, the daemon's last good write and last failure. Settled on every pass (`settle_sync_records`): a copy no longer chosen loses its record at once, and a file copy written before the record existed gets `ok_at` once from its mtime (never for a diverged copy or bytes sesync did not write; an OpenCode copy waits for its next write, since its row time is the imported conversation's). A problem that says "will retry" (the copy was in use) shows as waiting, not failing |
| `mirror_keys` | every path/id the daemon created; never treated as a source |
| `subagents` | parent session → subagent transcript paths |
| `deleted` | user-owned, written by the TUI: source key → when the user deleted it. Every load and merge (daemon and TUI) forgets each such session that is gone (`State::forget_deleted`): the record goes and its copies are released, so it is never listed as missing and the daemon does not bring it back. Kept for a day, which any running daemon outlasts |
| `shares` | user-owned, written by the TUI: conversation id → the teams it is shared into; merged per conversation (see "The user's choices merge per key"). A file written before teams were per session carries a `marked` list instead, folded into `shares` once the machine's teams are known |
| `team` | per session: `{hash, pushed_at, list, turns}`. `hash`: the canonical bytes at the last push, or at the last check that found the turns unchanged (used only to skip re-parsing). `pushed_at`: the last successful push. `list`: the member-list version the record was last sealed under, or confirmed to need no re-seal at (0 in older files: checked once). `turns`: the turn fingerprint the team copy agreed with at the last push or check (`turns::fingerprint`); empty in older files, which migrate on their first pass without a push (see "Push path" step 4) |
| `team_conflict` | daemon-written, per (space, conversation): `{local, at, kind, count, local_new, team_new, why}`. Present while a push is held back: `kind` is `behind`, `diverged` or `unverified`; `local` is the turn fingerprint when it was found, and pushes stay paused while the local turns still equal it. Cleared by a push or by a check that finds the copies identical; once the local turns change, the next guard run replaces or clears it |
| `team_force` | user-owned, written by the TUI's "keep mine": per (space, conversation): `{local, team_seq}`. It applies only to that local fingerprint and that team sequence (`push_due`, step 6), so it goes inert once either moves. Merged like the shares: a save adds this process's new requests, and the daemon reads the file |
| `superseded` | user-owned, written by the TUI's "take theirs": per conversation id: the time the local copy was replaced. A copy's answer typed at or before that time is dropped by `turn::promote_changed`, so a turn-taking mirror of the replaced copy never promotes back over the team's copy. Merged by the latest time and never removed, like `deleted` |
| `team_seen` | per conversation: highest accepted team sequence (rollback floor) |

A missing state file is empty state; a corrupt one is an error (silently dropping it would
forget every mirror and risk duplicate writes).

Credentials and keys. The CLI, the TUI and the daemon all use the same config dir:
`SESYNC_CONFIG_DIR`, default `~/.config/sesync`. A credential written by `team join` is
therefore visible to the daemon without any copying.

| Path | Contents |
|---|---|
| `~/.config/sesync/teams/<space>.cred` | token, member, machine, server, pinned admin key, signed list, list version (no list while the join waits for the admin); mode 0600. A team name holding `/ \ : * ? " < > \|`, `%`, a control character, a leading dot or a trailing dot or space has those characters percent-encoded in the file name |
| `~/.config/sesync/device.key` | this machine's device Ed25519 + X25519 keys; mode 0600 |
| `~/.config/sesync/admin/device.key` | admin key, only on the operator's machine |
| `~/.config/sesync/admin/teams.json` | the teams started from this machine: `[{team, server, token_file}]` (the token file's path, never the token), so the TUI's admin dialogs work there without environment variables |

Server store (`sesync-team/src/pg.rs`), one schema per deployment:

| Table | Purpose |
|---|---|
| `spaces` | wrapped space key |
| `records` | `(space, conversation) → signed record bytes` (opaque) |
| `trust` | current admin-signed member list |
| `admin_keys` | the admin public key pinned at create |
| `devices` | machine bindings: the listed key each machine joined with or was approved for |
| `requests` | open join requests: `(space, machine) → member, entry, requested_at` |
| `tombstones` | revoked and declined device entries per space; the device (its signing and box keys) is refused at every join, whatever KEM key it brings |
| `enrolled` | enrolment timestamps |
| `gates` | per-machine authenticator code state (used codes, lockout) |
| `owners` | the member each bound machine belongs to |
| `backups` | per-space backup policy |
| `machines` | the registry: `(space, machine) → name, reach, reach_source, platform, capabilities, direct_endpoint, box_pub, inbound_at, last_seen, revision, created, updated` |
| `summaries` | one sealed summary per machine: `(space, machine) → version, sealed, updated` |
| `schema_migrations` | `version, applied_at, name`. `PgStore::migrate` applies the pending steps in order, each in its own transaction, and **refuses a schema newer than the binary** |

## HTTP routes (`sesync-team/src/server.rs`)

| Route | Auth | Purpose |
|---|---|---|
| `GET /healthz` | none | liveness |
| `GET /metrics` | none | counters |
| `POST /admin/team` | admin token | create a space; returns the TOTP URI |
| `POST /admin/invite` | admin token | invite a member |
| `POST /enrol` | TOTP, and once the team has an admin key the device's signature (`proof`) over `membership::enrol_message` | join: 200 with token, admin key and signed list for a listed key; 202 `pending` with token, admin key and fingerprint (no list) for a new key; 400 without a signature, 403 when it does not verify (checked before the code); 403 for a revoked/declined key; 409 for a listed machine name or key; 429 beyond the request limits |
| `POST /renew` | token | renew a token inside its window (listed devices only) |
| `POST /lease/acquire`, `/lease/release` | member token | one writer per conversation |
| `POST /sessions` | member token | conversation ids + advisory record sequences |
| `POST /list` | member token | current admin-signed list (key entries only, no names) |
| `POST /admin/list` | admin token | store a newer signed list `{space, signed_list, removed_members?}`; dropped keys are tombstoned and unbound, added keys bind their requests, removed members leave the member set |
| `POST /admin/roster` | admin token | `{version, signed_list, listed: [{member, machine, fingerprint, entry}], pending: [{member, machine, fingerprint, entry, requested_at, age_secs}]}` |
| `POST /admin/decline` | admin token | `{space, member, machine}`: drop the request and tombstone its key |
| `POST /record/sealed`, `/record/sealed/read` | member token | the live sealed push/pull |
| `POST /record`, `/record/read` | member token | legacy plaintext routes, for teams without a trust root; a write to a team that has one is refused with 400 |
| `GET /v1/protocol` | none | the machine protocol version and the features this service speaks |
| `POST /v1/machines/register` | the machine's token | upsert a registry row (reach, endpoint, `box_pub`); `bad_key` if `box_pub` is not the device's box key |
| `POST /v1/machines/list` | any member token | every machine of the space, sorted, with the keys a viewer seals to |
| `POST /v1/machines/reach` | the machine's token | report `inbound`, or pin a value as `operator`; an operator value is sticky |
| `POST /v1/machines/summary/put`, `/get` | machine token / any member token | the sealed session summary; put refuses a version that did not move (`stale_summary`) |
| `POST /v1/admin/machines` | admin token | `action: "reach"`: the operator's override. `revoke` is a later phase (`feature_disabled`) |

The `/v1/…` routes answer with a stable `code` beside the prose. The full shapes, error codes and
limits are in [PROTOCOL.md](PROTOCOL.md).

## Environment variables

| Variable | Default | Meaning |
|---|---|---|
| `SESYNC_DIR` | `~/.local/share/sesync` | sync state and archives |
| `SESYNC_LOCK_DIR` | `~/.local/share/harness-sync/locks` | lock files |
| `OMP_AGENT_DIR` | `~/.omp/agent` | omp source |
| `PI_AGENT_DIR` | `~/.pi/agent` | Pi source |
| `CLAUDE_CONFIG_DIR` | `~/.claude` | Claude source |
| `ANTIGRAVITY_CLI_HOME` | `~/.gemini/antigravity-cli` | Antigravity CLI store: conversation sources and mirror target |
| `AGY_BIN` | `%LOCALAPPDATA%\agy\bin\agy.exe` (Windows, when present), else `agy` on PATH | only decides whether Antigravity is offered as a target; never run |
| `OPENCODE_DB` | `~/.local/share/opencode/opencode.db` | OpenCode source |
| `OPENCODE_BIN` | `opencode` | OpenCode CLI used for export (source) and import (mirror target) |
| `SESYNC_CONV` | beside the binary, else `~/.local/bin/sesync-conv` | converter |
| `SESYNC_LOCK` | beside the binary, else `~/.local/bin/sesync-lock` | lock binary |
| `SESYNC_QUIET` | `20` | local quiet seconds before a mirror is rebuilt |
| `SESYNC_MAX_AGE_DAYS` | `14` | ignore sources older than this |
| `SESYNC_POLL` | `5` | daemon tick and base team interval |
| `SESYNC_PASSES` | unlimited | run N passes then exit (testing) |
| `SESYNC_MACHINE` | hostname | machine id for joining |
| `SESYNC_CONFIG_DIR` | `~/.config/sesync` | team credentials, device key and admin key (CLI, TUI, daemon) |
| `SESYNC_TEAM_URL` | unset | team server base URL for a credential that predates recording its server, and for a team configured only by the environment; a joined credential uses the server it was joined on |
| `SESYNC_TEAM_TOKEN`, `SESYNC_TEAM_MACHINE`, `SESYNC_TEAM_SPACE` | from credential | optional overrides |
| `SESYNC_TEAM_ALLOW_HTTP` | unset | `1` allows a token to travel over plain `http://` to a non-loopback team server (a deliberately private network such as a WireGuard mesh); otherwise only `https://` or loopback is accepted (`team_url.rs`) |
| `SESYNC_TEAM_QUIET` | `120` | team quiet seconds before a push is due |
| `SESYNC_CHECK_SECONDS` (bridge) | `60` | the mailbox check interval, 30 to 60 (`machine.checkSeconds`) |
| `SESYNC_FAST_SECONDS` (bridge) | `3` | the mailbox fast-mode interval, 1 to 60 (`machine.fastSeconds`) |
| `SESYNC_TEAM_URL` (bridge) | unset | the machine's team service (`machine.team.url`); an override between the settings file and a command-line flag |
| `SESYNC_TEAM_SPACE` (bridge) | the credential's space | `machine.team.space` |
| `SESYNC_CA_FILE` | unset | **refused** when set: this release trusts the operating system's certificate store only. The refusal names the variable; it is never silently ignored |
| `HTTPS_PROXY`, `NO_PROXY` | from the environment | the registry client's proxy; loopback is never proxied, and `NO_PROXY` matches hosts and domains |
| `SESYNC_TEAM_POLL_MAX` | `60` | cap for the team poll backoff |
| `SESYNC_ADMIN_TOKEN_FILE` | unset | admin token for `sesync team` commands |
| `SESYNC_CONTEXT_WINDOW` | per target, see "Context fit" | context window in tokens for every message-based target |
| `SESYNC_CONTEXT_WINDOW_CLAUDE`, `SESYNC_CONTEXT_WINDOW_OPENCODE`, `SESYNC_CONTEXT_WINDOW_ANTIGRAVITY` | unset | the same, for one target; wins over `SESYNC_CONTEXT_WINDOW` |
| `SESYNC_CONTEXT_SHARE` | `0.75` | share of the window a copy may fill, above 0 and at most 1 |
| `SESYNC_CONTEXT_OVERHEAD` | `16384` | tokens reserved for the target's own prompt and reply |
| `HS_TEAM_URL`, `HS_TEAM_TOKEN`, `HS_TEAM_MACHINE` | unset | TUI remote view (legacy names) |
| `HS_E2E`, `HS_REQUIRE_CLAUDE` | unset | opt-in real-CLI tests |
| `HERDR_BIN_PATH` | `herdr` on PATH | herdr CLI used by "Open in herdr"; herdr sets it in its panes and popups |
| `HERDR_ACTIVE_WORKSPACE_ID` | unset | workspace new herdr tabs open in; herdr sets it for a custom command |
| `SESYNC_USAGE_FIXTURE` | unset | bridge only: a file holding an `omp usage --json` report, read instead of running omp (the e2e backend uses it). Flags for the bridge are in `docs/BRIDGE.md` |

Unknown or malformed values fall back to the default; a bad env var must never panic the
daemon.

`~` in the defaults above is the home directory: `HOME` when it is set and usable, else
`USERPROFILE` on Windows. On Windows a `HOME` that is not a drive or UNC path (an MSYS shell's
`/c/Users/...`) is skipped (`sesync/src/home.rs`; `sesync-lock` applies the same rule). Before
this, a daemon started at logon, with no `HOME`, put its state under the working directory.

## Opening a session in herdr

`sesync/src/herdr_open.rs` is the only code that talks to herdr. "Open in herdr" (the session
menu's first row, or `o`) builds a plan from the harness: `resume_argv` (the command, the
conversation's identifier last) and `project_dir` (the new tab's directory; the home directory when
it is unknown or gone, and the status line says so). The key only plans it and says "opening …
in herdr…"; the TUI draws that and then runs the open (`App::run_pending_open`), because every
herdr call is a process of its own (about half a second each on Windows). The open asks:

- **The tab list, once.** sesync labels its tabs `harness: title · <tag>` (the tag: 8 hex digits of
  the session key's SHA-256), so a tab it opened is found without asking about every pane.
- **Linux and macOS** (`Detect::Programs`: herdr reports a pane's foreground programs): process
  info only for the panes of the tagged tab and the panes in the session's project directory
  (`pane list` gives each pane's directory). A pane whose foreground process was started with the
  identifier as a flag's value (`omp --resume <path>`, `claude --resume <uuid>`, `opencode
  --session <id>`) is that session; a tagged pane with no foreground program is too. A bare picker,
  or a program that only names the file, is not.
- **Windows** (`Detect::ShellOnly`: herdr reports only the pane's shell and its `shell_pid`): for the
  tagged tab's panes, sesync reads the process list itself (`proc_tree::program_running_under`): any
  process below the shell except a console host counts, a child shell and git included (`bash script.sh`,
  a nested pwsh, git at a credential prompt, a cmd shim), if it is present in two snapshots 250 ms apart
  (a prompt starts short-lived tools while it draws, so one snapshot is not enough). A
  pane running something is the session: its tab is focused. A tagged tab back at its prompt (herdr
  restarted and restored the tab, or the harness was quit) gets the command typed again, so the
  session resumes in its own tab instead of a second one.
- A pane whose processes cannot be read, or whose process list cannot be read, stops the open or
  counts as running: a copy that might be the session is never started.
- **Otherwise a new tab**, created unfocused in the directory, the command typed into its root
  pane, then the tab focused. Keys pressed meanwhile stay in the popup instead of reaching the new
  shell in front of the command. If the typing fails, the tab is closed again.

```mermaid
sequenceDiagram
    actor U as User
    participant T as sesync TUI (herdr popup)
    participant H as herdr CLI
    participant W as Windows process list
    U->>T: o, or Enter on "Open in herdr"
    T->>U: "opening … in herdr…"
    T->>H: tab list
    alt Linux and macOS
        T->>H: pane list, process info for the tagged tab's panes and the project directory's only
    else Windows, a tab carries the session's tag
        T->>H: pane list, process info of that tab's panes (the shell's pid)
        T->>W: a program below that shell?
    end
    alt the session runs in a pane
        T->>H: tab focus
    else Windows: its tab is back at the prompt
        T->>H: pane run in that tab: the resume command
        T->>H: tab focus
    else not open anywhere
        T->>H: tab create --no-focus, in the project directory
        T->>H: pane run: the resume command
        T->>H: tab focus
    end
    T->>U: quits, so the popup closes onto that tab
```

On Windows that is four calls to open a new tab and four or five to focus or resume the session's
own tab, whatever the number of panes (it was one process-info call per pane, about eight seconds
with 16 panes, and could never match there because herdr reports only the shell). Each herdr call
times out after five seconds. Matching is per tab: the tab of the matched pane is focused, even when
other panes share it. `tests/herdr_open_live.rs` checks this against a real herdr on every
platform (opt-in, `--ignored`), including the resume into an idle tab on Windows.

### Checking a herdr build, and guarding `herdr update`

`sesync herdr check --herdr <exe>` (`herdr_check.rs`) tells whether a herdr build still does what
sesync needs, without touching the user's herdr. It starts that build's server headless under a
throwaway session name, with a copy of the user's herdr config (so the pane shell and the
ctrl+alt+s popup binding are the user's), and drives the real `herdr_open::open` with a stand-in
session: `sesync herdr probe`, which records its folder and `HERDR_BIN_PATH` and stays until
asked to stop. Steps: the binary runs; a server starts; `config check` accepts the config; a
workspace is created; "Open in herdr" opens a new tab and the typed command runs in the session's
folder with `HERDR_BIN_PATH` set; the tab keeps its label; a second open focuses that tab; on
Windows, once the probe ends, a third open types the command into the same tab. It stops at the
first failure, then stops the probe and the server and deletes the session. Exit 0 when all pass.

`sesync herdr guard` writes `update-guard.toml` in herdr's configuration directory (`name` and
the `check` command, the candidate binary appended). Our herdr build (branch
`fix/windows-split-mouse-report`, `src/update_guard.rs`) reads it in `herdr update`: after finding
a newer release and before downloading, it warns that sesync relies on this build, lists the build's
own fixes an official release may lack, and asks: test first, install anyway, or cancel (the
default; without a terminal it refuses, `--skip-integration-check` skips the question). Test first
downloads the release, unpacks it (Windows: `Expand-Archive`), runs the check on its binary, and
asks again (default no). Official herdr builds do not read the file, so once one is installed, later
updates do not warn.

```mermaid
sequenceDiagram
    actor U as User
    participant H as herdr update (our build)
    participant S as sesync herdr check
    participant N as candidate herdr (throwaway session)
    U->>H: herdr update
    H->>H: newer release found, update-guard.toml present
    H->>U: warning: sesync relies on this build; [t] test first, [i] install anyway, [c] cancel
    alt cancel (default)
        H->>U: Herdr was not updated
    else install anyway
        H->>H: download and install, as upstream
    else test first
        H->>H: download, unpack, nothing installed
        H->>S: run the check with the candidate binary
        S->>N: server, config check, workspace, Open in herdr with a probe
        S-->>H: exit 0 (all passed) or 1
        H->>U: passed/failed: install? [y/N]
    end
```

## Failure behaviour

| Situation | What happens |
|---|---|
| Another machine holds the lease | push fails, the session stays marked; retried after the quiet rule |
| Record sealed under an older list than the server's | server refuses (403); the client must `fetch_and_verify` and re-seal |
| Sequence below the reader's floor | dropped and counted as rolled back; never shown |
| Author not in the current list | dropped and counted; never shown |
| Record arrives for another space/conversation | refused before decryption |
| Session > 64 MiB | refused on seal and on open |
| Conversation locked locally | local mirror write skipped this pass |
| Team server unreachable | team step reports the error; local sync continues |
| Corrupt state file | daemon reports an error; it does not silently reset state |
| Mirror target removed | no new writes there; `mirror_cleanup` can remove what was written |
| Join with a new key | 202 pending; the device waits, its token opens nothing; daemon logs the wait once per run |
| Join with a revoked or declined key | 403 "this device was removed from the team"; no token, no credential change |
| Join with a new key under a listed machine's name | 409 "machine name already in the team"; nothing recorded, the real device keeps working |
| Join without the device's signature, or with one that does not verify | 400 without one, 403 when it does not verify; no token, and the code is not spent |
| Join by a removed member | 403 "not a member" until the admin invites them again |
| More than 3 open requests per member or 20 per team | 429; the admin answers some first |
| Approve with a fingerprint that does not match the request | refused locally; nothing is signed |
| Revoke or remove that would drop the admin's own key | refused locally; nothing is signed |
| A pending device's token on any member route | 403, as for a revoked device |
| The team copy is ahead of this machine (or diverged from it) | nothing is written; the conversation is held (`team_conflict`) and its pushes stay paused until its local turns change or the user decides on the Team tab |
| The stored copy cannot be opened or read (sealed under an older list by another member, not sealed to this device, not a journal) | nothing is written; held as `unverified` with the reason, never its content; the author re-seals it, or the user decides |
| A conversation with no completed turn yet | nothing is sent; it waits for the first completed turn |

## Live vs test-only modules

- Live: `team_pull_verified`, `team_watch`, `team_pass`, `team_push`, `team_sync`,
  `team_backoff`, `sealed`, `team_join`, `team_cli`, `device_keys`, `mirror_write`,
  `remote`/`remote_http` (TUI view), `team_import`.
- Test-only today: `team_pull` (superseded by the verified pull), `team_conflict` (display
  helper with tests but no runtime caller), `divergence` (guarded the old mirror fan-out;
  only its tests reference it), `harness::claude::compaction` (cuts Claude compaction-link
  cycles; nothing calls it since conversion moved to `sesync-conv from-claude`). Do not build
  on these without deciding to revive them.

## Rules for changes

1. The server never gets a key or a plaintext session. If a change needs either, the change
   is wrong.
2. A record format change needs a new magic (`SR3`); never reinterpret `SR2`. `SR2` is read only, and only until a team is
   closed (`sesync team close-sr2`).
3. Sequences, list versions and trust never move backwards. If a change could lower any of
   them, stop.
4. The canonical team copy stays the omp/Pi journal, whatever the source harness.
5. Every invariant in [AGENTS.md](../AGENTS.md) keeps its test; new edges get new tests.
6. Update this document with any wire, route, env or storage change, and update
   [STATUS.md](STATUS.md) at the end of the session.
