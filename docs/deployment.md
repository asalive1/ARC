# Local Compose Deployment

This Compose stack is a local development deployment of PostgreSQL, the API,
and the operator UI. An opt-in `worker` profile adds the worker service. The
API applies SQLx migrations before opening its HTTP listener. PostgreSQL data
persists in the `postgres_data` named volume.

## Current Phase 4/5 test-server rollout (2026-12-04)

The operator-approved coordinated deployment on `192.168.50.155` now runs
`arc-phase5-api:20261204-numbers`, `arc-phase5-ui:20261204-numbers` and
`arc-phase45-worker:20261204a`. This supersedes the older deployment and
source-only status notes below for the Linux test server. It is an experimental
acceptance candidate, not production/release approval.

The automation listener is enabled at **192.168.50.155:9995**. Both listener
and test key allow exactly `192.168.50.214`, `192.168.50.145`,
`192.168.50.146`, `192.168.50.147`, `192.168.50.150`,
`192.168.50.151` and `192.168.50.152`. Temporary workstation verification
access was removed from both lists and a subsequent connection was explicitly
rejected. The operator-selected test credential is stored only as a SHA-256
verifier, has `routes.write` and (since 2026-12-14) `gpo.write`, and expires
**2027-01-03 14:27:03 UTC**.
It is a temporary test exception, not the normal high-entropy key provisioning
policy; do not copy it into source, logs or production.

Use one UTF-8 command per connection and close the sending side after the
complete command, without a newline:

```text
API:<test-key> SRC:'Input name':DST:'Output name'
API:<test-key> SRC:001:DST:001
API:<test-key> SRC::DST:008
```

There is no TCP acknowledgement. Inspect the route operation and observed
assignment state, then listen at the receiver. Migration 0020 has assigned
stable numbers to all ten inputs and eight outputs in Configuration order.
`ARC Test ALSA 440` is `001`, `ZC-Detroit-UDP` is `010`, and `TO Linux-S4`
is output `008`. Configuration displays padded numbers and allows guarded
administrator edits without stopping media. An exactly empty source requests
Unroute; the last example disconnects the current source from output `008`.
GPO outputs and `GPO:... STATE:H/L/P` commands were deployed on 2026-12-14
(`arc-gpo-api:32d118d3`, `arc-gpo-ui:32d118d3`, migration 0021) without a
worker restart; all 11 running pipelines and output claims were preserved.
No GPO outputs are configured yet; see [GPO outputs](#gpo-outputs). The
rollback override is `compose.phase45.yaml.before-gpo-32d118d3`.
Phase 6 any-to-any routing was deployed later on 2026-12-14 with
`arc-phase6-{api,ui,worker}:32d118d3`. The approved worker restart briefly
interrupted audio; all 11 running routes and output claims recovered. HLS and
Icecast outputs are no longer available. Roll back with
`compose.phase45.yaml.before-phase6-32d118d3` (the previous API, UI and
worker images).

The deployment uses `compose.phase45.yaml` through `./compose-media` in
`/home/woafr/arc-ui-preview`. The API retains its loopback-only HTTP publishing.
Its TCP listener binds the pinned container address `172.18.0.3:9995`, published
only on the approved host interface; inbound peer identity was verified through
Docker's port mapping. Do not substitute the host address for the container
bind address. The worker has output/process fencing enabled, initial enrollment
disabled, and the database requires fenced control sessions. Do not disable
that policy or restore an older database as a routine rollback.

Original coordinated-rollout verification included migrations through 0019,
healthy API/UI, four recovered
running assignments and durable output claims, matching process/control
incarnations, and a real fenced worker restart after independently verifying
the old host process exited. Actual TCP replacement and restoration completed.
RTP output B changed from measured 440 Hz PCM to the currently silent ALSA-1
feed and back to 440 Hz; output A independently confirmed the silent feed.
This does not establish that ALSA-1 has a live audio source.

The subsequent numbered-routing/Unroute upgrade applied migration 0020 and
recreated only API/UI. Health checks, the UI's proxied API readiness endpoint,
and the served `index-Cau56Hbw.js` bundle passed. All ten source and eight
destination numbers match pre-upgrade Configuration order. Existing media
revisions, route mappings, the running worker container/PID, its two current
durable output claims, fencing policy, listener configuration and key metadata
were unchanged. Isolated real-TCP/RTP tests verify numeric and named blank-source
Unroute stops media, with rejection/audit-failure cases leaving audio unchanged.
Positive live-sender acceptance is still the operator's next step; workstation
access was not re-added to either allowlist. Fresh private pre/post database
dumps, the checksummed API/UI images and deployment receipt are retained under
`backup/phase5-numbers-20261204-32d118d3`.

The final worker image also generated four HLS AAC segments and a playlist,
then decoded the served playlist through its HTTP/HLS/AAC runtime to 48 kHz
stereo S16LE PCM with fatal GLib criticals enabled. A writable non-root cache
fix avoids the HTTP stack's dconf cache-permission criticals. Required
HLS/HTTP/Icecast factories and plugin license metadata were checked in the
packaged image. This is not external Icecast/SRT or receiver listening/soak
acceptance.

Private database dumps, prior configuration/images, checked source/image
archives, packet captures and acceptance metadata are retained under
`backup/phase45-automation-20261204-32d118d3`. The final source archive SHA-256
is `94150534d0cd709a7d0a754ddbcc041483cf52cc54ca7c28f7bdc081ae1329f7`.
Hard-refresh the operator UI after deployment. Windows installation, remaining
physical/transport acceptance and exact release licensing/SBOM signoff remain
separate gates.

## Icecast metadata compatibility

For Phase 4, the operator accepted the documented compatible MP3/Ogg-Opus
server profile on 2026-12-03: mount-specific source credentials and a
`Connection: close` response header. Default-server and arbitrary server/proxy
compatibility are deferred, not silently treated as supported.
With Ubuntu 26.04's GStreamer
1.28.2, libshout 2.4.6 and Icecast 2.5.0, this avoids a metadata negotiation
stall without disabling title updates. The corresponding configuration shape
is:

```xml
<mount>
  <mount-name>/your-mount</mount-name>
  <username>source</username>
  <password>YOUR_SOURCE_PASSWORD</password>
</mount>
<http-headers>
  <header name="Connection" value="close" />
</http-headers>
```

Use the destination's actual mount and source credentials; protect the server
configuration as a secret. The header applies server-wide and can affect
connection reuse. Evaluate it with the Icecast operator before changing a
shared server. This workaround is validated only in isolated tests, not on
arbitrary servers, TLS configurations or proxies. Without it, the affected
combination may remain Starting while metadata negotiation stalls.

Three configured real-Icecast media tests passed with fatal GStreamer criticals
on GStreamer 1.22/Icecast 2.4.4, covering round-trip publishing, bad credentials
and transient recovery. The real API/worker/PostgreSQL
`icecast_disconnect_recovers_and_stop_cancels_retry` test also passed.
These are isolated engineering results, not live endpoint or soak acceptance.

## Experimental Zephyr audio test on 192.168.50.155

The Phase 3 API, UI and fenced worker are deployed for live audio testing, not
production acceptance. The deployed images are
`arc-validation-inputs-api:20261202`, `arc-validation-inputs-ui:20261202`
and `arc-validation-inputs-worker:20261202a`. These include the compact UI,
automatic configuration checks on save, explicit GPIO PT 99 selection, RTP
L24 multicast-interface selection, and opt-in mixed TCP framing. Catalog
profiles retain their prior settings until explicitly edited and saved.

The rollout verified checksummed image/source transfers, a private PostgreSQL
dump and retained rollback images, old worker host-process exit, a new control
session with a matching process fence, and unchanged route, assignment ID /
generation / state, and command-ledger snapshots. All three running assignments
recovered. Both existing RTP outputs carried nonzero payload in a bounded
capture; this is not receiver playback or soak acceptance. Backups and exact
source manifests are in the private
`backup/validation-fixes-20261202-32d118d3` tree.

The following recovery evidence
describes the earlier software-GPIO rollout, not a fully verified recovery
check for the completion images. The API is healthy and the worker has
a fresh heartbeat, a matching process fence and the `zephyr_connect_rtp`,
`zephyr_connect_tcp`,
`aac-lc` and `zephyr_gpio` capabilities. After the software GPIO worker restart,
the three running assignment identities, generations and states recovered.
RTP and SRT traffic were not independently measured after this restart; an
earlier rollout verified nonzero RTP payload on both RTP outputs. Rollback
worker, previous Compose override, candidate image and pre-rollout database
backup are retained in the private
`backup/phase3-software-gpio-32d118d3` directory. Earlier isolated Zephyr
tests using the prior packaged decoder libraries produced nonzero PCM.
Zephyr routing and
overload behavior have not been independently measured on the deployed
worker. Do not restore an old
database or bypass the worker fence as a routine rollback.
The UDP-label UI-only update retained its prior image and Compose override in
`backup/phase3-udp-label-20261201-32d118d3`; the API and worker were not
restarted.

Open the UI through the existing SSH tunnel and hard-refresh it (or use
`http://127.0.0.1:4180/?validation=inputs-20261202`) to avoid a cached older UI.
For **MASTER Station**, edit its RTP L24 profile, set **Multicast interface**
to `enp7s0`, and save. Live multicast arrives on that NIC; automatic interface
selection produced no PCM. The corrected application preview path produced
nonzero decoded PCM throughout a bounded 65-second probe.
Under Inputs, choose **Zephyr Connect (UDP/RTP)**. Enter the worker's local bind
address, the UDP destination port configured on the Zephyr channel, a stable
interface ID, and the Zephyr audio sender's IP. On the test host, `enp1s0`
has `192.168.50.155` and `enp7s0` has `192.168.87.155`; select the address
on the audio network. The Zephyr audio sender IP must be confirmed; the
previously supplied audio IP contained a typo.

With the Zephyr channel transmitting, select **Discover Zephyr stream**.
Select GPIO RTP payload type 99 for the
confirmed alternate test sender, or leave 25 for the reference profile.
The worker listens for 10 seconds and requires both valid audio and GPIO
packets. Confirm the observed identity belongs to that channel, then create
the source (configuration checks run automatically on save) and
route it to an RTP L16 output and a configured
receiver. Discovery must run before the port is occupied by a route; active
previews also block discovery. Confirmation enables bounded automatic
identity relearning from the configured sender IP. IP filtering is not
authentication, and relearned values are runtime-only. Manual identities
remain fixed unless rediscovered. The current profile supports audio PT 99
and GPIO PT 25 by default or explicitly selected PT 99, AAC-LC ADTS at 48 kHz stereo. Validation does not prove
sender connectivity.

For the observed TCP test stream, select **Zephyr Connect (TCP/AAC)** and
enter bind address `192.168.50.155`, TCP port `9150`, stable interface ID
`enp1s0`, and allowed sender IP `192.168.50.149`. Configure Zephyr to send
TCP AAC-LC stereo at 48 kHz to `192.168.50.155:9150`, then save
the input and route it to an RTP L16 output. This sender also inserts RTP
control records between AAC frames. For **ZC-Detroit-TCP**, explicitly enable
**Accept interleaved Zephyr control records (audio only)**, select PT 99 and
control SSRC `113566752` (`0x06c4e420`), and save. Only the confirmed 13-byte
GPIO and 15-byte ancillary envelopes are filtered; unknown framing still
fails. Strict AAC-only remains the default. Neither filtering mode produces
TCP GPIO actions. A 65-second application preview probe produced nonzero
decoded PCM without a framing failure. This is not browser speaker acceptance.
The interface ID is an
ARC identifier, not a Zephyr setting. These addresses apply only to the
observed bus-network test; use the actual audio-network addresses if the
sender uses that interface instead. TCP does not require discovery or SSRCs.
The listener starts when the route or preview starts. On 2026-12-01, the
operator reported that audio from a live Zephyr TCP input sounded good; the
report does not establish a soak, GPIO or other codec acceptance.

For a UDP source, optionally map input pins to distinct **software-only GPIO
test outputs** in its edit form. Saving creates a new source revision; route
the updated revision before inspecting it. Open the source edit form while
the receiver is active to see input states, software output states and recent
actions. The initial packet establishes a baseline without an action. After
staleness, overflow or identity change, output states become unknown rather
than OFF. Optional debounce and provisional receive-clock timing are deployed,
but decoded-audio alignment and scheduler correctness remain open; see the
[software-only test procedure](zc-adapter-design.md#software-only-gpio-validation).
These actions do not control physical equipment. TCP
has no GPIO monitor. Live UDP routing, sustained five-channel output,
simulator/soak and release licensing review remain open. Device Server
integration is deferred to the backlog.

## Saved Salvo action rollout and recovery

Update the API and UI together for mixed Take/Unroute salvos, then refresh
operator browser tabs before using them. Migration `0014` defaults existing
saved routes to Take and adds persisted `start`/`stop` actions. Red selections
disconnect the output regardless of their saved input anchor.

Before upgrading an existing test stack, back up PostgreSQL and the exact
images, build sources and Compose overlays in a private directory. Wait for
active routing operations to finish. Restart only the API and UI; reload
existing NGINX proxies after replacing the API so their upstream DNS is fresh.
Check readiness, a new worker control session and a fresh heartbeat in a valid
`ready` or `accepting` state. Compare route history, assignment IDs,
generations/states and the command ledger before and after the rollout.

An API rollback binary must embed every applied SQLx migration: the original
13-migration API refuses to start after migration 14 (`VersionMissing(14)`),
even though the column addition is schema-compatible. The test-host backup
includes a separately built and readiness-tested baseline API with migration
14 embedded. Downgrading action-unaware behavior is safe only when no saved
Stop actions or active routing operations remain; otherwise recover forward.
Do not delete migration history or restore an older live database to bypass
these checks.

The mixed-action rollout verified API/UI identities, migration 14, worker
reconnection and unchanged route/assignment/command snapshots. Worker,
database and ingress containers were not recreated, and no media commands
were issued. Audio continuity was not measured during this update; this does
not close external-endpoint or multi-instance/recovery acceptance gates.
Desktop browser checks also verified visible blue/red/clear cycling and that
returning to Salvo clears a mixed draft and restores Select Salvo. No live
salvo Save, Take or Unroute was submitted for these checks.

## Isolated test-server readiness

A Linux Docker/Compose host can run an isolated test stack before all phase
acceptance gates are closed. This is a test deployment, not a production
readiness declaration. Server access, free disk/RAM and a visible ALSA control
device alone do not prove working audio capture/playback.

Before deploying:

1. Review and back up the exact application revision. Use a separate Compose
   project, fresh PostgreSQL volume and unused ports; do not reuse preview
   credentials or an existing database.
2. Provision the database password and administrator bootstrap/recovery
   secret files. The first administrator is created through bootstrap; there
   is no default login. Protect the recovery token offline.
3. Keep the default UI/API loopback bindings for an SSH-tunnel-only preview,
   or configure trusted HTTPS ingress before LAN access. Plain HTTP and
   `ARC_ADMIN_COOKIE_SECURE=false` are for isolated development only.
4. For real routing, enable the worker profile and provision matching worker
   identity/token secrets. Configure a reachable `wss://` endpoint with a
   matching trusted certificate. A private CA can be mounted using
   `ARC_WORKER_CONTROL_CA_FILE`; a public ACME deployment also requires real
   DNS and certificate issuance. Do not treat container `localhost` as the
   host or another service.
5. Plan the configured RTP/SRT UDP ports and firewall/container mappings.
   Explicitly expose audio devices and check capture/playback permissions
   before enabling ALSA. Enumerate actual PCM devices and supported formats;
   `/dev/snd/controlC0` alone is not sufficient.
6. Set conservative worker capacity for the intended test. The default two
   units fit one source plus one destination branch, not a full matrix;
   shared-source fan-out requires one source unit plus one per branch.
   Calibrate limits from measured workloads rather than matrix dimensions.
7. Verify readiness, administrator login, worker registration, one real media
   route, fan-out, replacement, Unroute, salvo execution, restart recovery
   and backup/restore. Record failed or untested gates explicitly.

The UI/API-only preview can precede worker/media setup. Full Phase 2 acceptance
still requires multi-instance/reconnect and retry-exhaustion/manual-recovery
evidence, plus native/deployed media and ALSA validation.

## Operating the SSH-only UI/API preview

The initial preview uses Compose project `arc-ui-preview` in
`~/arc-ui-preview` on the test host. The UI/API-only configuration below
describes its first deployment. **The current test host has since enabled
the [media-worker extension](#linux-dual-network-media-worker); use
`compose-media`, not `compose-preview`, to operate that host.**

- UI: host loopback `127.0.0.1:13000`.
- API: host loopback `127.0.0.1:18080`; the UI also proxies `/api/`.
- PostgreSQL: private Compose network and persistent
  `arc-ui-preview_postgres_data` volume, with no published port.
- Worker: disabled in the initial UI/API-only configuration.

The runtime directory contains the base Compose file, administrator-secret
overlay, image-only preview override and executable `compose-preview` helper.
Images are built on the workstation from an allowlisted working-tree snapshot,
then transferred directly over SSH. `backup/source-manifest.json` records the
baseline commit, individual file hashes and source archive hash; the snapshot
includes uncommitted implementation changes and is not a new Git commit.
`backup/images-manifest.json` records the exact three runtime image identities.
Both archives are retained on the host. No secrets or reference materials are
included in the source/image transfer.

From the workstation, replace `user@test-server` with the supplied SSH target:

```powershell
ssh -N -T -L 127.0.0.1:4180:127.0.0.1:13000 -o ExitOnForwardFailure=yes -o ServerAliveInterval=30 -o ServerAliveCountMax=3 user@test-server
```

Keep that command running and open `http://127.0.0.1:4180`. If a tunnel is
already running, use it rather than starting another on the same local port.
Closing the tunnel does not stop the server. `ARC_ADMIN_COOKIE_SECURE=false`
is limited to this loopback/SSH development setup, not LAN or public HTTP.

On a new deployment, the first visit requires administrator setup. The operator
has completed setup on the current test host; the worker extension preserves
that account and its database. Retrieve a new host's one-time bootstrap
secret in your own terminal, not in chat:

```powershell
ssh user@test-server "cat ~/arc-ui-preview/secrets/admin_bootstrap_token.txt"
```

Enter it in the setup screen and choose your own administrator username and
password. No account or default password is pre-created. Store the separate
`secrets/admin_recovery_token.txt` value securely offline as well. The host
deployment and secrets directories are private (`0700`); the secret files
are mounted read-only and readable by the API's non-root UID `10001`.
Do not delete mounted files or change their readability without updating and
testing the service configuration.

On the test host:

```bash
cd ~/arc-ui-preview
./compose-preview ps
./compose-preview up --no-build -d --wait postgres api ui
# Stop the preview while preserving its database:
./compose-preview stop
```

Use the prebuilt images; do not request `--build` in the runtime directory.
The source archive is retained for rebuilding in a separate clean location.
Do not use `down --volumes` unless permanently destroying this preview database
is intended.

Initial acceptance checks verify 13 successful migrations, an empty catalog,
API/database readiness through the UI proxy, unauthenticated catalog rejection,
the real production administrator-setup screen, and PostgreSQL cluster identity
after a PostgreSQL/API restart. The initial database dump was restored into a
separate temporary database and checked before that temporary database was
removed. `backup/initial-preview.dump` is retained with mode `0600`; it is a
pre-bootstrap snapshot, not an ongoing backup policy. Protect subsequent dumps
like credentials. The existing authenticated operator session survived the
current host's subsequent API/UI update.

## Resource validation and route compatibility

`Active` means the saved configuration is approved for routing; it does not
mean audio is flowing or verify endpoint reachability. New and edited
configurations must be validated before routing. Profile constraints are also
checked when a configuration is saved. Assignment Start/Stop manages resource
enablement, which is not shown as a separate status in the resource list.
The test-server UI was updated independently on 2026-11-27; existing browser
tabs must be refreshed to display the new label. The API, worker, PostgreSQL
and ingress containers were unchanged, and the assignment snapshot remained
unchanged. Audio continuity was not measured.

On 2026-11-27 a further UI-only rollout simplified crosspoint hover text to
input and output names. The API, worker, PostgreSQL and ingress containers and
assignment snapshot were unchanged. Audio continuity was not measured. Refresh
an existing browser tab to load the updated UI. The prior UI image and rollback
materials remain under `backup/ui-hover-20261127-32d118d3`.
The crosspoint direction labels were enlarged and repositioned in a subsequent
UI-only rollout. The worker, API, database, ingress and assignment snapshot
were unchanged; audio continuity was not measured. Its rollback materials are
retained under `backup/ui-matrix-labels-20261127-32d118d3`.
The misleading Shift+F10 hint was removed in another UI-only rollout. The API,
worker, database, ingress and assignment snapshot were unchanged; audio
continuity was not measured. Rollback materials are retained under
`backup/ui-shortcut-20261127-32d118d3`.

An SRT listener binds a local worker address (or an appropriate wildcard),
not the remote sender or receiver address. An SRT caller uses the remote
listener's address. Both peers must use compatible mode and port settings.
After a failed Take, ARC attempts to Stop the failed assignment before
releasing its reservation. An unconfirmed Stop is retried and retains the
reservation; exhausted cleanup requires manual recovery. Existing assignments
from older versions can still occupy an output. If it is safe to disconnect,
Unroute that output and wait for confirmation before trying another Take.
Unroute can interrupt an existing connection. If Stop is not confirmed, do not
manually delete the assignment or release its capacity; investigate worker
connectivity and recovery instead.

Route compatibility is checked separately. Supported paths are ALSA L16 to RTP
L16, RTP L16 to RTP L16, RTP L24 to RTP L24, RTP MP2T to SRT MPEG-TS, and SRT
MPEG-TS to SRT MPEG-TS. There is no automatic L16/L24 conversion or PCM-to-MPEG-TS
encoding. In particular, an ALSA input cannot currently route directly to an
SRT MPEG-TS output. The API rejects unsupported pairs with HTTP 422; the UI
displays the server's explanation alongside that status.

## Linux dual-network media worker

The test host now also runs a non-root media worker and worker-only TLS
ingress. Existing business/audio interfaces were already configured; no host
IP, routing or firewall changes were made. This enables media-route testing;
registration and device access do not themselves prove routed audio.

The Linux-only [host-network overlay](../compose.worker-host.yaml) combines
with the base, administrator-secret and worker-secret overlays. It:

- Gives the worker the host's network namespace, so RTP/SRT can use both
  interfaces without guessing Docker UDP port mappings.
- Publishes PostgreSQL only on host loopback, because the host-network worker
  cannot resolve the private Compose `postgres` hostname.
- Uses loopback WSS with normal certificate/hostname verification and a
  read-only private-CA bundle; TLS verification is not disabled.
- Maps `/dev/snd`, adds the host audio group's numeric GID, and mounts the
  selected ALSA configuration read-only. The worker remains UID/GID
  `10001:10001`, not privileged.

Bind input listeners to the intended local interface address. Use the actual
receiver address for outputs; the host's routes select the outgoing interface.
The local self-address acceptance below does not prove external NIC traversal.

Set these additional variables in the private deployment environment:

```dotenv
ARC_WORKER_DB_PORT=15432
ARC_WORKER_TLS_PORT=18443
ARC_WORKER_ENABLE_ALSA=true
ARC_WORKER_CAPACITY_UNITS=16
ARC_ALSA_GROUP_ID=29
ARC_WORKER_CA_FILE_SOURCE=./deploy/tls/ca.pem
ARC_ALSA_CONFIG_FILE_SOURCE=/home/REPLACE_USER/.asoundrc
```

The example GID must match `getent group audio` on the actual host. Also
provision the matching worker UUID/token files and TLS certificate/key as
described under [Optional worker profile](#optional-worker-profile). Sixteen
logical units are a conservative test budget, not a measured throughput
guarantee; actual CPU/memory telemetry remains enabled.

On the current test host, use its retained image-only overrides and helper:

```bash
cd ~/arc-ui-preview
./compose-media ps
./compose-media up --no-build -d --wait postgres api ui ingress worker
./compose-media logs --tail=50 worker
# Stop services without deleting the database:
./compose-media stop
```

UI/API remain on `127.0.0.1:13000`/`127.0.0.1:18080`. PostgreSQL and worker
TLS bind only `127.0.0.1:15432`/`127.0.0.1:18443`. Keep using the existing
workstation SSH tunnel at `http://127.0.0.1:4180/`; no LAN web listener was
opened. Do not use the older `compose-preview up` helper after enabling media:
it omits the worker credential overlay and can recreate the API without its
authenticated worker dispatcher.

Audio-preview process fencing and reserved-input preview are experimental.
The test host has both enabled and browser preview is available. Earlier
cleanup stalls disconnected worker control; the worker was restarted and
stale reservations were recovered only after the old process exited. The
deployed fix prevents a disconnected SRT destination from blocking shared
sources: media is discarded while disconnected and resumes when the peer
connects. Live ALSA and SRT previews produced audio and cleaned up, and an
idle RTP preview closed cleanly. Browser meters showed nonzero levels for
both active sources. Both RTP outputs carried nonzero audio after rollout.
The SRT destination at `192.168.50.212:9005` returned UDP port-unreachable;
its end-to-end route cannot be verified until the receiver is available.

Each route and each preview reserves worker capacity units (2 for a normal
PCM path). When the units are exhausted, preview closes with
`1011 preview_unavailable` and the API logs `no fenced worker has capacity
for preview` with the required and available units, even when CPU is idle.
On 2026-12-14, nine running routes exhausted the 16-unit test worker; with
operator approval `ARC_WORKER_CAPACITY_UNITS` in the test host `.env` was
raised to 48 (backup `.env.before-capacity48-32d118d3`) and only the worker
was recreated. All nine routes and ownership claims recovered. Size this
value from measured CPU, memory and network headroom, not route count alone.The API's
`ARC_API_ENABLE_FENCED_PREVIEW=true` selects the experimental fenced relay;
when unset or `false`, the existing active-route-only relay is retained. On
Linux the opt-in worker configuration uses `ARC_WORKER_ENABLE_PREVIEW_FENCING=true`,
`ARC_WORKER_PREVIEW_FENCE_LOCK`, `ARC_WORKER_PREVIEW_HOST_PROC`, and
`ARC_WORKER_PREVIEW_HOST_ID`. All instances of a worker identity must share
one persistent host-local lock inode, a unique uncloned host ID, and a root
host procfs view. Initial enrollment additionally requires
`ARC_WORKER_PREVIEW_FENCE_INITIAL_ENROLLMENT=true` only after confirming every
legacy worker for that identity has stopped; remove that setting immediately
after enrollment. Do not roll back to an unfenced worker without a separately
verified recovery procedure.

### Experimental output ownership (source only)

Do not enable this on the live deployment as an uncoordinated upgrade. Apply
migration `0017_output_ownership.sql` only with a compatible controller/worker
candidate in an isolated environment first. Source protocol 3 still requires
coordinated controller and worker rollout.
Migration `0018_output_process_evidence.sql` adds independent-process recovery
evidence and the initially disabled fleet-enrollment policy.

`ARC_WORKER_ENABLE_OUTPUT_FENCING=true` selects the experimental durable
destination-ownership wrapper; unset/false preserves the existing worker path.
Before first enrollment, independently confirm that every unfenced publisher
that could use the destinations is stopped, including other worker identities,
standalone diagnostics and external senders. Only then set
`ARC_WORKER_OUTPUT_FENCE_INITIAL_ENROLLMENT=true`; remove it after enrollment.
The worker uses a fresh process incarnation, shared with Linux preview fencing
when both are enabled. Enrolled worker sessions reject legacy/mismatched
incarnations, but this does not enforce fencing across an entire mixed fleet.

Claims do not expire. Start/recovery require a successful authoritative database
check. Stop completes only after local shutdown and durable release succeed.
Ownership uses a separate destination-lock domain: the controller keeps its
route-intent lock while awaiting media acknowledgements. Reusing that lock
inside the worker would deadlock Start/Stop. Prepare can stage a non-publishing
replacement while the previous claim remains; Start still requires exclusive
ownership. Failed or cancelled unstarted targets can be cleaned locally after
an authoritative check that they hold no claim, without releasing the previous
publisher's claim. Any attempted acquisition, including an ambiguous failure,
requires the full fenced Stop/release path.
Database failure, failed cleanup, a paused/crashed worker or ambiguous in-flight
media operation must leave the destination blocked. Without the independently
verified Linux process evidence described below, a new worker process cannot
enroll while previous claims remain, even after a normal exit. Windows/cross-host
operator recovery tooling is not implemented. Do not delete claims
or change enrollment to force takeover without independently confirmed output
quiescence and exclusion of the old process.

Linux-only independent recovery uses
`ARC_WORKER_ENABLE_OUTPUT_PROCESS_FENCING=true` together with
`ARC_WORKER_OUTPUT_FENCE_LOCK`, `ARC_WORKER_OUTPUT_HOST_PROC` and
`ARC_WORKER_OUTPUT_HOST_ID`. The lock must be a persistent, shared host-local
regular-file inode; the host ID must be unique/uncloned and host proc a read-only
outer root procfs mount, with the same constraints as preview fencing. When
preview fencing is also enabled, the worker reuses its existing fence and
incarnation instead of acquiring a competing lock. Initial output enrollment
must still be explicitly authorized after excluding unfenced publishers.
Recovery succeeds only for previously recorded, independently verified process
evidence in this domain; old claims without evidence and Windows/cross-host
claims stay blocked. A paused/alive process or failed probe never authorizes
takeover.

After verifying all unfenced publishers are stopped and excluding their stale
control sessions, enable fleet enforcement in the coordinated candidate database:

```sql
UPDATE output_fencing_policy SET required = TRUE WHERE singleton;
```

This write rejects remaining unfenced sessions. All subsequent workers must
enroll and send the matching incarnation. The policy cannot subsequently be
deleted or changed back to false by normal policy writes; do not treat rolling
back to an unfenced binary as a supported recovery action. It does not terminate
media, prove output shutdown or protect against external publishers.

Focused isolated claim-store and mock-media tests pass. Two separate-process
real RTP tests also pass with fatal GStreamer criticals through actual database
connection partitions, pause, failed Stop, confirmed Stop/replacement and crash.
The Linux process-evidence variant verifies safe reclaim and resumed audio
after proven process exit. Controller/native integration, real Icecast
in-flight recovery under database loss, coordinated fleet rollout and reviewed
Windows worker packaging remain open. This feature is not part of the
delivered standalone Windows audio diagnostic.

Before the transition, `backup/pre-media.dump`, `backup/pre-media.env` and
the original helper were retained privately. The worker/ingress and updated
UI image archives, source snapshots and SHA256 manifests are also retained
under `backup/`. Archives contain no deployment credentials. Treat database
dumps and environment backups as secrets, not public source artifacts.

The test server certificate expires **2026-12-26 16:29:08 UTC**; replace it
before then and restart ingress. The private test CA lasts 90 days. Renew the
CA and worker trust bundle together before its expiry; do not install this
CA globally or bypass a certificate warning.

Verified on the deployed host: API/database readiness, the existing
authenticated UI session, trusted TLS 1.3, a ready authenticated worker with
advancing heartbeats, ALSA device/configuration readability as UID `10001`
with audio GID `29`, both network addresses, and advertised ALSA/RTP/SRT
adapters. The updated UI passes 42 tests and its production typecheck/build.
Idle worker restart/reconnect also passes. External RTP/SRT endpoints,
physical ALSA hardware and live-route restart recovery remain separate checks.

The authenticated production UI created and validated `ARC Test ALSA 440`,
`ARC Test RTP A` and `ARC Test RTP B`. Taking the ALSA input to both local RTP
outputs produced stereo audio on two separately pinned RTP-to-ALSA monitoring
cables. Each output/channel measured RMS `0.56569` and dominant FFT bin
`439.453 Hz` for the expected 440 Hz tone (48 kHz, 32,768-point FFT, tolerance
2 Hz). After Unroute A completed, output B retained those measurements on both
channels. Unroute B then completed; both routes are observed stopped and
worker reservations returned to zero. This proves local deployed fan-out,
not traversal of an external audio-network device.

The three validated example resources remain for operator use. All test-owned
generators and monitoring receivers were stopped; no unrelated process was
terminated. No tone is intentionally left running. The captures and numerical
reports are retained privately under `backup/audio-acceptance-20261126/`.
`backup/media-ready.dump` includes the resulting catalog/history; its archive
readability was checked, not a new full restore drill.

Acceptance exposed an idle-control issue: the database heartbeat did not put
traffic on the WebSocket, so ingress closed idle sessions after 75 seconds.
The worker now sends standard WebSocket Ping frames every 30 seconds; the
existing server Pong handling keeps the connection active. All ten
control-client tests pass, including the idle regression and existing
Start/Stop acknowledgement coverage. The updated deployed worker stayed
connected for 95 idle seconds without a reconnect. The keepalive image/source
manifest and final image-only override are retained in `backup/` alongside
the earlier rollback artifacts.

ALSA is currently an **input** adapter, not a native destination profile.
For loopback acceptance, explicitly pin `CARD,DEVICE,SUBDEVICE`, for example
`plughw:Loopback,1,0` for capture paired with generator playback subdevice
`0`. An external RTP-to-ALSA monitoring bridge must use a different pinned
cable, such as playback/capture subdevice `1`. Otherwise automatic subdevice
selection can silently monitor the original generator or an unused cable
instead of the routed output. Validate both channels' RMS and frequency, not
only packet reception or a meter that suppresses capture errors. The host's
generator currently produces 440/550/660/770 Hz; its separate FFT helper's
400/500/... labels are not acceptance evidence for these tones.

## Start

Copy `.env.example` to `.env`, replace the local database password with a
URL-safe value, and create the first-run administrator secrets:

```powershell
Copy-Item .env.example .env
powershell -NoProfile -ExecutionPolicy Bypass -File .\deploy\new-admin-secrets.ps1
docker compose -f compose.yaml -f compose.admin-secrets.yaml up --build --wait
```

Open the UI at `http://localhost:3000` and enter the one-time bootstrap token
from `secrets\admin_bootstrap_token.txt` to create the administrator account;
there is no default password. Keep the recovery token from
`secrets\admin_recovery_token.txt` offline and protected. After administrator
recovery, replace that file with the newly issued recovery token and recreate
the API service. `ARC_ADMIN_COOKIE_SECURE=false` is only for this local
HTTP-only development setup; use `true` behind production HTTPS.

The API is also available at `http://localhost:8080/api/v1/health/live`. Both
host ports can be changed with `ARC_UI_PORT` and `ARC_API_PORT` in `.env`.
Published ports bind only to loopback. The database has no published host port.

The API readiness endpoint is `GET /api/v1/health/ready`; it succeeds only when
PostgreSQL responds. Compose marks the API container healthy after that check.

## Optional worker profile

The worker image and executable are included but are not started by default.
Before enabling the profile, configure a unique `ARC_WORKER_ID`, a matching
64-character hexadecimal `ARC_WORKER_CONTROL_TOKEN` and
`ARC_WORKER_CREDENTIALS_JSON` mapping that ID to the same token, plus a
reachable `ARC_WORKER_CONTROL_ENDPOINT` using `wss://`. The endpoint must be
served by a trusted TLS ingress that forwards the WebSocket request to the API
and overwrites `X-Forwarded-Proto` with `https`. Compose does not create or
trust a development certificate and the worker does not permit plaintext
connections. Keep these values in the ignored `.env`, not in source control.

For an ingress using a private CA, set `ARC_WORKER_CONTROL_CA_FILE` to a PEM
bundle path inside the worker container and mount that public CA bundle
read-only. The worker adds its certificates to the bundled public trust roots;
normal certificate-chain and hostname validation remain enabled. The file must
contain at least one valid PEM certificate. The worker reports a configuration
error at startup if it cannot read or parse the bundle. Updating the bundle
requires restarting the worker.

For example, add this to a Compose override after creating the host-side CA
bundle:

```yaml
services:
  worker:
    environment:
      ARC_WORKER_CONTROL_CA_FILE: /etc/arc/trust/ingress-ca.pem
    volumes:
      - ./deploy/trust/ingress-ca.pem:/etc/arc/trust/ingress-ca.pem:ro
```

For the local Docker-secrets and TLS-ingress POC, generate a certificate/key
and worker credential files, then combine the administrator and worker secret
overlays:

```powershell
.\deploy\generate-local-tls.ps1
powershell -NoProfile -ExecutionPolicy Bypass -File .\deploy\new-worker-secrets.ps1
docker compose -f compose.yaml -f compose.admin-secrets.yaml -f compose.secrets.yaml --profile worker --profile local-tls up --build --wait
```

Copy the printed worker ID into `.env` as `ARC_WORKER_ID`; set
`ARC_WORKER_CREDENTIALS_FILE_SOURCE=./secrets/worker_credentials.json` and
`ARC_WORKER_CONTROL_TOKEN_FILE_SOURCE=./secrets/worker_control_token.txt`
there as well. Set `ARC_WORKER_NAME` and
`ARC_WORKER_CONTROL_ENDPOINT=wss://localhost:8443/api/v1/workers/control` in
`.env`; the worker UUID must be the same UUID used as the key in
`worker_credentials.json`. The script writes the same randomly generated token
to both files and restricts their Windows ACLs; it never prints the token.

The local Nginx ingress forwards WebSocket upgrades to the API and sets
`X-Forwarded-Proto=https`. Use a certificate/trust chain valid for the worker's
configured WSS hostname. For local private-CA testing, provide its CA bundle
with `ARC_WORKER_CONTROL_CA_FILE`; the generated local certificate is not
trusted by default and must not be reused as a production certificate.

For worker-token rotation, replace both the API credential-map secret and the
worker token secret with the same new 64-character token, then recreate both
services. The API closes an already established session within one second if
the active credential source changes; a recreated worker reloads its token
before reconnecting. There is no overlap period, and the previous token is
rejected. Docker Compose file-backed secrets are snapshots for running
containers, so file changes alone do not update a mounted secret.

After configuration, start the worker profile with:

```powershell
docker compose -f compose.yaml -f compose.admin-secrets.yaml -f compose.secrets.yaml --profile worker --profile local-tls up --build --wait
```

### Public ACME certificates

For production WSS and browser access, configure `ARC_PUBLIC_DOMAIN`,
`ARC_ACME_EMAIL`, `ARC_WORKER_CONTROL_ENDPOINT=wss://<domain>/api/v1/workers/control`,
and `ARC_ADMIN_COOKIE_SECURE=true` in `.env`. Point public DNS at this host and
allow inbound TCP ports 80 and 443. Obtain the initial certificate while port 80
is available:

```powershell
docker compose -f compose.yaml -f compose.acme.yaml --profile acme-bootstrap run --rm certbot-bootstrap
docker compose -f compose.yaml -f compose.admin-secrets.yaml -f compose.secrets.yaml -f compose.acme.yaml --profile worker --profile acme up --build --wait
```

The first command uses Certbot's standalone HTTP-01 challenge and stores the
certificate in the persistent `letsencrypt_data` volume. The second runs the
NGINX HTTPS ingress, serves ACME webroot challenges, proxies the UI/API and
worker WebSocket traffic, and starts a Certbot renewal loop. Successful renewals
signal NGINX to reload its certificate. Check `docker compose logs certbot-renew`
and `docker compose logs ingress-acme` for renewal and reload failures. The
bootstrap command must be repeated for a fresh deployment volume; certificate
issuance and renewal cannot be verified without a real public domain and
reachable ingress.

The worker connects to PostgreSQL for its registry heartbeat and durable
command-generation fence, and only advertises readiness while its authenticated
control session is connected. `ARC_WORKER_CAPACITY_UNITS` defaults to `2`.
ALSA capability is disabled by default; enabling `ARC_WORKER_ENABLE_ALSA`
requires exposing the host's audio device to the worker container. The GStreamer
adapter advertises only paths whose required plugin factories are installed.
For Docker, add the host sound device to the worker service override explicitly,
for example:

```yaml
services:
  worker:
    devices:
      - "/dev/snd:/dev/snd"
    group_add:
      - "audio"
```

Worker capacity is reported on each heartbeat. Linux workers use cgroup v1/v2
CPU accounting and memory limits when those controller files are visible;
otherwise they report host-wide CPU and memory utilization. Windows workers
report host-wide utilization. Set the following variables only when a static
operator override is needed; configured CPU and memory ratios take precedence
over measured values:
`ARC_WORKER_INGRESS_BITS_PER_SECOND`,
`ARC_WORKER_EGRESS_BITS_PER_SECOND`,
`ARC_WORKER_CPU_UTILIZATION_RATIO`, and
`ARC_WORKER_MEMORY_UTILIZATION_RATIO`. Bandwidth limits are absolute POC limits
and still require operator calibration. CPU and memory ratios must be from
`0.0` to `1.0`; a ratio at or above `0.90` rejects new placement. If the
operating system cannot provide a metric, that metric remains unknown and its
pressure guard is unbounded; the worker logs a startup warning when no value is
available.

### Experimental Windows worker acceptance package

A local-only Windows x86-64 worker candidate is prepared in the operator's
`Documents\ARC-Windows-Worker-Local` folder. Its `Install.cmd` copies the payload
to `%LOCALAPPDATA%\ARC-Worker-Experimental` without overwriting an existing
installation or starting the worker. It does not change PowerShell execution
policy, install a service, open the firewall, or modify the live deployment.
See [configuration and acceptance instructions](../scripts/windows-worker/README.txt).
The package contains no credentials or approved live endpoint; do not connect
its protocol-3 worker to the currently deployed protocol-2 controller.
The complete local archive is
`Documents\ARC-Windows-Worker-Experimental-20261203.zip`; extract it before
running `ARC-Windows-Worker-Local\Install.cmd`. Archive extraction preserves
the required empty private plugin directory and all 469 files match the
candidate. `package-manifest.json` records file hashes; the sibling `.sha256`
file records the archive hash. Packaging normalizes ZIP timestamps because
some upstream notice files predate ZIP's 1980 minimum; file contents are unchanged.

The selected official MSVC 1.26.11 runtime has eight plugins: coreelements,
app, audioconvert, audioresample, RTP, RTP-manager, UDP and WASAPI. It does not
bundle HLS/Icecast/SRT encoders or general decoder plugins. Advertised media
paths remain capability-gated. Exact release provenance, dynamic dependency
closure, source obligations and owner approval remain open; this is not a
production release and must not be redistributed.

On 2026-12-03, the current worker passed isolated native controller testing over
trusted WSS and PostgreSQL `verify-full` TLS, with a unique identity and fleet
fencing required. Actual loopback RTP payload measurements verified Take,
explicit replacement, stale Start rejection, WSS reconnect, Unroute and complete
claim release. Two-second settled samples contained only the expected PCM
identity (at least five packets, with zero other/mixed/invalid packets); after
Unroute both identities had zero new packets. Replacement used four configured
capacity units to provide staging headroom. The native WASAPI endpoint/PCM
tests and four ownership/cleanup tests also pass with the selected runtime.
Installer copy/hash, no-overwrite and missing-configuration checks pass in a
temporary installation; the operator's actual installation is unchanged.
The approved physical controller-driven RTP L24-to-Dante WASAPI test then
ran for 120.35 seconds on the audio interface `192.168.87.30`. The operator
confirmed continuous clean audio and Stop at the end; actual Take/Unroute
completed, the assignment was Stopped and durable claims were zero.
Final candidate validation checks all 28 native hashes and 467 installed
files, rejects overwrite and missing configuration, and removes the generated
registry cache. Host source fingerprints are included, but do not replace
exact corresponding-source/build or release approval. The acceptance worker
was stopped after quiescence; the operator's installation remains unchanged.
This is not live rollout acceptance.

### Windows worker development build

The UI remains browser-based and the API/PostgreSQL remain separate services;
the Windows native component is the media worker. This MSYS2 development build
is not the experimental MSVC installer above or an approved deployment package.
A Windows x86-64 development build was
verified in debug and release profiles with an isolated MSYS2 UCRT64 toolchain
(Rust 1.100.1, GCC 16.2.0, GStreamer 1.28.9). Its GStreamer Base, Good and
Bad packages were used only for development tests and are not an approved
runtime or license inventory.

From a local copy of the workspace, with the matching UCRT64 Rust, GCC,
pkg-config, GStreamer and GStreamer Base development libraries installed, a
PowerShell session can build the worker without changing system-wide settings:

```powershell
$root = 'C:\path\to\msys64\ucrt64'
$env:PATH = "$root\bin;$env:PATH"
$env:PKG_CONFIG_PATH = "$root\lib\pkgconfig"
cargo build --locked -p arc-worker --bin arc-worker --features gstreamer-runtime
cargo test --locked -p arc-gstreamer wasapi_output_endpoint_is_preserved_in_native_graphs
```

The second command also requires the Windows WASAPI, RTP, UDP and
`audioconvert` GStreamer plugins. These commands produce and test a developer
executable; they do not bundle its dependent DLLs or plugins. The factory test
does not open a sound device. Release packaging must select a license-reviewed
runtime and its complete DLL/notice closure rather than copying the broad
development plugin collection. The project's own license texts and final
distribution review also remain open.

GStreamer's official Windows MSVC build is another runtime candidate for
review. An isolated cross-built ARC worker initialized against a narrow
selection of its plugins, but its complete plugin and DLL closure, notices,
and distribution terms have not been approved; see the
[licensing inventory](licensing.md). Do not treat the upstream installer as
an ARC deployment package or assume that all bundled plugins meet the
media-stack policy. With the current source tree, Windows graph and L16/L24
PCM conversion tests also passed against the isolated MSVC plugin selection
without opening an audio device.

An isolated Windows x64 runtime experiment used only the GStreamer core,
WASAPI, RTP, RTP manager, UDP, audio converter, app and test-tone plugins.
With a private plugin path, registry, scanner and DLL search path, the
source-tree WASAPI graph and RTP PCM byte-conversion tests passed; the worker
also loaded and rejected an intentionally missing `DATABASE_URL`. An
unselected `shout2send` factory was not visible. The test-tone plugin and
inspection tools are test-only. This is a narrow RTP-to-WASAPI experiment,
not evidence that other worker media profiles work or that the static DLL
inventory captures dynamically loaded dependencies. It did not open a sound
device or connect to a controller. Plugin and registry isolation must also be
enforced by any eventual launcher, not merely assumed from these test settings.

The source-tree worker uses control protocol 3; the current live test server
uses protocol 2. They cannot be mixed. A coordinated API/worker rollout and
unique worker ID/token are required before connection. The Windows worker
also needs securely reachable PostgreSQL and trusted WSS, and Windows process
fencing for reserved-input preview is not implemented. Do not reuse the live
worker identity or open database access merely to test this build.

The source-tree output editor accepts a WASAPI endpoint ID, not a display
name. The GStreamer `gst-device-monitor-1.0 Audio/Sink` utility may list device
properties on the target machine; for a specific device use its full
`device.strid` from the `wasapi` provider rather than a default-role
identifier. RTP L16 and stereo 48 kHz
RTP L24 can be routed to WASAPI; L24 is converted to 16-bit PCM, then adapted
to the device's native sample format, including float-only endpoints. A Windows
physical-device test remains necessary. The worker advertises the L24-to-WASAPI
media path explicitly, so an older worker that only reports the separate L24
input and WASAPI output adapters is not eligible for this route.

The source tree also includes `arc-audio-check`, a standalone diagnostic that
uses the worker's media pipeline without connecting to the API or PostgreSQL.
It is not a worker, installer, ownership fence, or substitute for live-route
acceptance. Use only a test input and audio output, never a production route.
The experimental local package's `List-Devices.cmd` lists endpoint IDs, and
`Run-Audio-Check.cmd` reads `config.json` for a bounded check (or press Ctrl+C).
These launchers restrict GStreamer's plugin paths to the package. For example:

```json
{
  "source": {
    "kind": "rtp_l24",
    "bindAddress": "239.192.80.125",
    "port": 5004,
    "payloadType": 96,
    "multicastInterface": "Ethernet"
  },
  "destination": {
    "kind": "wasapi_l16",
    "device": "replace-with-device.strid"
  },
  "durationSeconds": 60
}
```

Replace the example network settings and device ID with the actual test
configuration. The diagnostic lists specific endpoints from the `wasapi`
provider used by ARC's sink. On Windows with multiple NICs, `multicastInterface`
may be set to the receive NIC's IPv4 address; keep `bindAddress` set to the
multicast group. Omit `multicastInterface` if it is not needed. A
successful start does not prove that packets are arriving or
audio is audible; a listener must verify playback. The operator approved a
local-only experimental diagnostic installer for the test PC, not a released
or production worker package. Its isolated Windows build listed specific
endpoints using the `wasapi` provider, including when `wasapi2` was also
present; this did not test playback. The local test package is not approved
for redistribution and does not close the runtime license-review gate.
After correcting float-only output negotiation, a bounded live RTP L24
check on the test PC negotiated stereo 48 kHz F32LE and wrote frames into
the Dante DVS WASAPI output. On 2026-12-03, the operator confirmed clean
audible playback through DVS Transmit 1-2 for approximately one minute, then
Stop. The diagnostic configuration had `durationSeconds: 60`, so that Stop
was expected. The tested executable SHA-256 was
`a39b12d24c1a3d361b9a299792fc9549379e87d1df31e661ea27790ab2ab18d1`.
The separate approved hour-long diagnostic subsequently ran for 3,600.15
seconds, ending at 18:25:36 -05:00. The operator confirmed clean continuous
audio with no noticed dropouts. No media error was reported and WASAPI reset
at shutdown; the harness failed to capture the native exit code, so its
automated exit-code assertion is not counted as passed. The diagnostic process
was confirmed gone before the controller-driven test described above.
Other physical-device and wider live transport acceptance remain open.

### Phase 4 acceptance preparation

The operator can prepare the following while the engineering and release
gates remain open:

- A Windows x64 test machine with a working audio output, speakers or headphones,
  and permission to run the reviewed worker package once it is available.
  Record the Windows version, audio-device model, and full WASAPI endpoint ID.
- A known-good stereo 48 kHz RTP L16 or L24 source reachable from that machine
  for WASAPI testing. L16 is still required for HLS and Icecast publishing, plus
  approved test destinations for the other selected transports: an RTP/UDP
  receiver, an SRT peer, a writable HLS directory and web server, and an
  Icecast server with a test mount. Identify unavailable endpoints as pending;
  never use a production mount or route for disruption tests without approval.
- A coordinated test window, permission to interrupt the test streams, and
  secure network connectivity for the matching API, worker and PostgreSQL.
  The operator should supply credentials through the approved secret mechanism,
  not in chat or test reports. A protocol-3 rollout must not mix old and new
  workers.
- A listener who can verify playback and report interruptions, plus time for
  a 60-minute baseline soak on the selected live paths. Record build/package
  identities, test configuration, start/end times, playback results, observed
  route state, errors and recovery behavior without recording secrets.

After an approved package and coordinated rollout are available, exercise
start, stop, replacement, reconnect and controlled endpoint outage/recovery,
including WASAPI playback, HLS playback and Icecast audio/metadata. Compare
the results with the intended routes and retain the evidence. A failed or
unavailable test remains an open acceptance item; this checklist does not
replace the isolated ownership-partition tests or release/license review.
Physical GPIO closures are not required for these Phase 4 audio tests.

`docker compose down` stops and removes the containers but preserves database
data. `docker compose down --volumes` also permanently removes the local
database volume.

## PostgreSQL clean migration and restore evidence

Run the isolated recovery acceptance script:

```powershell
.\deploy\validate-postgres-recovery.ps1
```

The script creates a fresh PostgreSQL database, starts the API image, waits for
readiness, restarts the API container, dumps the database, restores it into a
second database, and verifies a representative marker. It writes
`artifacts/arc-postgres-recovery.dump` and removes all temporary containers and
network resources afterward.

Generate the locked Rust package inventory for release review:

```powershell
.\deploy\generate-rust-dependency-inventory.ps1
```

This produces JSON and tab-separated package inventories. It does not replace
the required runtime OS/GStreamer license and package closure.

## Scope and limitations

- The default profile runs the API, UI, and PostgreSQL. The opt-in worker
  profile provides a runnable command client and GStreamer adapter. After
  planning an assignment, generation-checked Start and Stop endpoints dispatch
  commands to the worker. The UI can reserve capacity for a validated
  single-route assignment and Start, Stop, or cancel it before it starts. Stop
  retains capacity until worker acknowledgement. Start enables the route's
  source and destination; acknowledged Stop disables each resource only when
  no other active assignment uses it. Multi-route editing and automatic
  recovery reconciliation remain unimplemented.
- The API can create and list disabled source/destination profile drafts and
  validate drafts, and plan compatibility for the supported Phase 1 media
  paths. The UI can configure/validate drafts, check compatibility, and manage
  a single assignment. Resource enabled state follows active assignments;
  operators cannot toggle it independently. Multi-route crosspoints are not
  implemented.
- Compose builds for the host's Docker platform. The Dockerfiles use
  multi-platform base images and avoid platform-specific media packages, but
  Linux AMD64/ARM64 release builds and Windows x86-64 builds have not yet been
  validated.
- This is a local development stack, not a production deployment. The API now
  requires first-run administrator bootstrap/recovery secrets and protects
  operator routes with CSRF-checked sessions. Worker credentials can be read
  from Docker Compose secret files and are revalidated on active sessions.
  Compose file-backed secrets are not encrypted at rest; production still
  requires host access controls, protected backups, a managed secret store, and
  controlled rotation.
- The worker profile uses the local self-signed TLS ingress only for testing.
  Production requires a public domain, ACME certificate issuance/renewal,
  trusted ingress configuration, worker networking/device access, and proof
  that API access is restricted to that ingress.
- The worker runtime installs GStreamer core, the Base support library and
  ALSA plugin, plus the MPL-2.0 SRT runtime library. It copies only the
  required app, audioconvert, UDP, RTP, RTP-manager and SRT plugin modules from
  non-shipped Debian extraction stages; none of the full Base/Good/Bad plugin
  bundles are installed in the runtime image. AMD64 and emulated ARM64 checks
  confirm required factories load and unused DV/CACA packages are absent.
  Full package/license and notice review remains a release gate.
- Keep `.env` local; it is ignored by Git. The example password is a
  placeholder, not a credential.
## 2026-12-02 Phase 3 completion candidate

The test server deployed `arc-phase3-completion-{api,ui,worker}:20261202`
after isolated verification. API and UI liveness/readiness, worker startup,
worker registered identity, database readiness, and preview/assignment counts
were checked. Live UDP sender, GPIO timing, native output and 60-minute soak
validation remain operator-owned and are not claimed by this rollout.

## Experimental automation TCP route listener

This feature is enabled only on the approved test server described above.
Elsewhere it is separate from HTTP and Zephyr RTP and is disabled when
`ARC_AUTOMATION_CONFIG_FILE` is absent. A configured
listener requires worker-control credentials and the existing route processor;
the API refuses to start it without them. An invalid configuration or failed
bind fails startup rather than silently disabling automation. Migration 0019
adds key metadata and command audits; use the normal migration runner and
coordinated source-compatible controller/worker deployment.

The operator explicitly approved plaintext only on an isolated private network
with exact sender-IP allowlists. It exposes API keys to network observers and
does not protect against replay. Do not bind a public/wildcard interface or
publish it to the Internet. Native TLS is not implemented in this slice.
The administrator HTTP API still requires the existing deployed TLS/session/
CSRF protections. No firewall rule or live port is changed automatically.

Set `ARC_AUTOMATION_CONFIG_FILE` to an operator-controlled JSON file. All fields
are required; this loopback-only example does not authorize network exposure:

```json
{
  "bindAddress": "127.0.0.1:9995",
  "allowPlaintextPrivateNetwork": true,
  "allowedSourceIps": ["127.0.0.1"],
  "maxMessageBytes": 4096,
  "readTimeoutMs": 5000,
  "maxConnections": 16,
  "commandsPerMinute": 60
}
```

Choose the specific private-interface address and exact automation sender IPs
for an approved deployment. Bind/sender addresses must be RFC1918 IPv4,
IPv6 unique-local, or loopback; IPv4-mapped IPv6 peers are canonicalized.
CIDR ranges, public/wildcard binds, duplicate/empty allowlists and port zero are
rejected. Bounds are 1-65,536 message bytes, 1-60,000 ms total receive deadline,
1-256 concurrent connections, 1-6,000 commands/minute and 1-256 allowed IPs.
The per-peer connection budget is process-local; the per-key command budget
is durable/shared across API processes, including rejected authenticated
commands. Fixed one-minute windows are not a rolling-window guarantee.
Authorization/admission database statements have a 10-second statement
timeout and 5-second lock timeout. Changing listener configuration requires
restart; key revocation does not.

### Provision a route key and endpoint numbers

Use the existing administrator session and `X-Arc-CSRF-Token`; never send the
administrator cookie or CSRF token to the TCP listener. The new management
paths are documented in [OpenAPI](../openapi/openapi.yaml):

1. `GET /api/v1/automation/endpoints` returns endpoint IDs, names, types and
   currently assigned numbers. Collections return at most 100 records; use
   `?offset=100`, `?offset=200`, etc. for subsequent pages.
2. Source/destination numbers are automatically allocated. Migration 0020
   numbers existing unassigned resources once in current Configuration order,
   preserving any existing numbers; new resources receive the next unused
   number in their separate source/destination namespace. They are stable IDs,
   not current row positions, and do not change when resources are reordered or
   deleted. Existing canonical duplicates stop the migration for administrator
   resolution rather than being silently remapped.

   Configuration shows names such as `ARC Test ALSA 440 (001)`. Expand a
   resource and use **Routing number / Save routing number** to edit the number
   without stopping media. Display padding does not change lookup: `1` and
   `001` mean the same number. Numbers longer than three digits are not truncated.
   The administrator can also edit a source/destination number with
   `PUT /api/v1/automation/sources/{id}/number` or
   `PUT /api/v1/automation/destinations/{id}/number`:

   ```json
   {"expectedAutomationNumber": null, "automationNumber": "001"}
   ```

   Use the exact previous number returned by the endpoint collection as the
   guard, or null if unassigned. Null for the new number clears it. ASCII-digit
   strings up to 100 bytes are accepted; leading zeros normalize (`001` becomes
   `1`). Duplicate numbers within the same resource type and stale guards
   return 409. This changes lookup metadata only, not media revisions/routes.
3. `POST /api/v1/automation/keys` takes `name` (1-100 characters), `description`
   (up to 1,000 characters), `allowedIps` (1-256 unique exact private sender IPs)
   and a required future `expiresAt` ISO-8601 timestamp, plus optional `scopes`
   (`routes.write` and/or `gpo.write`; default `["routes.write"]`). The server
   assigns the administrator owner. The 201 response
   contains metadata and a one-time `key`; save it directly into the sender's
   protected configuration, not logs, URLs, source control or chat.
4. `GET /api/v1/automation/keys` lists metadata only, never secrets or hashes.
   The verifier is SHA-256 over a server-generated 256-bit random credential.
   Management secret/metadata responses use `Cache-Control: no-store`.
5. `POST /api/v1/automation/keys/{key_id}/revoke` returns 204 and is safe to
   repeat. It prevents subsequent admissions, not already-accepted operations.
   To rotate, issue another key, update the sender, verify acceptance and
   revoke the old key. Linked rotation metadata and management UI remain open.
   If a creation response is lost, the secret is not recoverable: locate and
   revoke its metadata record and issue another key.

Both listener and key IP allowlists must match the connection's actual peer.
Do not put the listener behind a TCP proxy/NAT that changes source identity
unless its security effects are explicitly reviewed; forwarded HTTP headers
do not establish automation sender identity.

### Send and observe a command

Send exactly one UTF-8 plain-text command per TCP connection and then close
the sender's connection:

```text
API:<key> SRC:001:DST:017
API:<key> SRC:'ESPN Sports':DST:'Station 1'
API:<key> SRC::DST:'To Linux-S4'
API:<key> SRC::DST:008
```

Do not include the surrounding log quotes, a newline, NUL or a second command.
There is no TCP response/acknowledgement protocol. ARC buffers split reads
until EOF; a deadline or size violation never executes a partial frame.
Successful socket send/close does not prove ARC authenticated the message,
admitted a route or finished switching audio. Reconnecting/resending is a new
command; the protocol carries no client idempotency key.

Unquoted digits select normalized automation numbers; other selectors match
complete case-insensitive friendly names. Names with spaces are single-quoted;
quoted digits select a numeric friendly name. Ambiguous pre-existing names/
numbers are rejected, not chosen arbitrarily. Embedded-quote escaping is not
implemented. An authorized route command explicitly replaces the current source
without another confirmation; compatibility, capacity and output ownership
checks remain in force.

An exactly empty unquoted source requests Unroute of that destination's
current source. The destination must be nonempty; `SRC:'':DST:008` and
whitespace-only sources are invalid. Both names and numbers work for the
destination. This executes the same durable Stop and acknowledgement flow as
UI/API Unroute, retaining ownership until confirmed. A never-routed destination
returns `route_not_found`; an unconfirmed Stop is not reported as success.

`GET /api/v1/automation/commands` lists admission/rejection audits (100/page,
`offset` pagination) without raw commands or keys. An accepted record's
`routeOperationId` links to `GET /api/v1/operations/routes/{operation_id}`;
require completed operation results with `state: succeeded` for actual
switching success. Admission and its audit commit atomically; failed audit
storage rolls back admission. Media side effects remain asynchronous and
retain the existing generation fencing and replacement compensation.
Connection denials for IP/rate/concurrency limits before framing are structured
logs rather than unbounded database audit writes. Framed malformed/failed
authorization/unsupported commands receive durable rejection records when
the database is available. A database failure is logged as unavailable or
unconfirmed, never as successful execution.

The isolated acceptance test exercises real TCP-to-RTP numeric Take and
quoted-name replacement with exclusive PCM identities, key/admin/CSRF gates,
IP/scope/expiry/rate/revocation rejection, identity ambiguity, atomic audit
rollback and confirmed Unroute/silence. This is not live sender, native TLS,
physical GPO or production rollout acceptance.

### GPO outputs

Create GPO outputs on the Configuration **GPO** page or with
`POST /api/v1/gpo-outputs`. Each output shows its number as `Name (001)`.
Choose TCP or UDP, the receiver's address and port, the high and low
messages, an optional pulse message, the line ending and the pulse duration.
Use the page's High, Low and Pulse buttons for a manual test; each delivery
appears in the event monitor with `dispatched` or `failed` and its code.

Automation senders use a key with the `gpo.write` scope:

```text
API:<key> GPO:001 STATE:H
API:<key> GPO:'Go To Break' STATE:P
```

`STATE:L` sends the low message. A routes-only key returns
`automation_scope_denied` (command audit only). After authorization, an
unknown output (`automation_resource_not_found`) or a disabled output
(`gpo_disabled`) is also recorded as a rejected signal event. To
check delivery without a device, run a listener on a reachable host, point a
TCP output at it and press High:

```bash
nc -lk 5000
```

For UDP use `nc -luk 5000`. TCP receives one connection per message, closed
after the message. A failed or timed-out delivery leaves the state `unknown`.
