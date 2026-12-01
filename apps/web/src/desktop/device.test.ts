import { afterEach, describe, expect, it } from "vitest";
import { applyDeviceInfo, readDeviceInfo } from "./device";

/** A stand-in for an element's inline style and dataset (tests run without a DOM). */
function fakeRoot() {
  const vars = new Map<string, string>();
  const root = {
    style: {
      setProperty: (k: string, v: string) => void vars.set(k, v),
      removeProperty: (k: string) => void vars.delete(k),
    },
    dataset: {} as Record<string, string>,
  };
  return { root: root as unknown as HTMLElement, vars };
}

const g = globalThis as unknown as { window?: unknown };

afterEach(() => {
  delete g.window;
});

describe("device info", () => {
  it("reads the Android bridge and writes CSS variables", () => {
    g.window = {
      OmDevice: { info: () => JSON.stringify({ top: 32, bottom: 18, cornerBottom: 40, dark: true, accent: "#3366FF" }) },
    };
    const info = readDeviceInfo();
    expect(info?.top).toBe(32);
    const { root, vars } = fakeRoot();
    applyDeviceInfo(info, root);
    expect(vars.get("--sa-top")).toBe("32px");
    expect(vars.get("--sa-corner-bottom")).toBe("40px");
    expect(vars.get("--accent")).toBe("#3366FF");
    applyDeviceInfo(null, root);
    expect(vars.has("--sa-top")).toBe(false);
    expect(vars.has("--accent")).toBe(false);
  });

  it("has nothing to read without the bridge, and ignores a malformed accent", () => {
    g.window = {};
    expect(readDeviceInfo()).toBeNull();
    const { root, vars } = fakeRoot();
    applyDeviceInfo({ accent: "red;}" }, root);
    expect(vars.has("--accent")).toBe(false);
  });
});
