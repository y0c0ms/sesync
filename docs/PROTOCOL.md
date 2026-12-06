# The machine protocol, v1 (Phases 1 and 2)

This is the wire contract between a machine's `sesync bridge serve` and the team service
(`team-server`), and between a viewer (the TUI's Machines tab, `sesync machine …`, any program using
the client library) and the same service. Phase 1 shipped **register a machine, list machines, set `reach`, and read and write one
sealed session summary per machine.** Phase 2 adds **the mailbox: sealed prompts queued for an outbound-only
machine, and that machine's check that picks them up.** Tickets, sockets and presence are later phases. A
service says what it speaks at `GET /v1/protocol` (`"features": ["registry", "summary", "mailbox"]`).

The Rust types live in the `sesync-protocol` crate, which the service and the client both depend on,
so the two sides cannot drift. Wire types tolerate unknown and absent members; strict parsing
belongs to configuration files.

## Versioning

| Version | Where | Value |
|---|---|---|
| machine protocol | the `/v1/…` path prefix, plus `X-Sesync-Protocol` | `1` |
| mux protocol | WebSocket subprotocol `sesync.mux.v1` (a later phase) | `1` |
| bridge handshake | `e2ee_hello.v` inside a machine's own bridge | `3` |
| team record | the first bytes of a sealed record | `SR3` (sessions and machine summaries); `SR2` is read during the transition and refused once the team is closed |
| member-list device entry | the length of one entry in the admin-signed list | `64` bytes (legacy: signing key, box key); `1248` bytes (signing key, box key, ML-KEM-768 key) |

- **The path is authoritative.** `/v1/…` is protocol 1. A breaking change adds `/v2/…` and keeps
  `/v1/…` alive for a deprecation window.
- **Every client sends `X-Sesync-Protocol: 1`** on every `/v1` request. Absent is accepted as the
  path's version; a different major is refused `400 unsupported_protocol` with a coded body.
- Additive changes are small releases: a new optional member is `#[serde(default)]`, readers ignore
  members they do not know, and a new error `code` is treated as a refusal that is not retried.
- The older unversioned routes (`/enrol`, `/renew`, `/lease/*`, `/sessions`, `/list`, `/record*`,
  `/admin/*`, `/healthz`, `/metrics`) keep their shapes and their `{"error": …}` body without a
  `code`.

## Conventions

- Bodies are JSON with **snake_case** members, following the service's existing wire format. (The
  bridge protocol *inside* a machine's own WebSocket keeps Orca's camelCase; the two layers never
  mix.)
- **Everything is `POST` with a JSON body**, including reads, except `GET /v1/protocol`. The space
  and machine travel in the body; no query-string secrets, nothing for a proxy to cache.
- **Auth:** `Authorization: Bearer <member token>` on everything except `GET /v1/protocol`. The token
  is issued at join, is bound to one machine, and names the member and space. `space` in the body
  must be the token's space; a machine-only route's `machine` must be the token's machine.
- **Times** are integer seconds since the Unix epoch, from the service's clock.
- **Bytes** travel as standard base64: `box_pub`, `sealed`.
- **Errors** are `{"error": "<prose>", "code": "<stable code>"}`. The code is stable; the prose is
  not. A client branches on the code.

## Endpoints

| Route | Who | Body → reply |
|---|---|---|
| `GET /v1/protocol` | anyone | → `{"protocol":1,"min":1,"features":["registry","summary"],"server_version":"…"}` |
| `POST /v1/machines/register` | the machine's token | `{space, machine, name, reach, reach_source, platform, capabilities[], direct_endpoint, box_pub, kem_pub, kem_sig, inbound_at}` → `{"machine": <row>, "created": bool}` |
| `POST /v1/machines/list` | any member token | `{space}` → `{"machines":[<row>…]}`, sorted by machine id |
| `POST /v1/machines/reach` | the machine's token | `{space, machine, reach, direct_endpoint, reach_source}` → `{"machine": <row>}` |
| `POST /v1/machines/summary/put` | the machine's token | `{space, machine, version, sealed}` → `{"stored":true,"version":n}` |
| `POST /v1/machines/summary/get` | any member token | `{space, machine}` → `{"version":n,"sealed":"<base64>"}` |
| `POST /v1/admin/machines` | admin token | `{space, machine, action:"reach", reach, direct_endpoint}` → `{"machine": <row>}` |
| `POST /v1/mail/put` | any member machine's token | `{space, machine, client_id, envelope}` → `{"seq":n,"duplicate":bool}` |
| `POST /v1/mail/drop` | the sending machine's token | `{space, machine, client_id}` → `{"dropped":bool}` |
| `POST /v1/machines/check` | the machine's token | `{space, machine, inbound_at, ack[]}` → `{mail[], expired[], next_check_ms?, server_time}` |
| `POST /v1/machines/ack` | the machine's token | `{space, machine, seqs[]}` → `{"acked":n}` |

`mail/put` names the target machine in the body; the sender is the token's machine, which must be a listed
device. `admin/machines` with `action: "revoke"` still answers `501 feature_disabled`: removing a device from the
team is the revocation (design §13.1 #4), and it drops that machine's queued mail (below).

### A few bodies, complete

```json
{ "space": "team-a", "machine": "laptop-b", "name": "Laptop B", "reach": "outbound-only",
  "reach_source": "default", "platform": "linux",
  "capabilities": ["sesync.bridge.v1", "sesync.summary.v1"],
  "direct_endpoint": "", "box_pub": "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=",
  "inbound_at": 0 }
```

```json
{ "space": "team-a", "machine": "laptop-b", "version": 41, "sealed": "U1Iy..." }
```

```json
{ "protocol": 1, "min": 1, "features": ["registry", "summary"], "server_version": "0.1.0" }
```

### The machine row

```json
{ "space": "team-a", "machine": "laptop-b", "name": "Laptop B",
  "reach": "outbound-only", "reach_source": "default", "platform": "linux",
  "capabilities": ["sesync.bridge.v1", "sesync.summary.v1"],
  "direct_endpoint": "", "box_pub": "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=",
  "inbound_at": 0, "last_seen": 1767225601,
  "revision": 3, "created": 1767200000, "updated": 1767225601 }
```

- `reach` is `"two-way"` or `"outbound-only"`. `reach_source` is `"default"`, `"inbound"` (the
  bridge accepted its first non-loopback inbound connection) or `"operator"`.
- `box_pub` is the machine's X25519 device key: bytes 32..64 of its entry in the team's device list.
  The service refuses a key that is not the device it knows (`400 bad_key`), so a machine cannot
  register under a key it does not hold.
- `revision` is bumped on every register and reach write; `last_seen` moves on a register and on a
  summary put. Both are informational.

### Rules the service enforces

- `machine` is the token's machine on a machine-only route; a mismatched token is `401`.
- `reach = "two-way"` requires a `direct_endpoint` that is a `ws://` or `wss://` address. The check
  is a shape check; the service never dials it.
- `reach` changes to `two-way` only by an operator's action (`sesync bridge reach`, or the admin route with
  `reach_source = "operator"`). An inbound connection is a report: a `reach_source = "inbound"` report, or a
  check's `inbound_at`, is recorded or answered with the unchanged row and never flips `reach` (design §13.1 #2).
- A row whose `reach_source` is `"operator"` is sticky: the machine's own later report answers `200`
  with the unchanged row (and the machine logs that it lost the argument once). Only the operator
  moves it again.
- A summary's `version` must be **strictly greater** than the stored one, or `409 stale_summary`.
  That makes the stored list monotone: a replay or a skewed clock can never roll a viewer back.
- A sealed summary is at most 1 MiB; the route accepts 2 MiB of base64.
- A device KEM key (`kem_pub`, an ML-KEM-768 encapsulation key of 1184 bytes; the device's own key, which its
  member-list entry carries) is published only with `kem_sig`, the
  device's Ed25519 signature over `"sesync mailbox key v1" ‖ space ‖ machine ‖ kem_pub` (each part length-prefixed).
  A service that swapped the key cannot produce the signature, so a viewer that checks it against the device key in
  the signed list seals only to the real key. A key that does not verify is `400 bad_key`.
- `last_seen` is the machine's health: a viewer shows "offline" from it. Nothing in Phase 1 can type
  a prompt, read a terminal or deliver anything; the only thing a machine publishes is a sealed list
  of its sessions.

## The summary

The machine builds a JSON list of its sessions, seals it for the team's listed devices and signs it
with its own device key using the `SR3` record format (the `SR2` container, with the data key wrapped per device):

- conversation `machine:<machine id>`, sequence = summary version, space = the team;
- fresh data key, encapsulated per listed device to its ML-KEM-768 key (SHA-384 KDF, AES-256-GCM), Ed25519 signature by the machine;
- every listed device must carry a KEM key: a seal to a device without one is refused by name. An `SR2` summary is refused
  (a client error, not a wire code): the machine re-pushes it as `SR3` at its next change.

## Session records and the SR2 close

A team session record (a push under a lease, `/record/sealed`) is sealed as `SR3` exactly as a summary is, with the
conversation as its binding. A new client never writes `SR2`.

- A reader opens `SR2` and `SR3` session records during the transition, so existing team data is not lost.
- `sesync team reseal <team> [--dry-run]` (run on a joined member machine) re-seals each stored `SR2` record as `SR3` at
  the lease version, reading and writing under the lease. A record already `SR3` is left alone, so a re-run finishes
  what an interrupted run left. Records it cannot open under the current list, and conversations another machine holds,
  are listed by id, and the run goes on.
- `sesync team close-sr2 <team>` (the admin) closes the team: the server refuses while any stored record is `SR2`, and
  names them. Once closed, an `SR2` record is refused on `/record/sealed` (the lease and the unleased write alike) with
  HTTP `426 Upgrade Required` and a message to upgrade sesync. The flag persists in the store (Postgres schema 4).

The service stores the bytes and enforces only the version guard. A viewer opens it with its own
device key against the team's trust root (the admin-signed member list it pinned at join), so the
service can neither read nor forge a summary. The JSON inside is internal to the release; a viewer
reads it through the client library.

## The mailbox (Phase 2)

Delivery is **at least once, in `seq` order, deduplicated end to end** (design §4.4).

- **Put.** `(space, machine, client_id)` is unique: a retry returns the first `seq` with `duplicate: true` and is not
  queued again. `client_id` is a lower-case version 4 UUID; the sealed prompt carries the same id.
- **Caps** per target machine: 64 queued envelopes, 1 MiB in total, 64 KiB each. Expired envelopes do not count.
  A full queue is `429 mailbox_full`.
- **Rates** per minute: 30 per sending viewer, 120 per target machine. Over the rate is `429 rate_limited` with
  `Retry-After: 60`. A retry of a queued `client_id` is not a new publish and is never refused for rate.
- **Expiry.** An envelope lives seven days. A check drops expired ones and reports their `seq`s once in `expired[]`.
  A put does not report what it drops to make room for a duplicate check.
- **Check.** The machine sends its heartbeat, the `ack[]` it finished since its last check, and gets up to eight
  envelopes (at most 384 KiB raw) that are not yet acknowledged, in `seq` order. Delivered envelopes stay queued
  until acked, so a crash redelivers them. `next_check_ms: 3000` is returned only while more mail waits than this
  batch holds; the service shortens a machine's interval and never lengthens it.
- **Ack.** A machine acks each envelope after it has finished with it (applied, or refused). `ack` is idempotent.
- **Drop.** The sender cancels its own envelope before the machine has it; after delivery it is `dropped: false`.
- **Revocation.** Removing a device from the admin-signed list drops every envelope addressed to it and every envelope
  it sent. A revoked viewer's queued prompts are not delivered.
- The envelope is opaque to the service: its layout and crypto are `v3seal` (`sesync-machines.md` §6.2, and
  `docs/BRIDGE.md`). The service never opens it.

## Error codes (Phases 1 and 2)

| Status | `code` | When | Retried? |
|---|---|---|---|
| 400 | `invalid_request` | a required member is missing or malformed | no |
| 400 | `unsupported_protocol` | `X-Sesync-Protocol` names a major this service does not speak | no |
| 400 | `bad_reach` | `two-way` with no (or a non-WebSocket) endpoint, or an unknown value | no |
| 400 | `bad_key` | `box_pub` is not this machine's device box key, or `kem_sig` does not verify | no |
| 400 | `bad_envelope` | an empty envelope, or one above 64 KiB | no |
| 401 | `unauthenticated` | missing, expired or malformed token, or a token for another machine | no (renew or rejoin) |
| 403 | `not_member` | the token's device is not in the current admin-signed list | no |
| 403 | `not_a_machine` | a machine-only route for a device with no device entry / registry row, or a mail target with no registry row or no mailbox key | no |
| 404 | `no_such_space` | unknown space | no |
| 404 | `no_such_machine` | unknown machine in this space | no |
| 404 | `no_summary` | the machine has pushed no summary yet | no (wait for the machine) |
| 409 | `stale_summary` | `version` is at or below the stored one | no (re-read, re-stamp) |
| 413 | `body_too_large` | a summary above 1 MiB | no |
| 429 | `mailbox_full` | the target's queue cap (items or bytes) is reached | yes, with backoff |
| 429 | `rate_limited` | the publish rate per viewer or per machine is exceeded (`Retry-After: 60`) | yes, honour `Retry-After` |
| 501 | `feature_disabled` | a feature of a later phase (for example `action: "revoke"`) | no |
| 503 | `store_unavailable` | the database did not answer | yes, with backoff |

A 5xx and a refused connection or timeout are transient; every other 4xx is final. A client retries
with a growing wait and reports; it never retries a 401, a 403, a 400 or a 409.

## Body limits

| Route group | Request limit |
|---|---|
| `/v1/protocol`, `/v1/machines/{register,list,reach}`, `/v1/machines/summary/get`, `/v1/admin/*` | 16 KiB |
| `/v1/machines/summary/put` | 2 MiB |
| `/v1/mail/put` | 128 KiB (an envelope of 64 KiB, as base64) |
| `/v1/mail/drop`, `/v1/machines/check`, `/v1/machines/ack` | 16 KiB and 8 KiB respectively |

## What the service stores and can see

Machine rows (names, reach, endpoints, public keys, timestamps) and sealed summaries. It holds no
session text, no session key, no prompt, and no key it could use to open a summary. It can see which
machines talk to it and when, and the size of each summary — a small, stated leak.

## Version 1 is not the whole design

The design document (`sesync-machines.md`, §4 and §12) describes the versions that arrive with later
phases: tickets, presence and the temporary socket with its `sesync.mux.v1` framing. None of it exists in
this release. The mailbox routes can deliver a sealed prompt and nothing else: no route reads a terminal or
attaches to one.
