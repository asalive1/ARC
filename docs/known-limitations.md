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

- Phase 3 Zephyr RTP/ADTS/GPIO receive and live AAC decode are not complete.
  The source profile/API/UI, domain parser, and bounded exact-sender UDP receive
  path are implemented and tested. Worker attachment, ADTS frame delivery to
  GStreamer graph descriptions, heartbeat/timing profile fields, debounce,
  pulse-duration, deterministic impairment scheduling and synthetic appsrc
  lifecycle are added; reconnect baseline reset and synthetic soak reports
  pass. Five-channel live soak, live timing, real output, hardware restart
  reconciliation and native plugin acceptance remain open.

- Event replay and WebSocket snapshot/replay are not implemented.
- Network-interface discovery is an interface contract, not a completed
  platform inventory adapter.
- Worker draining is available in the registry and planning layers, but not yet
  exposed as a complete API/UI safe-to-stop workflow.
- Backup/restore has PostgreSQL dump/restore evidence but no completed product
  backup/restore API and policy.
