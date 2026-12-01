import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { initDeviceInsets } from "./desktop/device";
import { isTauriDesktop } from "./desktop/tauriBridge";
import "./styles/tokens.css";
import "./index.css";
import "./team-workspace.css";
import "./styles/shell-desktop.css";
import "./styles/stream-glass.css";
import "./mobile.css";

initDeviceInsets();

// Clean up any legacy Service Worker / PWA caches inside Tauri native shells so
// desktop/Android upgrades never load stale cached JS bundles.
if (isTauriDesktop() && typeof navigator !== "undefined" && "serviceWorker" in navigator) {
  void navigator.serviceWorker
    .getRegistrations()
    .then((regs) => Promise.all(regs.map((r) => r.unregister())))
    .catch(() => undefined);
  if (typeof caches !== "undefined") {
    void caches
      .keys()
      .then((keys) =>
        Promise.all(
          keys.filter((k) => k.startsWith("openmirasim-")).map((k) => caches.delete(k))
        )
      )
      .catch(() => undefined);
  }
}

const rootEl = document.getElementById("root");
if (!rootEl) {
  throw new Error("Root element #root not found");
}

createRoot(rootEl).render(
  <StrictMode>
    <App />
  </StrictMode>
);
