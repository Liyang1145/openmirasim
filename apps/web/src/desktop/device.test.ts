import { afterEach, describe, expect, it, vi } from "vitest";

interface HookSlot {
  type: "ref" | "state" | "effect";
  value: unknown;
  cleanup?: (() => void) | void;
  deps?: unknown[];
}

interface HookInstance {
  slots: HookSlot[];
  cursor: number;
  renderFn: () => unknown;
}

const hookRuntime: { current: HookInstance | null } = { current: null };

vi.mock("react", () => ({
  useRef<T>(initialValue: T) {
    const inst = hookRuntime.current;
    if (!inst) return { current: initialValue };
    const idx = inst.cursor++;
    if (!inst.slots[idx]) {
      inst.slots[idx] = { type: "ref", value: { current: initialValue } };
    }
    return inst.slots[idx].value as { current: T };
  },
  useState<T>(initial: T | (() => T)) {
    const inst = hookRuntime.current;
    if (!inst) {
      const val = typeof initial === "function" ? (initial as () => T)() : initial;
      return [val, () => undefined] as const;
    }
    const idx = inst.cursor++;
    if (!inst.slots[idx]) {
      const val = typeof initial === "function" ? (initial as () => T)() : initial;
      inst.slots[idx] = { type: "state", value: val };
    }
    const setState = (next: T | ((prev: T) => T)) => {
      const slot = inst.slots[idx];
      const prev = slot.value as T;
      slot.value = typeof next === "function" ? (next as (p: T) => T)(prev) : next;
    };
    return [inst.slots[idx].value as T, setState] as const;
  },
  useEffect(effect: () => void | (() => void), deps?: unknown[]) {
    const inst = hookRuntime.current;
    if (!inst) return;
    const idx = inst.cursor++;
    const prev = inst.slots[idx];
    const shouldRun =
      !prev ||
      deps === undefined ||
      !prev.deps ||
      deps.length !== prev.deps.length ||
      deps.some((d, i) => !Object.is(d, prev.deps![i]));
    if (shouldRun) {
      prev?.cleanup?.();
      const cleanup = effect();
      inst.slots[idx] = { type: "effect", value: effect, cleanup, deps };
    }
  },
}));

import {
  applyDeviceInfo,
  initDeviceInsets,
  readDeviceInfo,
  syncSystemBars,
  useAndroidBackStack,
  useDeviceTheme,
} from "./device";

const mountedHooks: Array<() => void> = [];

function mountHook<T>(renderFn: () => T) {
  const inst: HookInstance = { slots: [], cursor: 0, renderFn };
  const run = (): T => {
    inst.cursor = 0;
    hookRuntime.current = inst;
    try {
      return renderFn();
    } finally {
      hookRuntime.current = null;
    }
  };
  let result = run();
  let unmounted = false;
  const unmount = () => {
    if (unmounted) return;
    unmounted = true;
    for (const slot of inst.slots) {
      if (slot.type === "effect") slot.cleanup?.();
    }
  };
  mountedHooks.push(unmount);
  return {
    get current() {
      return result;
    },
    rerender(nextFn?: () => T) {
      if (nextFn) inst.renderFn = nextFn;
      result = ((): T => {
        inst.cursor = 0;
        hookRuntime.current = inst;
        try {
          return (inst.renderFn as () => T)();
        } finally {
          hookRuntime.current = null;
        }
      })();
      return result;
    },
    unmount,
  };
}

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

function fakeMeta(initialContent: string) {
  const attrs = new Map<string, string>([
    ["name", "theme-color"],
    ["content", initialContent],
  ]);
  return {
    attrs,
    setAttribute: (k: string, v: string) => void attrs.set(k, v),
    getAttribute: (k: string) => attrs.get(k) ?? null,
  };
}

const g = globalThis as unknown as {
  window?: Record<string, unknown>;
  document?: Record<string, unknown>;
};

const originalNavigatorDescriptor = Object.getOwnPropertyDescriptor(globalThis, "navigator");

function setMockUserAgent(ua: string) {
  Object.defineProperty(globalThis, "navigator", {
    configurable: true,
    value: { userAgent: ua },
  });
}

afterEach(() => {
  while (mountedHooks.length > 0) {
    mountedHooks.pop()?.();
  }
  delete g.window;
  delete g.document;
  if (originalNavigatorDescriptor) {
    Object.defineProperty(globalThis, "navigator", originalNavigatorDescriptor);
  }
});

describe("device info & Material You bridge", () => {
  it("reads the Android bridge and writes safe areas, corners, and zero-color-mix Material You tokens", () => {
    g.window = {
      OmDevice: {
        info: () =>
          JSON.stringify({
            platform: "android",
            sdkInt: 35,
            top: 32,
            bottom: 18,
            left: 0,
            right: 44,
            cornerTop: 36,
            cornerBottom: 40,
            ime: 0,
            dark: true,
            accent: "#3366FF",
            accentHover: "#2449CC",
            accentTextDark: "#A8C7FA",
            accentTextLight: "#0B57D0",
            accentSoftDark: "rgba(168, 199, 250, 0.16)",
            accentSoftLight: "rgba(51, 102, 255, 0.12)",
            accentBorderDark: "rgba(168, 199, 250, 0.30)",
            accentBorderLight: "rgba(11, 87, 208, 0.24)",
            accentRingDark: "#8AB4F8",
            accentRingLight: "#3366FF",
          }),
      },
    };
    const info = readDeviceInfo();
    expect(info?.top).toBe(32);
    expect(info?.cornerTop).toBe(36);
    expect(info?.platform).toBe("android");

    const { root, vars } = fakeRoot();
    applyDeviceInfo(info, root, "dark");
    expect(root.dataset.platform).toBe("android");
    expect(root.dataset.deviceAccent).toBe("true");
    expect(vars.get("--sa-top")).toBe("32px");
    expect(vars.get("--sa-bottom")).toBe("18px");
    expect(vars.get("--sa-left")).toBe("0px");
    expect(vars.get("--sa-right")).toBe("44px");
    expect(vars.get("--sa-corner-top")).toBe("36px");
    expect(vars.get("--sa-corner-bottom")).toBe("40px");
    expect(vars.get("--sa-ime")).toBe("0px");
    expect(root.dataset.imeOpen).toBe("false");

    // 8-var Material You bridge + resolved dark accent vars
    expect(vars.get("--device-accent")).toBe("#3366FF");
    expect(vars.get("--device-accent-hover")).toBe("#2449CC");
    expect(vars.get("--device-accent-soft")).toBe("rgba(168, 199, 250, 0.16)");
    expect(vars.get("--device-accent-border")).toBe("rgba(168, 199, 250, 0.30)");
    expect(vars.get("--device-accent-text-dark")).toBe("#A8C7FA");
    expect(vars.get("--device-accent-text-light")).toBe("#0B57D0");
    expect(vars.get("--device-accent-ring-dark")).toBe("rgba(138, 180, 248, 0.48)");
    expect(vars.get("--device-accent-ring-light")).toBe("rgba(51, 102, 255, 0.36)");
    expect(vars.get("--accent")).toBe("#3366FF");
    expect(vars.get("--accent-hover")).toBe("#2449CC");
    expect(vars.get("--accent-soft")).toBe("rgba(168, 199, 250, 0.16)");
    expect(vars.get("--accent-border")).toBe("rgba(168, 199, 250, 0.30)");
    expect(vars.get("--accent-text")).toBe("#A8C7FA");

    // Switch to light theme
    applyDeviceInfo(info, root, "light");
    expect(vars.get("--accent-text")).toBe("#0B57D0");
    expect(vars.get("--accent-soft")).toBe("rgba(51, 102, 255, 0.12)");
    expect(vars.get("--accent-border")).toBe("rgba(11, 87, 208, 0.24)");
    expect(vars.get("--device-accent-soft")).toBe("rgba(51, 102, 255, 0.12)");
    expect(vars.get("--device-accent-border")).toBe("rgba(11, 87, 208, 0.24)");

    // Never uses color-mix()
    for (const val of vars.values()) {
      expect(val).not.toContain("color-mix");
    }

    // Clear all properties when bridge info is null
    applyDeviceInfo(null, root);
    expect(vars.has("--sa-top")).toBe(false);
    expect(vars.has("--sa-corner-top")).toBe(false);
    expect(vars.has("--sa-ime")).toBe(false);
    expect(root.dataset.imeOpen).toBeUndefined();
    expect(vars.has("--accent")).toBe(false);
    expect(vars.has("--accent-text")).toBe(false);
    expect(vars.has("--device-accent")).toBe(false);
    expect(vars.has("--device-accent-border")).toBe(false);
    expect(root.dataset.deviceAccent).toBeUndefined();
  });

  it("derives pure-JS fallback accent tones without color-mix() when only accent hex is provided", () => {
    const { root, vars } = fakeRoot();
    applyDeviceInfo({ accent: "#3366FF" }, root, "dark");
    expect(vars.get("--device-accent")).toBe("#3366FF");
    expect(vars.get("--device-accent-hover")).toMatch(/^#[0-9A-F]{6}$/);
    expect(vars.get("--device-accent-soft")).toBe("rgba(51, 102, 255, 0.16)");
    expect(vars.get("--device-accent-border")).toMatch(/^rgba\(\d+, \d+, \d+, 0\.3\)$/);
    expect(vars.get("--accent-text")).toMatch(/^#[0-9A-F]{6}$/);
    for (const val of vars.values()) {
      expect(val).not.toContain("color-mix");
    }
  });

  it("handles missing bridge, empty/invalid JSON, and rejects malformed accent values", () => {
    g.window = {};
    expect(readDeviceInfo()).toBeNull();

    g.window = { OmDevice: { info: () => "{}" } };
    expect(readDeviceInfo()).toBeNull();

    g.window = { OmDevice: { info: () => "not-json" } };
    expect(readDeviceInfo()).toBeNull();

    g.window = { OmDevice: { info: () => "[]" } };
    expect(readDeviceInfo()).toBeNull();

    const { root, vars } = fakeRoot();
    applyDeviceInfo(
      {
        accent: "red;}",
        accentSoftDark: "expression(alert(1))",
        top: -5,
      },
      root,
    );
    expect(vars.has("--sa-top")).toBe(false);
    expect(vars.has("--accent")).toBe(false);
    expect(vars.has("--accent-text")).toBe(false);
    expect(vars.has("--device-accent")).toBe(false);
  });
});

describe("IME double-lift deduction & native fast-path", () => {
  it("deducts WebView viewport shrink from raw IME height while keeping data-ime-open true", () => {
    const win: Record<string, unknown> = { innerWidth: 412, innerHeight: 915 };
    g.window = win;
    const { root, vars } = fakeRoot();

    // Baseline recorded when IME is closed
    applyDeviceInfo({ top: 32, bottom: 20, ime: 0 }, root);
    expect(vars.get("--sa-ime")).toBe("0px");
    expect(root.dataset.imeOpen).toBe("false");

    // Case 1: API 30+ stripped IME insets -> WebView did NOT shrink
    applyDeviceInfo({ top: 32, bottom: 20, ime: 300 }, root);
    expect(vars.get("--sa-ime")).toBe("300px");
    expect(root.dataset.imeOpen).toBe("true");

    // Case 2: Chromium M139+ / OEM already shrank innerHeight by 300dp -> effective IME becomes 0px
    win.innerHeight = 615;
    applyDeviceInfo({ top: 32, bottom: 20, ime: 300 }, root);
    expect(vars.get("--sa-ime")).toBe("0px");
    expect(root.dataset.imeOpen).toBe("true");

    // Case 3: Partial shrink by 110dp -> effective IME compensates only the remaining 190dp
    win.innerHeight = 805;
    applyDeviceInfo({ top: 32, bottom: 20, ime: 300 }, root);
    expect(vars.get("--sa-ime")).toBe("190px");
    expect(root.dataset.imeOpen).toBe("true");

    // Case 4: Orientation change resets baseline so landscape height isn't misread as shrink
    win.innerWidth = 915;
    win.innerHeight = 412;
    applyDeviceInfo({ top: 24, bottom: 16, ime: 220 }, root);
    expect(vars.get("--sa-ime")).toBe("220px");
    expect(root.dataset.imeOpen).toBe("true");
  });

  it("wires window.__omSetIme fast-path during initDeviceInsets with shrink deduction", () => {
    const { root, vars } = fakeRoot();
    const requestInsets = vi.fn();
    const win: Record<string, unknown> = {
      innerWidth: 412,
      innerHeight: 900,
      OmDevice: {
        info: () => JSON.stringify({ platform: "android", top: 34, bottom: 20, ime: 0 }),
        requestInsets,
      },
    };
    g.window = win;
    g.document = { documentElement: root };

    initDeviceInsets();
    expect(root.dataset.platform).toBe("android");
    expect(vars.get("--sa-top")).toBe("34px");
    expect(requestInsets).toHaveBeenCalledTimes(1);
    expect(typeof win.__omSetIme).toBe("function");

    const setIme = win.__omSetIme as (rawImeDp: number) => void;
    // Frame with no shrink
    setIme(150.4);
    expect(vars.get("--sa-ime")).toBe("150.4px");
    expect(root.dataset.imeOpen).toBe("true");

    // Frame with 100dp WebView shrink
    win.innerHeight = 800;
    setIme(260);
    expect(vars.get("--sa-ime")).toBe("160px");
    expect(root.dataset.imeOpen).toBe("true");

    // Close keyboard
    win.innerHeight = 900;
    setIme(0);
    expect(vars.get("--sa-ime")).toBe("0px");
    expect(root.dataset.imeOpen).toBe("false");
  });
});

describe("initDeviceInsets Mobile Web fallback & Android UA detection", () => {
  it("sets data-platform=android on Android UA and tracks IME via visualViewport fallback", () => {
    setMockUserAgent(
      "Mozilla/5.0 (Linux; Android 15; Pixel 9) AppleWebKit/537.36 Chrome/134.0.0.0 Mobile Safari/537.36",
    );
    const { root, vars } = fakeRoot();
    const listeners = new Map<string, Array<() => void>>();
    const vv = {
      height: 850,
      offsetTop: 0,
      addEventListener: vi.fn((type: string, cb: () => void) => {
        const list = listeners.get(type) ?? [];
        list.push(cb);
        listeners.set(type, list);
      }),
    };
    g.window = {
      innerWidth: 412,
      innerHeight: 850,
      visualViewport: vv,
    };
    g.document = { documentElement: root };

    initDeviceInsets();
    expect(root.dataset.platform).toBe("android");
    expect(vars.get("--sa-ime")).toBe("0px");
    expect(root.dataset.imeOpen).toBe("false");
    expect(vv.addEventListener).toHaveBeenCalledWith("resize", expect.any(Function));

    // Small URL-bar delta (<= 100px) should not mark IME open
    vv.height = 790;
    listeners.get("resize")?.forEach((cb) => cb());
    expect(vars.get("--sa-ime")).toBe("0px");
    expect(root.dataset.imeOpen).toBe("false");

    // Soft keyboard opens (> 100px delta)
    vv.height = 530;
    listeners.get("resize")?.forEach((cb) => cb());
    expect(vars.get("--sa-ime")).toBe("320px");
    expect(root.dataset.imeOpen).toBe("true");

    // Calling applyDeviceInfo(null) during window.resize does not wipe visualViewport IME
    applyDeviceInfo(null, root);
    expect(vars.get("--sa-ime")).toBe("320px");
    expect(root.dataset.imeOpen).toBe("true");

    // Calling initDeviceInsets again on same visualViewport does not duplicate listeners
    initDeviceInsets();
    expect(listeners.get("resize")?.length).toBe(1);
  });
});

describe("syncSystemBars", () => {
  it("updates all theme-color meta tags and invokes OmDevice.setSystemBars", () => {
    const metaDefault = fakeMeta("#111626");
    const metaLight = fakeMeta("#e8eef7");
    const setSystemBars = vi.fn();
    g.window = { OmDevice: { info: () => "{}", setSystemBars } };
    g.document = {
      querySelectorAll: () => [metaDefault, metaLight],
    };

    syncSystemBars("light");
    expect(metaDefault.getAttribute("content")).toBe("#e8eef7");
    expect(metaLight.getAttribute("content")).toBe("#e8eef7");
    expect(setSystemBars).toHaveBeenCalledWith(true);

    syncSystemBars("dark");
    expect(metaDefault.getAttribute("content")).toBe("#111626");
    expect(metaLight.getAttribute("content")).toBe("#111626");
    expect(setSystemBars).toHaveBeenCalledWith(false);
  });

  it("creates a theme-color meta tag if missing and supports setSystemBarAppearance fallback", () => {
    const appended: unknown[] = [];
    const createdMeta = fakeMeta("");
    const setSystemBarAppearance = vi.fn();
    g.window = { OmDevice: { info: () => "{}", setSystemBarAppearance } };
    g.document = {
      querySelectorAll: () => [],
      head: { appendChild: (el: unknown) => appended.push(el) },
      createElement: () => createdMeta,
    };

    syncSystemBars("dark");
    expect(appended).toHaveLength(1);
    expect(createdMeta.getAttribute("content")).toBe("#111626");
    expect(setSystemBarAppearance).toHaveBeenCalledWith(false);
  });
});

describe("useAndroidBackStack", () => {
  it("runs handlers in LIFO order, updates closures in place, and cleans up on unmount", () => {
    const win: Record<string, unknown> = {};
    g.window = win;

    const calls: string[] = [];
    let rootConsumes = false;
    let modalConsumes = true;

    const rootHook = mountHook(() =>
      useAndroidBackStack(() => {
        calls.push("root");
        return rootConsumes;
      }),
    );
    const modalHook = mountHook(() =>
      useAndroidBackStack(() => {
        calls.push("modal");
        return modalConsumes;
      }),
    );

    const handleBack = () => (win.__omHandleBack as (() => boolean) | undefined)?.() ?? false;

    // Modal runs first and consumes the event
    expect(handleBack()).toBe(true);
    expect(calls).toEqual(["modal"]);

    // Re-rendering root must NOT move it above modal in the LIFO stack
    calls.length = 0;
    rootConsumes = true;
    rootHook.rerender();
    expect(handleBack()).toBe(true);
    expect(calls).toEqual(["modal"]);

    // When modal declines, falls through to updated root handler
    calls.length = 0;
    modalConsumes = false;
    expect(handleBack()).toBe(true);
    expect(calls).toEqual(["modal", "root"]);

    // When both decline, returns false so Android calls moveTaskToBack(false)
    calls.length = 0;
    rootConsumes = false;
    expect(handleBack()).toBe(false);
    expect(calls).toEqual(["modal", "root"]);

    // Unmounting modal leaves only root
    calls.length = 0;
    modalHook.unmount();
    rootConsumes = true;
    expect(handleBack()).toBe(true);
    expect(calls).toEqual(["root"]);

    // Unmounting last handler cleans up window.__omHandleBack
    rootHook.unmount();
    expect(win.__omHandleBack).toBeUndefined();
  });
});

describe("useDeviceTheme", () => {
  it("requests insets on mount, tracks om-device & visibilitychange updates, and cleans up", () => {
    const { root, vars } = fakeRoot();
    let dark = true;
    let top = 28;
    const requestInsets = vi.fn();
    const winListeners = new Map<string, Set<() => void>>();
    const docListeners = new Map<string, Set<() => void>>();

    g.window = {
      OmDevice: {
        info: () => JSON.stringify({ platform: "android", top, dark }),
        requestInsets,
      },
      addEventListener: (type: string, cb: () => void) => {
        if (!winListeners.has(type)) winListeners.set(type, new Set());
        winListeners.get(type)!.add(cb);
      },
      removeEventListener: (type: string, cb: () => void) => {
        winListeners.get(type)?.delete(cb);
      },
    };
    g.document = {
      documentElement: root,
      visibilityState: "visible",
      addEventListener: (type: string, cb: () => void) => {
        if (!docListeners.has(type)) docListeners.set(type, new Set());
        docListeners.get(type)!.add(cb);
      },
      removeEventListener: (type: string, cb: () => void) => {
        docListeners.get(type)?.delete(cb);
      },
    };

    const hook = mountHook(() => useDeviceTheme());
    expect(hook.current).toBe("dark");
    expect(vars.get("--sa-top")).toBe("28px");
    expect(requestInsets).toHaveBeenCalledTimes(1);

    // Simulate OS night mode & inset change
    dark = false;
    top = 42;
    winListeners.get("om-device")?.forEach((cb) => cb());
    expect(hook.rerender()).toBe("light");
    expect(vars.get("--sa-top")).toBe("42px");

    // Simulate returning to foreground
    docListeners.get("visibilitychange")?.forEach((cb) => cb());
    expect(requestInsets).toHaveBeenCalledTimes(2);

    hook.unmount();
    expect(winListeners.get("om-device")?.size ?? 0).toBe(0);
    expect(docListeners.get("visibilitychange")?.size ?? 0).toBe(0);
  });
});
