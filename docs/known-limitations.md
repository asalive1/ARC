# Known Limitations

**Status:** Updated 2026-11-30 for Phase 1 and the current Phase 2 routing closeout.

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

- The deployed software-only GPIO mapping is opt-in and not yet live-validated.
  It applies arrival-time transitions without debounce, pulse processing or
  audio synchronization. Output state and the last 32 actions are volatile;
  no physical output or Device Server is controlled. Timing acceptance remains
  open and loss of GPIO state is reported as unknown, not as an OFF action.
- The source-tree pulse-duration candidate reports monotonic input packet
  arrival intervals, not output pulse duration or audio alignment. Incomplete
  pairs across a discontinuity are not reported. Pulse generation and
  retrigger policies remain unimplemented; this candidate is not yet deployed.
- The source-tree candidate adds stable-state software GPIO debounce, but it
  remains arrival-timed, is not synchronized to audio, and is not deployed.
- The source-tree candidate can validate configured GPIO bytes and a selected
  group offset, but all checks default to disabled because actual provider
  values and the group field remain unverified. It is not deployed.
- Provisional audio RTP frame timestamps in the source-tree receiver are not
  used to schedule decoded audio or GPIO. Packet timestamp semantics need live
  verification; ambiguous reassembly produces an unknown timestamp.
- The undeployed UDP audio buffer uses GStreamer pipeline timing. The source
  tree now adds receive-clock RTP scheduling for software GPIO, but it has not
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
