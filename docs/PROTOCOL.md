# The machine protocol, v1 (Phase 1)

This is the wire contract between a machine's `sesync bridge serve` and the team service
(`team-server`), and between a viewer (the TUI's Machines tab, `sesync machine …`, any program using
the client library) and the same service. Phase 1 ships exactly what is below: **register a machine,
list machines, set `reach`, and read and write one sealed session summary per machine.**

Mail, prompts, checks, tickets, sockets and presence are later phases. A service that speaks only
this subset says so at `GET /v1/protocol` (`"features": ["registry", "summary"]`).

The Rust types live in the `sesync-protocol` crate, which the service and the client both depend on,
so the two sides cannot drift. Wire types tolerate unknown and absent members; strict parsing
belongs to configuration files.

## Versioning

| Version | Where | Value |
|---|---|---|
| machine protocol | the `/v1/…` path prefix, plus `X-Sesync-Protocol` | `1` |
| mux protocol | WebSocket subprotocol `sesync.mux.v1` (a later phase) | `1` |
| bridge handshake | `e2ee_hello.v` inside a machine's own bridge | `3` |
| team record | the first bytes of a sealed record | `SR2` |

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
| `POST /v1/machines/register` | the machine's token | `{space, machine, name, reach, reach_source, platform, capabilities[], direct_endpoint, box_pub, inbound_at}` → `{"machine": <row>, "created": bool}` |
| `POST /v1/machines/list` | any member token | `{space}` → `{"machines":[<row>…]}`, sorted by machine id |
| `POST /v1/machines/reach` | the machine's token | `{space, machine, reach, direct_endpoint, reach_source}` → `{"machine": <row>}` |
| `POST /v1/machines/summary/put` | the machine's token | `{space, machine, version, sealed}` → `{"stored":true,"version":n}` |
| `POST /v1/machines/summary/get` | any member token | `{space, machine}` → `{"version":n,"sealed":"<base64>"}` |
| `POST /v1/admin/machines` | admin token | `{space, machine, action:"reach", reach, direct_endpoint}` → `{"machine": <row>}` |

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
- `reach_source = "inbound"` is accepted only together with `reach = "two-way"`.
- A row whose `reach_source` is `"operator"` is sticky: the machine's own later report answers `200`
  with the unchanged row (and the machine logs that it lost the argument once). Only the operator
  moves it again.
- A summary's `version` must be **strictly greater** than the stored one, or `409 stale_summary`.
  That makes the stored list monotone: a replay or a skewed clock can never roll a viewer back.
- A sealed summary is at most 1 MiB; the route accepts 2 MiB of base64.
- `last_seen` is the machine's health: a viewer shows "offline" from it. Nothing in Phase 1 can type
  a prompt, read a terminal or deliver anything; the only thing a machine publishes is a sealed list
  of its sessions.

## The summary

The machine builds a JSON list of its sessions, seals it for the team's listed devices and signs it
with its own device key using the existing `SR2` record format:

- conversation `machine:<machine id>`, sequence = summary version, space = the team;
- fresh data key, wrapped to every listed device's X25519 box key, Ed25519 signature by the machine.

The service stores the bytes and enforces only the version guard. A viewer opens it with its own
device key against the team's trust root (the admin-signed member list it pinned at join), so the
service can neither read nor forge a summary. The JSON inside is internal to the release; a viewer
reads it through the client library.

## Error codes (Phase 1)

| Status | `code` | When | Retried? |
|---|---|---|---|
| 400 | `invalid_request` | a required member is missing or malformed | no |
| 400 | `unsupported_protocol` | `X-Sesync-Protocol` names a major this service does not speak | no |
| 400 | `bad_reach` | `two-way` with no (or a non-WebSocket) endpoint, or an unknown value | no |
| 400 | `bad_key` | `box_pub` is not this machine's device box key | no |
| 401 | `unauthenticated` | missing, expired or malformed token, or a token for another machine | no (renew or rejoin) |
| 403 | `not_member` | the token's device is not in the current admin-signed list | no |
| 403 | `not_a_machine` | a machine-only route for a device with no device entry / registry row | no |
| 404 | `no_such_space` | unknown space | no |
| 404 | `no_such_machine` | unknown machine in this space | no |
| 404 | `no_summary` | the machine has pushed no summary yet | no (wait for the machine) |
| 409 | `stale_summary` | `version` is at or below the stored one | no (re-read, re-stamp) |
| 413 | `body_too_large` | a summary above 1 MiB | no |
| 501 | `feature_disabled` | a feature of a later phase (for example `action: "revoke"`) | no |
| 503 | `store_unavailable` | the database did not answer | yes, with backoff |

A 5xx and a refused connection or timeout are transient; every other 4xx is final. A client retries
with a growing wait and reports; it never retries a 401, a 403, a 400 or a 409.

## Body limits

| Route group | Request limit |
|---|---|
| `/v1/protocol`, `/v1/machines/{register,list,reach}`, `/v1/machines/summary/get`, `/v1/admin/*` | 16 KiB |
| `/v1/machines/summary/put` | 2 MiB |

## What the service stores and can see

Machine rows (names, reach, endpoints, public keys, timestamps) and sealed summaries. It holds no
session text, no session key, no prompt, and no key it could use to open a summary. It can see which
machines talk to it and when, and the size of each summary — a small, stated leak.

## Version 1 is not the whole design

The design document (`sesync-machines.md`, §4 and §12) describes the versions that arrive with later
phases: the mailbox (`mail`), the check heartbeat, tickets, presence and the temporary socket with
its `sesync.mux.v1` framing. None of it exists in this release, and no Phase 1 route can be used to
type, attach or deliver anything.
