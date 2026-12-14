# Any-input-to-any-output routing review

**Snapshot: 2026-12-14.** This is the Phase 6 plan in the
[delivery plan](delivery-plan.md). It answers: what would it take for every
ARC input type to route to every ARC output type (for example ALSA input ->
UDP MPEG-TS output)? Classes A-D and the HLS/Icecast output removal are
implemented, tested and deployed to the test server on 2026-12-14, but **not yet operator- or
soak-validated**;
see [Implementation status](#implementation-status). Class E is deferred.

## Scope

Outputs that remain in the product: ALSA, WASAPI, RTP L16, RTP L24,
UDP MPEG-TS and SRT MPEG-TS. HLS and Icecast **outputs** are being removed
(they remain inputs), so they are excluded from this target.

Inputs: ALSA, WASAPI, RTP L16, RTP L24, UDP MPEG-TS, SRT MPEG-TS, HLS,
Icecast/HTTP, Zephyr Connect UDP/RTP, Zephyr Connect TCP/AAC and legacy
RTP MP2T. That is 11 inputs x 6 outputs = 66 pairs; **24 are implemented
today and 42 are missing.**

## Why pairs are missing today

1. **Pairwise whitelist.** `plan_media_path` in
   [media.rs](../crates/arc-domain/src/media.rs) admits about 30 hand-listed
   `MediaPath` values. Anything not listed is rejected, even when the media
   graph could already build it.
2. **Two internal media families.** Each source graph in
   [lib.rs](../crates/arc-gstreamer/src/lib.rs) (`shared_source_description`)
   ends in a shared tee carrying either:
   - **PCM**: 48 kHz stereo linear PCM (S16BE, or S24BE for RTP L24) from ALSA,
     WASAPI, RTP L16/L24, HLS, Icecast and Zephyr; or
   - **MPEG-TS bytes**: UDP MPEG-TS, SRT MPEG-TS and RTP MP2T, passed through
     without decoding.
   There is no PCM -> MPEG-TS encoder branch and no MPEG-TS -> PCM decoder
   branch for routes.
3. **One worker per route.** A route is one pipeline on one worker, so its
   input and output adapters must exist on the same host. ALSA is Linux-only
   and WASAPI is Windows-only, so ALSA -> WASAPI cannot be one pipeline. The
   same applies to two hardware devices attached to different hosts.

## Gap classes

| Class | Missing pairs | What is needed | Size |
|---|---|---|---|
| A. PCM -> PCM, same worker | 11: WASAPI -> WASAPI/RTP L16/RTP L24; HLS, Icecast, Zephyr UDP, Zephyr TCP -> ALSA/WASAPI | Planner, capacity/requirement estimates, capability advertisement, tests. Branch graphs already exist because the tee is normalized PCM. | Small |
| B. MPEG-TS -> MPEG-TS | 1: RTP MP2T -> UDP MPEG-TS | Same pass-through branch as the other TS pairs. | Small |
| C. MPEG-TS -> PCM (decode) | 12: UDP/SRT/RTP-MP2T -> ALSA/WASAPI/RTP L16/RTP L24 | Demux + decode to 48 kHz stereo PCM, live pacing, a shared decoded-PCM tee per source. Preview already decodes TS (`configure_mpeg_preview`), which can be reused. | Medium |
| D. PCM -> MPEG-TS (encode) | 16: all eight PCM inputs -> UDP/SRT MPEG-TS | Audio encoder + `mpegtsmux` branch, new output fields (codec, bitrate). TS inputs to TS outputs stay bit-exact pass-through. | Medium |
| E. Cross-worker | ALSA <-> WASAPI, and any device input/output on different hosts | ARC-managed internal hop between two workers (see below). | Large |

After A-D, every pair whose input and output can exist on one worker is
supported (64 of 66). Only class E pairs remain.

## Proposed design

### 1. Replace the whitelist with a composable planner

Plan a route as **source stage -> optional conversion -> destination stage**:

- Source family: `Pcm` or `MpegTs`.
- Destination accepts: `Pcm` (ALSA, WASAPI, RTP L16/L24) or `MpegTs`
  (UDP/SRT).
- Conversion: none, `mpegts_decode` (TS -> PCM) or `mpegts_encode`
  (PCM -> TS).

Worker capabilities then advertise adapters plus conversion features
(`mpegts_audio_decode`, `pcm_to_mpegts:aac`, ...) instead of every pair.
Stored assignments keep their `media_path` text, so the existing path strings
must remain stable and parseable; new routes can use a derived identifier.

### 2. MPEG-TS -> PCM (class C)

`tsdemux ! <parser> ! <decoder> ! audioconvert ! audioresample !
audio/x-raw,rate=48000,channels=2 ! identity sync=true ! tee` attached to the
source tee once per source, shared by all PCM destinations of that source.

- Codecs with packaged decoders: AAC (`avdec_aac`), MPEG-1 Layer II/III
  (`mpg123`). AC-3/E-AC-3 and others would be rejected with a clear error
  unless separately approved (licensing).
- Program/PID: default to the first audio elementary stream; an optional PID
  field covers multi-program or multi-audio streams.
- Live pacing (`sync=true`) is required; the HLS stutter fix showed that
  unpaced decode bursts break RTP receivers.
- Clock: decoded output follows the sender's PCR/timestamps; long-run drift
  against an ALSA/WASAPI device clock needs a soak test and may need
  resampling.

### 3. PCM -> MPEG-TS (class D)

`audioconvert ! <encoder> ! <parser> ! mpegtsmux alignment=7 ! udpsink|srtsink`.

- AAC-LC via `voaacenc` (already packaged for HLS) as the default; MP3 via
  `lamemp3enc` (already packaged) as an option. MPEG-1 Layer II is common
  for broadcast contribution but no packaged MP2 encoder has been confirmed.
- New UDP/SRT output fields used only when the input is PCM: codec and
  bitrate (for example 128-320 kb/s). TS inputs remain pass-through.
- Adds encoder delay (tens of milliseconds) plus mux/transport latency.

### 4. Cross-worker hop (class E)

ARC would plan one route as two linked assignments: a source-side leg that
sends internal RTP L24 (LAN) or SRT (routed/WAN networks) on a selected
interface, and a destination-side leg that receives it. This touches placement
of two coupled assignments, output fencing and ownership, failure/rollback
semantics, internal address and port allocation, interface selection, and
clock drift between two device clocks. Until then, the supported workaround
is an operator-configured RTP output on one worker plus an RTP input on the
other.

### Cross-cutting work

- **Capacity:** decode and encode cost more than PCM pass-through; capacity
  units per path should be measured on the test server rather than fixed at 2.
- **UI:** crosspoints for newly valid pairs become routable; UDP/SRT output
  forms gain codec/bitrate; TS inputs gain an optional audio PID.
- **Preview:** unchanged; PCM and TS previews already exist.
- **Tests:** generated graph-construction tests for every pair, real loopback
  tests per class, and an updated
  [validation matrix](audio-routing-validation-guide.md).
- **Licensing:** classes A-D need no new packages (`voaacenc`/`libvo-aacenc`,
  LAME, mpg123, LGPL libav decoders, `mpegtsmux`/`tsdemux` are already in
  the image). Any new codec (MP2 encode, AC-3) requires a licensing review.

## Implementation status

Implemented and deployed to the test server on 2026-12-14; operator validation is pending.
The Linux worker advertises all 50 Linux same-worker paths:

- **Planner.** `MediaPath` is now `<source kind>_to_<destination kind>`.
  The 24 previously listed paths keep their exact graphs and resource
  estimates, so existing assignments and older workers are unaffected. Other
  paths are composed from the source family (PCM or MPEG-TS), the
  destination family and a conversion (`pass_through`, `mpeg_ts_decode` or
  `mpeg_ts_encode`). Composed paths are only placed on workers that advertise
  the exact path, which a worker does when it has the adapters and the
  conversion elements. ALSA and WASAPI on one route are rejected
  (`invalid_media_profile`, HTTP 422) with guidance to chain an RTP output
  and an RTP input. 64 of 66 pairs are plannable.
- **Class A/B.** PCM -> PCM and TS -> TS reuse the existing branch graphs.
- **Class C.** Each PCM destination branch demuxes (`tsdemux`) and decodes
  AAC (`aacparse ! avdec_aac`) or MPEG audio (`mpegaudioparse !
  mpg123audiodec`) to 48 kHz stereo PCM. Inputs gain an optional `audioPid`
  (16-8190); without it the first audio stream is used. A missing PID or an
  unsupported codec fails the route with a clear error.
- **Class D.** UDP/SRT MPEG-TS outputs gain `audioCodec` (`aac` default or
  `mp3`) and `audioBitrateKbps` (default 128; AAC 32-320, MP3 standard
  rates). PCM inputs are encoded (`voaacenc ! aacparse` or `lamemp3enc !
  mpegaudioparse`) into `mpegtsmux`. MPEG-TS inputs still pass through
  unchanged and ignore these fields.
- **HLS and Icecast outputs** are removed from the domain, worker, API,
  OpenAPI and UI. They remain inputs.

Differences from the proposal above:

- Decode runs **per destination branch**, not in one shared decoded tee per
  source. This is simpler and isolates branch failures, but N PCM outputs of
  one TS input decode N times. A shared decoded tee is a Phase 7
  optimization.
- No `identity sync=true` is added after decode: TS inputs are live network
  sources, so output follows arrival timing. Long-run drift against device
  clocks still needs the soak test.
- Composed paths use 2 capacity units, the same as the previous paths, until
  decode/encode cost is measured on the test server.
- The worker's generic streaming start/recovery protocol (previously used
  only by HLS/Icecast outputs) is now unused and left in place for Phase 7
  cleanup.

## Suggested order

1. Composable planner + class A + class B, and removal of the HLS/Icecast
   outputs in the same pass.
2. Class C (TS -> PCM decode).
3. Class D (PCM -> TS encode).
4. Class E only after an explicit decision on scope.

## Decisions (operator, 2026-12-14)

1. PCM -> MPEG-TS codec: AAC-LC by default, with MP3 as an option. MPEG-1
   Layer II is not required.
2. TS -> PCM: decode the first audio stream by default, with an optional PID
   override.
3. Cross-worker routing is deferred; operators chain an RTP output on one
   worker and an RTP input on another.
4. HLS and Icecast outputs are removed in the first Phase 6 pass.
5. Any-to-any routing is Phase 6; hardening is Phase 7. Phase 5 signal
   integrations continue.