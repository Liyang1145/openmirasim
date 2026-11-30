import { describe, expect, it } from "vitest";
import { isConnectCode, splitConnectCode, withInvite } from "./tauriBridge";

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

  it("refuses a damaged code", () => {
    expect(() => splitConnectCode("omc1.%%%")).toThrow();
  });
});
