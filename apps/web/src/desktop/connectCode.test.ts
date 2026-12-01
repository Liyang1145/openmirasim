import { describe, expect, it } from "vitest";
import { isConnectCode, normalizeServerUrl, splitConnectCode, withInvite } from "./tauriBridge";

// A code as om-tunnel encodes it: base64url (no padding) of its JSON.
const code = "omc1." + btoa(JSON.stringify({ v: 1, gw: "wss://gw.example.com", host: "abc", pk: "AAAA" }))
  .replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");

describe("connection codes", () => {
  it("carries an invite and gives it back", () => {
    expect(isConnectCode(code)).toBe(true);
    expect(isConnectCode("http://127.0.0.1:4939")).toBe(false);
    expect(splitConnectCode(code)).toEqual({ base: code, invite: null });
    const paired = withInvite(code, "omi_123");
    expect(paired).not.toEqual(code);
    expect(splitConnectCode(paired)).toEqual({ base: code, invite: "omi_123" });
  });

  it("refuses a damaged or non-object code", () => {
    expect(() => splitConnectCode("omc1.%%%")).toThrow();
    expect(() => splitConnectCode("omc1." + btoa("null"))).toThrow();
    expect(() => splitConnectCode("omc1." + btoa("[]"))).toThrow();
  });

  it("rejects credentials, query strings, and fragments in server URLs", () => {
    expect(normalizeServerUrl("https://space.example.com/")).toBe("https://space.example.com");
    expect(() => normalizeServerUrl("https://user:pass@space.example.com")).toThrow();
    expect(() => normalizeServerUrl("https://space.example.com?x=1")).toThrow();
    expect(() => normalizeServerUrl("https://space.example.com#join=omi_abc")).toThrow();
  });
});
