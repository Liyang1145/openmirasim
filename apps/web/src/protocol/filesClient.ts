/**
 * Typed client and helpers for Quick File Transfer (`空间快传`, `/api/v1/team/files`).
 */

export const MAX_TRANSFER_FILE_BYTES = 50 * 1024 * 1024;
export const MAX_INLINE_PREVIEW_BYTES = 10 * 1024 * 1024;

export interface TeamFileRecord {
  id: string;
  space_id: string;
  room_id?: string | null;
  session_id?: string | null;
  filename: string;
  content_type: string;
  size_bytes: number;
  sha256: string;
  note: string;
  uploaded_by: string;
  created_at: number;
  expires_at?: number | null;
  download_count: number;
}

export interface UploadProgress {
  loaded: number;
  total: number;
  percent: number;
  bytesPerSec: number;
}

export interface DropToSessionResult {
  session_id: string;
  relative_path: string;
  size_bytes: number;
}

export interface UploadFileOptions {
  filename?: string;
  roomId?: string;
  sessionId?: string;
  note?: string;
  ttlSecs?: number;
  onProgress?: (progress: UploadProgress) => void;
  signal?: AbortSignal;
}

export interface ListFilesFilter {
  roomId?: string;
  sessionId?: string;
  query?: string;
  signal?: AbortSignal;
}

export type FileCategory = "all" | "image" | "text" | "other";

type RequestFn = <T>(path: string, init?: RequestInit) => Promise<T>;

interface AndroidDownloadBridge {
  downloadFile?: (
    requestId: string,
    url: string,
    authHeader: string,
    filename: string,
    mimeType: string
  ) => void;
}

interface OmDownloadWindow {
  OmDevice?: AndroidDownloadBridge;
  __omDownloadComplete?: (requestId: string, ok: boolean, detail: string) => void;
}

const pendingNativeDownloads = new Map<
  string,
  { resolve: (savedPath: string) => void; reject: (err: Error) => void }
>();
let nativeDownloadCounter = 0;

function ensureNativeDownloadCallback(win: OmDownloadWindow): void {
  if (win.__omDownloadComplete) return;
  win.__omDownloadComplete = (requestId: string, ok: boolean, detail: string) => {
    const entry = pendingNativeDownloads.get(requestId);
    if (!entry) return;
    pendingNativeDownloads.delete(requestId);
    if (ok) {
      entry.resolve(detail || "Download");
    } else {
      entry.reject(new Error(detail || "下载失败"));
    }
  };
}

const SAFE_IMAGE_MIMES = new Set([
  "image/png",
  "image/jpeg",
  "image/webp",
  "image/gif",
]);

const SAFE_TEXT_MIMES = new Set([
  "text/plain",
  "text/markdown",
  "text/csv",
  "text/tab-separated-values",
  "application/json",
  "application/xml",
  "application/x-yaml",
  "application/toml",
]);

const PREVIEWABLE_TEXT_EXTENSIONS = new Set([
  "txt",
  "md",
  "markdown",
  "json",
  "jsonl",
  "ts",
  "tsx",
  "js",
  "jsx",
  "mjs",
  "cjs",
  "rs",
  "py",
  "go",
  "java",
  "kt",
  "swift",
  "c",
  "cc",
  "cpp",
  "h",
  "hpp",
  "cs",
  "rb",
  "php",
  "sh",
  "bash",
  "zsh",
  "ps1",
  "sql",
  "css",
  "scss",
  "less",
  "html",
  "htm",
  "xml",
  "svg",
  "yaml",
  "yml",
  "toml",
  "ini",
  "cfg",
  "conf",
  "env",
  "csv",
  "log",
  "diff",
  "patch",
  "dockerfile",
  "gitignore",
]);

function mimeEssence(contentType: string): string {
  return contentType.split(";", 1)[0].trim().toLowerCase();
}

function fileExtension(filename?: string): string {
  if (!filename) return "";
  const base = filename.split(/[/\\]/).pop() ?? "";
  const dot = base.lastIndexOf(".");
  if (dot <= 0 || dot === base.length - 1) return "";
  return base.slice(dot + 1).toLowerCase();
}

/** Human-readable binary byte size (`B`, `KiB`, `MiB`, `GiB`). */
export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  const units = ["B", "KiB", "MiB", "GiB"];
  let value = bytes;
  let unitIndex = 0;
  while (value >= 1024 && unitIndex < units.length - 1) {
    value /= 1024;
    unitIndex += 1;
  }
  if (unitIndex === 0) return `${Math.round(value)} B`;
  return `${value < 10 ? value.toFixed(1) : value.toFixed(value < 100 ? 1 : 0)} ${units[unitIndex]}`;
}

/** Returns `true` only for safe raster images (never SVG). */
export function isPreviewableImage(contentType: string, filename?: string): boolean {
  const essence = mimeEssence(contentType);
  if (essence === "image/svg+xml") return false;
  if (SAFE_IMAGE_MIMES.has(essence)) return true;
  if (essence === "" || essence === "application/octet-stream") {
    const ext = fileExtension(filename);
    return ext === "png" || ext === "jpg" || ext === "jpeg" || ext === "webp" || ext === "gif";
  }
  return false;
}

/** Returns `true` for UTF-8 text, JSON, logs, and common source code files. */
export function isPreviewableText(contentType: string, filename?: string): boolean {
  const essence = mimeEssence(contentType);
  if (SAFE_TEXT_MIMES.has(essence)) return true;
  if (essence.startsWith("text/")) return true;
  const ext = fileExtension(filename);
  return ext !== "" && PREVIEWABLE_TEXT_EXTENSIONS.has(ext);
}

/** Categorizes a file for filter pills (`image` / `text` / `other`). */
export function classifyFileCategory(
  contentType: string,
  filename: string
): Exclude<FileCategory, "all"> {
  if (isPreviewableImage(contentType, filename)) return "image";
  if (isPreviewableText(contentType, filename)) return "text";
  return "other";
}

/** Encodes a filename safely for the `X-File-Name` HTTP request header. */
export function encodeUploadFilename(filename?: string): string {
  const cleaned = (filename ?? "")
    .replace(/[\r\n\0]+/g, "")
    .trim();
  const base = cleaned.split(/[/\\]/).filter(Boolean).pop() ?? "";
  return encodeURIComponent(base || "upload.bin");
}

/** Constructs the `POST /api/v1/team/files` upload URL with optional metadata query params. */
export function buildUploadUrl(
  serverUrl: string,
  opts?: Pick<UploadFileOptions, "roomId" | "sessionId" | "note" | "ttlSecs">
): string {
  const base = serverUrl.replace(/\/+$/, "");
  const params = new URLSearchParams();
  if (opts?.roomId?.trim()) params.set("room_id", opts.roomId.trim());
  if (opts?.sessionId?.trim()) params.set("session_id", opts.sessionId.trim());
  if (opts?.note?.trim()) params.set("note", opts.note.trim());
  if (opts?.ttlSecs !== undefined && opts.ttlSecs > 0) {
    params.set("ttl_secs", String(Math.floor(opts.ttlSecs)));
  }
  const qs = params.toString();
  return `${base}/api/v1/team/files${qs ? `?${qs}` : ""}`;
}

/** Constructs the download endpoint URL (always authenticated via `Authorization` header). */
export function buildDownloadUrl(serverUrl: string, id: string, inline = false): string {
  const base = serverUrl.replace(/\/+$/, "");
  return `${base}/api/v1/team/files/${encodeURIComponent(id)}/download${inline ? "?inline=1" : ""}`;
}

/** Formats an epoch-ms timestamp into a concise Chinese relative time label. */
export function formatRelativeTime(timestampMs: number, nowMs = Date.now()): string {
  const diffSec = Math.max(0, Math.floor((nowMs - timestampMs) / 1000));
  if (diffSec < 45) return "刚刚";
  const diffMin = Math.floor(diffSec / 60);
  if (diffMin < 60) return `${diffMin} 分钟前`;
  const diffHr = Math.floor(diffMin / 60);
  if (diffHr < 24) return `${diffHr} 小时前`;
  const diffDay = Math.floor(diffHr / 24);
  if (diffDay < 7) return `${diffDay} 天前`;
  return new Date(timestampMs).toLocaleDateString("zh-CN", {
    month: "short",
    day: "numeric",
  });
}

/** Formats remaining TTL for expiring files, or `null` when permanent. */
export function formatRemainingExpiry(
  expiresAt: number | null | undefined,
  nowMs = Date.now()
): string | null {
  if (expiresAt === null || expiresAt === undefined) return null;
  const remainMs = expiresAt - nowMs;
  if (remainMs <= 0) return "已过期";
  const remainMin = Math.ceil(remainMs / 60_000);
  if (remainMin < 60) return `${remainMin} 分钟后过期`;
  const remainHr = Math.ceil(remainMs / 3_600_000);
  if (remainHr < 48) return `${remainHr} 小时后过期`;
  const remainDays = Math.ceil(remainMs / 86_400_000);
  return `${remainDays} 天后过期`;
}

function parseErrorBody(raw: string, status: number, statusText: string): string {
  try {
    const parsed = JSON.parse(raw) as { code?: string; message?: string } | null;
    if (parsed?.code && parsed?.message) return `[${parsed.code}] ${parsed.message}`;
    if (parsed?.message) return parsed.message;
  } catch {
    // ignore non-JSON body
  }
  return `HTTP ${status} ${statusText}`.trim();
}

export class FilesClient {
  readonly serverUrl: string;
  private readonly token: string;
  private readonly request: RequestFn;

  constructor(serverUrl: string, token: string, request: RequestFn) {
    this.serverUrl = serverUrl.replace(/\/+$/, "");
    this.token = token.trim();
    this.request = request;
  }

  /** Lists non-expired files in the active space (`GET /api/v1/team/files`). */
  async listFiles(filter?: ListFilesFilter): Promise<TeamFileRecord[]> {
    const params = new URLSearchParams();
    if (filter?.roomId?.trim()) params.set("room_id", filter.roomId.trim());
    if (filter?.sessionId?.trim()) params.set("session_id", filter.sessionId.trim());
    if (filter?.query?.trim()) params.set("q", filter.query.trim());
    const qs = params.toString();
    const res = await this.request<{ files: TeamFileRecord[] }>(
      `/team/files${qs ? `?${qs}` : ""}`,
      { signal: filter?.signal }
    );
    return res.files;
  }

  /**
   * Streams a raw binary file upload via `XMLHttpRequest` (`POST /api/v1/team/files`)
   * with real-time progress reporting and `AbortSignal` cancellation.
   */
  uploadFile(file: File | Blob, opts?: UploadFileOptions): Promise<TeamFileRecord> {
    if (opts?.signal?.aborted) {
      return Promise.reject(new DOMException("上传已取消", "AbortError"));
    }
    if (file.size > MAX_TRANSFER_FILE_BYTES) {
      return Promise.reject(
        new Error(`文件超过单文件大小上限（${formatBytes(MAX_TRANSFER_FILE_BYTES)}）`)
      );
    }

    const filename =
      opts?.filename || (file instanceof File && file.name ? file.name : "upload.bin");
    const url = buildUploadUrl(this.serverUrl, opts);
    const encodedFilename = encodeUploadFilename(filename);
    const contentType = file.type || "application/octet-stream";

    return new Promise<TeamFileRecord>((resolve, reject) => {
      const xhr = new XMLHttpRequest();
      const startedAt = Date.now();
      let settled = false;

      const cleanup = () => {
        if (opts?.signal) {
          opts.signal.removeEventListener("abort", handleAbort);
        }
      };

      const finishReject = (err: Error) => {
        if (settled) return;
        settled = true;
        cleanup();
        reject(err);
      };

      const finishResolve = (record: TeamFileRecord) => {
        if (settled) return;
        settled = true;
        cleanup();
        resolve(record);
      };

      const handleAbort = () => {
        xhr.abort();
        finishReject(new DOMException("上传已取消", "AbortError"));
      };

      if (opts?.signal) {
        opts.signal.addEventListener("abort", handleAbort, { once: true });
      }

      xhr.upload.onprogress = (event) => {
        const total = event.lengthComputable && event.total > 0 ? event.total : file.size;
        const loaded = event.loaded;
        const percent = total > 0 ? Math.min(100, Math.round((loaded / total) * 100)) : 0;
        const elapsedSec = Math.max((Date.now() - startedAt) / 1000, 0.05);
        const bytesPerSec = Math.round(loaded / elapsedSec);
        opts?.onProgress?.({ loaded, total, percent, bytesPerSec });
      };

      xhr.onload = () => {
        if (xhr.status >= 200 && xhr.status < 300) {
          try {
            const record = JSON.parse(xhr.responseText) as TeamFileRecord;
            opts?.onProgress?.({
              loaded: file.size,
              total: file.size,
              percent: 100,
              bytesPerSec: Math.round(
                file.size / Math.max((Date.now() - startedAt) / 1000, 0.05)
              ),
            });
            finishResolve(record);
          } catch {
            finishReject(new Error("服务器返回了无效的上传响应"));
          }
          return;
        }
        finishReject(new Error(parseErrorBody(xhr.responseText, xhr.status, xhr.statusText)));
      };

      xhr.onerror = () => {
        finishReject(new Error("网络异常，文件上传失败"));
      };

      xhr.onabort = () => {
        finishReject(new DOMException("上传已取消", "AbortError"));
      };

      xhr.open("POST", url, true);
      xhr.setRequestHeader("Authorization", `Bearer ${this.token}`);
      xhr.setRequestHeader("X-File-Name", encodedFilename);
      xhr.setRequestHeader("Content-Type", contentType);
      xhr.send(file);
    });
  }

  /**
   * Downloads a file via Android's native `OmDevice.downloadFile` streaming bridge when
   * inside the Android APK shell (`MediaStore.Downloads`), or via authenticated
   * `fetch` -> `Blob` -> programmatic anchor on browsers & desktops, ensuring the Bearer
   * token never leaks into URL query strings.
   */
  async downloadFile(
    id: string,
    filename: string,
    signal?: AbortSignal,
    mimeType?: string
  ): Promise<string | void> {
    const url = buildDownloadUrl(this.serverUrl, id, false);
    const win =
      typeof window !== "undefined" ? (window as unknown as OmDownloadWindow) : null;
    if (win?.OmDevice && typeof win.OmDevice.downloadFile === "function") {
      if (signal?.aborted) {
        throw new DOMException("下载已取消", "AbortError");
      }
      ensureNativeDownloadCallback(win);
      nativeDownloadCounter += 1;
      const requestId = `dl_${Date.now()}_${nativeDownloadCounter}`;
      return new Promise<string>((resolve, reject) => {
        const timeoutId = setTimeout(() => {
          if (pendingNativeDownloads.delete(requestId)) {
            signal?.removeEventListener("abort", onAbort);
            reject(new Error("下载超时，请检查网络连接后重试"));
          }
        }, 120_000);
        const onAbort = () => {
          if (pendingNativeDownloads.delete(requestId)) {
            clearTimeout(timeoutId);
            reject(new DOMException("下载已取消", "AbortError"));
          }
        };
        if (signal) {
          signal.addEventListener("abort", onAbort, { once: true });
        }
        pendingNativeDownloads.set(requestId, {
          resolve: (savedPath) => {
            clearTimeout(timeoutId);
            signal?.removeEventListener("abort", onAbort);
            resolve(savedPath);
          },
          reject: (err) => {
            clearTimeout(timeoutId);
            signal?.removeEventListener("abort", onAbort);
            reject(err);
          },
        });
        try {
          win.OmDevice!.downloadFile!(
            requestId,
            url,
            `Bearer ${this.token}`,
            filename || "download",
            mimeType || "application/octet-stream"
          );
        } catch (err) {
          pendingNativeDownloads.delete(requestId);
          clearTimeout(timeoutId);
          signal?.removeEventListener("abort", onAbort);
          reject(err instanceof Error ? err : new Error("触发原生下载失败"));
        }
      });
    }

    const res = await fetch(url, {
      method: "GET",
      headers: { Authorization: `Bearer ${this.token}` },
      signal,
    });
    if (!res.ok) {
      const text = await res.text().catch(() => "");
      throw new Error(parseErrorBody(text, res.status, res.statusText));
    }
    const blob = await res.blob();
    const objectUrl = URL.createObjectURL(blob);
    try {
      const anchor = document.createElement("a");
      anchor.href = objectUrl;
      anchor.download = filename || "download";
      anchor.rel = "noopener";
      anchor.style.display = "none";
      document.body.appendChild(anchor);
      anchor.click();
      document.body.removeChild(anchor);
    } finally {
      window.setTimeout(() => URL.revokeObjectURL(objectUrl), 1500);
    }
  }

  /** Fetches a file blob with Bearer auth for safe in-app preview. */
  async fetchPreviewBlob(
    id: string,
    signal?: AbortSignal
  ): Promise<{ blob: Blob; contentType: string }> {
    const url = buildDownloadUrl(this.serverUrl, id, true);
    const res = await fetch(url, {
      method: "GET",
      headers: { Authorization: `Bearer ${this.token}` },
      signal,
    });
    if (!res.ok) {
      const text = await res.text().catch(() => "");
      throw new Error(parseErrorBody(text, res.status, res.statusText));
    }
    const blob = await res.blob();
    const contentType = res.headers.get("content-type") || blob.type || "application/octet-stream";
    return { blob, contentType };
  }

  /** Permanently deletes a file (`DELETE /api/v1/team/files/{id}`). */
  async deleteFile(id: string): Promise<void> {
    await this.request<void>(`/team/files/${encodeURIComponent(id)}`, {
      method: "DELETE",
    });
  }

  /** Copies a transferred file directly into an agent session worktree (`.om-uploads/`). */
  async dropToSession(
    id: string,
    sessionId: string,
    targetDir?: string
  ): Promise<DropToSessionResult> {
    return this.request<DropToSessionResult>(
      `/team/files/${encodeURIComponent(id)}/drop-to-session`,
      {
        method: "POST",
        body: JSON.stringify({
          session_id: sessionId,
          ...(targetDir?.trim() ? { target_dir: targetDir.trim() } : {}),
        }),
      }
    );
  }
}
