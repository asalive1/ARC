import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { DestinationFields, SourceFields, GpioMonitorPanel, SectionHeading, SidebarBrand, validGpioProviderFields, validMpegTsAudioBitrate, validMpegTsAudioPid, validSoftwareGpioDebounce, validZephyrAudioBuffer, zephyrIdentityConfirmed } from "./App";

describe("workspace headings", () => {
  it("uses only the stream URI for HLS and Icecast input networking", () => {
    const props: Parameters<typeof SourceFields>[0] = {
      kind: "input", loading: false, error: "", records: [], previewBusy: false,
      onPreview: () => {}, onDelete: async () => {}, saveError: "", onEdit: () => {},
      onCancelEdit: () => {}, validationError: "", onValidate: () => {}, onSubmit: () => {},
      name: "", onNameChange: () => {}, profileKind: "hls", onProfileKindChange: () => {},
      disabled: false, sourceDevice: "", onSourceDeviceChange: () => {},
      sourceUri: "https://example.test/live.m3u8", onSourceUriChange: () => {},
      sourceHost: "", onSourceHostChange: () => {}, sourceBindAddress: "0.0.0.0",
      onSourceBindAddressChange: () => {}, sourcePort: "5000", onSourcePortChange: () => {},
      sourcePayloadType: "96", onSourcePayloadTypeChange: () => {},
      sourceMulticastInterface: "", onSourceMulticastInterfaceChange: () => {},
      sourceTcpControlEnabled: false, onSourceTcpControlEnabledChange: () => {},
      sourceInterfaceId: "", onSourceInterfaceIdChange: () => {},
      sourceAllowedAddress: "", onSourceAllowedAddressChange: () => {},
      sourceAllowedPort: "", onSourceAllowedPortChange: () => {},
      sourceGpioPayloadType: 25, onSourceGpioPayloadTypeChange: () => {},
      sourceAudioSsrc: "", onSourceAudioSsrcChange: () => {}, sourceGpioSsrc: "",
      onSourceGpioSsrcChange: () => {}, sourceAutoRelearn: false,
      sourceSoftwarePins: [], onSourceSoftwarePinsChange: () => {},
      sourceDebounceMs: "0", onSourceDebounceMsChange: () => {},
      sourceAudioBufferMs: "500", onSourceAudioBufferMsChange: () => {},
      sourceProviderFields: [], onSourceProviderFieldsChange: () => {},
      sourceGroupOffset: "", onSourceGroupOffsetChange: () => {}, discoveryError: "",
      discovering: false, onDiscover: () => {}, onConfirmDiscovery: () => {},
      onDismissDiscovery: () => {}, sourceMode: "caller", onSourceModeChange: () => {},
      saving: false,
    };
    for (const profileKind of ["hls", "icecast"] as const) {
      const html = renderToStaticMarkup(createElement(SourceFields, { ...props, profileKind }));
      expect(html).toContain(profileKind === "hls" ? "HLS URI" : "Icecast stream URI");
      expect(html).not.toContain("Bind address");
      expect(html).not.toMatch(/<label[^>]*>UDP port/);
    }
    const rtp = renderToStaticMarkup(createElement(SourceFields, { ...props, profileKind: "rtp_l16" }));
    expect(rtp).toContain("Bind address");
    expect(rtp).toContain("UDP port");
  });

  it("edits native output devices without unrelated network fields", () => {
    const props: Parameters<typeof DestinationFields>[0] = {
      kind: "output", loading: false, error: "", records: [], onDelete: async () => {},
      saveError: "", onEdit: () => {}, onCancelEdit: () => {}, validationError: "",
      onValidate: () => {}, onSubmit: () => {}, name: "", onNameChange: () => {},
      profileKind: "wasapi_l16", onProfileKindChange: () => {}, disabled: false,
      destinationDevice: "{endpoint-id}", onDestinationDeviceChange: () => {},
      destinationAddress: "127.0.0.1", onDestinationAddressChange: () => {},
      destinationPort: "6000", onDestinationPortChange: () => {},
      destinationPayloadType: "96", onDestinationPayloadTypeChange: () => {},
      destinationPacketTime: "", onDestinationPacketTimeChange: () => {},
      destinationAudioCodec: "aac", onDestinationAudioCodecChange: () => {},
      destinationAudioBitrate: "128", onDestinationAudioBitrateChange: () => {},
      destinationMode: "caller", onDestinationModeChange: () => {}, saving: false,
    };
    const wasapi = renderToStaticMarkup(createElement(DestinationFields, props));
    expect(wasapi).toContain("Output profile");
    expect(wasapi).toContain("WASAPI endpoint ID");
    expect(wasapi).toContain("{endpoint-id}");
    expect(wasapi).not.toContain("Destination port");
    expect(wasapi).not.toContain("RTP payload type");
    expect(wasapi).not.toContain("RTP packet time (microseconds)");
    const alsa = renderToStaticMarkup(createElement(DestinationFields, {
      ...props, profileKind: "alsa_l16", destinationDevice: "hw:1,0",
    }));
    expect(alsa).toContain("ALSA device");
    expect(alsa).toContain("hw:1,0");
    expect(alsa).not.toContain("Destination port");
    const rtp = renderToStaticMarkup(createElement(DestinationFields, {
      ...props, profileKind: "rtp_l16",
    }));
    expect(rtp).toContain("Destination port");
    expect(rtp).toContain("RTP payload type");
    expect(rtp).toContain("RTP packet time (microseconds)");
    expect(rtp).not.toContain("WASAPI endpoint ID");
    const rtp24 = renderToStaticMarkup(createElement(DestinationFields, {
      ...props, profileKind: "rtp_l24", destinationPacketTime: "250",
    }));
    expect(rtp24).toContain("RTP packet time (microseconds)");
    expect(rtp24).toContain('value="250"');
    expect(rtp24).not.toContain("Audio codec");
    const udp = renderToStaticMarkup(createElement(DestinationFields, {
      ...props, profileKind: "udp_mpeg_ts",
    }));
    expect(udp).toContain("Audio codec");
    expect(udp).toContain("Audio bitrate (kbps)");
    expect(udp).not.toContain("RTP payload type");
    expect(udp).not.toContain("HLS segment location");
  });

  it("validates MPEG-TS audio PIDs and encoder bitrates", () => {
    expect(validMpegTsAudioPid("")).toBe(true);
    expect(validMpegTsAudioPid("256")).toBe(true);
    expect(validMpegTsAudioPid("15")).toBe(false);
    expect(validMpegTsAudioPid("8191")).toBe(false);
    expect(validMpegTsAudioBitrate("aac", "96")).toBe(true);
    expect(validMpegTsAudioBitrate("aac", "321")).toBe(false);
    expect(validMpegTsAudioBitrate("mp3", "192")).toBe(true);
    expect(validMpegTsAudioBitrate("mp3", "100")).toBe(false);
  });

  it("shows a centered, bold controller name without the ARC text heading", () => {
    const html = renderToStaticMarkup(createElement(SidebarBrand, { themeMode: "dark" }));
    expect(html).toContain("Audio Routing Controller");
    expect(html).toContain("text-align:center");
    expect(html).toContain("font-weight:700");
    expect(html).not.toContain(">ARC<");
    expect(html).toContain("/ARC-Light-128.png");
  });

  describe("Zephyr identity confirmation", () => {
    it("blocks saving a missing or newly observed identity until confirmation", () => {
      const observed = { sourcePort: 43210, audioSsrc: 0, gpioSsrc: 456 };
      expect(zephyrIdentityConfirmed("", "", "")).toBe(false);
      expect(zephyrIdentityConfirmed("43210", "0", "")).toBe(false);
      expect(zephyrIdentityConfirmed("43210", "0", "456", observed)).toBe(false);
      expect(zephyrIdentityConfirmed("43210", "0", "456")).toBe(true);
      expect(zephyrIdentityConfirmed("65536", "0", "456")).toBe(false);
      expect(zephyrIdentityConfirmed("43210", "4294967296", "456")).toBe(false);
      expect(zephyrIdentityConfirmed("43210", "1.5", "456")).toBe(false);
    });
  });

  it("accepts only safe nonnegative integer debounce intervals", () => {
    expect(validSoftwareGpioDebounce("0")).toBe(true);
    expect(validSoftwareGpioDebounce("20")).toBe(true);
    for (const invalid of ["", "-1", "1.5", "1e3", "9007199254740992"]) {
      expect(validSoftwareGpioDebounce(invalid)).toBe(false);
    }
  });

  it("accepts UDP audio buffer intervals from zero through 5000 ms", () => {
    for (const value of ["0", "500", "5000"]) expect(validZephyrAudioBuffer(value)).toBe(true);
    for (const value of ["", "-1", "1.5", "1e3", "5001"]) expect(validZephyrAudioBuffer(value)).toBe(false);
  });

  it("requires a configured byte value for the selected group offset", () => {
    const fields = ["", "", "", "", "", "", "52"];
    expect(validGpioProviderFields(fields, "")).toBe(true);
    expect(validGpioProviderFields(fields, "7")).toBe(true);
    expect(validGpioProviderFields(fields, "1")).toBe(false);
    expect(validGpioProviderFields(fields, "8")).toBe(false);
    expect(validGpioProviderFields(["", "", "", "", "", "", "256"], "7")).toBe(false);
    expect(validGpioProviderFields(["", "", "", "", "", "", "1.5"], "7")).toBe(false);
  });

  it("shows field validation and rejected packets without claiming unknown input state", () => {
    const snapshot = {
      sourceId: "source", sourceRevision: 1, instanceId: "instance",
      state: "warning" as const, logicalMask: 0, lastReceivedAt: "2026-12-01T12:00:00Z",
      historyDropped: 0,
      recentEvents: [{
        eventId: "bad", eventType: "zephyr_gpio_rejected", logicalState: null,
        receivedAt: "2026-12-01T12:00:01Z", attributes: { reason: "invalid field" },
      }],
      lastPacketFields: {
        receivedAt: "2026-12-01T12:00:01Z", field0: 25,
        providerFields: [0, 0, 0, 1, 0, 0, 53],
        expectedProviderFields: [null, null, null, 1, null, null, 52],
        groupFieldOffset: 7, opaque89: 32004, lengthValid: true,
      },
    };
    const html = renderToStaticMarkup(createElement(GpioMonitorPanel, { snapshot }));
    expect(html).toContain("7: 53 (group) (expected 52)");
    expect(html).toContain("4: 1 (match)");
    expect(html).toContain("packet rejected (invalid field)");
    expect(html).not.toContain("state unknown (invalid field)");
  });

  it("shows unknown rather than off when GPIO is stale", () => {
    const snapshot = {
      sourceId: "source", sourceRevision: 1, instanceId: "instance",
      state: "stale" as const, logicalMask: null, lastReceivedAt: null,
      recentEvents: [], historyDropped: 0,
    };
    const html = renderToStaticMarkup(createElement(GpioMonitorPanel, { snapshot }));
    expect(html).toContain("Pin 1: unknown");
    expect(html).not.toContain("Pin 1: off");
    expect(html).toContain("do not control physical outputs");
  });

  it("shows the logical pin mask without treating the initial baseline as a change", () => {
    const snapshot = {
      sourceId: "source", sourceRevision: 1, instanceId: "instance",
      state: "healthy" as const, logicalMask: 1, lastReceivedAt: "2026-12-01T12:00:00Z",
      recentEvents: [], historyDropped: 0,
    };
    const html = renderToStaticMarkup(createElement(GpioMonitorPanel, { snapshot }));
    expect(html).toContain("Pin 1: on");
    expect(html).toContain("Pin 2: off");
    expect(html).not.toContain("state unknown");
  });

  it("distinguishes software actions from physical GPIO", () => {
    const snapshot = {
      sourceId: "source", sourceRevision: 1, instanceId: "instance",
      state: "healthy" as const, logicalMask: 1, lastReceivedAt: "2026-12-01T12:00:00Z",
      recentEvents: [], historyDropped: 0,
      softwareOutputs: {
        mapping: [3, null, null, null, null],
        states: [null, null, null, false, null],
        recentActions: [{
          sourceEventId: "event", inputPin: 0, outputPin: 3, logicalState: false,
          receivedAt: "2026-12-01T12:00:00Z", appliedAt: "2026-12-01T12:00:00Z",
          observedPulseDurationMs: 480,
        }],
        historyDropped: 0,
      },
    };
    const html = renderToStaticMarkup(createElement(GpioMonitorPanel, { snapshot }));
    expect(html).toContain("Software output 4: off");
    expect(html).toContain("Software output 1: unknown");
    expect(html).toContain("Audio alignment is not verified");
    expect(html).toContain("No physical equipment is controlled");
    expect(html).toContain("observed input pulse: 480 ms");
  });

  it("shows page titles and subtitles for the top bar", () => {
    const workspace = renderToStaticMarkup(createElement(SectionHeading, { section: "workspace" }));
    expect(workspace).toContain("Route connections and signal flow.");
    expect(workspace).not.toContain("for this workspace");

    const admin = renderToStaticMarkup(createElement(SectionHeading, { section: "admin" }));
    expect(admin).toContain("Admin Settings");
    expect(admin).toContain("Manage system settings, security and worker diagnostics.");
  });
});
