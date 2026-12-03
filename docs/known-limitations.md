# Known Limitations

**Status:** Updated 2026-12-02 for the experimental validation-fix deployment.

## External acceptance still open

- Native ALSA hardware, RTP/SRT and physical destination soak evidence remain
  operator-owned acceptance tasks.
- The SRT receiver at `192.168.50.212:9005` may return UDP port-unreachable;
  end-to-end SRT route delivery cannot be claimed until the receiver is available.
- Public DNS, trusted TLS issuance/renewal, certificate rotation and coordinated
  worker credential rotation/revocation require real infrastructure.
- Native Linux AMD64/ARM64 and Windows x64 media smoke tests and exact
  release-artifact license/SBOM closure remain open.
- Multi-instance execution/reconnect, exhausted/manual recovery and native
  cleanup/media acceptance remain open.

## Deliberately deferred Phase 2 behavior

- Destination locks and multi-user synchronization.
- Granular route permissions and force execution.
- User-facing undo and general rollback of arbitrary route changes.
- Scheduling and temporary preview scheduling are not routing functions.

## Implementation limitations

- Phase 4 UDP/SRT pass-through corrections are source-tree only, not deployed.
  Isolated tests verify exact encoded bytes, single/shared graphs, restart,
  mixed-output fan-out, sibling Stop isolation and generated UDP AAC preview.
  The new byte-transport tests also pass with existing packaged worker
  libraries, without changing production plugins. This does not establish
  live endpoint, WAN, loss/recovery or soak acceptance.
- Source-tree HLS output and HTTP input graphs now pass generated-media
  tests, but are not packaged/deployed. Idle HLS output now remains Starting
  until real audio arrives or the operator stops it; protocol 3 reports actual
  readiness with session/generation fencing. Single/shared delayed audio,
  pending Stop, short-gap recovery and failed-output isolation are tested.
  With the Debian GStreamer 1.22.0 test plugins, an unwritable HLS fragment
  can emit a data-before-segment warning and a `gst_segment_to_running_time`
  critical; the same failure also reproduced with Debian GStreamer 1.26.2.
  The failure reproduces in a standalone GStreamer graph
  without ARC; `G_DEBUG=fatal-criticals` terminates the process. This
  failure path is not yet resolved, and passing the isolation test without
  fatal diagnostics does not establish warning-free or crash-safe operation.
  WAN/long-loss/web-server recovery and soak acceptance remain open.
  API and worker require a coordinated protocol upgrade. HLS writes worker-local files, not an HTTP
  endpoint; use a writable directory and separate web server. Segment paths
  must contain one `%05d` or `%d` placeholder and end in `.ts`. Stop does not
  finalize a VOD playlist.
- Shared HTTP/Icecast-profile AAC ADTS, MP3 and Ogg/Opus inputs decode
  to nonzero RTP PCM. MP3 and Ogg/Opus publishing now round-trip through an
  isolated real Icecast server in single/shared graphs, including authentication,
  special-character passwords, same-mount restart and sibling isolation.
  Startup stays Starting until the first successful send; authentication failure
  from a real Icecast server reaches Failed through protocol 3. AAC publishing is explicitly unavailable
  by user choice pending a compatible publisher; AAC inputs/HLS are unaffected.
  Continuous post-start HLS/Icecast status and automatic recovery from recognized
  transient Icecast connection errors are source-only. Retry scheduling pauses
  when the worker control session is disconnected and restarts its delay on
  reconnect; an already-running recovery may still finish. Cross-platform
  durable output ownership is designed but not implemented. Recognized Shout
  login and unrecognized failures are terminal.
  A 401 during the Shout protocol probe can instead appear as a retryable socket
  error, so terminal authentication handling is not guaranteed for all servers
  or proxies. Reconnect reconciliation no longer restarts a durably Failed
  streaming assignment or clears an existing recovery failure. Streaming
  status and retries wait for assignment reconciliation, which also removes
  stopped streams from tracking only after successful local Stop. This does
  not implement disconnected output ownership. A recovering worker also
  remains unavailable for new placement until the current control session's
  assignment reconciliation succeeds. An isolated
  PostgreSQL/API/GStreamer reconnect test verifies that actual HLS readiness
  remains gated until assignment recovery is confirmed. No new
  publishing plugins or images have been packaged/deployed. Live metadata,
  WAN/server outage and soak acceptance remain open.
  RTP L16 to ALSA/WASAPI now converts network-order PCM to S16LE and requires
  the matching Linux/ALSA or Windows/WASAPI worker and backend. Isolated
  source-tree tests check PCM bytes in single/shared graphs and the ALSA
  software `null` sink; these do not prove physical-device or Windows WASAPI
  operation. Native sinks can start before media arrives, so startup alone does
  not confirm playback. ALSA-to-ALSA shared fan-out is supported, but ALSA-to-WASAPI
  and ALSA-to-UDP MPEG-TS are rejected rather than promising unavailable
  graphs. No WASAPI input routing path is implemented. Native hardware tests
  and reviewed packaging remain open; these changes are not deployed.
  The worker builds natively on Windows x86-64 and parses real WASAPI sink
  graphs without opening hardware. The source-tree UI now edits WASAPI endpoint
  IDs independently of input devices. No Windows runtime package, compatible
  live protocol-3 API, or Windows process fencing exists yet.
- The deployed validation-fix candidate adds compact input rows, top-bar page
  headings, input-header preview buttons in both grids, and automatic
  configuration validation on UI save. Worker assignment diagnostics move to
  Admin Settings; scheduling remains required behind the scenes. API clients
  may retain the draft workflow by omitting `validateOnSave`.
- The operator-approved alternate Zephyr GPIO PT 99 is explicit and opt-in;
  PT 25 remains the default. Distinct SSRCs and the 13-byte payload profile
  remain required. The observed 15-byte ancillary packets are not GPIO. In the
  confirmed alternate PT 99 envelope they do not alter GPIO state or heartbeat.
- Preview conversion cannot recover media that is not reaching the worker or
  invent support for an unknown format. Live Master Station packets arrive on
  `enp7s0`; explicitly choosing that interface produced decoded PCM for a
  65-second probe. The Detroit TCP stream mixes ADTS with RTP control records:
  the opt-in matching-identity control filter also passed a 65-second PCM
  probe. Existing catalog settings are unchanged until edited. These probes
  do not prove authenticated browser playback or a sustained soak.
  The deployed candidate reports explicit preview failure reasons rather than an empty
  close frame (1005), plus a 15-second no-decoded-audio timeout.
- Receive-clock GPIO scheduling is not decoded-audio alignment. Source-only
  scheduling now retains future zero-debounce and multiple eligible edges,
  bounds queued actions, and invalidates synchronized actions on audio
  discontinuity. Clock-loss behavior and measured alignment remain open;
  these changes are not deployed.
- The deployed software-only GPIO mapping is opt-in and not yet live-validated.
  Optional debounce and provisional receive-clock timing are deployed, but
  decoded-audio alignment is not implemented. Output state and the last 32 actions are volatile;
  no physical output or Device Server is controlled. Timing acceptance remains
  open and loss of GPIO state is reported as unknown, not as an OFF action.
- The deployed pulse-duration candidate reports monotonic input packet
  arrival intervals, not output pulse duration or audio alignment. Incomplete
  pairs across a discontinuity are not reported. Pulse generation and
  retrigger policies remain unimplemented.
- The deployed candidate adds stable-state software GPIO debounce, but it
  remains arrival-timed and is not synchronized to decoded audio.
- The deployed candidate can validate configured GPIO bytes and a selected
  group offset, but all checks default to disabled because actual provider
  values and the group field remain unverified.
- Provisional audio RTP frame timestamps in the source-tree receiver are not
  used to schedule decoded audio or GPIO. Packet timestamp semantics need live
  verification; ambiguous reassembly produces an unknown timestamp.
- The deployed UDP audio buffer uses GStreamer pipeline timing. The worker
  adds receive-clock RTP scheduling for software GPIO, but it has not
  been correlated with measured decoded playout; live timing acceptance remains
  open. Effective delay and buffer fill are not exposed as metrics, and overload
  can increase latency or drop audio.
- Deployed rolling Zephyr ADTS bitrate warnings are worker logs only, not
  operator-visible health.
- The deployed read-only GPIO monitor requires exactly one connected capable
  worker and an active UDP receiver. It stores only the most recent 32 events
  in worker memory and cannot control physical outputs. Live validation is pending. TCP GPIO
  remains unsupported.
- The experimentally deployed Zephyr TCP input is audio-only and supports the observed
  48 kHz stereo AAC-LC ADTS stream. TCP GPIO and alternate codecs remain
  unverified and unsupported.
- Zephyr discovery requires one compatible connected worker and both audio and
  GPIO. Confirmed profiles can relearn from the configured IP, which is not
  authentication. Relearning is runtime-only; a restart may require another
  observation window. Discovery is interrupted by route/preview starts and is
  unavailable while previews or assignment recovery are active. Live sender
  verification remains open.
- Phase 3 Zephyr audio receive is experimentally deployed to the test host.
  Cross-packet ADTS extraction, duplicate GPIO rejection and synthetic
  AAC-to-RTP L16 with nonzero PCM are tested in an isolated container; an
  isolated check of the packaged decoder also produced nonzero RTP payload.
  The operator reported good live TCP input audio on 2026-12-01; live UDP
  routing and the TCP soak remain unverified. Bind readiness, receiver
  failure propagation, shutdown confirmation and restart have isolated tests,
  but deployed and multi-channel operation remain unverified. GPIO transitions
  can drive only opt-in software outputs; debounce, pulse and synchronized timing
  helpers are not fully integrated. Deployed receiver changes monitor heartbeat deadlines and
  emit unknown-state discontinuities, which the read-only UI monitor can show.
  A short UDP test exercises
  five independently configured receivers, sequence impairments, malformed
  packets and GPIO transitions, but uses placeholder ADTS frames. A separate
  short isolated test verifies five concurrent AAC-to-RTP decoded outputs.
  The impairment summary counts planned actions and is not soak evidence.
  A scheduled sender executes impairments and reports successful sends. An
  isolated five-channel loopback media soak passed for 60 minutes; it did not
  exercise the control plane, live hardware, input-loss metrics, nonfatal
  decoder errors or GPIO execution timing. Live timing and native plugin
  acceptance remain open.
  Audio queue overload drops new ADTS frames with a warning and a receiver
  counter; the counter is not exposed as a live metric. The deployed change
  disables GPIO on queue overflow until source restart and queues a discontinuity after earlier
  events without blocking audio; the monitor reports GPIO as disabled. The
  deployed worker also bounds appsrc's queued
  audio; drops are logged, not exposed as live metrics, and live Zephyr route
  validation remains open. This bound does not include buffers already in
  downstream elements. The deployed worker also marks decoder input
  discontinuous after receiver-queue drops; live overload validation remains
  open.
- The GitHub Actions media tests cover Zephyr, not the full GStreamer suite,
  and use distribution test plugins rather than the packaged worker's custom
  FFmpeg build. A full-suite Ubuntu 24.04 run hung in the existing SRT caller
  preview-disconnection test. CI does not replace packaged-image, live sender
  or soak validation.

- Event replay and WebSocket snapshot/replay are not implemented.
- Network-interface discovery is an interface contract, not a completed
  platform inventory adapter.
- Worker draining is available in the registry and planning layers, but not yet
  exposed as a complete API/UI safe-to-stop workflow.
- Backup/restore has PostgreSQL dump/restore evidence but no completed product
  backup/restore API and policy.
