# Worker Control Protocol

**Status:** The provider-backed credential verifier, local-only JSON environment provider, conditional API executable wiring, TLS-gated WebSocket session, PostgreSQL-backed command dispatcher, worker WebSocket client with optional private-CA trust, generation-gated Prepare/Start/Stop handlers, structured worker failure acknowledgements, GStreamer media adapter, and opt-in worker Compose profile are implemented. The UI supports validated assignment lifecycle and durable route replacement; production secret stores remain incomplete.

## Decision

API-to-worker control and worker observations use a full-duplex WebSocket
connection carrying versioned JSON messages. Each connection is authenticated
as a worker service identity and bound to that worker's registered `workerId`.
The selected credential strategy is per-worker bearer credentials resolved
through the existing `SecretProvider` abstraction. A deployment must use TLS
for this connection. Concrete provider adapters, provisioning and rotation
remain subject to [Q13](open-questions.md).

The infrastructure authenticator resolves each credential from
`workers/{workerId}/control-token`, compares bearer values in constant time,
and returns generic rejection details. Provider failures are logged without
credential contents and reported as an authentication-service failure.

For a local POC, `LocalWorkerSecretProvider` loads
`ARC_WORKER_CREDENTIALS_JSON` at API startup. The value is a JSON object mapping
canonical worker UUIDs to 64-character hexadecimal bearer tokens. Generate
tokens with a cryptographically secure random source, keep the value out of
source control and logs, and restart the API to apply credential changes. This
environment-backed adapter is not a production secret store.

Workers initiate WSS to `GET /api/v1/workers/control`. The upgrade request
carries `Authorization: Bearer <token>` and `X-Worker-ID`. TLS terminates at a
trusted reverse proxy or ingress, which must overwrite `X-Forwarded-Proto` with
`https`; the API must only be reachable from that trusted network. The API
rejects requests without that marker as defense in depth. Do not log the
Authorization header.

The worker uses bundled public trust roots by default. Deployments using a
private CA can set `ARC_WORKER_CONTROL_CA_FILE` to a mounted PEM bundle; those
certificates are added to, not substituted for, public roots. TLS hostname and
certificate validation remain enabled. An unreadable, empty, or invalid bundle
prevents worker startup, and replacing the bundle requires a worker restart.

After upgrade, the worker sends a JSON hello such as
`{"kind":"hello","protocolVersion":3,"workerId":"<worker-uuid>"}` within five
seconds. The API verifies that the version and identity match the authenticated
request, then replies with a `welcome` message containing the protocol version
and worker ID. The current message and frame limit is 64 KiB. This limit and
the five-second hello timeout are initial implementation defaults, not a
final transport capacity decision.

When `ARC_WORKER_CREDENTIALS_JSON` is nonempty and valid, the API executable
composes the local provider with the authenticated route. When it is absent or
empty, the worker route is not registered. Compose accepts this setting for the
API and provides an opt-in worker profile, but requires an independently
configured trusted WSS ingress; it does not add a TLS proxy or development CA.
The worker's optional private-CA trust bundle is configured separately and is
not mounted automatically by Compose.

## Versioned envelopes

The shared Rust crate defines the protocol-v3 envelopes:

- `WorkerCommandEnvelope<T>` carries `protocolVersion`, `commandId`,
  authenticated `workerId`, `pipelineId`, `assignmentId`, `generation`, and a
  typed payload from API to worker.
- `WorkerEventEnvelope<T>` carries `protocolVersion`, `eventId`, `workerId`,
  optional `assignmentId` and `generation`, and a typed payload from worker to
  API.

Fields use camelCase JSON names. Every message must include the supported
protocol version. A peer must explicitly reject an unsupported version; it
must not silently interpret or downgrade it.

The worker crate provides a transport-independent command gate. It validates
the protocol version, nonnil identities, positive generation and equality
between the envelope `workerId` and the authenticated session identity. It
then uses an `AssignmentGenerationStore` to atomically fence older generations
and completed command IDs before calling a command handler. Incomplete
commands can be retried after restart; handlers must therefore be idempotent
by `commandId`. `PgAssignmentGenerationStore` persists the observed assignment
generation and command ledger in PostgreSQL (migration 0005), with transactional
generation updates and completed-command deduplication tested across store
instances. The API dispatcher validates/fences a command before sending it,
serializes dispatches for a pipeline within one API process, and marks a command
complete only after a correlated `command_ack` with outcome `completed` or
`starting`. The latter explicitly accepts an asynchronous HLS or Icecast Start without
claiming audio readiness. The
worker crate's receiver applies the same generation gate before invoking its
injected handler. It returns `completed` only after the handler succeeds and the
durable store marks the command complete; an already completed duplicate also
returns `completed` without invoking the handler. A stale command returns
`stale` with `currentGeneration` and never reaches the handler. The API treats
that as a dispatch error and does not mark the command complete. Handler
failures return `failed` with bounded error details and remain incomplete so the
same command can be retried. An unacknowledged command remains retryable; a
generation first becomes known when
a command reaches the store, so the store alone cannot reject an older command
before a newer generation has been observed. Session replacement and
per-pipeline serialization are process-local, and ledger retention is not
bounded.

The acknowledgement message uses the normal camelCase envelope fields:
`kind`, `protocolVersion`, `workerId`, `commandId`, and `outcome`. A stale
acknowledgement also includes `currentGeneration`; a failed acknowledgement
includes bounded `errorCode` and `errorMessage` fields. The dispatcher accepts
`kind: "command_ack"` with `outcome: "completed"`, `"starting"`, `"stale"`, or `"failed"`.
The worker
client sends the authenticated worker ID and bearer credential, verifies the
welcome identity and protocol version, and bounds messages and frames to 64 KiB.
Plaintext `ws://` is rejected except when explicitly enabled for an IP loopback
endpoint. Its typed command payloads currently support `start` with a
`PipelineSpecification`, `prepare`, and `stop`; Prepare validates the
specification and constructs the replacement path without starting it. Start
validates the pipeline ID and generation, then calls the injected
`MediaPipeline`'s `prepare` and `start` methods, while Stop calls `stop`. A
successful acknowledgement is emitted only
after the injected operation and durable completion both succeed. The worker
executable injects the `arc-gstreamer` adapter, which converts typed route
snapshots to supported GStreamer graphs, observes pipeline state and bus errors,
and advertises only installed plugin capabilities. The worker registers and
heartbeats through PostgreSQL and reconnects its authenticated control session
with bounded backoff. After a session receives a matching Welcome, a later
disconnect resets the reconnect delay to one second; repeated pre-welcome
connection failures continue exponential backoff up to 30 seconds. Loopback
worker test clients send `X-Forwarded-Proto: https` alongside the authenticated
worker identity and bearer credential. `PipelineSpecification.sourceIdentity`
is an optional `{ sourceId, sourceRevision }` object. When present, it must
identify a nonnil source and positive revision; the worker shares that source
graph across destination pipelines on the same worker, while retaining a
separately managed destination branch for each pipeline. Specifications
without the field retain the independent-graph behavior.

### Asynchronous HLS startup

> Phase 6 removed HLS and Icecast outputs, so no current destination uses
> this pending-start mechanism. It remains in protocol 3 for compatibility
> and is scheduled for Phase 7 cleanup.

Protocol 3 adds `starting` acknowledgements and the dedicated
`WorkerPipelineStatus` message. Deploy matching API and worker versions together:
protocol 2 peers are rejected rather than interpreting an accepted idle Start
as Running. This source-tree protocol change is not deployed.

An idle HLS Start returns promptly with `starting`; its durable command is
accepted, but the assignment and route remain Starting indefinitely until real
audio completes preroll, an actual error occurs, or the operator stops the route.
No silence is generated and no generic GStreamer state timeout is increased.
Prepare alone does not register a pending Start.

While a streaming assignment is tracked, the worker observes it every 250 ms without
waiting for preroll in the command handler. It sends `kind: "pipeline_status"`,
`protocolVersion`, `workerId`, `assignmentId`, and an `observation` containing
`pipelineId`, `assignmentGeneration`, `state`, `healthReasons`, and `observedAt`.
Observations use `preparing`, `running`, `degraded`, or `failed`; `preparing` maps
to the API's `starting` state. The API validates the message and atomically
checks the current durable worker-session lease, worker, assignment, pipeline,
generation and desired Running state before persisting it and recording route
observations. Duplicate or superseded observations cannot undo Stop. Failure
reasons are logged explicitly, not stored in the assignment row.

Both `completed` and `starting` HLS Start acknowledgements leave readiness to
these observations; a batch item succeeding means its Start was accepted, not
that HLS audio is already available. Duplicate Start remains idempotent.
Stop removes tracking, and reconnect recovery registers recovered HLS starts
instead of unconditionally marking them Running. Tracking continues after
Running and Failed for HLS and Icecast; it is not a health stream for other
pipeline types.

The same unreleased protocol-3 startup mechanism now covers MP3 and Ogg/Opus
Icecast outputs. A Playing GStreamer graph is not sufficient: the named
`icecast_output` sink must report at least one successfully rendered buffer,
which follows the Shout connection/authentication and send. Until then, the
route stays Starting; recognized authentication errors become Failed observations
with logged reasons instead of a false Running state. Pending acknowledgements
are accepted only for HLS/Icecast Start commands, never Prepare or Stop.
The same session/generation/desired-state fences and reconnect tracking apply.
Recognized transient Shout connection errors return the route to Starting and
trigger a rebuild after five seconds, repeating while the failure persists.
Stop cancels pending recovery and fences in-flight recovery. A Shout login
failure and unrecognized errors are terminal. A 401 during Shout's protocol
discovery can instead be reported as a socket failure and retried; therefore
terminal handling of every authentication rejection is not yet guaranteed.
Retry scheduling runs only while the
worker control session is connected; after a reconnect, the delay starts again.
This control-disconnection limitation requires further design and acceptance.
Reconnect reconciliation retains tracking for an already active streaming
generation instead of restarting it or clearing a recovery failure. A
durably Failed streaming assignment is stopped locally and remains Failed;
reconciliation does not restart that generation.
For workers using the assignment-recovery gate, streaming status and new
retry scheduling also wait until reconciliation completes. Reconciliation
of a requested Stop suppresses tracking before stopping the media pipeline,
and removes it only after Stop succeeds; a failed Stop remains explicit.
The worker reports `warming` rather than `ready` to placement while
reconciliation is pending. It reports `ready` only after recovery for the
current connected session succeeds; a stale recovery confirmation does not
make a later session ready.
Control disconnection is reported before preview cleanup finishes, so a
stalled preview cleanup does not leave the worker eligible for placement.
The media pipeline's generation tombstone still fences an already-running
recovery. These measures do not replace the disconnected output ownership
fence below.
An isolated PostgreSQL/API/GStreamer test verifies that actual HLS media can
become ready after reconnect without updating the durable route to Running
until the new session's assignment recovery is confirmed.

### Disconnected retry ownership design

The source tree now implements an experimental, opt-in PostgreSQL output
ownership adapter and media wrapper. It is not deployed or accepted for release.
Scheduling new retries pauses while control is disconnected;
an already-running recovery can still finish. A control-session row,
heartbeat, expiring database lease, or PostgreSQL advisory lock alone cannot
prove that a disconnected worker has stopped sending: a partitioned or
stalled process can continue after the database considers it gone. The
Linux-only preview process fence is optional and is not a general worker or
destination fence.

With `ARC_WORKER_ENABLE_OUTPUT_FENCING=true`, preparation checks the pinned
assignment and current process incarnation without publishing or acquiring
a claim. A replacement may therefore prepare while the old publisher owns
the destination. Start and each recovery acquire or verify a
non-expiring destination claim and recheck running intent, route removal and
generation under destination serialization. The claim records destination,
worker, process incarnation, assignment, pipeline and generation. Local
Prepare/Start/recovery/Stop operations are serialized; a different preparation
requires the previous output to be stopped first. Stop checks ownership, confirms
local media shutdown, then releases the claim before returning success. Failed
cleanup or database access keeps the claim and does not acknowledge completion.
Cleanup of a target whose Start was never attempted checks its assignment and
incarnation, rejects any own claim for that pipeline and stops only local
prepared/failed media; it never releases the old publisher's claim. An attempted
acquisition is tracked before the database call because an error may still have
committed a claim, and therefore requires ordinary fenced Stop/release.
Ownership authorization uses `arc-output-destination:{destination_id}`,
separate from the controller's `arc-route-destination:{destination_id}` lock,
which may be held while awaiting worker acknowledgements. Reusing the controller
lock inside ownership checks causes a nested-lock deadlock.

Enrollment rejects a new process while its predecessor holds claims. The
worker's Hello uses the same incarnation as output enrollment and, when enabled,
Linux preview fencing; the database rejects mismatched or missing incarnations
for enrolled worker identities. Initial enrollment requires explicit operator
verification that **all** unfenced publishers are stopped, including other worker
identities that can access these destinations. The flag defaults to false and
does not fence legacy workers, standalone diagnostics or external publishers.
Claims are deliberately retained after process exit unless an independently
verified process fence proves the prior publisher terminated. On Linux,
`ARC_WORKER_ENABLE_OUTPUT_PROCESS_FENCING=true` uses the existing host-local
inode lock and outer host proc/boot/PID-start identity. It persists that identity
with the output incarnation and clears only matching prior-incarnation claims
after independent termination proof, in the same transaction that enrolls the
new incarnation. Probe errors, an alive/paused process, missing evidence or a
different fence domain retain claims. This is not lease-based recovery and does
not provide cross-host or Windows process evidence.

Migration 0018 adds a fleet-level, initially disabled database policy. After
coordinated exclusion of every unfenced publisher, setting
`output_fencing_policy.required=true` rejects unenrolled worker sessions as well
as mismatched incarnations. Enabling it fails while unfenced session rows remain;
policy/session transactions serialize that check. Once enabled it cannot be
silently disabled or deleted by policy writes. This policy does not stop already
running media or fence external senders; operator exclusion remains mandatory.
Windows/cross-host operator recovery and production rollout remain open.

Focused tests cover competing claim acquisition, stale generations/incarnations,
removed routes, lease expiry, failed media cleanup/release and serialized Stop
during an in-flight recovery that completes after authorization becomes
unavailable. A separate child-process database test holds a claim after closing
its pool and verifies that both competing acquisition and replacement enrollment
remain blocked after the child is killed. These are claim-store and mock-media
tests. Two additional isolated real-output tests now use the production wrapper
in separate publisher processes with distinct RTP L16 PCM identities and a TCP
database relay that actually closes connections during partitions. They verify
no competing PCM reaches the destination, pause/crash retention, failed Stop
without release, authoritative stopped-intent rejection, confirmed Stop followed
by replacement, and stale starts. The Linux process-evidence variant additionally
proves a live process holds the inode lock, reclaims only after verified exit,
rejects the stale incarnation and resumes real audio under the new owner. Both
pass with fatal GStreamer criticals enabled. Native Windows/controller deployment,
real Icecast in-flight recovery partitions and wider soak acceptance remain open.

The implementation must provide a durable, exclusive output claim tied to the
worker process incarnation, destination, assignment and generation. Claims
must survive control disconnects and database connection loss, and every
start, retry, Stop, replacement and ownership transfer must respect them.
Before each retry the owner must verify both its claim and the authoritative
desired route and assignment under the same destination serialization used by
route changes. A failed or unavailable check must not start a retry. A Stop
request may still be recorded while the worker is disconnected, but must not
be reported as completed or permit replacement until output quiescence is
confirmed. Losing the database during an already-started media operation is an
ambiguous outcome, not proof that the operation was cancelled.

Neither claim expiration nor an unresponsive worker is sufficient to transfer
ownership. Transfer requires confirmation that the old output is quiescent or
an independently enforced destination fence; where neither can be proven,
the claim remains blocked for operator recovery. Initial enrollment and mixed
version rollout must likewise prevent unfenced old processes from publishing.
This intentionally favors safety over availability and does not promise
automatic takeover after a crash. A compatible publisher-side fence and
platform-specific process evidence can improve availability later, but must
not be assumed for every supported destination or operating system.

Acceptance requires isolated multi-process tests for control and database
partitions, concurrent Stop and replacement, worker crash or pause, stale
generations, reconnect and failed cleanup, including an in-flight recovery
that completes after database connectivity is lost. No second publisher may
start until the prior output is confirmed quiescent or independently fenced.

`POST /api/v1/routes/plan-assignment` continues to create
a plan without executing it. `POST /api/v1/assignments/{assignmentId}/start`
is the explicit lifecycle action: it verifies the generation, persists the
starting state, and dispatches a Start command containing the assignment's
revision-pinned route snapshot. The assignment becomes running only after the
worker acknowledges completion. Repeating Start for a running assignment is
idempotent; an unavailable worker leaves the plan retryable.
Initial dispatcher limits are 16 queued commands per session and a 30-second
completion-acknowledgement timeout. Queue saturation, session loss, or timeout
returns an error and leaves the command retryable.

Protocol version 2 adds Prepare and structured failed acknowledgements. API and
worker binaries must be upgraded together; version-1 workers are rejected
rather than silently downgraded.

## Registry and placement foundations

The PostgreSQL registry adapter implements the internal `WorkerRegistry`
port. It stores unique worker IDs and stable names, requires platform and
architecture, and timestamps registration and heartbeat receipt using the
database clock rather than the reported worker timestamp. New registrations
start in `registering` state with no assignments; duplicate identities are
rejected. Heartbeats require the registered ID, stable name, platform and
architecture, and cannot clear controller-owned drain states. A new registry
instance can read the stored worker records.

The worker executable now registers and heartbeats through this adapter and
reports `ready` only while its authenticated control session is connected.
The adapter still does not authenticate database callers, complete drain, or
reconcile assignments. Heartbeat capacity is a reported snapshot, not an
authoritative assignment ledger.

The domain exposes a deterministic, read-only worker selection function. It
selects the lowest worker UUID among workers with a fresh heartbeat, an
accepting state, matching capabilities, and sufficient reported capacity.
If none qualify, it returns ordered per-worker rejection reasons; an empty
inventory returns an unavailable decision with no rejections. Callers supply
the current time and a nonnegative maximum heartbeat age. A heartbeat exactly
at the age limit is valid; future timestamps are rejected. The eventual
registry uses trusted database receipt times for heartbeats.

This function does not register workers, reserve capacity, create assignments,
or start media. Its result is only a snapshot.

The internal PostgreSQL `WorkerScheduler` adapter evaluates a repeatable-read
snapshot of registered workers and active reservations using the same
conservative capacity accounting as admission. It requires positive capacity
and a nonnegative heartbeat-age limit. The detailed inspection method returns
the placement decision with per-worker rejection reasons; the existing
`WorkerScheduler` interface reports an unavailable decision as a
`placement_unavailable` error.

The scheduler is advisory: another transaction can change a worker or consume
capacity immediately after the snapshot. Its result does not reserve anything
and must not be used to start a pipeline. The reservation and assignment
transactions must still perform their own eligibility and capacity checks.
The adapter is not yet connected to a route lifecycle or worker runtime.

An internal domain estimator derives adapter and provisional capacity
requirements from a validated Phase 1 media path. Its assumptions and
unmodeled bandwidth and resource costs are documented in the
[media pipeline design](media-pipeline-design.md). The scheduler can evaluate
those requirements, but neither component activates routes.

## Capacity reservation foundation

The internal PostgreSQL reservation adapter locks worker rows before checking
freshness, capabilities and capacity, and persists the reservation in the
same transaction. Admission subtracts both reported assigned capacity and all
active reservations, conservatively counting both even if they overlap. A
partial unique index permits at most one active reservation per pipeline.
Reservations remain active across reconnects and can be listed or explicitly
released; heartbeats cannot erase them. An updated capacity report can still
show that existing commitments exceed the worker's reduced capacity, in which
case further admission is rejected.

Reservations are not evidence that media is running. They are visible to the
advisory scheduler, but not yet connected to the route lifecycle, lease expiry
or stop acknowledgement.

## Planned assignment foundation

The internal PostgreSQL assignment adapter creates a `planned`, `not_started`
record from an active reservation. Under the worker lock it rechecks the
heartbeat, state, capabilities and all capacity commitments before assigning
a new, monotonically increasing generation for the pipeline. Requirements
and reservation identity are persisted with the assignment. A reservation
linked to any assignment cannot be released directly; cancelling an
unstarted assignment with its exact ID and generation releases it atomically.
The adapter lists planned assignments after reconnect. A stale cancellation,
duplicate active assignment, or cancellation of a started assignment fails.

The internal pipeline planner validates the supplied source and destination,
derives their provisional requirements, and performs reservation and
assignment planning in one PostgreSQL transaction. If no worker is eligible,
it returns the placement rejections without creating a reservation. If
assignment planning fails after reservation, the transaction rolls back both.
Concurrent planners use the same worker-row locking as admission; cancellation
of an unstarted plan releases its reservation.

The planner persists exact source and destination revision references with the
media path and configuration snapshot on the assignment. Revision foreign keys
keep the referenced history intact, and row locks plus expected-current-
revision checks reject plans racing with endpoint edits. Only validated or
active revisions may be planned.

`POST /api/v1/routes/plan-assignment` exposes this planning operation
separately from `POST /api/v1/routes/plan`, which remains a non-reserving
compatibility and estimate check. The request names a client-generated
pipeline ID and expected source and destination revisions. Heartbeat freshness
is fixed by the server to a 30-second maximum; clients cannot relax it. The
response reports `planned` with the assignment and pinned revisions, or
`unavailable` with ordered, per-worker rejection reasons and no assignment or
reservation. `GET /api/v1/pipelines/{pipelineId}/assignment` returns the
latest generation and its desired/observed states, including cancelled
assignments. Clients can use this to reconcile an uncertain planning or
cancellation commit rather than assuming a connection failure means rollback.
`POST /api/v1/assignments/{assignmentId}/cancel` requires the exact generation
and atomically cancels only a `planned`, `not_started` assignment while
releasing its reservation. Repeating the exact cancel generation is idempotent.
Starting/running/stopping assignments cannot be converted to cancellation,
so cancellation never interrupts uncertain worker execution. Planning requests
require a non-nil UUID `Idempotency-Key`. The same key and request body replay
the original planned or unavailable result for 24 hours; reusing a key with a
different body returns a conflict. The key is distinct from the stable pipeline
ID, so a new key continues through the existing assignment-generation and
duplicate-pipeline rules.

`POST /api/v1/assignments/{assignmentId}/stop` requires the exact generation
and only accepts assignments that have entered the running lifecycle.
The generation-checked Start and Stop endpoints dispatch commands for planned
assignments. Start uses the persisted route snapshot and records `running` only
after worker acknowledgement. Stop first records desired `stopped` and observed
`stopping`; it retains the reservation until acknowledgement, then atomically
records `stopped` and releases capacity. An unavailable worker, timeout, or
stale acknowledgement leaves the assignment retryable in `stopping` with its
reservation held. Retrying Stop uses a stable command identity, and an
already-stopped assignment is returned without another dispatch.

The operator UI can create and control a single validated route assignment.
Starting an assignment enables its pinned source and destination; they remain
enabled while the worker is starting, running, or stopping. After acknowledged
Stop, each resource is disabled only when no other active assignment uses it.
Planning alone does not start media, and workers must independently fence
generations before executing commands.

The WebSocket session sends versioned command envelopes and receives correlated
completion acknowledgements; it still rejects binary frames and does not
process worker events. The worker executable runs the WebSocket client and
registers Start/Stop media handlers. After a successful Welcome, the executable queries
persisted assignments assigned to that worker and re-prepares/restarts
starting or running assignments, or re-executes stopping assignments and
marks them stopped. The API records the latest control session ID for each
worker in PostgreSQL. A replacement session updates the lease and dispatch
rejects a local socket that no longer matches it. Disconnect cleanup deletes
only the matching lease, so an old API instance cannot remove a newer session.
Workers independently fence generations before executing commands.

## Drain request foundation

The internal registry can persist a drain request for a ready or accepting
worker. Requests for an already draining or drained worker are idempotent;
other states are rejected. The request locks the worker row shared by capacity
admission and assignment planning, so subsequent reservations and plans
cannot select that worker. Existing reservations and assignments remain
intact, and heartbeats cannot clear the drain state.

This only records drain intent. It does not notify the worker, stop or move
pipelines, mark the worker drained, or establish that shutdown is safe.
Authenticated observations and stop acknowledgement or effective fencing
are required before a future implementation can make that determination.

## Not frozen by this decision

Phase 1 still needs to define cross-process heartbeat/lease behavior,
connection limits, production secret-provider adapters, command/event payload
schemas, and restart reconciliation.
