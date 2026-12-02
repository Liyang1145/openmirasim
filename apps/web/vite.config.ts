import { createHash } from "node:crypto";
import { readFile } from "node:fs/promises";
import { defineConfig, loadEnv, type Plugin } from "vite";
import react from "@vitejs/plugin-react";

function offlineShell(): Plugin {
  return {
    name: "openmirasim-offline-shell",
    apply: "build",
    enforce: "post",
    async generateBundle(_, bundle) {
      const files: Record<string, string> = {};
      const add = (url: string, source: string | Uint8Array) => {
        files[url] = "sha256-" + createHash("sha256").update(source).digest("base64");
      };
      const index = bundle["index.html"];
      if (index?.type !== "asset") this.error("Missing the built workbench index.html");
      add("/", index.source);
      for (const file of Object.values(bundle)) {
        if (file.fileName.startsWith("assets/") && !file.fileName.endsWith(".map")) {
          add("/" + file.fileName, file.type === "chunk" ? file.code : file.source);
        }
      }
      for (const path of ["manifest.webmanifest", "icons/icon.svg"]) {
        add("/" + path, await readFile(new URL("./public/" + path, import.meta.url)));
      }
      const revision = createHash("sha256").update(JSON.stringify(files)).digest("hex").slice(0, 16);
      const worker = await readFile(new URL("./public/sw.js", import.meta.url), "utf8");
      this.emitFile({
        type: "asset", fileName: "sw.js",
        source: `self.OPENMIRASIM_SHELL = ${JSON.stringify({ revision, files })};\n${worker}`,
      });
    },
  };
}

export default defineConfig(({ mode }) => {
  const env = loadEnv(mode, ".", "");
  const apiTarget = env.OM_SERVER_URL || "http://127.0.0.1:4939";

  return {
    plugins: [react(), offlineShell()],
    server: {
      host: "127.0.0.1",
      port: 5173,
      proxy: {
        "/api": {
          target: apiTarget,
          changeOrigin: true,
        },
        "/ws": {
          target: apiTarget.replace(/^http/, "ws"),
          ws: true,
          changeOrigin: true,
        },
      },
    },
    build: {
      outDir: "dist",
      sourcemap: false,
    },
  };
});
