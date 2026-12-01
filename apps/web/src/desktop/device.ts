/**
 * What the device tells the UI: safe areas, display cutouts, screen corner radii,
 * smooth IME height (with double-IME shrink deduction), dark mode, Material You
 * accent tones (zero `color-mix()`), system bar contrast sync, and Android Back stack.
 *
 * The Android shell provides `window.OmDevice` and fires `om-device` when insets or
 * configuration change; elsewhere CSS `env(safe-area-inset-*)`, `visualViewport`,
 * and `prefers-color-scheme` stand in.
 */
import { useEffect, useRef, useState } from "react";

export interface DeviceInfo {
  top?: number;
  bottom?: number;
  left?: number;
  right?: number;
  cornerTop?: number;
  cornerBottom?: number;
  ime?: number;
  imeOpen?: boolean;
  dark?: boolean;
  platform?: "android" | "ios" | "web" | (string & {});
  sdkInt?: number;
  accent?: string;
  accentHover?: string;
  accentTextDark?: string;
  accentTextLight?: string;
  accentSoftDark?: string;
  accentSoftLight?: string;
  accentBorderDark?: string;
  accentBorderLight?: string;
  accentRingDark?: string;
  accentRingLight?: string;
}

interface DeviceBridge {
  info: () => string;
  requestInsets?: () => void;
  setSystemBars?: (light: boolean) => void;
  setSystemBarAppearance?: (lightBars: boolean) => void;
}

interface OmWindow {
  OmDevice?: DeviceBridge;
  __omSetIme?: (rawImeDp: number) => void;
  __omHandleBack?: () => boolean;
  innerHeight?: number;
  innerWidth?: number;
  visualViewport?: VisualViewport | null;
  matchMedia?: (query: string) => MediaQueryList;
  addEventListener?: (type: string, listener: EventListenerOrEventListenerObject) => void;
  removeEventListener?: (type: string, listener: EventListenerOrEventListenerObject) => void;
}

const DARK_THEME_COLOR = "#111626";
const LIGHT_THEME_COLOR = "#e8eef7";

const ACCENT_CSS_VARS = [
  "--device-accent",
  "--device-accent-hover",
  "--device-accent-soft",
  "--device-accent-border",
  "--device-accent-text-dark",
  "--device-accent-text-light",
  "--device-accent-ring-dark",
  "--device-accent-ring-light",
  "--accent",
  "--accent-hover",
  "--accent-soft",
  "--accent-border",
  "--accent-text",
  "--accent-ring",
] as const;

const HEX_COLOR_RE = /^#[0-9a-fA-F]{6}$/;
const RGBA_COLOR_RE =
  /^rgba?\(\s*(?:25[0-5]|2[0-4]\d|1?\d?\d)\s*,\s*(?:25[0-5]|2[0-4]\d|1?\d?\d)\s*,\s*(?:25[0-5]|2[0-4]\d|1?\d?\d)(?:\s*,\s*(?:1(?:\.0+)?|0(?:\.\d+)?|\.\d+))?\s*\)$/;

const bridgeImeRoots = new WeakSet<object>();
const boundVisualViewports = new WeakSet<object>();

let baselineWindow: unknown = null;
let baselineViewportH = 0;
let baselineViewportW = 0;

interface BackHandlerEntry {
  current: () => boolean;
}

const backStack: BackHandlerEntry[] = [];

function getOmWindow(): OmWindow | null {
  if (typeof window === "undefined") return null;
  return window as unknown as OmWindow;
}

function getDefaultRoot(): HTMLElement | null {
  if (typeof document === "undefined") return null;
  return document.documentElement ?? null;
}

function hasAndroidBridge(): boolean {
  const win = getOmWindow();
  return Boolean(win?.OmDevice);
}

function isAndroidUserAgent(): boolean {
  return (
    typeof navigator !== "undefined" &&
    typeof navigator.userAgent === "string" &&
    /Android/i.test(navigator.userAgent)
  );
}

const px = (n: unknown): string | null => {
  if (typeof n !== "number" || !Number.isFinite(n) || n < 0) return null;
  const rounded = Math.round(n * 10) / 10;
  return `${rounded}px`;
};

const hexColor = (v: unknown): string | null =>
  typeof v === "string" && HEX_COLOR_RE.test(v) ? v : null;

const safeCssColor = (v: unknown): string | null => {
  if (typeof v !== "string") return null;
  const trimmed = v.trim();
  if (HEX_COLOR_RE.test(trimmed) || RGBA_COLOR_RE.test(trimmed)) return trimmed;
  return null;
};

function parseHexRgb(hex: string): [number, number, number] {
  return [
    parseInt(hex.slice(1, 3), 16),
    parseInt(hex.slice(3, 5), 16),
    parseInt(hex.slice(5, 7), 16),
  ];
}

function hexToRgba(hex: string, alpha: number): string {
  const [r, g, b] = parseHexRgb(hex);
  return `rgba(${r}, ${g}, ${b}, ${alpha})`;
}

/** Mixes `weight` of `hex` with `(1 - weight)` of black (`0`) or white (`255`) without CSS `color-mix()`. */
function mixHex(hex: string, target: 0 | 255, weight: number): string {
  const [r, g, b] = parseHexRgb(hex);
  const clampByte = (n: number) => Math.max(0, Math.min(255, Math.round(n)));
  const toHexByte = (n: number) => clampByte(n).toString(16).padStart(2, "0").toUpperCase();
  const inv = 1 - weight;
  return `#${toHexByte(r * weight + target * inv)}${toHexByte(g * weight + target * inv)}${toHexByte(b * weight + target * inv)}`;
}

function recordBaselineViewport(): void {
  const win = getOmWindow();
  if (!win || typeof win.innerHeight !== "number" || win.innerHeight <= 0) return;
  baselineWindow = win;
  baselineViewportH = win.innerHeight;
  baselineViewportW = typeof win.innerWidth === "number" ? win.innerWidth : 0;
}

/**
 * Computes effective `--sa-ime` after deducting any layout viewport shrink performed by
 * the WebView itself (API 28-29 OEM ROMs or Chromium M139+ `interactive-widget=resizes-content`),
 * preventing double IME lift.
 */
function computeEffectiveIme(rawImeDp: number): number {
  const win = getOmWindow();
  if (!Number.isFinite(rawImeDp) || rawImeDp <= 0) {
    recordBaselineViewport();
    return 0;
  }
  if (!win || typeof win.innerHeight !== "number" || win.innerHeight <= 0) {
    return rawImeDp;
  }
  const curH = win.innerHeight;
  const curW = typeof win.innerWidth === "number" ? win.innerWidth : 0;
  if (
    baselineWindow !== win ||
    baselineViewportH <= 0 ||
    curW !== baselineViewportW ||
    curH > baselineViewportH
  ) {
    baselineWindow = win;
    baselineViewportH = curH;
    baselineViewportW = curW;
  }
  const shrinkDp = Math.max(0, baselineViewportH - curH);
  return Math.max(0, rawImeDp - shrinkDp);
}

function applyImeHeight(rawImeDp: number, root: HTMLElement, imeOpenHint?: boolean): void {
  const safeRaw = typeof rawImeDp === "number" && Number.isFinite(rawImeDp) && rawImeDp > 0 ? rawImeDp : 0;
  const effective = computeEffectiveIme(safeRaw);
  root.style.setProperty("--sa-ime", px(effective) ?? "0px");
  const isOpen = typeof imeOpenHint === "boolean" ? imeOpenHint : safeRaw > 0;
  root.dataset.imeOpen = isOpen ? "true" : "false";
}

function installNativeImeFastPath(): void {
  const win = getOmWindow();
  if (!win) return;
  win.__omSetIme = (rawImeDp: number) => {
    const root = getDefaultRoot();
    if (!root) return;
    bridgeImeRoots.add(root);
    applyImeHeight(rawImeDp, root);
  };
}

function runBackStack(): boolean {
  const snapshot = [...backStack];
  for (let i = snapshot.length - 1; i >= 0; i -= 1) {
    try {
      if (snapshot[i].current()) return true;
    } catch {
      // Keep unwinding remaining handlers if one throws.
    }
  }
  return false;
}

export function readDeviceInfo(): DeviceInfo | null {
  const bridge = getOmWindow()?.OmDevice;
  if (!bridge || typeof bridge.info !== "function") return null;
  try {
    const info = JSON.parse(bridge.info()) as DeviceInfo;
    return info && typeof info === "object" && !Array.isArray(info) && Object.keys(info).length
      ? info
      : null;
  } catch {
    return null;
  }
}

/**
 * Writes safe areas, corner radii, shrink-deducted IME height, and Material You accent tokens
 * (both `--device-accent-*` bridge variables and resolved `--accent*` variables, with zero `color-mix()`).
 */
export function applyDeviceInfo(
  info: DeviceInfo | null,
  root: HTMLElement | undefined = getDefaultRoot() ?? undefined,
  activeTheme?: "dark" | "light",
): void {
  if (!root) return;

  if (info?.platform === "android" || hasAndroidBridge()) {
    root.dataset.platform = "android";
  }

  const vars: [string, string | null][] = [
    ["--sa-top", px(info?.top)],
    ["--sa-bottom", px(info?.bottom)],
    ["--sa-left", px(info?.left)],
    ["--sa-right", px(info?.right)],
    ["--sa-corner-top", px(info?.cornerTop)],
    ["--sa-corner-bottom", px(info?.cornerBottom)],
  ];
  for (const [name, value] of vars) {
    if (value) root.style.setProperty(name, value);
    else root.style.removeProperty(name);
  }

  if (info && (typeof info.ime === "number" || typeof info.imeOpen === "boolean")) {
    bridgeImeRoots.add(root);
    applyImeHeight(info.ime ?? 0, root, info.imeOpen);
  } else if (info === null && bridgeImeRoots.has(root)) {
    root.style.removeProperty("--sa-ime");
    delete root.dataset.imeOpen;
    bridgeImeRoots.delete(root);
  }

  const accent = hexColor(info?.accent);
  const theme: "dark" | "light" =
    activeTheme ??
    (root.dataset.theme === "light"
      ? "light"
      : root.dataset.theme === "dark"
        ? "dark"
        : info?.dark === false
          ? "light"
          : "dark");

  if (accent) {
    const accentTextDark = hexColor(info?.accentTextDark) ?? mixHex(accent, 255, 0.70);
    const accentTextLight = hexColor(info?.accentTextLight) ?? mixHex(accent, 0, 0.82);
    const accentHover =
      hexColor(info?.accentHover) ?? hexColor(info?.accentTextLight) ?? mixHex(accent, 0, 0.86);

    const accentSoftDark = safeCssColor(info?.accentSoftDark) ?? hexToRgba(accent, 0.16);
    const accentSoftLight = safeCssColor(info?.accentSoftLight) ?? hexToRgba(accent, 0.12);
    const accentSoft = theme === "light" ? accentSoftLight : accentSoftDark;

    const accentBorderDark =
      safeCssColor(info?.accentBorderDark) ?? hexToRgba(accentTextDark, 0.30);
    const accentBorderLight =
      safeCssColor(info?.accentBorderLight) ?? hexToRgba(accentTextLight, 0.24);
    const accentBorder = theme === "light" ? accentBorderLight : accentBorderDark;

    const ringDarkRaw = safeCssColor(info?.accentRingDark);
    const accentRingDark = ringDarkRaw
      ? hexColor(ringDarkRaw)
        ? hexToRgba(ringDarkRaw, 0.48)
        : ringDarkRaw
      : hexToRgba(accentTextDark, 0.48);

    const ringLightRaw = safeCssColor(info?.accentRingLight);
    const accentRingLight = ringLightRaw
      ? hexColor(ringLightRaw)
        ? hexToRgba(ringLightRaw, 0.36)
        : ringLightRaw
      : hexToRgba(accent, 0.36);

    const accentText = theme === "light" ? accentTextLight : accentTextDark;
    const accentRing = theme === "light" ? accentRingLight : accentRingDark;

    // 8-variable declarative bridge for tokens.css (`:root[data-device-accent="true"]`)
    root.style.setProperty("--device-accent", accent);
    root.style.setProperty("--device-accent-hover", accentHover);
    root.style.setProperty("--device-accent-soft", accentSoft);
    root.style.setProperty("--device-accent-border", accentBorder);
    root.style.setProperty("--device-accent-text-dark", accentTextDark);
    root.style.setProperty("--device-accent-text-light", accentTextLight);
    root.style.setProperty("--device-accent-ring-dark", accentRingDark);
    root.style.setProperty("--device-accent-ring-light", accentRingLight);

    // Resolved active theme tokens (zero `color-mix()` for WebView < 111 compatibility)
    root.style.setProperty("--accent", accent);
    root.style.setProperty("--accent-hover", accentHover);
    root.style.setProperty("--accent-soft", accentSoft);
    root.style.setProperty("--accent-border", accentBorder);
    root.style.setProperty("--accent-text", accentText);
    root.style.setProperty("--accent-ring", accentRing);

    root.dataset.deviceAccent = "true";
  } else if (root.dataset.deviceAccent) {
    for (const name of ACCENT_CSS_VARS) {
      root.style.removeProperty(name);
    }
    delete root.dataset.deviceAccent;
  }
}

/**
 * Synchronous pre-render boot called before React mounts:
 * - Marks `data-platform="android"` when Android UA or `window.OmDevice` is present.
 * - Applies initial device insets/accent immediately to eliminate cold-start occlusion flash.
 * - Installs `window.__omSetIme` and requests fresh insets from the native bridge.
 * - Installs `visualViewport` IME fallback for Mobile Web / PWA when `OmDevice` is absent.
 */
export function initDeviceInsets(): void {
  const win = getOmWindow();
  const root = getDefaultRoot();
  if (!win || !root) return;

  if (hasAndroidBridge() || isAndroidUserAgent()) {
    root.dataset.platform = "android";
  }

  recordBaselineViewport();
  installNativeImeFastPath();
  applyDeviceInfo(readDeviceInfo(), root);
  win.OmDevice?.requestInsets?.();

  const vv = win.visualViewport;
  if (!hasAndroidBridge() && vv && !boundVisualViewports.has(vv)) {
    boundVisualViewports.add(vv);
    const updateFromVisualViewport = () => {
      const currentWin = getOmWindow();
      const currentRoot = getDefaultRoot();
      if (!currentWin || !currentRoot || hasAndroidBridge()) return;
      const innerH = typeof currentWin.innerHeight === "number" ? currentWin.innerHeight : 0;
      if (innerH <= 0) return;
      const raw = Math.max(0, innerH - vv.height - (vv.offsetTop || 0));
      if (raw > 100) {
        currentRoot.style.setProperty("--sa-ime", px(raw) ?? "0px");
        currentRoot.dataset.imeOpen = "true";
      } else {
        currentRoot.style.setProperty("--sa-ime", "0px");
        currentRoot.dataset.imeOpen = "false";
      }
    };
    vv.addEventListener("resize", updateFromVisualViewport);
    vv.addEventListener("scroll", updateFromVisualViewport);
    updateFromVisualViewport();
  }
}

/**
 * Syncs browser `<meta name="theme-color">` and native Android status/navigation bar
 * icon contrast with the resolved in-app theme (`dark` -> light icons, `light` -> dark icons).
 */
export function syncSystemBars(theme: "dark" | "light"): void {
  const color = theme === "light" ? LIGHT_THEME_COLOR : DARK_THEME_COLOR;

  if (typeof document !== "undefined") {
    if (typeof document.querySelectorAll === "function") {
      const metas = document.querySelectorAll('meta[name="theme-color"]');
      if (metas.length > 0) {
        metas.forEach((meta) => {
          meta.setAttribute("content", color);
        });
      } else if (document.head && typeof document.createElement === "function") {
        const meta = document.createElement("meta");
        meta.setAttribute("name", "theme-color");
        meta.setAttribute("content", color);
        document.head.appendChild(meta);
      }
    } else if (typeof document.querySelector === "function") {
      const meta = document.querySelector('meta[name="theme-color"]');
      if (meta) meta.setAttribute("content", color);
    }
  }

  const bridge = getOmWindow()?.OmDevice;
  const light = theme === "light";
  if (typeof bridge?.setSystemBars === "function") {
    bridge.setSystemBars(light);
  } else if (typeof bridge?.setSystemBarAppearance === "function") {
    bridge.setSystemBarAppearance(light);
  }
}

function deviceDark(): boolean {
  const info = readDeviceInfo();
  if (typeof info?.dark === "boolean") return info.dark;
  const win = getOmWindow();
  return typeof win?.matchMedia === "function" && win.matchMedia("(prefers-color-scheme: dark)").matches;
}

/** The device's light or dark mode, kept current; also keeps the device CSS variables applied. */
export function useDeviceTheme(): "dark" | "light" {
  const [dark, setDark] = useState(deviceDark);
  useEffect(() => {
    const win = getOmWindow();
    if (!win) return;

    installNativeImeFastPath();

    const refresh = () => {
      applyDeviceInfo(readDeviceInfo());
      setDark(deviceDark());
    };
    const onResume = () => {
      win.OmDevice?.requestInsets?.();
      refresh();
    };
    const onVisibility = () => {
      if (typeof document !== "undefined" && document.visibilityState === "visible") {
        onResume();
      }
    };

    refresh();
    win.OmDevice?.requestInsets?.();

    const media = typeof win.matchMedia === "function" ? win.matchMedia("(prefers-color-scheme: dark)") : null;
    win.addEventListener?.("om-device", refresh);
    win.addEventListener?.("resize", refresh);
    win.addEventListener?.("pageshow", onResume);
    if (typeof document !== "undefined" && typeof document.addEventListener === "function") {
      document.addEventListener("visibilitychange", onVisibility);
    }
    media?.addEventListener?.("change", refresh);

    return () => {
      win.removeEventListener?.("om-device", refresh);
      win.removeEventListener?.("resize", refresh);
      win.removeEventListener?.("pageshow", onResume);
      if (typeof document !== "undefined" && typeof document.removeEventListener === "function") {
        document.removeEventListener("visibilitychange", onVisibility);
      }
      media?.removeEventListener?.("change", refresh);
    };
  }, []);
  return dark ? "dark" : "light";
}

/**
 * Registers a LIFO Android hardware/gesture Back handler on `window.__omHandleBack`.
 * Most recently mounted handler runs first; returning `true` consumes the Back press,
 * while returning `false` falls through to earlier handlers and finally to native background keep-alive.
 */
export function useAndroidBackStack(handler: () => boolean): void {
  const handlerRef = useRef(handler);
  handlerRef.current = handler;

  useEffect(() => {
    const entry: BackHandlerEntry = handlerRef;
    backStack.push(entry);
    const win = getOmWindow();
    if (win) {
      win.__omHandleBack = runBackStack;
    }
    return () => {
      const idx = backStack.lastIndexOf(entry);
      if (idx >= 0) backStack.splice(idx, 1);
      const currentWin = getOmWindow();
      if (currentWin && backStack.length === 0 && currentWin.__omHandleBack === runBackStack) {
        delete currentWin.__omHandleBack;
      }
    };
  }, []);
}
