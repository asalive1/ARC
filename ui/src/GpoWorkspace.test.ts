import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { emptyGpoForm, formatGpoNumber, gpoFormToInput, SignalEventList } from "./GpoWorkspace";

describe("GPO configuration", () => {
  it("builds TCP and UDP drivers and omits blank optional fields", () => {
    const form = {
      ...emptyGpoForm, friendlyName: " Go To Break ", address: "192.168.50.214", port: "5000",
      highMessage: "GPI 5 ON", lowMessage: "GPI 5 OFF",
    };
    expect(gpoFormToInput(form)).toEqual({
      friendlyName: "Go To Break", enabled: true, pulseDurationMs: 500,
      driver: { kind: "tcp_message", address: "192.168.50.214", port: 5000, highMessage: "GPI 5 ON", lowMessage: "GPI 5 OFF", lineEnding: "none" },
    });
    expect(gpoFormToInput({ ...form, transport: "udp_message", automationNumber: "007", pulseMessage: "P", lineEnding: "crlf" })).toMatchObject({
      automationNumber: "007", driver: { kind: "udp_message", pulseMessage: "P", lineEnding: "crlf" },
    });
  });

  it("rejects quoted names, zero numbers, and out-of-range pulses and ports", () => {
    const valid = { ...emptyGpoForm, friendlyName: "A", address: "10.0.0.1", port: "1", highMessage: "H", lowMessage: "L" };
    expect(typeof gpoFormToInput(valid)).toBe("object");
    for (const change of [{ friendlyName: "it's" }, { automationNumber: "000" }, { automationNumber: "1234567890" },
      { pulseDurationMs: "9" }, { port: "65536" }, { lowMessage: "" }]) {
      expect(typeof gpoFormToInput({ ...valid, ...change })).toBe("string");
    }
  });

  it("shows routing numbers padded and lists failed events", () => {
    expect(formatGpoNumber("7")).toBe("007");
    expect(formatGpoNumber("1234")).toBe("1234");
    const html = renderToStaticMarkup(createElement(SignalEventList, { events: [{
      id: "e1", occurredAt: "2026-12-14T12:00:00Z", origin: "automation", eventType: "gpo_dispatch",
      gpoOutputId: "g1", gpoOutputName: "Go To Break", action: "pulse", outcome: "failed",
      code: "gpo_delivery_timeout", correlationId: "c1", detail: {},
    }] }));
    expect(html).toContain("Go To Break");
    expect(html).toContain("gpo_delivery_timeout");
  });
});