# Media Pipeline Design

**Status:** Approved architecture baseline

## Abstraction boundary

Application/domain code expresses a pipeline plan using ARC-owned media
contracts. Only infrastructure adapters depend on GStreamer. Required ports:

```text
SourceAdapter       -> source capabilities, validation, receive/decoded stream
DestinationAdapter  -> output capabilities, validation, transmit
MediaPipeline       -> prepare/start/stop/reconfigure/health/metrics
SignalExtractor     -> parse transport/media-carried signals
SignalGenerator     -> emit normalized signals to supported outputs
```

Represent media as typed stream descriptors (codec, sample rate, channel
layout, clock/timestamp domain, transport, payload/container and signal
capabilities), not GStreamer element references. A planner selects
pass-through when compatible, otherwise a supported decode/normalize/encode
path. Enforce destination codec policy (`prefer-pass-through`, `force-encode`,
`pass-through-only`) and explain incompatibility before apply.

## Pipeline topology

```mermaid
flowchart LR
    SRC["Selected source adapter<br/>RTP / Zephyr / later ALSA, SRT, UDP, HLS"]
    RX["Receive + RTP/transport validation"]
    DEMUX["Demux / signal extraction"]
    DEC["Decode or compatible pass-through"]
    NORM["Optional normalize / channel / sample-rate / delay"]
    FAN["Bounded fan-out"]
    D1["Destination pipeline A<br/>encode / mux / transmit"]
    D2["Destination pipeline B<br/>encode / mux / transmit"]
    SIG["Normalized signal engine<br/>mapping / timing / audit"]

    SRC --> RX --> DEMUX --> DEC --> NORM --> FAN
    FAN --> D1
    FAN --> D2
    DEMUX --> SIG
```

Each destination branch has bounded queues, independent health, and explicit
backpressure/drop policy. Slow or failed outputs cannot stall source processing
or sibling branches. Use operation-scoped pipeline IDs and assignment
generations; stale workers must not activate older graphs. Metrics include
packet loss/reorder/jitter where applicable, decode/encode errors, queue level,
buffer delay, bitrate, and effective stream format.

## Lifecycle and failure policy

`planned -> preparing -> running -> degraded|failed -> stopping -> stopped`
is observed runtime state; desired enabled/route state remains durable. Validate
and reserve resources before committing the desired change. Isolate restart to
one pipeline. Recover from the next valid framing/timestamp boundary, count
concealment/discard/silence, and never repeat the last frame indefinitely.
Keep failures and resource-admission reasons visible in the operation and
health APIs.

Route replacement, multi-route best-effort batches, and rollback are
application operations over independent runtime actions, not a fictional
GStreamer-wide database transaction. For replacement, persist the previous
assignment snapshot, prepare the replacement while the previous assignment is
still running, then stop the previous route and start the replacement. This is
a hard cut, not a crossfade. A preparation failure leaves the old route active;
a failed replacement Start triggers durable compensation that plans and starts
the previous pinned route. Report per-destination progress and clearly surface
when automatic recovery exhausts its retry budget.

## POC profiles and sequence

Phase 1 source choices are SRT MPEG-TS, RTP L16, RTP L24, and ALSA (48 kHz
stereo L16). Outputs remain RTP L16/L24 and SRT MPEG-TS. Preserve V6's other
technical requirements, including PostgreSQL persistence, local worker
assignment, health/events, and restart recovery. Exact plugin packages and
platform license choices remain open and must not be selected implicitly.

The original RTP MPEG-TS (MP2T, payload type 33) -> SRT MPEG-TS pass-through
path remains supported for existing source records, but is no longer offered
for new sources. ALSA -> RTP L16 uses 48 kHz stereo PCM with the RTP endpoint's
dynamic payload type configured locally. The user approved LGPL GStreamer
components and the MPL-2.0 SRT library for Phase 1, excluding GPL/AGPL
components; the exact plugin and OS package closure still needs inventory.

The Phase 1 planner supports ALSA L16 -> RTP L16, RTP L16 -> RTP L16, RTP L24
-> RTP L24, SRT MPEG-TS -> SRT MPEG-TS, and the retained RTP MP2T -> SRT MPEG-TS
path. RTP L16/L24 endpoints configure their dynamic payload types
independently. No L16/L24 conversion or cross-format SRT path is implied.

The worker's `arc-gstreamer` adapter now builds those five paths from the
typed, revision-pinned source and destination profiles; it does not accept
arbitrary GStreamer launch strings. It verifies the planned requirements
against the stored profiles, checks assignment generations during lifecycle
operations, and reports GStreamer state and bus errors through `MediaPipeline`.
Worker readiness advertises only adapter factories present in the runtime image.
ALSA is opt-in because it also requires host audio-device access.

For the in-progress Phase 4 native outputs, RTP L16 is converted from RTP's
S16BE to S16LE before an ALSA or WASAPI sink, in both standalone and shared
graphs. RTP-to-ALSA requires Linux and the ALSA backend; RTP-to-WASAPI requires
Windows and the WASAPI backend. ALSA-to-ALSA is also supported on Linux.
Native adapter advertisement requires the corresponding GStreamer device
factory and `audioconvert`; it does not establish that a device is accessible.
Native sinks start without waiting for the first input buffer; a successful
start without media does not establish that playback is working.
ALSA-to-WASAPI and ALSA-to-UDP MPEG-TS are not implemented and are rejected by
the planner. No WASAPI input routing path is implemented. Isolated PCM-byte
tests and ALSA's software `null` sink are not hardware or Windows acceptance.

The automated media-plane loopback test sends RTP MP2T (payload type 33) into
the adapter, passes its seven MPEG-TS packets to a local SRT listener, and
verifies that the original bytes arrive unchanged. SRT output sinks disable
asynchronous preroll while retaining clock synchronization so a live pipeline
can start before its first input packet. This validates the adapter path only;
API/UI-to-worker orchestration and deployed-network acceptance remain open.

### Phase 4 UDP/SRT pass-through milestone

The source-tree worker supports raw UDP MPEG-TS -> UDP MPEG-TS, UDP MPEG-TS ->
SRT MPEG-TS and SRT MPEG-TS -> UDP MPEG-TS as encoded-byte pass-through paths.
Do not demultiplex the shared source or remultiplex an already-multiplexed
stream: that can discard tracks, rewrite timing/tables, or fail negotiation.
Each shared destination retains the existing bounded, leaky branch queue.
UDP source and destination capabilities require `udpsrc` and `udpsink`
independently; neither path requires an encoder or `mpegtsmux`.

UDP MPEG-TS preview demultiplexes and decodes on the preview branch only,
like the existing RTP MP2T and SRT previews. Unsupported preview codecs remain
explicit errors; closing preview does not stop a route. A fully stopped shared
branch can be stopped idempotently and replaced by a newer generation after
the last source group has been pruned.

On 2026-12-02 isolated tests verified seven-packet, multi-PID byte preservation
through all three paths in both single and shared graphs, same-endpoint
next-generation restart, UDP socket release, UDP/SRT fan-out and sibling
survival. SRT fixtures use listener sources and caller destinations; this is
not acceptance of every mode or network condition. Separate generated AAC
tests verify nonzero PCM for an already-streaming UDP source and an idle
reserved preview while the route continues during and after preview.

Run the focused tests with
`cargo test --locked --package arc-gstreamer --lib phase4_ -- --test-threads=1`
in a plugin-equipped environment. The full media suite passes 85 tests with
one one-hour soak ignored. Three tests (transport bytes, fan-out and
capabilities) also pass when the newly compiled test executable is run in an
isolated container using the unchanged `arc-validation-inputs-worker:20261202a`
runtime image. That checks runtime library/plugin compatibility, not the
deployed worker executable. No live host was restarted or reconfigured for
this milestone. Native platform adapters, WAN behavior, live endpoints and
release/soak acceptance remain separate work.

### Phase 6 any-to-any conversions

Paths are named `<source kind>_to_<destination kind>`. Previous paths keep
their graphs; other pairs are built from the source family and a conversion:

- PCM -> PCM and MPEG-TS -> MPEG-TS reuse the existing branch descriptions.
- MPEG-TS -> PCM: `tsdemux`, then `aacparse ! avdec_aac` or
  `mpegaudioparse ! mpg123audiodec`, then audioconvert/audioresample to
  48 kHz stereo. An optional audio PID selects the demuxer pad; otherwise the
  first audio stream is linked. Decoding happens in each destination branch.
- PCM -> MPEG-TS: `voaacenc ! aacparse` or `lamemp3enc ! mpegaudioparse` at
  the output's bitrate, into `mpegtsmux`, then the UDP or SRT sink.

A worker advertises a composed path only if it has both adapters and the
conversion elements. HLS and Icecast outputs are removed; the HLS output
material below is historical.

### Phase 4 HLS and HTTP input milestone

The source-tree HLS output now uses `voaacenc ! aacparse` and the explicit
`hlssink2` audio pad in both single and shared graphs. A common destination
description keeps segment/playlist behavior identical. This replaces the
unavailable-in-production `avenc_aac` assumption; it does not add an encoder
to the shipped decoder-only FFmpeg build. Placement requires `aac-lc-encode`
and the complete HLS sink factory set, not unrelated MP3/Opus encoders.
HTTP inputs advertise MP3/Opus decode support only when their decoder
factories exist; shared HLS and Icecast-profile PCM sources can now feed RTP.

`location` is a worker-local segment filename pattern ending in `.ts` with
exactly one `%05d` or `%d` placeholder in the filename, for example
`/var/lib/arc/hls/channel1/segment%05d.ts`. The parent directory must already
exist and be writable. Existing non-numbered values must be edited before
validation/routing. Both graph modes write the playlist at `location + .m3u8`,
preserving the earlier shared-graph naming contract; encode literal `%` as
`%25` when constructing its HTTP URL. Serve the directory separately with
an HTTP server. ARC does not create an HLS hosting endpoint, storage mount,
or directory, and each output needs a distinct segment/playlist namespace.
Target segment duration is two seconds, playlist length is three completed
segments, and retention is five completed fragments plus a possible open file.
Stop currently tears down the graph rather than finalizing a VOD playlist.

HLS output accepts asynchronous Start while `hlssink2`/`splitmuxsink` waits
for real input to complete preroll. It remains Preparing internally and
Starting in the API indefinitely until audio arrives, an actual failure
occurs, or Stop is requested. Other adapters retain their existing bounded
state transitions. There is no synthetic silence or forced state completion.
Protocol 3 carries explicit pending acknowledgement and session/generation-
fenced startup observations; API and worker must be upgraded together.
See [worker control protocol](worker-control-protocol.md#asynchronous-hls-startup).

Isolated tests execute generated media, not just launch-string parsing:
RTP -> HLS -> local HTTP -> nonzero stereo RTP L16 in single/shared modes,
and shared HTTP/Icecast-profile AAC ADTS, MP3 and Ogg/Opus inputs -> nonzero
RTP L16. The HLS test checks transport packet boundaries, exactly three
playlist entries, creation beyond segment six, deletion of the first segment
and the retained-file bound. The HTTP fixture supports byte ranges; it does
not implement a real Icecast server, authentication or live ICY metadata.
Additional single/shared tests keep idle Start pending beyond the old
five-second limit, measure Start/Stop below one second, check repeated Stop
and socket release, restart the next generation, then supply delayed audio.
A three-second source gap produces no synthetic segments; resuming the same
RTP clock/SSRC produces playable HLS again, and stopping HLS leaves an RTP
sibling streaming. An isolated PostgreSQL/API/real-worker test covers duplicate
Start, pending Stop, idle-session reconnect, delayed readiness, stale session/pipeline/generation
observations and late readiness after Stop. An unwritable HLS namespace fails
explicitly while a healthy sibling still publishes decodable nonzero audio.
This does not establish WAN, long-loss, web-server restart or soak acceptance.
Run with `cargo test --locked --package arc-gstreamer --lib streaming_tests -- --test-threads=1`.

The preceding streaming milestone passed 40 domain and 87 media tests, with
one one-hour soak ignored; 96 UI tests and the production UI build passed.
This remains source-only:
production HLS/HTTP/encoder packaging and license closure are not complete.
Lifecycle regressions additionally pass 88 media, 54 worker, 30 API, five
shared, five infrastructure and four simulator tests, plus the isolated
database lifecycle and existing route-batch regressions. The locked workspace
test-target check passes. The intentionally unwritable HLS namespace emits
upstream GStreamer error diagnostics during fault injection; the test verifies
Failed persistence and decodable nonzero audio from its healthy sibling.
### Source-tree Icecast publishing milestone

Single/shared RTP L16 outputs now use one common publishing description:
`audioconvert ! lamemp3enc ! mpegaudioparse ! shout2send` for MP3, or
`audioconvert ! opusenc ! oggmux ! shout2send` for Ogg/Opus. Streams are not
advertised publicly. Placement requests only `mp3-encode` or `opus-encode`;
worker capability checks require the encoder plus its parser/container, and
the Icecast adapter requires Shout and audio conversion. Compressed egress
bandwidth is unknown rather than incorrectly estimated as uncompressed PCM.

An idle output stays Starting until the Shout sink has successfully sent its
first buffer, not merely reached Playing. The existing unreleased protocol-3
startup stream now persists Icecast readiness/authentication failures using
the same durable session, identity, generation and desired-state fences as HLS.
The tracker continues after startup, reporting state changes with the same
fences. Recognized transient Shout connection failures return to Starting and
retry after five seconds; recognized Shout login failures and unrecognized errors
are terminal. A 401 during the initial Shout protocol probe may instead be
reported as a retryable socket error, so authentication handling is incomplete.
Stop cancels pending attempts and prevents an in-flight attempt from reviving a
stopped generation. During recovery, Running still requires a successful send.
Retries are scheduled only while the control session is connected and restart
their delay after reconnect; failure reasons are logged rather than stored in
the assignment. Deployed and WAN outage acceptance remains open.

An isolated API/worker/PostgreSQL test kept the server unavailable for twelve
seconds, recovered after restart, stopped during a subsequent retry delay, and
observed terminal failure when the real server rejected credentials after an
outage. Separate MP3 and Ogg/Opus tests decode nonzero audio after recovery and
verify shared-sibling continuity. These are not deployed acceptance tests.

Unix-only ignored integration tests launch their own loopback Icecast 2.4.4
processes, with no published ports or dependency on an operator server. They
execute MP3 and Ogg/Opus round trips through actual Icecast and ARC HTTP inputs
to nonzero stereo RTP PCM in single/shared modes. They check MIME types, idle
readiness beyond five seconds, special-character passwords, repeated Stop,
mount removal, next-generation same-mount restart and RTP sibling survival.
A bad-password test checks explicit failure and sibling isolation. The
database/API/real-worker recovery regression verifies a real Icecast login
failure after an outage. A synthetic 401 on Shout's discovery request exposes
the socket-error ambiguity rather than proving terminal authentication handling.

Run the external-server tests in a disposable environment with `icecast2`
and the selected plugins installed:
`cargo test --locked -p arc-gstreamer icecast_ -- --ignored --test-threads=1`.
Ordinary test runs leave these server-dependent tests ignored.

User decision 2026-12-02: complete MP3/Ogg-Opus now and defer AAC publishing.
AAC destinations are rejected explicitly during validation/planning, and the
UI defaults to MP3 while explaining the unavailable AAC option. AAC HTTP
inputs and HLS encoding are unchanged. `shout2send` cannot accept AAC; the
evaluated [`gst-plugin-icecast` 0.15.4 client](https://docs.rs/crate/gst-plugin-icecast/0.15.4/source/src/icecastsink/client.rs)
uses URL-encoded credentials without
decoding them for Basic authentication. No patched/new publisher was selected
or shipped. Revisit AAC with a compatible, reviewed publisher rather than
restricting valid credentials or silently retrying authentication failures.
Production plugin/dependency packaging, release license closure and live,
WAN, metadata, server-outage and soak acceptance remain open.

Editing a disabled source or destination creates a new draft revision and
preserves prior revisions. The updated resource remains disabled until its
current draft is validated; enabled resources cannot be edited.

Starting an assignment atomically enables its pinned source and destination
before dispatch. Resources remain enabled while a pipeline is starting, running,
or stopping. After worker Stop acknowledgement, each resource is disabled only
when no other active assignment references it; unstarted plans do not enable
resources. A known pre-dispatch Start failure resets the assignment and disables
unused resources, while uncertain worker outcomes keep the resources enabled
until reconciliation or acknowledged Stop.

Zephyr remains the V6 Phase 2 adapter: same-socket RTP demux, AAC-LC/ADTS
decode, GPIO extraction, and synthetic simulation. Zephyr POC profile: 48 kHz
stereo AAC-LC/ADTS; audio/GPIO SSRC and PT configured per channel; exact sender
IP/UDP source-port; up to five channels; selected interface/bind address;
bounded RTP reorder and ADTS reassembly; editable 500 ms decoder delay. See
[the adapter design](zc-adapter-design.md).

## Capacity and portability

The internal Phase 1 estimator first validates and selects one of the five
supported one-source, one-destination paths. It produces the corresponding
source and destination adapter requirements and a provisional cost of two
normalized units: one for the source side and one for the destination side.
ALSA additionally requires Linux and the `alsa` audio backend. No decode,
conversion, fan-out, signal extraction, delay, or preview work is modeled by
these paths. Adding those features requires extending the estimator.

Route placement keeps assignments for an already-planned or active source
revision on its existing worker. Worker pipeline specifications carry an
optional source identity (source ID and revision). When present, GStreamer
creates one source graph per identity and connects destination branches through
a tee. Each branch has a bounded 100-buffer queue that drops its oldest buffers
when the destination falls behind, and branches can start or stop independently
without stopping active siblings. Capacity reservations are still charged per
route. Capacity admission now counts the source-ingestion unit once per
`(worker, source_id, source_revision)` and retains one destination-branch unit
per route. Stored reservations keep their full per-route requirements, while
placement and assignment rechecks apply the shared-source credit consistently.
An isolated PostgreSQL test covers concurrent placement, additional branch
capacity, and rejection when the pinned worker is full. Injected branch-failure
acceptance remains open.

The estimate records 1,536,000 bits/s of outbound audio payload for ALSA
48 kHz stereo L16 to RTP; it excludes protocol overhead. Other ingress and
egress payload rates are unknown because the current profiles do not specify
the necessary stream properties. Unknown is represented as `None`, not zero;
actual network use, including a network-backed ALSA device, may be higher.

These are deterministic POC placeholders, not measured capacity limits or
proof that a worker or network can safely carry a stream. Their provisional
units feed worker placement and reservation, but network bandwidth, memory,
transport overhead, and variable stream costs are not fully measured yet.
The POC now admits ingress/egress limits and OS-derived CPU/memory pressure
reported by each worker, with optional static overrides; normalized capacity
units remain provisional.
Calibrate resource costs and add the missing dimensions before relying on
estimates for real media admission. Advertise actual
GStreamer elements/codecs, audio backends, platform, architecture, and hardware
acceleration per worker. Linux x86-64/ARM64 Docker and Windows x86-64 are
targets subject to explicit plugin/codec availability and license validation.

The route planning API and compatibility view expose the provisional units and
payload rates alongside the existing media path. Planning does not check or
reserve worker capacity. The UI explicitly reports when an older API does not
provide an estimate and hides results that no longer match the selected
profiles.

Separately, an internal pipeline planning transaction uses the same estimator
to reserve capacity and create a planned assignment together. It is not called
by the compatibility API and does not persist a route or start media.
