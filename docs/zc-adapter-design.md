# Zephyr Connect RTP Adapter Design

**Status:** Approved architecture baseline; protocol profile values follow Master Prompt V6
and must not be generalized to unverified provider variants.

## Validation-fix deployment (experimental)

The test deployment uses `arc-validation-inputs-{api,ui}:20261202` and
`arc-validation-inputs-worker:20261202a`.
Existing catalog profiles are not silently changed. For Master Station, set
the RTP L24 **Multicast interface** to `enp7s0`: live packets arrived on that
NIC, while automatic selection produced no decoded audio. A bounded 65-second
probe of the corrected preview path decoded 12,477,120 bytes of nonzero PCM.

The Detroit TCP sender interleaves raw AAC-LC ADTS frames with complete RTP
control records on the same connection. Enable **Accept interleaved Zephyr
control records (audio only)** only for that confirmed sender, choosing PT 99
and control SSRC `113566752` (`0x06c4e420`). The parser accepts only fixed RTP
headers matching that identity and the observed 13-byte GPIO payload tagged
`0x19` or 15-byte ancillary payload tagged `0x1b`. Unknown tags, identities and
framing still fail explicitly. The ancillary records are never GPIO events;
neither kind enables TCP GPIO monitoring or actuation. Omitted
`interleavedGpio` preserves strict AAC-only behavior. A 65-second probe of this
mode decoded 11,456,512 bytes of nonzero PCM without a framing failure.
These probes used the application media implementation and packaged runtime,
not an authenticated browser-to-speaker acceptance test.

The operator approved an explicit alternate GPIO RTP payload type on 2026-12-02.
The reference default remains 25; select 99 only for a confirmed alternate
sender. Discovery and runtime reception use that selection and require distinct
audio and GPIO SSRCs, a common sender socket, and the existing 13-byte GPIO
profile. The observed 15-byte ancillary messages are not interpreted as GPIO.
Confirmation is still required; no sender variant is silently enabled.
A 20-second live UDP probe decoded 3,747,840 bytes of nonzero PCM and reported
a healthy logical GPIO baseline with no rejected-control warnings. Recognized
15-byte ancillary records on the confirmed alternate PT 99 identity do not
alter GPIO state, packet-field diagnostics or heartbeat. No sender pin changes
were observed: software outputs correctly remained unknown at baseline, so
this does not validate transition actions, debounce or timing.

The test-host feed was observed carrying audio and 13-byte GPIO-shaped messages
on PT 99 with different SSRCs. This establishes the envelope mismatch behind
discovery failure, not GPIO transition/timing acceptance or provider-field
semantics. The later dual-interface observation above supersedes the earlier
single-interface observation that saw no Master Station packets.

Preview now sends explicit WebSocket close codes and worker failure reasons,
and reports a 15-second decoded-audio timeout. The earlier TCP framing failure
was reproduced at an interleaved control record; the opt-in handling above
addresses that observed envelope rather than resynchronizing over arbitrary
bytes or weakening the default parser.

### Software-only GPIO validation

1. Stop previews/routes using the input before editing it. Discover with the
   matching GPIO payload type and confirm the identities.
2. Expand the input and map **Input pin 1 software output** to **Software output
   1**. Leave other pins disabled and start with debounce 0 ms. Save; configuration
   checks run automatically. Saving alone does not start reception.
3. Start a preview or route for that input and leave it running. Expand its input
   row to view **Zephyr GPIO monitor**. Wait for healthy GPIO and a valid pin
   baseline. A baseline does not create a software action; an output may remain
   unknown until a subsequent transition.
4. Toggle pin 1 at the sender, then release it. Compare input state, software
   output state and recent action history. Repeated unchanged heartbeat packets
   must not create actions. Repeat for other pins/mappings as needed.
5. To test debounce, stop reception, edit/save a nonzero interval, and restart.
   Hold each state longer than that interval. Shorter changes should not
   execute. A stale input becomes unknown; it must not fabricate an OFF action.

These are logical mapping tests, not physical GPIO or audio-alignment tests.
The provisional receive-clock scheduler is not a decoded-playout clock. Do not
treat successful toggles as timing acceptance or describe Phase 3 as fully
complete.

The undeployed source tree separates input debounce from output scheduling:
zero-debounce transitions can wait for a future target, and multiple eligible
edges remain ordered instead of replacing one another. The schedule is limited
to 256 actions. An overflow or scheduling error disables GPIO until source
restart, marks software outputs unknown and leaves audio running. Audio
discontinuities invalidate pending synchronized actions. The existing
arrival-time fallback when a synchronized clock is unavailable is not a
decoded-playout guarantee; clock-loss handling and measured alignment remain
open. These source changes have not been tested on the live deployment.

### Preparing a live timing marker

The operator can use an Axia GPIO node or Broadcast Tools ACS8X2 on the
automation/Zephyr side; neither needs to connect physically to the ARC server.
Configure one automation event to begin a clearly identifiable 1 kHz tone and
close one Zephyr GPIO input, hold both for one second, then end the tone and
open the contact. Repeat at least 20 times with several seconds between events.
Use debounce zero initially and record the selected pin and audio path. An
automation command alone does not establish that its audio and contact edges
occur simultaneously.

For quantitative validation, use a common-clock, two-channel measurement
device such as an oscilloscope or suitable audio/logic capture. Measure tone
onset and contact closure at the Zephyr input first, then measure ARC's audio
and GPIO outputs using the same method. Use an appropriately isolated,
professionally installed contact interface; do not connect a dry contact
directly to a powered audio input. For each matching event, compare the
output edge difference against the measured input edge difference. Report
sample count, missing/extra events, offset and maximum absolute error; the
live POC target is within +/-50 ms after tuning. Repeat for release if its
timing is required. Human perception, screenshots and software action
timestamps alone do not establish this threshold.

ARC currently provides software-only GPIO actions, not a physical output
driver, and has no verified common-clock decoded-audio/action measurement.
The marker and input reference can be prepared now, but physical-output and
end-to-end timing acceptance require those missing pieces. Do not disturb live
routes to perform this test without a coordinated deployment and test window.

On 2026-12-03, a bounded passive capture observed the operator's repeated
1 kHz marker and Pin 1 closures on the Detroit UDP feed. During the repeat
with approximately ten seconds between triggers, 28 complete GPIO ON/OFF
cycles and 28 corresponding tone-detection intervals were observed between
02:27:40 and 02:32:15 UTC. The capture ended at its five-minute limit, so
these counts do not establish the total number sent. GPIO closure intervals
were approximately one second. A separate earlier rapid-trigger attempt
produced many short GPIO changes and one continuous detected tone interval;
its individual triggers cannot be matched reliably.

The tone detector decoded a passive copy of the input using a separate
GStreamer pipeline and analyzed 20 ms windows; no audio was stored. Its
buffering, detection threshold and processing delay were not calibrated, and
the measurement was not taken at ARC's output. These observations confirm
input activity, not source-edge simultaneity, actual playout timing, physical
output operation or the +/-50 ms acceptance target.

On 2026-12-02, the operator saved the Detroit UDP source using
`192.168.50.155:9151`, `enp1s0`, sender `192.168.50.149`, and GPIO PT 99;
discovery and TCP preview then worked. During an operator-reported automation
pin test, a passive capture of 13-byte control records showed the supported
mask remaining `0x0000ff`, with no captured change in its five monitored bits.
The operator identified the target as codec 2, pin group 9, actual pin index
60, controlled through Device Server. The relationship between that target
and ARC's five monitored bits is not established. The capture does not prove
whether the command reached the intended encoder or whether another record
format carries it; do not infer provider field or group semantics from it.
Confirm the Zephyr GPIO mode, target direction, channel and mapping before
repeating live transition validation.

The operator subsequently corrected the automation configuration to start at
pin 41 instead of 61 and reported that incoming pins and mapped software
on/off actions appeared. This establishes operator-observed logical actions,
not decoded-audio timing or physical-output acceptance. Codec 2 transmit port
1 was configured as GPIO 9 with iPort enhanced/I/O Emulation; the relationship
between provider packet fields and group identifiers remains unverified.

On 2026-12-02, a passive 3,604-second capture of that UDP flow observed
170,399 matching packets, including 724 GPIO-sized packets; the largest gap
between GPIO-sized packets was 5.015 seconds. The capture reported zero kernel
drops, but did not check RTP sequence continuity or retain audio payload.
Separate one-minute samples showed no UDP preview reservation from 19:41
through 19:44 UTC and one from 19:45 through 20:24 UTC. These observations
do not establish a continuous one-hour preview, decoded playback, GPIO actions,
physical outputs, or audio/GPIO alignment.

The deployed worker adds opt-in software-only logical output mappings for
UDP inputs, optional debounce and provisional receive-clock timing. They are
not verified against decoded audio and do not control a Device Server or hardware. Baselines do
not create actions. Staleness, overflow and identity changes invalidate output
states and fence queued transitions; recovery establishes a new baseline. State
and the latest 32 actions are volatile. Live validation remains open.
The deployed candidate adds completed input-pulse duration to transition
and software action diagnostics, measured between packet receives on a
monotonic clock. It resets incomplete pulses on discontinuities and does not
infer output pulse width or audio alignment.
The deployed candidate also debounces each software-mapped input separately:
an input must remain in its new state for the configured interval; returning
to the previous state cancels the pending action. Zero preserves immediate
execution. Staleness, overflow, identity changes and shutdown fence pending
actions. This candidate is not audio-synchronized.
The deployed candidate also permits optional expected byte values at GPIO
payload offsets 1-7 and a configured group-field offset among them. A selected
group offset requires an expected value; no field values or group location are
assumed by default. A mismatching or malformed packet is rejected, recorded
in bounded diagnostic history, and does not refresh GPIO heartbeat or alter
its baseline. Audio continues. The monitor exposes the most recent packet's
fields, expected values, length validity, byte 0 and opaque bytes 8-9.
Automatic identity relearning applies those GPIO checks, while its existing
audio-only recovery may retain the prior GPIO SSRC. Initial discovery has no
configured profile and still requires operator confirmation.
Authoritative provider field and group values remain unverified.
The deployed receiver also carries a provisional audio RTP timestamp with
each reassembled AAC frame through its internal delivery queue. For multiple
frames it advances by the ADTS sample count; fragmented frames retain a
timestamp only when the fragment timestamps agree. Resynchronization or
ambiguous fragments leave the timestamp unknown rather than guessing. This
assumes a packet timestamp identifies its first AAC frame, as in the
simulator; live sender behavior has not been verified. The delivery path does
not yet apply these timestamps to GStreamer or synchronize GPIO.

The candidate marks the first delivered AAC frame after a sequence gap,
reassembly error, audio timeout, or identity change as discontinuous. The
marker survives incomplete fragments and queue drops; sequence-number wrap
alone does not mark a discontinuity. This resets decoder continuity but is
not yet a fence for an audio-synchronized GPIO scheduler.

The deployed UDP source candidate adds `audioBufferMs` (default 500,
range 0-5000) to every Zephyr UDP profile, including legacy profiles that omit
it. A bounded decoded-audio queue followed by a clock-synchronized GStreamer
identity delays output by the configured interval; TCP retains its existing
graph. This uses pipeline timestamps, not the provisional RTP timestamps, and
does not align GPIO. The queue is bounded by 1,200,000 bytes and six seconds;
overload and downstream delays can increase effective latency or drop audio.
Buffer fill and actual playout delay are not yet exposed as operator metrics.

## Adapter boundary

Implement `zephyr-connect-rtp` as a provider-specific `SourceAdapter` and
`SignalExtractor`. One explicitly bound UDP socket receives both RTP streams.
Demultiplex by configured SSRC and payload type, never by assuming ordinary
MPEG-TS or a fixed 12-byte RTP header. Audio and GPIO health are independent:
GPIO parser degradation must not stop decodable audio.

Telos documents UDP and TCP as separate codec transports. A live TCP sample
from the test Zephyr delivered consecutive raw AAC-LC ADTS frames, without
the UDP/RTP envelope. The experimental TCP input listens for a connection
from the configured sender IP and reassembles frames across arbitrary reads.
The sample does not establish a TCP GPIO protocol; TCP input is audio-only.
See [Telos codec configuration](https://docs.telosalliance.com/docs/codec-configuration).

The deployed receiver measures complete ADTS frame bytes
(including ADTS headers) over ten one-second arrival-time buckets for both
transports. It logs warning/recovery transitions outside/inside the inclusive
configured range, without stopping audio; it waits for a full window and
resets after a two-second audio gap, TCP reconnect, or UDP identity change.
This measures received throughput, not an authenticated codec declaration; loss
or burst delivery can affect it. API profile fields `bitrateWarningMinKbps`
and `bitrateWarningMaxKbps` default to 96 and 160. The current UI preserves
those fields when editing a Zephyr source but does not expose an editor or
health display for them.

## Configuration profile

Persist a versioned provider profile per codec channel:

- stable interface ID, bind address, address family, UDP port, exact allowed
  sender IP and source port;
- audio and GPIO PT/SSRC pair, explicitly configured for each channel;
- AAC-LC/ADTS, expected 48 kHz stereo, bitrate warning band (default 96-160
  kbps), editable decoder delay (default 500 ms), jitter/reorder limits;
- 13-byte GPIO payload, big-endian uint24 mask at bytes 10-12, supported bits
  0-4, active-low conversion, baseline-only initial state, configurable debounce;
- 10 s GPIO heartbeat warning and 15 s stale/unknown defaults;
- timing policy (arrival, RTP timestamp, decoded playout compensation, or
  explicit offset); default decoded-playout compensation plus editable offset.

The port rule is `UDPbasePort + channelIndex`, first channel 9150, through five
channels (9150-9154); validate collisions. V6 provides sample channel SSRCs
`0x00518c3b` audio and `0x00547420` GPIO, but requires configured pairs per
channel. Do not assume those values apply to channels 2-5.

## Discovery and identity changes

Discovery listens on the worker for 10 seconds, filters by
the configured sender IP, checks RTP and complete 48 kHz stereo AAC-LC ADTS and
13-byte GPIO payloads, and requires one consistent port and SSRC per stream.
Conflicting identities, missing audio or GPIO, bind errors and timeout are
reported rather than guessed. The UI displays the result and requires explicit
confirmation before saving it. The API currently requires exactly one connected
worker that advertises discovery support. IP filtering is not authentication.

Confirmed discoveries enable automatic relearning from the same sender IP.
Older and manually configured profiles retain exact matching. An identity
change is observed for 10 seconds, requires at least two valid audio packets
and, for a changed GPIO SSRC, two valid GPIO packets. Conflicting identities
or an active prior stream prevent switching. Audio can recover without GPIO;
GPIO changes require corroborating audio. Sequence and reassembly state are
reset and GPIO establishes a new baseline on a switch. Relearned identities are
runtime-only, so a restarted receiver may need to observe them again. IP-based
filtering and packet shape do not authenticate the device.

The worker interrupts and releases discovery before processing a route or
preview start. Discovery is rejected while a preview or assignment recovery is
active, and the OS rejects a bind already held by a running route. This
conservative worker-wide coordination can interrupt an unrelated discovery.
The current implementation requires one connected discovery-capable worker.

## GPIO monitor

The deployed diagnostic monitor exposes the current logical
mask and the most recent 32 transitions/discontinuities of an active UDP
source. Initial state is a baseline rather than an event. Heartbeat staleness
and queue overflow make the mask unknown; overflow remains disabled until the
receiver restarts. A new receiver has a new instance ID and in-memory history.
The UI shows the monitor while editing the UDP source. It polls an authenticated
API endpoint that queries a single capable worker over its authenticated
control session, verifies the session and source revision, and reports errors
rather than presenting failures as inactivity. This diagnostic history is
bounded and non-durable; it is not a mapping, output, or resynchronization
mechanism.
The deployed worker adds sender socket address, RTP payload type, polarity and
raw GPIO payload bytes to transition attributes. The payload is capped at 13
bytes with an explicit truncation flag; the supported profile uses 13 bytes.
Transitions from one datagram share its receive timestamp. The unknown fixed
fields remain raw bytes rather than invented semantic names.

## Receive and parsing stages

1. Reject/count unexpected sender IP; enforce the confirmed port and identities,
   subject to the explicitly enabled relearning policy above.
2. Validate datagram bounds; parse RTP v2, CSRCs, extensions, padding, PT,
   sequence, timestamp, SSRC, and marker with checked offsets.
3. Enforce the active audio/GPIO SSRCs; reject/quarantine unknown or
   conflicting SSRC/PT pairs and count them. Track independent sequence spaces.
4. Maintain bounded per-SSRC reorder/duplicate/loss/jitter accounting and
   bounded queues; report discontinuities.
5. Audio: validate one or more ADTS frames, including CRC-present headers;
   bounded cross-packet reassembly; discard incomplete frames on sequence gap,
   timeout, or overflow; resume at next valid sync. Do not claim CRC validation
   unless actually implemented. Decode through media abstraction; preserve
   RTP 48 kHz shared clock origin and report measured playout delay.
6. GPIO: validate length and configured fixed fields at offsets 1-7; preserve
   all raw bytes and neutral names for fields of unknown meaning. Byte 0 is
   diagnostic only; bytes 8-9 are opaque and excluded from execution,
   deduplication, and timing. Read bytes 10-12 as big-endian uint24, retain full
   mask, and convert active-low bits 0-4 to logical state inside this adapter.
7. Unsupported active bits 5-23 degrade GPIO and publish diagnostics while
   audio continues; never execute an unmapped action.

## Normalized event and GPIO semantics

Emit schema-versioned transport-neutral events with generated ARC event ID,
source ID, signal format/carriage, event type/action, receive time, media
timestamp, RTP sequence, validation status, and attributes including group,
pin, provider bit, logical state, polarity, full raw mask, sender, PT/SSRC, and
preserved provider fields. First valid packet establishes baseline without
transition. Repeated heartbeat refreshes health but emits no duplicate
transition. Preserve state transitions as authoritative; pulse inference adds
duration metadata and never replaces transitions.

On stale timeout retain last value but mark unknown/stale; do not synthesize
ON/OFF. After restart or extended staleness, establish a new baseline before
emitting subsequent transitions. Timing uses arrival and RTP timestamps plus
decoded playout delay and explicit offset; record calculated and actual
dispatch times and expose measured min/max/mean/sample count. POC targets:
synthetic within +/-25 ms; live within +/-50 ms after tuning.

For the future Device Server output path, the user selected holding outputs
on failure/reconnect and requiring explicit resynchronization, rather than
automatically restoring intended states. ARC cannot guarantee a disconnected
device's physical output state. Pending-pulse cancellation and the holding
mechanism remain unresolved; this policy is not implemented yet.

If the GPIO event queue cannot hold all transitions from one packet, none of
that packet's transitions are enqueued. The receiver logs the failure, keeps
audio flowing, and permanently disables GPIO delivery for that receiver
until source restart. Once queue space is available, a
`zephyr_gpio_discontinuity` event follows previously queued transitions and
marks GPIO state unknown; no later GPIO transitions are emitted. A disconnected
GPIO consumer also disables GPIO without stopping audio. The current worker
logs discontinuities but does not publish them to the UI or an execution path.

The UDP receiver monitors the heartbeat from startup using monotonic
deadlines. It logs the warning threshold and emits an ordered
`zephyr_gpio_discontinuity` with unknown state at the stale threshold, even if
no GPIO packet has arrived. It does not synthesize an OFF transition. After a
valid packet resumes, it establishes a new baseline before emitting subsequent
transitions. If the event queue is full at timeout, GPIO is disabled until
restart and the discontinuity follows the already queued events; audio
continues. These receiver-side changes are not yet a complete health UI,
mapping engine, or native Device Server integration.

The deployed test worker bounds the Zephyr appsrc queue to 16 KiB using a
nonblocking, single-producer admission check. Complete new ADTS frames that
do not fit are dropped and logged; queued frames are retained, and the next
accepted frame is marked discontinuous. The bound is on appsrc's queue, not
downstream element buffers or a latency guarantee.
Drops are not yet exposed as live metrics.
The deployed test worker also carries receiver-queue overload discontinuities to
appsrc: the first frame accepted after a drop is marked discontinuous, even
when TCP reconnects before the queue recovers. If appsrc drops that frame, the
next accepted frame remains discontinuous. Live overload validation remains
open.

## API/UI and observability

Provide create-disabled-draft, validate, socket probe, apply revision,
enable/start/stop/restart, detected sender/RTP/audio properties, per-pin
state, heartbeat/continuity, recent transitions, and sanitized diagnostics.
Editor exposes interface/bind, port, allowlist, identities, AAC expectations,
mask/polarity/pins, heartbeat, timing, and offsets. Runtime panels expose
packet rates, loss/reorder, decoded format/bitrate, raw/logical mask, per-pin
state, heartbeat, transitions, and separate health dimensions.

## Required fixtures and acceptance

The Linux-only ignored test `zephyr_soak::five_channel_synthetic_soak` runs
five independent loopback Zephyr UDP receivers with AAC decoding, RTP L16
outputs and GPIO transitions for 3,600 seconds by default. Run it with
`cargo test --locked -p arc-gstreamer --lib zephyr_soak::five_channel_synthetic_soak -- --ignored --nocapture`.
It requires the GStreamer test AAC encoder and decoder plugins. For a shorter
diagnostic run, set `ARC_ZEPHYR_SOAK_SECONDS` to 5-86400; a shorter run is
not one-hour acceptance evidence. An eight-second smoke test runs in the
normal Zephyr test selection.

The JSON result reports per-channel output RTP sequence gaps, approximate
polling-based jitter, nonzero output, GPIO transition counts and sampled appsrc
queue levels, plus sampled process RSS. It checks receiver identity, pipeline
state and ongoing output throughout the run. It does not measure input packet
loss, nonfatal decoder errors, control-plane availability, live hardware, or
GPIO execution/audio alignment; the test plugins are not packaged-worker
license evidence.

On 2026-12-01 an isolated Linux test container limited to two CPUs and 1 GiB
ran the 3,600-second test for 3,600.000 seconds. Each channel sent 168,751 AAC
packets and 3,591 GPIO packets, observed 3,590 GPIO transitions, and received
506,247 nonzero RTP packets without output sequence gaps or detected duplicate
or reordered output. The maximum sampled appsrc queue was 349 bytes. Process
RSS was 57,356 KiB initially, 63,536 KiB at 60 seconds and at completion, and
63,544 KiB at its sampled peak. Output polling jitter was approximately
9.48 ms per channel; this includes user-space polling delays and is not GPIO
execution timing. The run used distribution test plugins and loopback outputs,
not the deployed worker, a live Zephyr sender, or a real network destination.
The limitations listed above still apply.

No PCAP is required or implied. Build deterministic synthetic packet fixtures
and a simulator for five concurrent channels. Test RTP CSRC/extensions/padding,
PT/SSRC and sender mismatch, malformed/truncated datagrams, reorder/loss,
duplicate, ADTS multiple frames/CRC/fragments/gaps/bounds, GPIO raw mask and
polarity, baseline/repeated heartbeat/stale/reconnect, reserved bits, timing,
and independent audio/GPIO failure. Phase 3 validation also needs a live sender
and a real network output plus null/test analysis. The native Device Server
plugin path is deferred to the backlog; record acceptance environment and
measurements before calling the respective work complete.

### Scheduled UDP simulator

The `arc-gstreamer` crate includes a test sender, not a Zephyr protocol
authority. Supply a real AAC-LC ADTS file containing complete 48 kHz stereo
frames with one raw block per frame. The simulator loops the file, schedules
packets by sample count, and sends audio and GPIO through the same UDP socket
for each of up to five channels. Build/run it from a Rust development
environment with the native GStreamer development dependencies:

```text
cargo run --locked -p arc-gstreamer --bin zephyr_simulator -- config.json audio.adts
```

For example, the following sends to a local test listener; choose destination
and identity values for an isolated test receiver rather than an active route:

```json
{
  "packet_count": 100,
  "frames_per_packet": 2,
  "gpio_heartbeat_packets": 10,
  "gpio_pulse_period_packets": 50,
  "gpio_pulse_width_packets": 5,
  "jitter_ms": 2,
  "timestamp_jump_every": 0,
  "timestamp_jump_samples": 0,
  "impairments": [
    {"drop_audio_every": 20},
    {"duplicate_audio_every": 30},
    {"reorder_audio_pair_every": 40},
    {"malformed_every": 50},
    {"gpio_heartbeat_gap": 10}
  ],
  "channels": [{
    "bind": "127.0.0.1:0",
    "destination": "127.0.0.1:9151",
    "audio_payload_type": 99,
    "gpio_payload_type": 25,
    "audio_ssrc": 100,
    "gpio_ssrc": 200,
    "gpio_group": 1
  }]
}
```

Every interval uses zero-based packet indices, including index zero. Jitter
adds the configured delay to odd packets; timestamp jumps add the configured
sample count at each interval. Pulse timing and heartbeat intervals are in
packets; set both pulse fields to zero to disable pulses. A heartbeat gap
suppresses periodic heartbeats, but never a state change. Drop takes precedence
over duplication; a pending reordered packet is sent normally if its partner
is dropped. A malformed impairment adds a one-byte invalid datagram. The JSON
summary reports successful sends per channel, separate duplicate counts,
intentional audio drops, and completed reordered pairs. Send errors abort the
run. A fixed bound sender address and port last for the entire run; mid-run
identity changes are not supported. This tool alone does not establish decoded
output, timing, soak, or live-device acceptance.

## Unresolved protocol constraints

SSRC pairs beyond the supplied channel profile, exact field semantics for
provider bytes 1-7, sender deployment details, and real-device behavior must
be supplied/validated. Do not assert byte-for-byte compatibility beyond the
confirmed profile and live evidence.
