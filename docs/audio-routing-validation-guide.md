# Audio routing and HLS/Icecast validation guide

**Snapshot: 2026-12-11.** This is a test-planning guide for the current
experimental ARC implementation, not a production acceptance statement.
Configuration validation checks the profile; it does not connect to a source,
prove audio is arriving, or prove that a listener can hear it.

## Audio routing matrix

This matrix describes the test server after the RTP timing and L24 deployment.
Rows are ARC **inputs**, columns are ARC **outputs**. **P** means the planner
admits the direct pair and a matching worker with the required plugins and
device/network access is required. **X** means the operator reported testing
and verifying that pairing, not every device, configuration or long-duration
run. **N/A** identifies an output the operator no longer requires; its existing
implementation has not yet been removed. **--** means the direct pair is not
implemented. See the evidence notes below.

| Input \ Output | ALSA | WASAPI | RTP L16 | RTP L24 | UDP MPEG-TS | SRT MPEG-TS | HLS | Icecast |
|---|---|---|---|---|---|---|---|---|
| ALSA L16 | P X | -- | P X | P | -- | -- | -- | -- |
| WASAPI L16 | -- | -- | -- | -- | -- | -- | -- | -- |
| RTP L16 | P X | P | P X | P | -- | -- | P N/A | P N/A |
| RTP L24 | P | P | P | P X | -- | -- | P N/A | P N/A |
| UDP MPEG-TS | -- | -- | -- | -- | P X | P X | -- | -- |
| SRT MPEG-TS | -- | -- | -- | -- | P | P | -- | -- |
| HLS | -- | -- | P X | P | -- | -- | -- | -- |
| Icecast / HTTP audio | -- | -- | P | P | -- | -- | -- | -- |
| Zephyr Connect UDP/RTP | -- | -- | P X | P | -- | -- | -- | -- |
| Zephyr Connect TCP/AAC | -- | -- | P X | P | -- | -- | -- | -- |
| Legacy RTP MPEG-TS (MP2T) | -- | -- | -- | -- | -- | P | -- | -- |

- ALSA is Linux-only; WASAPI output requires a suitable Windows worker. A
  WASAPI input can be configured, but has no implemented routing path.
- ALSA-to-ALSA and RTP L16-to-ALSA have now been reported as verified by the
  operator for their tested configurations; other devices still need checking.
  ALSA-to-RTP L16 has prior real loopback/RTP test-server evidence.
- RTP L24-to-WASAPI has operator-confirmed clean Windows/Dante playback,
  including a controller-driven Take and Unroute. Other Windows devices,
  broader fleet behavior, and release packaging still require acceptance.
- UDP/SRT MPEG-TS pairs pass through the multiplexed transport stream; they
  are not general-purpose PCM-to-SRT encoders or SRT-to-PCM decoders. Legacy
  RTP MP2T is retained for existing inputs, not offered as a new input profile.
- RTP L16 and L24 are 48 kHz stereo linear PCM with dynamic payload types
  96-127. The source and destination may use different configured payload
  numbers. L16/L24 conversion is supported for the indicated paths, but
  PCM/MPEG-TS conversion is not.
- HLS and Icecast direct routing is limited to the pairs shown. AAC,
  MP3 and Ogg/Opus Icecast-profile **input** decoding was tested with isolated
  HTTP fixtures. MP3 and Ogg/Opus **output** publishing was tested against an
  isolated real Icecast server. **AAC Icecast output is not supported.**
  Generated HLS output and playback have isolated and packaged-runtime
  evidence, but your external tools and endpoint combinations still need testing.
- Zephyr UDP and TCP audio decode to RTP L16 or L24; their sender framing and
  identity requirements differ. The operator previously reported clean live
  Zephyr TCP audio; that does not establish all Zephyr UDP or GPIO cases.

Examples: ALSA input -> ALSA output was **reported verified for the tested
setup**; ALSA input -> SRT output is **not supported**. HLS input -> ALSA
output and ALSA input -> HLS output are also **not direct paths**. An
explicitly configured RTP L16 sender/receiver pair may be used as two separate
routes for a test, but ARC does not automatically chain routes; avoid loops and
use unique addresses/ports. If both legs use loopback they must run on the
same host/network namespace.

The planner is authoritative in [media.rs](../crates/arc-domain/src/media.rs);
the detailed evidence and remaining gates are in
[delivery-plan.md](delivery-plan.md) and [deployment.md](deployment.md).

### RTP changes under validation

The test server supports optional RTP output packet time for L16 and L24: enter
125-4000 microseconds in 125-microsecond increments, or leave it blank to keep
the existing default. Workers must advertise the corresponding capability
before the controller assigns them. The updated Linux worker is connected and
advertises these timing and conversion capabilities.

The new paths cover ALSA, HLS, Icecast, and Zephyr inputs to RTP L24; RTP L24
input to ALSA, legacy HLS and legacy Icecast outputs; and conversion between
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
- HLS and Icecast outputs are no longer needed for new configurations. The
  operator selected compatibility for existing outputs; removing creation
  while preserving existing configurations and routes is **pending**, not a
  reason to delete them or their history.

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
   networking and advertises HLS/Icecast input and output adapters plus AAC,
   MP3, Opus and the corresponding selected encoders. Actual endpoint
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

The deployed UI hides **Bind address** and **UDP port** on HLS/Icecast inputs;
the URI determines the connection. HLS/Icecast outputs show generic **Address**,
**Destination port** and **RTP payload type** fields. HLS uses none of them.
Icecast uses **Destination port** as its actual Icecast server port; its generic
Address and RTP payload type are not used. Leave unused required fields valid.
This is a UI limitation, not an instruction to open these ports.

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

## HLS output: RTP L16 -> ARC -> external HLS receiver

1. Supply a known-good **RTP L16 input**: 48 kHz stereo, dynamic payload type
   matching the sender, worker-local bind address and an unused UDP port.
   Binding to an interface address selects where it listens; it is not the
   sender's address.
2. Prepare a dedicated directory writable by the selected worker and accessible
   read-only to a separate HTTP server. The worker writes files; ARC does
   **not** itself provide an HTTP server or publish an HLS network port.
   On the test server, inspection on 2026-12-07 found **no persistent HLS
   output bind mount**, and `/var/lib/arc/hls` was not present and writable.
   A persistent host-directory mount and an HTTP server require a separately
   planned, approved configuration change and potentially a coordinated
   worker restart; do not assume the UI default is ready to use. The worker
   runs as UID/GID `10001:10001`; grant the minimum required write access.
3. Create an output with **Output profile: HLS** and **HLS segment location**,
   for example `/var/lib/arc/hls/test/segment%05d.ts` inside the worker.
   The directory must already exist. The filename must end in `.ts` and have
   exactly one `%05d` or `%d` numeric placeholder. Use a separate directory
   per output to avoid playlist and segment collisions.
4. Take RTP L16 -> HLS. ARC encodes AAC and writes MPEG-TS segments with a
   two-second target, a three-entry playlist and a five-file retention setting.
   It may retain an additional open fragment. It derives the **literal**
   playlist filename by appending `.m3u8` to the configured segment pattern:

   ```text
   /var/lib/arc/hls/test/segment%05d.ts.m3u8
   /var/lib/arc/hls/test/segment00000.ts
   ```

5. Map the directory into the HTTP server and ensure both the playlist and
   every relative segment URI it contains are readable from the receiver.
   The literal `%` in the playlist filename is normally URL-encoded as `%25`:
   an example URL is
   `http://HLS_SERVER:8080/test/segment%2505d.ts.m3u8`. Confirm how your
   HTTP server decodes the path; alternatively configure a safe HTTP alias.
   Use HLS and MPEG-TS MIME types appropriate to the server and receiver.
   Watch playlist updates, fetch a referenced segment, and listen using your
   HLS receiver. Expect HLS buffering latency; do not use Running alone as
   proof of playback.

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

## Icecast output: RTP L16 -> ARC -> Icecast server -> listener

1. Prepare a dedicated Icecast server mount, publishing username and password.
   Give the ARC worker network access to the server's TCP port. ARC is the
   source publisher; listeners connect to the Icecast server, not ARC.
2. Create an RTP L16 input with a known-good 48 kHz stereo source.
3. Create an output and enter:

   | UI field | Example / meaning |
   |---|---|
   | Output profile | `Icecast` |
   | Icecast host | `ICECAST_SERVER` (host/IP only; not a URL) |
   | Destination port | `8000`, or the actual server TCP port |
   | Mount | `/test-mp3`, including the leading `/` |
   | Username | The mount's source username, e.g. `source` |
   | Password | The mount's source password, entered privately |
   | Codec | `MP3` or `Ogg/Opus` |

   The generic Address and RTP payload type fields are not used for Icecast.
   **AAC publishing is explicitly unavailable**, even though AAC Icecast input
   and AAC HLS output are supported. The output form has no explicit TLS mode;
   do not assume TLS is configured or verified for a given Icecast server.
4. Take RTP L16 -> Icecast. Wait for the mount to become available, check the
   operation/observed state and listen to
   `http://ICECAST_SERVER:8000/test-mp3` from a separate client. Repeat with
   an Ogg/Opus mount if needed. Verify wrong credentials fail explicitly and
   test recovery only during an approved interruption window.

The accepted test profile uses mount-specific source credentials and an
Icecast `Connection: close` response header. The latter is server-wide and
can affect other clients, so do not change a shared server without its
operator's approval. See [Icecast metadata compatibility](deployment.md#icecast-metadata-compatibility)
for the configuration shape and limitations. Default server/proxy behavior,
TLS and your external server remain acceptance items.

**Credential handling:** use a dedicated test credential, not a production
password. Icecast output credentials are part of the stored destination
configuration and can be returned through authorized configuration APIs;
restrict database/API access and do not put real passwords in screenshots,
logs, this guide or source control. Rotate the test credential when finished.

## Suggested validation record

For each applicable matrix cell, record the ARC input/output names and numbers,
worker/build, addresses and ports, codec/framing, sample rate/channels, test
signal, initial and final route operation, listener result, duration, and any
dropouts or errors. For HLS record playlist/segment accessibility and latency;
for Icecast record mount, codec, successful listener playback and outage
recovery without recording credentials. Test Start, sustained playback,
Unroute/confirmed Stop and, where approved, replacement and endpoint outage.
Mark **not tested**, **failed**, or **passed** with evidence; do not mark a
matrix P as passed merely because ARC accepts the profile.
