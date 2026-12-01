/**
 * What the device tells the UI: safe areas, the screen's bottom corner radius, dark mode
 * and the system accent.
 *
 * The Android shell provides `window.OmDevice.info()` (JSON) and fires `om-device` when
 * it changes; elsewhere the CSS `env(safe-area-inset-*)` values and
 * `prefers-color-scheme` stand in.
 */
import { useEffect, useState } from "react";

export interface DeviceInfo {
  top?: number;
  bottom?: number;
  left?: number;
  right?: number;
  cornerBottom?: number;
  dark?: boolean;
  accent?: string;
  accentTextDark?: string;
  accentTextLight?: string;
}

interface DeviceBridge {
  info: () => string;
}

export function readDeviceInfo(): DeviceInfo | null {
  const bridge = (window as unknown as { OmDevice?: DeviceBridge }).OmDevice;
  if (!bridge || typeof bridge.info !== "function") return null;
  try {
    const info = JSON.parse(bridge.info()) as DeviceInfo;
    return info && typeof info === "object" && Object.keys(info).length ? info : null;
  } catch {
    return null;
  }
}

const px = (n: unknown) => (typeof n === "number" && Number.isFinite(n) && n >= 0 ? `${n}px` : null);
const hexColor = (v: unknown) => (typeof v === "string" && /^#[0-9a-fA-F]{6}$/.test(v) ? v : null);

/** Writes the device's safe areas, corner radius and accent as CSS variables. */
export function applyDeviceInfo(
  info: DeviceInfo | null,
  root: HTMLElement = document.documentElement,
  activeTheme?: "dark" | "light",
): void {
  const vars: [string, string | null][] = [
    ["--sa-top", px(info?.top)],
    ["--sa-bottom", px(info?.bottom)],
    ["--sa-left", px(info?.left)],
    ["--sa-right", px(info?.right)],
    ["--sa-corner-bottom", px(info?.cornerBottom)],
  ];
  for (const [name, value] of vars) {
    if (value) root.style.setProperty(name, value);
    else root.style.removeProperty(name);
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
    root.style.setProperty("--accent", accent);
    root.style.setProperty("--accent-hover", `color-mix(in srgb, ${accent} 86%, black)`);
    root.style.setProperty("--accent-soft", `color-mix(in srgb, ${accent} 14%, transparent)`);
    const accentText =
      theme === "light" ? hexColor(info?.accentTextLight) : hexColor(info?.accentTextDark);
    root.style.setProperty(
      "--accent-text",
      accentText ??
        (theme === "light"
          ? `color-mix(in srgb, ${accent} 82%, black)`
          : `color-mix(in srgb, ${accent} 70%, white)`),
    );
    root.dataset.deviceAccent = "true";
  } else if (root.dataset.deviceAccent) {
    for (const name of ["--accent", "--accent-hover", "--accent-soft", "--accent-text"]) {
      root.style.removeProperty(name);
    }
    delete root.dataset.deviceAccent;
  }
}

function deviceDark(): boolean {
  const info = readDeviceInfo();
  if (typeof info?.dark === "boolean") return info.dark;
  return typeof window.matchMedia === "function" && window.matchMedia("(prefers-color-scheme: dark)").matches;
}

/** The device's light or dark mode, kept current; also keeps the device CSS variables applied. */
export function useDeviceTheme(): "dark" | "light" {
  const [dark, setDark] = useState(deviceDark);
  useEffect(() => {
    const refresh = () => {
      applyDeviceInfo(readDeviceInfo());
      setDark(deviceDark());
    };
    refresh();
    const media = typeof window.matchMedia === "function" ? window.matchMedia("(prefers-color-scheme: dark)") : null;
    window.addEventListener("om-device", refresh);
    window.addEventListener("resize", refresh);
    media?.addEventListener?.("change", refresh);
    return () => {
      window.removeEventListener("om-device", refresh);
      window.removeEventListener("resize", refresh);
      media?.removeEventListener?.("change", refresh);
    };
  }, []);
  return dark ? "dark" : "light";
}
