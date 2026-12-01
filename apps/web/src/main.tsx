import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { initDeviceInsets } from "./desktop/device";
import "./styles/tokens.css";
import "./index.css";
import "./team-workspace.css";
import "./styles/shell-desktop.css";
import "./styles/stream-glass.css";
import "./mobile.css";

initDeviceInsets();

const rootEl = document.getElementById("root");
if (!rootEl) {
  throw new Error("Root element #root not found");
}

createRoot(rootEl).render(
  <StrictMode>
    <App />
  </StrictMode>
);
