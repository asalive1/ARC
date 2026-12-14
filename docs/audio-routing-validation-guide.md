# Audio routing and HLS/Icecast validation guide

**Snapshot: 2026-12-14.** This is a test-planning guide for the current
experimental ARC implementation, not a production acceptance statement.
Configuration validation checks the profile; it does not connect to a source,
prove audio is arriving, or prove that a listener can hear it.

## Audio routing matrix

Phase 6 (any-to-any routing) was **deployed to the test server on
2026-12-14**; its Linux worker advertises every pair of its 10 input and 5
output adapters (WASAPI cells need a Windows worker). Rows are ARC
**inputs**, columns are ARC **outputs**. **P** means the planner admits the
pair and a worker on which both endpoints exist must advertise the path and
have the required plugins and device/network access. **X** means the operator
reported testing and verifying that pairing, not every device, configuration
or long-duration run. **--** means the pair cannot be a single route. HLS and
Icecast outputs have been removed; they remain inputs.

| Input \ Output | ALSA | WASAPI | RTP L16 | RTP L24 | UDP MPEG-TS | SRT MPEG-TS |
|---|---|---|---|---|---|---|
| ALSA L16 | P X | -- | P X | P | P (enc) | P (enc) |
| WASAPI L16 | -- | P | P | P | P (enc) | P (enc) |
| RTP L16 | P X | P | P X | P | P (enc) | P (enc) |
| RTP L24 | P | P X | P | P X | P (enc) | P (enc) |
| UDP MPEG-TS | P (dec) | P (dec) | P (dec) | P (dec) | P X | P X |
| SRT MPEG-TS | P (dec) | P (dec) | P (dec) | P (dec) | P | P |
| HLS | P | P | P X | P | P (enc) | P (enc) |
| Icecast / HTTP audio | P | P | P | P | P (enc) | P (enc) |
| Zephyr Connect UDP/RTP | P | P | P X | P | P (enc) | P (enc) |
| Zephyr Connect TCP/AAC | P | P | P X | P | P (enc) | P (enc) |
| Legacy RTP MPEG-TS (MP2T) | P (dec) | P (dec) | P (dec) | P (dec) | P | P |

- **(enc)**: PCM is encoded into MPEG-TS. On the UDP/SRT output choose
  **Audio codec** (`AAC`, the default, or `MP3`) and **Audio bitrate (kbps)**
  (default 128; AAC 32-320, MP3 standard rates such as 128, 192, 256 or 320).
  MPEG-TS inputs to these outputs pass through unchanged and ignore both
  fields.
- **(dec)**: the transport stream is demuxed and its AAC or MPEG (MP2/MP3)
  audio is decoded to 48 kHz stereo PCM. Set the input's optional **Audio PID**
  (16-8190) to select a stream; leave it blank to use the first audio stream.
  A missing PID or another codec fails the route with an error. Each decoding
  output decodes separately, so several PCM outputs of one TS input cost more
  CPU than one.
- ALSA is Linux-only and WASAPI is Windows-only, so ALSA <-> WASAPI cannot be
  one route: chain an RTP output and an RTP input. Inputs and outputs of other
  kinds route only when one worker supports both; ARC does not automatically
  chain routes across workers.
- RTP L24 -> WASAPI has operator-confirmed clean Windows/Dante playback,
  including a controller-driven Take and Unroute. ALSA-to-ALSA and RTP
  L16-to-ALSA are verified for their tested configurations.
- RTP L16 and L24 are 48 kHz stereo linear PCM with dynamic payload types
  96-127; source and destination payload numbers may differ.
- HLS, Icecast and Zephyr inputs decode to 16-bit PCM, so an L24 output or a
  re-encode does not imply 24-bit source precision. AAC, MP3 and Ogg/Opus
  Icecast-profile **input** decoding was tested with isolated HTTP fixtures.
- Zephyr UDP and TCP audio have different sender framing and identity
  requirements. The operator previously reported clean live Zephyr TCP audio;
  that does not establish all Zephyr UDP or GPIO cases.
- New (P only) cells, including the encode/decode classes, have isolated
  generated-audio tests but no operator or long-duration evidence yet.

Example: ALSA input -> SRT output is a supported route: ARC encodes AAC (or MP3) into MPEG-TS and sends it over SRT. If two
routes are chained manually, avoid loops and use unique addresses/ports; if
both legs use loopback they must run on the same host/network namespace.

The planner is authoritative in [media.rs](../crates/arc-domain/src/media.rs);
the detailed evidence and remaining gates are in
[delivery-plan.md](delivery-plan.md), [deployment.md](deployment.md) and the
[any-to-any routing review](any-to-any-routing-review.md).

### RTP changes under validation

The test server supports optional RTP output packet time for L16 and L24: enter
125-4000 microseconds in 125-microsecond increments, or leave it blank to keep
the existing default. Workers must advertise the corresponding capability
before the controller assigns them. The updated Linux worker is connected and
advertises these timing and conversion capabilities.

The new paths cover ALSA, HLS, Icecast, and Zephyr inputs to RTP L24; RTP L24
input to ALSA; and conversion between
RTP L16 and L24 in both directions. The HLS, Icecast, and Zephyr shared input
graphs currently decode to 16-bit PCM before conversion to L24, so an L24
output does not imply 24-bit source precision.

Packet time specifies the audio duration per RTP packet. When configured, the
output also uses the GStreamer clock to pace packets; an unset value preserves
the previous unsynchronized output behavior. Packet time does not select a
multicast interface or by itself resolve the reported long-duration Cloud
Console dropouts. The new paths and packet times still need device
interoperability and long-duration acceptance testing, including with
bursty HLS sources. Clear the setting to restore the previous output timing.
Isolated loopback tests verified RTP packet sizes and timestamp increments at
125, 250, 1000, and 4000 microseconds for both bit depths, conversion in both
directions, mixed-depth fan-out, and clock pacing at 250 and 1000 microseconds.

### Operator findings and revised requirements (2026-12-11)

- Output 009 to `239.192.60.148:5004` and CH9 Loopback use RTP L24/PT 96.
  At inspection the server's multicast route selected `enp1s0`
  (`192.168.50.155`), while CH9 Loopback is configured to join on `enp7s0`
  (`192.168.87.155`). The output profile does not select a multicast
  interface. This is a concrete configuration mismatch and likely contributor,
  not proof that packets arrived or that every receiver issue has been fixed.
- RTP L16 input was also reported inaudible in another test, despite the
  separately verified cells above. Source interface, packet format and sender
  settings require further investigation.
- TEST-HLS (input 013) was heard but choppy: approximately 0.5-1 second of
  clean audio followed by 3-5 seconds of silence. The operator reported steady
  playback of the same feed in VLC. HLS input -> RTP L16 has an X for observed
  audio but **continuous playback is not accepted**; the cause remains open.
- MASTER Station -> Linux-S4 RTP L24 worked but the Cloud Console connection
  later lost audio and required restart. Duration, packet-loss/packet-time
  behavior and recovery require further investigation.
- The requested product direction is optional interface selection for
  network inputs/outputs, L24 functional parity with L16, and Livewire
  packet-time investigation. Cloud Console exposes 125-4000 microseconds in
  125-microsecond increments; 250 and 1000 microseconds are common settings.
- The operator requested direct Icecast source delivery to ARC in addition to
  retaining URL-pull inputs. The sender's source-publish protocol and
  authentication details are not yet known. This is **not implemented**:
  the current Icecast input connects out to an existing stream URL.
- HLS and Icecast outputs are no longer needed. Phase 6 removes them from
  the source tree (no such outputs existed in the test database); HLS and
  Icecast remain inputs.

### Investigation update (2026-12-11)

- The test server still routes output 009 multicast over `enp1s0`. Cloud
  Console initially joined the group on its audio interface, `enp9s0`.
  Changing that input to `enp1s0` restored audio temporarily. ARC then
  continued receiving and locally observing non-silent RTP output, while a
  separate receiver on Cloud Console observed no packets even though the
  group remained joined. Restarting the Cloud Console input restored about
  2,000 packets in five seconds; packets stopped again after about three
  minutes. This narrows the failure to multicast delivery to that host,
  rather than proving a decoder failure. A subsequent receiver-side capture saw
  IGMPv2 queries roughly 125 seconds apart, including from `192.168.50.1`;
  it did not show a membership report for this group. The receiver's
  `/proc/net/igmp` still listed the group and showed `V3`, with neither
  interface nor global IGMP version forced. Cloud Console's UFW had a default
  incoming drop and no IGMP allow rule. The operator approved a narrowly
  scoped UFW rule allowing IGMP from `192.168.50.1` on `enp1s0`. After the
  next query, the receiver switched to `V2` and packets resumed without an
  input restart. The membership remained present for six minutes, the final
  five-second sample received 2,001 packets, and the operator reported
  continuous audio for over ten minutes. The UFW rule is persistent; a
  reboot has not been tested. Other interfaces or queriers need their own
  appropriately scoped firewall policy.
- During one five-minute ARC-side observation, neither the input nor the
  locally observed output had RTP sequence gaps. Output 009 had no packet
  time configured and emitted alternating 231- and 9-sample packets for
  each 240-sample input packet. Acceptance beyond the reported ten-minute
  listening check remains open.
- An isolated replay of TEST-HLS produced bursts about five seconds apart
  with the deployed unpaced pipeline. Clock-pacing decoded HLS before the
  shared source tee produced steady output in the same comparison. A
  source-tree fix passes continuity and HLS recovery regression tests and was
  deployed to the test worker on 2026-12-11. The six pre-existing route
  assignments and ownership claims recovered after the approved restart.
  The operator reported continuous audio when previewing TEST-HLS on the
  deployed worker; extended-duration acceptance remains open.
- TEST-RTP-L16 (`239.192.57.33:5004`, PT 96) sends from `192.168.87.146`
  on the audio network. An explicit join on `enp7s0` received approximately
  2,000 RTP packets per second for eight seconds, with nonzero L16 sample
  energy in every one-second window; an explicit join on `enp1s0` received
  none. The server's default multicast route uses `enp1s0`. This identifies
  an interface-selection mismatch, but does not yet verify an ARC route
  from this input. On 2026-12-11, an isolated ARC preview using `enp7s0`
  decoded nonzero PCM in each of eight one-second windows. On 2026-12-14 the
  operator reported browser preview, audible playback and a deployed route
  from this input on `enp7s0` as verified.

### Network interface selection

For RTP L16/L24, RTP MP2T, UDP MPEG-TS and SRT, select **Network interface**
on each input and output, or leave **Automatic** to preserve system routing.
HLS and Icecast HTTP inputs use system routing. The selection is a worker
interface name, not a network-wide identity: matching names on two workers do
not prove they connect to the same network. Only a worker advertising each
selected name may receive the route. An unavailable or incompatible interface
fails preparation rather than silently using another interface. Strict
selection currently requires Linux.

For multicast input use the multicast group as the bind address; ARC joins it
on the selected interface. For unicast input, use a wildcard or an address on
the selected interface. UDP/RTP sockets bind to the selected device, and
outputs also select the local address and multicast interface where appropriate.
SRT uses its device-binding option. The operating system still needs a usable
route through that device; selection does not modify host routes.
The test server's packaged SRT plugin was verified to apply this option.
Other SRT plugin builds must be verified: versions built without support can
ignore unrecognized URI options, and capability discovery does not yet test
for this condition.
If an interface has multiple addresses of the required family, preparation
fails rather than choosing an ambiguous address. SRT listeners require a
wildcard or matching local IP address. SRT callers use an automatically chosen
local port; if another process takes that port before SRT binds it, preparation
or startup must be retried. The existing L24 multicast-interface field is retained for
compatibility; if both fields are supplied they must match.

TEST-RTP-L16 (input 012) on `enp7s0` was operator-verified on 2026-12-14.
Existing enabled or routed resources must be
unrouted and disabled before editing. Selecting an interface on an output
does not change other outputs or the host's default route.

## Before testing

1. Use dedicated test sources, destinations, paths and Icecast mounts; do not
   interrupt a production route. Record the input/output numbers shown in
   Configuration, endpoint addresses, codec, and test start/end times.
2. The test server was inspected on 2026-12-07: its Linux worker uses host
   networking and advertises HLS/Icecast input adapters plus AAC, MP3 and
   Opus decoders. Phase 6 encode/decode paths are advertised only by a worker
   built from the Phase 6 source with the AAC/MP3 encoders and decoders. Actual endpoint
   reachability, available capacity and audio are still to be verified.
   The Windows experimental worker has a different plugin set; do not assume
   the Linux streaming profiles are available there.
3. Use **Configuration > Input** or **Output**, expand **New input/output**,
   choose the profile, enter a friendly name and the fields below, then select
   **Create input** or **Create output**. Saving performs configuration checks.
   If a record is a draft, expand it and select **Validate saved revision**.
   Enabled media configurations cannot be edited until their assignments are
   Unrouted and Stop is confirmed.
4. On the routing matrix, Take a supported pair. Check the operation and
   observed state, then independently listen or inspect decoded audio and
   timestamps. `Starting`, `Running`, a saved configuration, or a successful
   socket send alone does not establish audible audio. Unroute and confirm Stop
   after each test.
5. HLS/Icecast sources fetch an HTTP stream from a server; they are not ports
   that accept an incoming HLS or Icecast source push. Network routes,
   firewalls, DNS and any HTTP server access controls must permit the worker
   to reach the sender's server. Use the actual worker's network context:
   `127.0.0.1` refers to that worker host/container, not your workstation.

### Current UI field caveat

The UI hides **Bind address** and **UDP port** on HLS/Icecast inputs; the URI
determines the connection. These are not ports to open on ARC.

## HLS input: external HLS -> ARC -> RTP L16

1. Configure your sending tool to publish an audio HLS playlist and its
   segments through an HTTP server reachable by the worker. Start with
   **AAC-LC audio in MPEG-TS segments**, the profile used in ARC's generated
   media tests. Arbitrary HLS variants, codecs, encryption and authentication
   are not established as supported. Verify the playlist and segment URLs from
   the worker network before starting the route.
2. Create an input with **Input profile: HLS** and **HLS URI**, for example
   `http://HLS_SERVER:8080/live/test.m3u8`. This is the playlist URL, not a
   segment filename and not the sender's source-push URL.
3. Create an **RTP L16** output with the receiver's IP address, UDP destination
   port and matching dynamic payload type, for example `96`. Set the receiver
   to RTP L16, 48 kHz stereo and the same output payload type. Use an unused
   test port. Route HLS input -> RTP L16 output and listen/measure.

The pipeline fetches the playlist/segments, decodes audio, converts/resamples,
and sends 48 kHz stereo RTP L16. It requires the HLS/HTTP/demux and relevant
decoder plugins on the chosen worker. Current placement requests AAC, MP3 and
Opus decode capabilities for either HLS or Icecast input, even when the stream
uses only one codec. A missing capability may prevent placement.

## Icecast input: sender -> Icecast server -> ARC -> RTP L16

1. Configure your sending tool to publish an **AAC-LC/ADTS** or **MP3**
   audio feed to a dedicated mount on an Icecast-compatible server. The
   sender needs the server's source credentials; ARC consumes the listener
   URL, not those publishing settings. Ogg/Opus is also implemented. The
   AAC/MP3 input evidence so far is from local HTTP fixtures, **not** your
   live Icecast server; verify your exact framing and content type.
2. Create an input with **Input profile: Icecast** and **Icecast stream URI**,
   for example `http://ICECAST_SERVER:8000/test-aac` or
   `http://ICECAST_SERVER:8000/test-mp3`. Use the actual listener mount URL,
   not an Icecast admin URL. Confirm the stream is reachable from the worker.
3. Create and configure an RTP L16 output as in the HLS input test. Take
   Icecast input -> RTP L16 output; verify decoded audio at the receiver.
   Input audio is decoded and normalized to 48 kHz stereo RTP L16.

Use separate mounts for AAC and MP3 tests. If the mount needs authentication,
the input profile provides only a URI and no dedicated credential fields;
authenticated listener compatibility has not been validated. Avoid placing
passwords or tokens in URLs: configuration is stored and may be displayed.

## PCM -> MPEG-TS and MPEG-TS -> PCM (Phase 6)

1. **Encode:** create a UDP or SRT MPEG-TS output, choose **Audio codec** and
   **Audio bitrate**, then route a PCM input (for example ALSA, RTP L24 or
   HLS) to it. Receive with a tool that plays MPEG-TS (for example VLC or
   `ffplay udp://@:PORT`) and confirm the codec, 48 kHz stereo and audible
   audio.
2. **Decode:** create a UDP/SRT MPEG-TS input from a sender carrying AAC or
   MP2/MP3 audio. Enter **Audio PID** if the stream has several audio
   programs, otherwise leave it blank. Route it to an ALSA, WASAPI or RTP
   output and listen.
3. Record the codec, bitrate, PID, the receiver used and any dropouts. Long
   runs should check drift and buffering between network-clocked TS inputs
   and device-clocked outputs.

## Suggested validation record

For each applicable matrix cell, record the ARC input/output names and numbers,
worker/build, addresses and ports, codec/framing, sample rate/channels, test
signal, initial and final route operation, listener result, duration, and any
dropouts or errors. For HLS inputs record playlist/segment accessibility and
latency; for Icecast inputs record the mount and codec without recording
credentials; for MPEG-TS conversion record codec, bitrate and audio PID. Test Start, sustained playback,
Unroute/confirmed Stop and, where approved, replacement and endpoint outage.
Mark **not tested**, **failed**, or **passed** with evidence; do not mark a
matrix P as passed merely because ARC accepts the profile.
