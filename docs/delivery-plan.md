# Delivery Plan and Git Strategy

**Phase 5 extension - numbered routing and blank-source Unroute**

The routing extension assigns persistent numbers in existing Configuration order
once, with independent input/output sequences and automatic allocation on create.
Assigned values survive media edits, deletion of other resources, and display
reordering. Configuration displays padded IDs and provides a guarded number editor
that remains available while media configuration is enabled. Canonical duplicates
and stale edits are rejected without changing media revisions.

`API:<key> SRC::DST:<number-or-name>` reuses transactional Unroute admission and
generation-pinned, acknowledged Stop execution. Blank destinations, whitespace-only
sources and quoted-empty sources remain invalid. Existing empty-output/error
semantics are retained; admission is not a media-success acknowledgement.

Validation passes five parser tests, two isolated catalog/allocation tests
(including upgrade order, preserved reservations, concurrent creation, canonical
uniqueness and deletion without sequence rewind), four automation tests including
real TCP/RTP numeric/name Unroute and audit-failure rollback, two existing durable
route-batch regressions, and 64 focused UI tests with a production type-check/build.
These results do not close remaining Phase 4 release or Phase 5 GPO/TLS/acceptance
gates.

The test-server API/UI upgrade is deployed and healthy with migration 0020.
Ten input and eight output numbers match Configuration order; current routes,
media revisions, the worker process and its two active ownership claims were
preserved. Sender/key allowlists were unchanged. Operator automation acceptance
remains open; no positive live command from an unapproved workstation was sent.

**Status:** Phase 1 implementation and the current Phase 2 routing scope are complete. External hardware, public-DNS/TLS, native-plugin, and release-artifact gates remain open and are not represented as passed. The Phase 2 routing scope is immediate/Take, explicit replacement, shared-source fan-out, and saved route presets/salvos; locks, concurrency, granular permissions, and user-facing undo/rollback remain explicitly deferred. Closeout verification passes 81 UI tests, 23 GStreamer tests, 16 default PostgreSQL/API tests, the fenced preview PostgreSQL test, Rust unit suites, production API/UI builds, and the live test-host health route. Remaining external gates include native hardware, final SRT receiver, public certificate issuance, ARM64/Windows smoke tests, package/license closure, and operator-approved release/tagging.

Phase 3 audio is experimental and is deployed to the test host for live sender
testing; this is not Phase 3 acceptance. Source profile,
UI/API fields, RTP parsing, exact-sender UDP reception, bounded cross-packet
ADTS reassembly and appsrc graph attachment exist. An isolated test verifies
encoded AAC fragmented over UDP produces nonzero RTP L16 PCM, and an isolated
check of the packaged worker decoder produces nonzero RTP output. The operator
reported that live Zephyr TCP input audio was good on 2026-12-01; this does not
establish UDP, GPIO, timing or soak acceptance. Discovery and operator confirmation, bounded
sender-IP identity relearning, and worker-side start coordination are deployed
to the test host; live discovery and relearning remain unverified. A live TCP
sample established raw AAC-LC ADTS audio framing; an audio-only TCP input is
deployed for live audio testing. TCP GPIO and other codec formats remain
unverified. Bind readiness, receiver failure propagation
and confirmed socket shutdown/restart have focused isolated tests, including
retention on unconfirmed shutdown; deployed Zephyr lifecycle evidence remains
open. A UDP sender
foundation and an isolated test exercise five receivers concurrently with
independently configured RTP identities, sequence loss, duplicates, reordering,
malformed packets and GPIO transitions. A separate short isolated test sends
encoded AAC to five concurrent sources and verifies nonzero RTP L16 output
from each. Unmapped GPIO transitions do not create output actions;
heartbeat deadlines log warnings and send an unknown-state discontinuity on
staleness. The deployed execution path does not implement debounce, pulse
generation or audio-synchronized timing. A full audio queue drops new frames, counts drops and logs
overload/recovery rather than blocking GPIO reception. The deployed GPIO queue
change fails GPIO delivery closed on overflow, signals a discontinuity when the queue drains,
and leaves audio running; the monitor reports the disabled state.
The deployed worker bounds the downstream appsrc audio queue and logs dropped
frames under sustained pressure; live metrics and Zephyr route validation
after deployment remain open.
The deployed worker propagates receiver-queue drop discontinuities to the
decoder, including across TCP reconnects; live validation remains pending.
Configurable rolling ADTS bitrate warning/recovery logs for UDP and TCP are
deployed without stopping audio. They are not surfaced in operator health.
The deployment also adds a read-only Zephyr UDP GPIO monitor for an
actively edited source. It shows a baseline, five logical pin states, heartbeat
warning/stale/disabled states and up to 32 recent diagnostic events, with
explicit history truncation. Status is queried over the authenticated worker
session and checked against the source revision; the endpoint does not execute
actions and does not provide durable event history. Live
validation is pending. Isolated tests cover the database-backed monitor endpoint,
worker session replacement and GPIO queue overflow remaining disabled after
sender identity relearning. The deployed worker preserves sender/RTP provenance
and bounded GPIO payload bytes in diagnostic transitions.
On 2026-12-01 the user deferred Device Server integration to the backlog so
Phase 3 validation can proceed without it. This does not defer the remaining
Zephyr audio and GPIO validation.
The deployed worker adds an opt-in, per-source software-only output mapping
for UDP GPIO transitions. It executes arrival-time actions without debounce or
audio synchronization, retains at most 32 in-memory actions, and exposes no
physical control. Baselines and discontinuities do not fabricate OFF actions;
stale, overflow, and identity changes make software output states unknown and
fence queued transitions. Focused isolated tests cover ON/OFF actions, baseline,
stale recovery, overflow, identity fencing and API/UI presentation; live
validation remains open.
The current source-tree candidate measures completed input ON/OFF pulse
durations using the monotonic packet receive clock. It discards incomplete
pulses on staleness, overflow, identity change or restart and exposes completed
durations in diagnostic and software action history. This candidate is not yet
deployed. The source-tree candidate also adds configurable, per-input
stable-state debounce for software mappings; short transients are suppressed,
zero preserves immediate dispatch, and pending actions are fenced by GPIO
epoch changes. Focused unit and loopback tests pass; it is not deployed.
The source-tree candidate adds optional validation of GPIO bytes 1-7 and a
configured group offset, with rejected-packet diagnostics and continued audio.
All checks default to disabled pending confirmed provider values; the
candidate is not deployed.
An undeployed timing foundation preserves provisional per-frame RTP
timestamps through AAC reassembly and the receiver queue, with focused tests
for multiple frames, wraparound, fragmentation, loss and unknown timestamps.
The first delivered frame after a UDP gap, reassembly error, timeout or
identity change carries a decoder discontinuity marker, including when
recovery spans fragments. It does not yet map those timestamps to decoded
playout or dispatch GPIO.
Pulse generation/retrigger policies, decoded-playout alignment,
durable audit and the timing acceptance thresholds remain open.
On 2026-12-01 the user selected immediate dispatch with recorded lateness as
the default for late synchronized software GPIO transitions, and requested
the configurable 500 ms default audio buffer for all Zephyr UDP sources.
The source-tree candidate adds the configurable UDP decoded-audio delay
(0-5000 ms, default 500) without changing TCP; it is not deployed and does not
synchronize GPIO. A source-tree synchronized GPIO scheduler now supports arrival,
RTP timestamp, decoded playout and configured offset modes with ±5000 ms safety
bounds. It dispatches late events immediately and records clock health and
lateness attributes. Live decoded-playout and native-output acceptance remain open.
A scheduled UDP test sender uses the impairment planner and reports actual
send counts; focused loopback tests exercise five channels. An isolated
3,600-second five-channel synthetic AAC/GPIO/RTP loopback run passed with
sustained nonzero output, 3,590 GPIO transitions per channel and no output
RTP sequence gaps. It does not cover control-plane availability, live media,
GPIO execution/alignment, input loss or nonfatal decoder errors; see
[soak evidence](zc-adapter-design.md#required-fixtures-and-acceptance).
Live UDP sender and output verification, the live 60-minute soak, GPIO timing
and native plugin acceptance remain open.
The GitHub Actions Rust job is configured to run the Zephyr media and
simulator tests with distribution test plugins. This does not replace the full
GStreamer suite, packaged-worker or live acceptance.

The focused PostgreSQL test
`route_batch_execution_dispatches_and_records_worker_acknowledgement` also
verifies that failed Stop retains the reservation and scheduler capacity until
acknowledged retry, and that concurrent direct Start waits for Unroute before
returning `409 route_removed` without dispatch. OpenAPI passes the official
3.1 schema and local-reference checks. An isolated production UI image builds
and serves its HTML with HTTP 200; those local validation containers/images
were removed. The persistent test-host preview below is intentionally retained.

### SSH-only UI/API test preview

The initial isolated Linux x86_64 preview was deployed as Compose project
`arc-ui-preview`, with a fresh persistent PostgreSQL volume and only
PostgreSQL/API/UI running. Its worker was disabled. Host UI/API ports bind
to loopback only; an SSH tunnel exposes the UI on workstation loopback port
4180. No LAN HTTP port, worker credentials or audio-device mappings were added.

The API and UI production images were rebuilt from an allowlisted 89-file
working-tree snapshot, including the uncommitted Phase 2 code and migration
0013. The baseline commit is `8d5c524`; this deployment does not imply a new
commit or GitHub push. Source/image archives and manifests are preserved in
the private remote deployment backup directory; archive SHA256 values and the
exact imported image identities were checked before startup. Administrator
bootstrap/recovery secrets and the database password were generated only on
the test host, without printing their values.

Acceptance verifies all 13 migrations, an empty catalog, production UI/API
readiness through the SSH tunnel and UI proxy, `401` on an unauthenticated
catalog request, persistent PostgreSQL cluster identity after restart, and
successful dump/restore into a separate temporary database. The temporary
restore database was removed. A real, non-fixture browser check loads the
expected production asset and first-run administrator screen without creating
an account or reading secrets. Initial administrator creation/login remains
for the operator, using their own credentials.

See [preview operation](deployment.md#operating-the-ssh-only-uiapi-preview)
for access, bootstrap-secret retrieval, service controls and backup limitations.
The host has since gained the media-worker extension below. Native/deployed
media, multi-instance/reconnect and exhausted/manual-recovery acceptance
remain open.

### Dual-network media-worker deployment

The existing test deployment now also runs the current production worker and
worker-only NGINX TLS ingress. The Linux host-network overlay preserves the
existing administrator/database and gives the worker both preconfigured
network interfaces. No OS address/routing/firewall changes were necessary.
UI/API, the newly published worker database connection, and TLS ingress remain
loopback-only; operator access continues through the SSH tunnel.

Acceptance verifies trusted TLS 1.3, authenticated worker registration and
advancing heartbeats, ALSA device/configuration access as non-root UID `10001`
with host audio GID `29`, binding to both configured network addresses, and
ALSA/RTP/SRT adapter advertisement. Capacity is 16 logical test units with real
CPU/memory telemetry, not a throughput certification. No actual media-flow
claim is made from these readiness checks.

The updated UI removes its obsolete statement that route activation is not
available. Its production typecheck/build and all 42 UI tests pass. Production
worker/ingress/UI image identities, source snapshots and archive hashes were
verified during direct SSH transfer and retained with a private pre-transition
database/environment backup. This remains an uncommitted working-tree
deployment, not a new release or GitHub push.

Use the retained `compose-media` helper, not the earlier UI-only helper.
See [media-worker operation](deployment.md#linux-dual-network-media-worker)
for ports, certificate expiry, backup details and pinned ALSA subdevices.
Deployed ALSA-loopback-to-RTP fan-out/Unroute measurements now pass through
the authenticated production UI: one 440 Hz ALSA source feeds two stereo RTP
outputs. Each output/channel measures RMS `0.56569` and dominant FFT bin
`439.453 Hz` (48 kHz, 32,768-point FFT, within 2 Hz of expected). After Unroute
A, both channels of B retain those measurements. Final Unroute leaves both
routes observed stopped and worker reservations at zero. The approved example
resources/history remain; only test-owned generators/receivers were stopped.
Captures, reports and a post-media database dump remain in the private backup.

The test also exposed repeated idle WSS disconnects at the 75-second ingress
timeout. Worker Ping frames every 30 seconds fix the root cause without
weakening TLS or increasing the proxy timeout. All ten control-client tests
pass, including idle keepalive and existing Start/Stop handling; the updated
production worker stays connected through a 95-second idle test.

The operator's external RTP/SRT endpoints, physical audio hardware and
live-route recovery remain acceptance work. ALSA output is not a native ARC
destination; the external monitoring bridge is only a test aid. Other Phase 2
gates still include multi-instance execution/reconnect and retry-exhaustion/
manual-recovery evidence.
On 2026-11-27 the operator reported hearing audio on an RTP-to-SRT route.
The endpoint details and audio measurements have not been independently
recorded, so this report does not by itself close the live-media acceptance gate.

The sidebar and section-heading update was deployed as a UI-only image on
2026-11-27. The API, worker, database and ingress container IDs and assignment
snapshot were unchanged; audio continuity was not measured. The previous UI
image and deployment artifacts remain available for rollback. Operators must
refresh an existing browser tab to load the updated UI.

### Input/output configuration and unused-resource deletion

The resource screens now use a collapsed, full-width creation panel and
full-width expandable rows for inline editing. Enabled resources can be
inspected but cannot be edited or deleted; the visible explanation makes
clear that opening an editor never stops media. Save, Cancel, Validate saved
revision and confirmation-backed Delete are available inside each row.

`DELETE /sources/{sourceId}` and `DELETE /destinations/{destinationId}` require
`expectedRevision`. A transaction locks the resource, checks the revision and
disabled state, and deletes only an unused resource and its configuration
revisions. Existing foreign keys reject route history, assignment, batch,
signal and salvo references; foreign-key conflicts, including commit failures,
are surfaced as `409 resource_in_use`, not silently ignored or cascaded away.
Stale deletion returns `409 stale_resource_revision`; enabled deletion returns
`409 resource_enabled`. No database migration or dependency change is needed.

Two new isolated PostgreSQL API tests cover both resource kinds: stale and
invalid revisions, enabled rejection, successful unused deletion, missing
resources, saved-salvo references, removed-route history and rollback of
configuration-revision cascades after rejected deletion. The existing
PostgreSQL catalog lifecycle test also passes. The UI suite now has 42 passing
tests and its production typecheck/build passes. Fixture-backed desktop browser
checks cover full-width panels, collapsed creation, inline edit/cancel/save,
validation, guarded deletion/confirmation and active-resource protection.

The initial read-only SSH, Docker/Compose and capacity checks were followed by
the isolated UI/API deployment described above. The deployment checklist
distinguishes this preview from worker WSS, media networking and ALSA
acceptance. Full Phase 2 acceptance remains open for multi-instance/reconnect,
exhausted/manual recovery and native/deployed media.

### Replacement cleanup-failure evidence

The PostgreSQL/WebSocket route-execution test now fails cleanup Stop after both
failed Prepare and failed Start. It verifies persisted
`replacement_cleanup_pending`/`replacement_rollback_pending` outcomes, reserved
replacement capacity, scheduler accounting of five units before the old route
is stopped and four afterward, and an unaffected running sibling assignment.
Retried Stop commands keep the same envelope; withholding acknowledgement
prevents restoration and capacity release. Acknowledged cleanup releases the
target reservation, preserves the old route after failed Prepare, and permits
restoring its pinned configuration after failed Start.

The same isolated integration test also exercises failed-Take cleanup retry
exhaustion. It confirms the `start_cleanup_failed` result, manual-recovery
message, retained reservation and cancellation guard. Manual recovery itself
remains an open acceptance item.

This exposed and fixed an admission gap: Unroute rejected pending execution,
but a new Take could supersede a cleanup retry. Desired-route writes now reuse
Unroute's transactional destination guard. New batch Take, preset execution,
direct desired writes and Unroute return `409 destination_busy` during
already-started pending execution; never-started pending requests retain their
existing supersession behavior. Retrying the original accepted batch/key still
returns its original operation. The test exercises all four conflicting write
paths and accepted replay.

The ten ignored API tests pass against a disposable PostgreSQL 16 instance,
alongside 23 related API/infrastructure unit tests, targeted formatting, and
OpenAPI 3.1 schema/163 local-reference checks. This is worker-acknowledgement
failure/retry evidence, not proof of process-loss, retry-exhaustion or native
media teardown behavior. Multi-instance execution/reconnect, exhausted/manual
recovery and deployed/native acceptance remain open.

### Shared-source flow-error evidence

Bounded queues alone do not isolate downstream flow failures: a failed queue
can return its error to the tee and stop the source. Destination ghost sink
pads now contain buffer and buffer-list flow failures and report a
branch-scoped error instead of failing upstream flow. Flushing during branch
teardown likewise does not flush the source. Observation detaches only active
failed branches, preserves the original error, and acknowledges the shared
bin's cached child-error state without cycling its still-playing source.
Unattributed source errors continue to fail all active branches.

The eight GStreamer tests pass in isolated Linux containers with GStreamer
1.22.0 (Debian Bookworm, matching the worker image family) and 1.26.2.
`isolates_an_element_flow_error_before_observation` uses an actual
`identity error-after` failure, verifies ten additional sibling buffers before
controller observation, checks Failed/Running route states and useful failure
details, verifies only one source stream-start event, and cleans up the group.
It also passed ten consecutive runs on 1.26.2. A separate real source-element
failure verifies that both branches fail rather than masking an upstream fault.
The related 45-test Rust suite, ten disposable-PostgreSQL API tests (including
live RTP/SRT dispatch), and worker runtime check pass. Targeted GStreamer
formatting passes; workspace-wide formatting still reports unrelated existing
differences in API startup, worker-domain and worker-authentication files.
These synthetic-media checks do not substitute for native device or deployed
live-media acceptance.

## Phase gates

### Audio preview (experimental test deployment)

The test host has the UI, API and fenced worker deployed. A shared SRT
destination that was waiting for a peer previously blocked preview cleanup;
the worker now drops media while disconnected and resumes on connection.
Live ALSA and SRT previews produced nonzero PCM, closed cleanly and released
their reservations; a no-signal RTP preview also closed and released. Browser
meters showed nonzero levels for both active sources. Passive capture found
nonzero audio on both RTP outputs after rollout. The SRT receiver returned
UDP port-unreachable, so its end-to-end route remains unverified. Full
multi-instance and distribution acceptance remain open.

The worker contains an experimental bounded PCM tap for an already-running
shared ALSA L16, RTP L16, RTP L24, RTP MPEG-TS or SRT MPEG-TS source. MPEG-TS
preview supports Opus, MPEG-1 audio and AAC (ADTS), not arbitrary codecs.
It produces interleaved stereo
48 kHz S16LE packets and drops packets rather than blocking a route when its
consumer falls behind. It closes when the last route using that source stops.
The media adapter also has an experimental reserved-source preview mode that
can keep an idle source open and share it with routes. An opt-in API path
uses durable placement and fenced ownership recovery. Isolated RTP and SRT
tests cover preview-to-route sharing, preview cleanup and route continuity;
the reserved tap remains open after the last route stops.
The in-development database reservation layer shares placement locks,
source affinity and capacity credits with route planning. It retains preview
ownership until explicitly released or recovered after verified process exit.
An experimental process-fence record and transactional recovery path now
retain stale ownership until a caller verifies the previous process has exited.
The database rejects legacy or mismatched control-session incarnations once a
worker is enrolled. Linux worker startup can now opt into the host fence,
process-exit verification, and session finalization; it remains disabled by
default. An experimental opt-in API relay uses fenced placement and releases
reservations after confirmed cleanup. Initial enrollment requires a verified stop of any unfenced worker
and is not automated.
Both taps expose cancellation-safe asynchronous packet reception and
periodically check for preview failure. The active-route-only tap ends without
draining stale audio when the last route closes.
An expanded concurrent-preview regression exposed a route-continuity failure
during branch churn: branch teardown returned `flushing` through the tee,
pausing the RTP jitter-buffer task while the pipeline still reported Playing.
The local fix holds the tee sink's stream lock while adding or removing active
branches. In isolated Linux tests, all ten GStreamer tests passed, followed by
50 preview-churn runs with GStreamer warnings fatal; the regression checks
actual media reception on both routes and sibling continuity after Stop.
The worker's 16 tests and GStreamer-enabled release build also passed. This
fix is present on the test host; the subsequent SRT cleanup stall was addressed
by preventing a disconnected sink from blocking shared-source fan-out.
The worker's media-pipeline interface exposes this active-source PCM tap;
other implementations explicitly report that preview is unsupported.
A worker relay now validates PCM packet shape and size, uses a bounded delivery
queue, counts dropped packets, and closes the tap on stop or consumer disconnect.
It can send packets over a dedicated, already-authenticated WebSocket with
bounded inbound frames and a write timeout. An isolated loopback RTP test
verifies nonzero audio over a real WebSocket and continued route audio after
the consumer disconnects. A worker connector constructs a separate data request
on its configured control origin, using the worker credential and existing TLS
trust. The API now has a bounded authenticated relay and worker control-session
integration; isolated database tests cover audio delivery, origin rejection,
administrator session revocation, worker session replacement and cleanup.
The UI also has a browser PCM player with bounded scheduling, a stereo dBFS
meter component and a binary WebSocket stream lifecycle adapter. The adapter
uses the authenticated API endpoint. Input controls and the crosspoint menu now
open a non-modal player with meters; the crosspoint workspace also shows meters.
Its isolated tests cover binary packets over a local WebSocket and cleanup on
malformed messages or disconnect; deployed browser meters have shown live
ALSA and SRT audio.
The browser can also open a player and WebSocket together, with cancellation
and cleanup while audio initialization or connection setup is pending.
The UI and ACME proxy configurations forward WebSocket upgrades. The test-host
UI proxy overwrites the forwarded protocol with its own scheme so a client cannot
assert a secure connection to the worker-control endpoint. Isolated NGINX
tests verified ordinary HTTP and binary WebSocket delivery through both proxies,
including TLS for the ACME configuration and a spoofed protocol header.
Isolated RTP and SRT MPEG-TS tests cover Opus and AAC decoding with continued
route delivery; RTP tests also cover MPEG-1 audio. These AAC tests use the
packaged LGPL-only FFmpeg libraries. SRT receiver and release acceptance remain open.
Reliable cleanup, idle-source live validation, additional codecs,
packaged-image licensing review, real-browser playback and deployed acceptance
remain open.

| Phase | Deliverable scope | Exit evidence |
|---|---|---|
| 0 - Architecture and contracts | Approve architecture; decide blockers; define workspace/crate boundaries, PostgreSQL schema/migrations, OpenAPI skeleton, media/worker protocols, capability model, synthetic fixtures, CI and deployment scaffolding | Approved documents; versioned contracts; clean DB migration; test harness; runnable scaffold Compose topology; source dependency license inventory. Seven Rust tests, one SQLx/PostgreSQL 16 migration test, three UI tests/build, OpenAPI validation, schema/constraint checks, and npm audit pass. Platform/image license inventory, worker/telemetry deployment, approved Git remote confirmation, and exit review remain incomplete; Q8 and Q20 are resolved. |
| 1 - Stateful audio slice | PostgreSQL; API/UI; source/destination lifecycle; SRT MPEG-TS, RTP L16/L24, and ALSA 48 kHz stereo L16 inputs; RTP L16/L24 and SRT outputs; one route; local worker registration, scheduler/assignment, health/events and restart recovery | The API, UI, PostgreSQL, worker, GStreamer, lifecycle, idempotency, reconciliation, session fencing, readiness, administrator bootstrap/recovery, Docker Compose file-backed secrets, worker-token reload/revalidation, optional ACME/WSS ingress, optional additive worker CA trust, OS-derived CPU/memory telemetry, and five-minute strict-FIFO capacity waits are implemented. API, UI and worker images build locally; Rust and UI unit tests pass; administrator bootstrap, CSRF, recovery, login and logout were exercised against an isolated PostgreSQL stack. The PostgreSQL test-fixture failures were fixed, all nine ignored API tests passed locally, and GitHub Actions run 45763988902 passed on commit 8d5c524. `deploy/validate-postgres-recovery.ps1` provides clean-migration, restart, dump and restore evidence, and `deploy/generate-rust-dependency-inventory.ps1` provides a locked Rust package inventory. Phase 1 exit remains blocked by external acceptance/release gates: live ALSA hardware, coordinated worker-secret rotation/revocation deployment testing, real-domain certificate issuance/renewal, the local synthetic resource/network/workload baseline, native Linux and Windows worker validation, GStreamer/package notice and license closure, exact release-image inventory, and approved Git remote/release workflow. Live ALSA and deployed media acceptance are intentionally sequenced after Phase 2 implementation. Multi-route/crosspoint UI is outside this phase. |
| 2 - Routing expansion | Virtualized 64x64 matrix; fan-out; explicit replace; immediate/Take workflows; multi-route operations; route presets/salvos | The matrix separates latest desired and observed route state. Crosspoint Take uses durable `POST /routes/batch` operations; replacements prepare before Stop, perform a hard cut, and attempt restoration of the previous pinned route after failed Start. Each item has leases, stable pipeline/planning IDs, independent outcomes and restart recovery; desired changes are atomic, media switching is not. Shared-source groups have independent bounded destination branches, source-revision affinity, and capacity accounting of one source unit plus one unit per branch. GStreamer tests cover two outputs, stopping one branch without stopping its sibling, injected bus errors and real destination flow errors without source restart; real source errors still fail all branches. Native/deployment evidence remains open. `POST /routes/unroute` removes desired state and durably stops the destination assignment under destination serialization; it retains capacity until acknowledgement and reports `stop_unconfirmed` rather than claiming success when no assignment can confirm Stop. PostgreSQL-backed `/presets` CRUD supports 100 saved salvos of 1-64 distinct output actions with unique 1-100-character names. Strict execution validates the saved preset revision, exact source/destination/action set and destination revisions captured at selection; accepted execution retries remain idempotent after preset update/deletion. Already-running identical routes and known-idle saved removals are no-ops. Saved removals disconnect the output regardless of the saved visual input anchor and reuse generation-pinned, acknowledged Stop execution. The Salvo screen keeps dropdown, Take and Save above its matrix; clicks cycle blue Take, red Unroute, clear without switching media. Returning resets only the draft and dropdown, retaining in-flight operation/retry tracking. Eighteen API unit tests, thirteen isolated PostgreSQL API tests and fifty-three focused UI tests/build pass for this slice, including independent Stop acknowledgements for two outputs and mixed-action rollback/replay. Force awaits permission support. Operator locks, real-time multi-user synchronization, granular permissions and user-facing undo/rollback remain deferred. Phase 2 is not declared accepted until its remaining cleanup-failure, multi-instance execution/recovery and native/deployment gates are met |
| 3 - Zephyr Connect | Same-port audio/GPIO demux; parser, bounded ADTS reassembly, AAC decode, baseline/state, API/UI profile, simulator and fixtures | Five-channel synthetic suite/soak; live sender; real output; timing evidence. Device Server integration is deferred to the backlog by the user. |
| 4 - Transport expansion | SRT MPEG-TS and UDP MPEG-TS inputs/outputs; selected HLS/Icecast; ALSA/WASAPI adapters | Capability-aware tests and Linux/Windows deployment documentation |
| 5 - Signals and integrations | Normalized signal engine; SCTE-35/additional approved formats; mappings; GPO; Device Server mock/native plugin; automation command listener | Signal timing, plugin state/reconnect, permissions/audit, device acceptance |
| 6 - Any-to-any routing | Composable source/conversion/destination planner; every same-worker input-to-output pair; MPEG-TS audio decode to PCM (first audio stream, optional PID); PCM to MPEG-TS encode (AAC-LC default, MP3 option) for UDP/SRT outputs; RTP MP2T to UDP MPEG-TS; removal of HLS and Icecast outputs | Generated graph tests for every pair, real loopback per conversion class, updated validation matrix, capacity measured per conversion. Cross-worker routing (for example ALSA on Linux to WASAPI on Windows) is deferred; operators chain an RTP output and an RTP input. |
| 7 - Hardening | Backup/restore; security/permission and fault-injection suites; performance/soak; ARM64/Windows validation; operations/install docs | Full definition of done and acceptance report; unresolved gaps explicitly listed |

On 2026-12-14 the operator added a requirement that any input type can route
to any output type and made it Phase 6; hardening moved to Phase 7. Phase 5
signal integrations continue in parallel. The gap analysis and decisions are
in the [any-to-any routing review](any-to-any-routing-review.md).

Phase 6 was deployed to the test server on 2026-12-14 (images
`arc-phase6-{api,ui,worker}:32d118d3`; worker restart approved; all 11
running routes and ownership claims recovered). The planner composes a
path for every same-worker pair (64 of 66; ALSA <-> WASAPI is rejected) while
the 24 previous paths keep identical graphs and requirements. MPEG-TS inputs
decode AAC or MPEG audio (optional audio PID) for PCM outputs; PCM inputs
encode AAC-LC (default) or MP3 at a configured bitrate for UDP/SRT MPEG-TS
outputs; HLS and Icecast outputs are removed from the domain, worker, API,
OpenAPI and UI. Domain planner tests cover every pair, and generated-audio
GStreamer tests cover decode and encode. API (56) and UI (120) tests pass. No
dependency was added. Remaining exit evidence: operator validation of new matrix cells, and measured conversion
capacity (composed paths currently reserve two units).

The first Phase 5 signal slice is implemented in source: numbered logical GPO
outputs with TCP/UDP message drivers, `GPO:... STATE:H/L/P` execution for keys
holding the new `gpo.write` scope, admin High/Low/Pulse controls, and a
`signal_events` log with a live Configuration monitor (migration 0021). Domain,
PostgreSQL end-to-end GPO, automation integration and UI tests pass, including
pulse extension/cancellation and delivery-failure events. No dependency was
added. It was deployed to the test server on 2026-12-14 without a worker
restart. Device acceptance, Zephyr GPI-to-GPO mappings, SCTE-35
extraction, Zephyr GPIO emit and SCTE-35 insert remain open; the last two
need Phase 6 output adapters.

The operator initially approved Phase 5 source work in parallel with the
remaining Phase 4 gates. On 2026-12-04 the operator additionally approved a
coordinated test-server deployment and brief route interruption.
The supplied TCP plain-text route/GPO grammar and EOF-per-connection semantics
are recorded in the [component design](component-design.md#automation-command-contract).
The domain parser passes four focused tests covering all six supplied command
examples, quoted names, zero-padded number normalization, malformed/combined
command rejection and credential redaction. No dependency was added.
The source-tree route slice now includes a disabled-by-default separate TCP listener,
bounded EOF framing, explicit private-network plaintext opt-in, exact sender-IP
filters and per-peer/per-key rate limits. The user approved private plaintext
and required administrator key-management APIs before listener enablement.
Those APIs issue scoped, hashed, expiring keys with one-time secret display,
list metadata and revoke keys; guarded endpoint-number assignment is also
available. Route admission and its audit are atomic and reuse the existing
durable replacement workflow. Real loopback RTP PCM identity verifies numeric
Take and case-insensitive quoted-name replacement through TCP, followed by
clean Unroute. Negative integration checks cover admin/CSRF, key/IP/scope,
expiry, rate, revocation, ambiguous identities and audit rollback. Existing
batch atomicity/idempotency and controller replacement regressions pass.
Final parser/framing/configuration tests, API all-targets type-check, new-module
formatting and OpenAPI duplicate-key/local-reference/operation-ID checks pass.
No new dependency was added by that source-only milestone. At that point GPO,
native TLS, key-management UI, linked rotation metadata, live sender acceptance
and deployment remained open; it was not full Phase 5 completion or deployment
approval.

The subsequently approved test rollout is now deployed: API/UI
`arc-phase45-{api,ui}:20261204` and worker
`arc-phase45-worker:20261204a`. The listener is available at
`192.168.50.155:9995` with the approved exact sender allowlists and temporary,
scoped, expiring test key. Verification access from this workstation was
removed afterward. Migrations through 0019, API/UI readiness, four recovered
running routes/output claims, required output fencing and restart recovery
with initial enrollment disabled were verified. Real TCP replacement and
restoration completed; packet captures measured the 440 Hz test output
switching to the currently silent ALSA-1 feed and back to 440 Hz.
The original source/destination route mappings were restored.

Phase 4 Linux packaging now includes the selected HTTP/HLS and MP3/Ogg-Opus
Icecast plugins and runtime dependencies, not broad codec bundles. The final
image generated four HLS segments and decoded the HTTP-served playlist to
48 kHz stereo S16LE PCM with fatal criticals enabled. The packaged HTTP cache
permission issue was fixed for the non-root worker. Plugin metadata and
selected source/notice inclusion were checked; release license closure is
not implied. Full operator automation-sender, physical/remote transport,
Windows fleet and release acceptance remain open. GPO, native automation TLS,
key-management UI and linked rotation metadata are not complete.

The following Phase 4 milestones describe earlier implementation and isolated
evidence; the test rollout above supersedes their Linux source-only deployment
status. UDP MPEG-TS, HLS, selected Icecast MP3/Opus, ALSA output and WASAPI
profiles have capability-gated Linux/Windows implementations. AAC publishing
remains explicitly deferred.
External endpoints, wider live playback and release-platform validation remain
acceptance gates. The delivered local-only Windows diagnostic now has
operator-confirmed clean RTP L24 playback through Dante DVS for its configured
60-second run; this is not controller-driven lifecycle or a 60-minute soak.

The source-tree native-output milestone fixes RTP L16 endian conversion for
ALSA/WASAPI, Linux/Windows backend placement, and shared ALSA output. Tests
verify exact PCM bytes in single/shared graphs and delivery to the Linux ALSA
software `null` sink. They do not validate physical audio devices or Windows
WASAPI. Unsupported ALSA-to-WASAPI and ALSA-to-UDP MPEG-TS paths now fail
planning; WASAPI input routing remains unimplemented. This is not deployed.

The Windows x86-64 worker now has a verified native developer build. A native
test loads the WASAPI factory and constructs single/shared graphs with the
requested endpoint ID without opening hardware; byte-level conversion tests
also pass on Windows. The source-tree UI can edit the WASAPI output endpoint.
This is not a distributable package or a live hardware test. A reviewed
runtime/DLL and license closure, compatible protocol-3 controller rollout,
secure Windows worker connectivity, and hardware acceptance remain open.

The 2026-12-02 source-tree UDP/SRT milestone corrects UDP -> UDP, UDP -> SRT
and SRT -> UDP to pass through the complete MPEG transport stream without
demux/remux. Isolated tests cover exact multi-PID byte preservation in single
and shared graphs, next-generation restart, mixed UDP/SRT fan-out and sibling
survival after Stop. UDP AAC preview now demuxes only its own branch; active
and reserved preview tests verify nonzero PCM without interrupting routing.
The full media suite passes 85 tests with one one-hour soak ignored, and the
worker test targets type-check. Byte-preservation/fan-out and capability tests
also pass using the unchanged packaged worker runtime libraries.
These changes are not deployed; the live validation-fix images remain unchanged.
The next source-tree streaming milestone now verifies generated RTP L16 ->
AAC HLS segments -> local HTTP playback -> nonzero RTP L16 PCM in both single
and shared graphs. It tests a three-entry playlist and rollover beyond the
five-completed-fragment retention limit (an additional open fragment may exist).
Shared HTTP/Icecast-profile inputs decode AAC ADTS, MP3 and Ogg/Opus fixtures.
These are local HTTP fixtures, not a live Icecast server acceptance test.
HLS output placement now requires the selected AAC encoder instead of every
streaming codec, and segment paths require one numeric placeholder.
The next lifecycle milestone accepts idle HLS Start promptly and keeps the
route Starting indefinitely until real audio arrives or Stop is requested.
Protocol 3 adds pending acknowledgement and authenticated, session/generation-
fenced readiness persistence; API and worker must be upgraded together.
Generated-media tests cover single/shared idle Start, bounded Stop, socket
release, next-generation restart and playable short-gap recovery without
synthetic audio. An isolated PostgreSQL/API/real-worker test covers duplicate
Start, pending Stop, actual readiness, stale/late updates and an HLS write
failure with a healthy, decodable sibling output.
The preceding streaming milestone passed 40 domain, 87 media and 96 UI tests,
with one one-hour media soak ignored; the UI production build passed.
Lifecycle verification passes 88 media, 54 worker, 30 API, five shared and
five infrastructure unit tests, plus four simulator tests. The real
API/worker/PostgreSQL lifecycle test and existing route-batch database
regression pass separately; the lifecycle test also reconnects while idle.
Workspace test targets pass a locked type-check. Other ignored acceptance
tests, including the one-hour media soak, were not run for this milestone.
No new streaming plugins or images have been shipped or deployed.
The source-tree Icecast publishing milestone now verifies MP3 and Ogg/Opus
against an isolated real Icecast server, not just HTTP files. Single/shared
round trips yield nonzero RTP PCM; MIME types, special-character passwords,
idle readiness, repeated Stop, same-mount next-generation restart and sibling
survival pass. Incorrect authentication fails explicitly, including durable
API Failed reporting instead of false Running. The unreleased protocol-3
startup tracker now covers both HLS and Icecast. Codec placement requests
only the selected encoder/container capability.

The source-tree tracker now persists post-start HLS/Icecast state changes.
Recognized transient Icecast failures return to Starting and retry at five-second
intervals; Stop cancels pending attempts and fences recovery. A connected
worker-control session is currently required to schedule retries, and the delay
restarts after reconnect. Recognized Shout login failures remain Failed, but a
401 during protocol discovery can be mistaken for a socket failure and retried.
Complete authentication classification remains open. This is not yet a deployed
or WAN/soak acceptance result.

User decision 2026-12-02: defer AAC publishing, reject it explicitly, and
complete MP3/Ogg-Opus without a patched third-party publisher. The UI defaults
to MP3 and explains the unavailable AAC option. Existing AAC inputs and HLS
encoding are unchanged. These remain source-only changes; live validation
images and catalog settings are unchanged.

Publishing verification passes 41 domain, 88 media, 54 worker, 30 API, five
shared, five infrastructure and four simulator tests; 96 UI tests and the UI
production build pass. Both real-Icecast integration tests, the combined
streaming startup/API/PostgreSQL test and the existing route-batch database
regression pass separately. The locked workspace test-target check and OpenAPI
parsing with all 182 local references pass. The one-hour soak and other ignored
acceptance tests were not run for this milestone.

The source-tree output-ownership milestone adds opt-in, non-expiring PostgreSQL
claims bound to destination, assignment/generation, worker and process
incarnation. The media wrapper checks preparation, Start/recovery and Stop,
releasing only after confirmed local shutdown. Focused claim-store tests cover
competing acquisition, expired assignment leases, stale identities and route
removal; a child-process test verifies retention through closed database
connections and process death. Mock-media tests cover failed cleanup/release and
concurrent Stop during partitioned in-flight recovery. Existing controller-client
regressions pass. This foundation was not deployed or complete ownership
acceptance; the next milestone below adds real-output partition tests, fleet
enforcement and Linux process-evidence recovery. Native Windows integration,
Windows/cross-host recovery and coordinated production rollout remain open.

Validation passes five new ownership tests, 36 controller-client regressions,
15 isolated PostgreSQL tests and the worker test-target type-check. The existing
`capacity_wait::tests::fifo_cancel_expiry_and_idempotency` lock-observation test
times out in this fixture; the same timeout reproduces against unchanged `HEAD`
without the output-ownership migration. It was not changed or counted as passed.

The next ownership milestone passes two separate-process real RTP L16 tests with
distinct PCM identities and actual database connection partitions, including
pause, failed Stop, confirmed Stop/replacement, stale starts and crash retention.
The Linux variant uses a read-only outer host-proc mount and shared inode lock
to verify process exit, reclaim matching claims, reject the stale incarnation
and resume real audio. Both pass with fatal GStreamer criticals. Two new database
tests verify probe-error retention and fleet policy rejection of unenrolled
sessions, including protected policy enablement. The source remains opt-in and
undeployed; Windows/cross-host recovery, controller/native integration,
reviewed packaging and live/soak closeout remain open.

User decision 2026-12-03: accept the documented compatible Icecast server
profile for Phase 4 MP3/Ogg-Opus publishing: mount-specific source credentials
and a `Connection: close` response header, without disabling title metadata.
Default-server and arbitrary server/proxy compatibility are deferred.
Three configured real-Icecast media tests pass with fatal GStreamer criticals
on GStreamer 1.22/Icecast 2.4.4; the real API/worker/PostgreSQL recovery and
Stop-cancels-retry integration also passes. Live endpoint acceptance remains
open.

The operator-approved 3,600-second standalone Windows/Dante diagnostic began
on 2026-12-03 at 17:25:36 -05:00 using a separate configuration. Its pipeline
ran for 3,600.15 seconds and exited at 18:25:36 -05:00 with no reported media
error and WASAPI reset at shutdown. The operator confirmed clean, continuous
audio throughout with no noticed dropouts. Its PowerShell harness failed to
capture the native exit code and therefore returned an error; automated
exit-code acceptance is not counted as passed. The diagnostic process was
confirmed gone before controller-driven audio began.

The current Windows MSVC worker now has a local-only experimental installer
and private eight-plugin runtime. Native controller acceptance passes over
trusted WSS and PostgreSQL `verify-full` TLS with fleet fencing required:
actual distinct RTP payloads verify Take, explicit replacement, stale Start
rejection, reconnect, Unroute and complete durable release. This exposed and
fixed a nested controller/worker destination-lock deadlock; ownership now uses
an independent lock domain while controller route serialization is preserved.
Replacement preparation does not publish or acquire the destination. Cleanup
of an unstarted failed target retains the previous publisher's claim, and
ambiguous acquisitions still require fenced Stop/release. Five PostgreSQL
ownership tests, four wrapper tests and both real-output tests pass; three
native WASAPI endpoint/PCM tests and four native wrapper tests pass.
An additional approved controller-driven RTP L24-to-Dante WASAPI Take ran
from 18:28:23 to 18:30:24 -05:00 for 120.35 seconds. The assignment remained
Running, Unroute succeeded, the assignment was Stopped and durable claims
were zero. The operator confirmed clean continuous audio and Stop at the end.
The final candidate passes all 28 native hash checks, a 467-file installation
copy check, no-overwrite and missing-configuration checks; its generated
registry cache is removed and source fingerprints are included. These are
local acceptance results, not release provenance approval.
Reviewed release/source obligations, coordinated rollout and remaining live
transport/soak acceptance are still open. This is not a Phase 4 completion or
permission to upgrade the live fleet.

Next: complete disconnected-control ownership/recovery acceptance, reviewed
runtime plugin packaging/license closure,
native ALSA/WASAPI support and hardware checks,
then coordinated deployment and end-to-end/soak acceptance. Profile enums or
launch descriptions alone do not establish those transports as functional.
AAC publishing remains deferred pending a compatible, reviewed publisher.

Phase 1 update: Linux AMD64 and ARM64 worker images now copy only the required
app, audioconvert, UDP/RTP, RTP-manager and SRT plugin modules from non-shipped
Debian extraction stages; the final runtime installs none of the full
Base/Good/Bad plugin bundles. Required factories load on both architectures,
and the selected ALSA, app, audioconvert, coreelements, UDP, RTP,
RTP-manager and SRT plugins report LGPL metadata. Unused DV/CACA dependencies
are absent. Docker Scout SPDX inventories cover API, UI, PostgreSQL and worker
AMD64 images, plus the ARM64 worker. Each worker SBOM has 185 package records
and 32 `NOASSERTION` license declarations; package-license and notice review
against exact release artifacts remains open. The API local-image SBOM has
been regenerated and paired with a locked Rust dependency CycloneDX report.
The GStreamer parser-to-core-library mapping and Bison exception are verified.
No release images or Windows worker artifacts currently exist to inventory.
Native media/device smoke tests also remain open.

Each phase maintains runnable integrated software; API, UI, docs, automated
tests, OpenAPI changes and Docker validation are required. The exact Phase 1
demo conflict and Phase 0 blockers are listed in
[open questions](open-questions.md). Do not report a phase complete based only
on its source code or unit tests.

## Git and release workflow

1. The workspace is an existing Git repository on `master`, with no configured
   remote. Confirm the approved ARC remote before any push/release workflow.
   This design task has not created a release branch, phase commit, tag, or push.
2. Work from a protected main branch using short-lived `feature/<scope>`
   branches and reviewed pull requests. Keep generated API/client changes
   traceable to contract changes.
3. At each phase start, create `release/phase-N` from the approved baseline.
   Merge only after required test, docs, OpenAPI, Docker and review gates pass.
4. Update CHANGELOG, version/schema compatibility notes, deployment docs and
   traceability status. Create annotated `phase-N-complete` tag on the
   approved release commit and push branch/tag only after repository
   authorization and CI success.
5. Never claim commits/tags/pushes where the operation did not succeed. Keep
   secrets out of configuration, fixtures, logs and Git history.

## Work breakdown and review

Use small vertical slices. Phase 0 tracks each approved architecture decision
to a contract and test. In each phase, implement domain/application behavior
before adapters, then API/UI, then end-to-end deployment verification. Add
explicit backward-compatibility checks for OpenAPI and database migrations.
Release artifacts include test reports, SBOM/license inventory, deployment
configuration, acceptance evidence and outstanding risks.
