# Component Design

**Status:** Approved architecture baseline

## Component map

| Component | Layer / plane | Main responsibility | Key contracts |
|---|---|---|---|
| Source catalog and revision service | Application / control | Draft, validate, activate, enable, stop, revise, probe and audit sources | `SourceAdapter`, repository |
| Destination catalog and revision service | Application / control | Destination configuration, capability checks, lifecycle and rollback | `DestinationAdapter`, repository |
| Routing service | Domain + application / control | Desired routes, crosspoint edits, take/immediate workflow, replacement, fan-out, locks, presets, batches and rollback | `RouteRepository`, operation service |
| Route planner/admission | Application / control | Validate compatibility, estimate resources and plan before mutation | `WorkerScheduler`, capabilities, `CapacityManager` |
| Operation manager | Application / control | Long-running lifecycle, progress, per-item results, cancellation and idempotency | Operation repository, event publisher |
| Worker registry and lease manager | Application / control | Registration, heartbeat, version/capability/capacity, state, assignment generations and lease expiry | `WorkerRegistry`, `LeaseProvider` |
| Scheduler/capacity manager | Application / control | Compatible, safe-capacity placement; waiting/rejection; local POC adapters | `WorkerScheduler`, `CapacityManager` |
| Reconciler | Application / control | Compare durable desired/assignment state with observed worker/pipeline state; recover after restart/loss | Repository, worker registry, event publisher |
| Network inventory | Infrastructure / worker | Discover stable interface identity, addresses, MTU, link/admin state, multicast and speed | `NetworkInterfaceProvider` |
| Media runtime manager | Infrastructure / media | Create/stop/reconfigure isolated source, route, destination pipelines | `MediaPipeline` |
| Source/destination adapters | Infrastructure / media | Transport-specific capture, decode, encode, output; advertise real capability | `SourceAdapter`, `DestinationAdapter` |
| Signal engine | Domain/application + worker | Parse, normalize, map, deduplicate/debounce, time, dispatch and audit signals | `SignalExtractor`, `SignalGenerator` |
| GPIO integration | Infrastructure / worker | Normalize logical state and execute outputs through selected backend/plugin | Device Server protocol, signal ports |
| API presentation | Presentation / control | REST/OpenAPI, auth middleware, problem details, read-only WSS | Application services |
| Web UI | Presentation / control | Endpoint editors, interface selector, matrix, operations, health, signal views | REST + WSS; TanStack Query |
| Persistence adapter | Infrastructure / control | PostgreSQL access and migrations | `StateRepository`; SQLx |
| Event/telemetry adapter | Infrastructure | Durable/replayable event envelopes as required; logs/metrics/traces | `EventPublisher`, OTel |
| Secret/backup adapters | Infrastructure | Non-revealing secret resolution and backup/restore provider | `SecretProvider`, `BackupProvider` |
| Device Server plugin | Separate deployment | Native plugin ABI and translation to ARC protocol v1 | Versioned authenticated WebSocket JSON |

## Dependency direction

```text
Presentation -> Application -> Domain
Infrastructure -> ports defined at Domain/Application boundary
```

Domain and application compile without Axum, SQLx, GStreamer, platform APIs,
AWS SDKs, or Device Server SDKs. Adapters implement ports at the edges. Shared
DTO/protocol crates contain versioned wire schemas only; they do not grant
callers access to internal domain objects.

## Command and observation flow

1. REST request is authenticated, authorized, bounded, and checked for
   idempotency and expected revision.
2. Application validates domain constraints and returns dry-run warnings or a
   structured rejection before side effects.
3. A short PostgreSQL transaction records operation/desired state and advances
   its revision; media side effects run asynchronously through worker
   assignment and operation lifecycle.
4. Worker verifies assignment generation and capability, applies the command,
   and reports observations/health.
5. Reconciler updates observed state without overwriting desired state, records
   audit/event outcomes, and emits WebSocket updates.

For route replacement, define compensation and partial-failure outcomes;
database transactions cannot make external media pipelines atomic.

## Automation command contract

The operator approved Phase 5 source work in parallel with the remaining
Phase 4 release/deployment gates. The separate automation listener must accept
the following plain-text commands, not JSON or Zephyr RTP packets:

```text
API:<key> SRC:<source>:DST:<destination>
API:<key> SRC::DST:<destination>
API:<key> GPO:<output> STATE:H
API:<key> GPO:<output> STATE:L
API:<key> GPO:<output> STATE:P
API:<key> SRC:'ESPN Sports':DST:'Station 1'
API:<key> GPO:'Go To Break' STATE:L
```

The sender closes each TCP connection after its one command; EOF, not a TCP
read boundary or idle interval, is the command boundary. Buffer fragmented
reads and apply explicit byte/deadline limits before parsing. Do not execute
an incomplete frame. No response protocol or retry/idempotency extension has
yet been agreed.

Unquoted ASCII digits select an automation number: `001` and `1` are the same
number. The parser normalizes leading zeros without integer conversion, so
large values cannot overflow. Other selectors are exact case-insensitive
friendly names, not prefixes or substrings. Single quotes delimit names with
spaces and distinguish a numeric friendly name from a number; the parser
preserves name spelling for catalog resolution. Duplicate matches must be
rejected, not arbitrarily selected. Quote escaping is not yet specified.

Authorized route commands replace the destination's current source immediately
without another confirmation command, reusing durable route operations,
assignment generations, output ownership and failure compensation. `H` means
high, `L` low and `P` uses the GPO output's configured pulse duration, not a
duration guessed by the listener.

Exactly empty, unquoted `SRC:` means Unroute: `SRC::DST:'To Linux-S4'`
or `SRC::DST:008`. The destination is still required. Whitespace-only and
quoted-empty sources are invalid. This uses the existing durable Unroute
admission and generation-pinned Stop/acknowledgement path, not a local-only
desired-state deletion. An idle destination retains existing Unroute semantics:
without route history admission returns `route_not_found`; a Stop that cannot
be confirmed reports `stop_unconfirmed`, never fabricated success.

The domain parser rejects control characters,
missing/unknown fields, malformed quotes and trailing/combined commands.
Authentication fields are redacted from Debug and parse errors never include
the supplied input. Parsing does **not** validate the key or authorize execution.
The source-tree API now hosts a separate opt-in TCP listener, with bounded
EOF framing, per-peer admission limits and durable per-key rate limits.
Administrator-session/CSRF-protected endpoints issue high-entropy,
scoped keys (`routes.write` by default, `gpo.write` for GPO commands), store
only SHA-256 verifiers, return secrets once,
list metadata and revoke keys. Each key has a required future expiry, owner,
description, exact sender-IP allowlist and last-used time. Revocation and
principal disablement are checked for every command under row locks.

The user explicitly approved unencrypted TCP on an isolated private network
with exact sender-IP filtering. Configuration must opt in explicitly, bind to
a particular private/loopback address and provide every ingress limit and
allowlisted sender. Wildcard/public binds, public senders and missing/invalid
configuration are rejected. No TLS option or Internet-facing deployment is
provided by this slice; plain TCP exposes the key and has no replay protection.

Authenticated route admission, its operation and its admission audit commit
in one PostgreSQL transaction; an audit failure rolls back the desired route.
Media switching remains asynchronous through the existing route processor,
with generation checks, output ownership when configured, and replacement
compensation. Acceptance is not proof of completed media switching. The
command audit links to the existing route-operation API for actual outcomes.
Ingress denials before framing are structured logs; framed rejection decisions
are durable audits without raw command/key bytes. No TCP acknowledgement is
sent, and reconnect/resend is a new request, not guaranteed idempotent.

Administrator endpoints expose current endpoint names/numbers and guarded
number assignment/clearing, without modifying media revisions or active
routes. Source/destination number namespaces are separate. Migration 0020
preserves assigned numbers and numbers remaining resources once in Configuration
order (`created_at, id`), skipping reserved numbers. Monotonic, serialized
allocation gives new resources the next unused number; deletion/reordering
does not renumber resources or automatically reuse deleted numbers. Canonical
unique indexes reject duplicate numeric assignments, including `001` versus
`1`; an upgrade with existing duplicates fails rather than silently remapping
them. Administrator edits use the same namespace locks and stale-value guards.
Configuration rows display at least three digits, e.g. `Input (001)`, with a
separate number editor available even while media configuration is enabled.
Explicit API clearing remains supported and displays `Unassigned`; it does not
cause an allocation on unrelated updates. Ambiguous names remain rejected.

An isolated native TCP/API/PostgreSQL/GStreamer test verifies real RTP PCM
identity before/after immediate replacement, clean Unroute, admin/CSRF gates,
key/IP/scope/expiry/rate/revocation decisions, ambiguity rejection and atomic
audit rollback. GPO commands require `gpo.write` and drive configured logical
outputs; see [GPO outputs and signal events](#gpo-outputs-and-signal-events).
Key-management UI, linked rotation metadata, native TLS and
operator sender acceptance remain open. The operator subsequently approved
the 2026-12-04 coordinated test deployment; TCP route execution is now enabled
on its approved private interface with exact listener/key sender allowlists.
Real replacement/restoration, measured RTP output changes and removal of
temporary verification access were checked. See the current
[deployment evidence](deployment.md#current-phase-45-test-server-rollout-2026-12-04);
this is not production or full Phase 5 acceptance.

## GPO outputs and signal events

A GPO output is a logical, numbered output (`friendlyName`, automation number,
enabled flag, pulse duration 10-60,000 ms) bound to a message driver. The
first drivers send one UTF-8 message per TCP connection (connect, write,
close) or per UDP datagram, unicast or multicast, with configured high, low
and optional pulse messages and a `none`/`cr`/`lf`/`crlf` line ending.
Messages are 1-1,024 bytes without control characters. GPO numbers form a
third namespace, separate from sources and destinations, serialized by the
`arc-automation-gpo-numbers` advisory lock; a blank number takes the next
unused number. Names are unique case-insensitively and cannot contain `'`.

`H` and `L` send the high or low message. `P` sends `pulseMessage` when set;
otherwise it sends high, then low after the pulse duration. A retrigger
during a pulse extends it, and `H`/`L` cancel the pending low. Deliveries are
serialized per output after the admission transaction commits, so a slow
device never holds database locks, with a 2-second delivery timeout. The
stored state (`unknown`, `low`, `high`, `pulsing`) is the last commanded state
after delivery, or `unknown` after a failed delivery; ARC does not read back
device state. On API restart, outstanding pulses end at their recorded time.
Generation tracking is process-local, so one API instance is assumed.

Every admin, automation and pulse-end action appends a `signal_events` row:
`gpo_command` (accepted or rejected admission) and `gpo_dispatch` (dispatched or
failed delivery), sharing a correlation ID. Automation audits record
`gpo_accepted` with the output ID; acceptance does not prove delivery. The
Configuration GPO page lists outputs as `Name (001)` with High, Low and Pulse
controls and a live event monitor. Zephyr GPI-to-GPO mappings, SCTE-35, Zephyr
GPIO emit and SCTE-35 insert remain planned.
