import {
  ArrowUpRight,
  Check,
  Clock,
  Copy,
  Download,
  Eye,
  File,
  FileArchive,
  FileCode,
  FileImage,
  FileText,
  FolderInput,
  Hash,
  MessageSquare,
  RefreshCw,
  Search,
  Send,
  Smartphone,
  Trash2,
  UploadCloud,
  X,
} from "lucide-react";
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ChangeEvent,
  type DragEvent,
  type KeyboardEvent as ReactKeyboardEvent,
} from "react";
import { useAndroidBackStack } from "../desktop/device";
import { copyTextToClipboard } from "../desktop/tauriBridge";
import {
  MAX_INLINE_PREVIEW_BYTES,
  MAX_TRANSFER_FILE_BYTES,
  classifyFileCategory,
  formatBytes,
  formatRelativeTime,
  formatRemainingExpiry,
  isPreviewableImage,
  isPreviewableText,
  type DropToSessionResult,
  type FileCategory,
  type FilesClient,
  type TeamFileRecord,
  type UploadProgress,
} from "../protocol/filesClient";
import type { TeamRoom } from "../protocol/teamClient";
import type { MemberRecord, SessionSummary } from "../protocol/types";
import "./quick-file-transfer.css";

export interface QuickFileTransferProps {
  client: FilesClient;
  members: MemberRecord[];
  sessions: SessionSummary[];
  rooms: TeamRoom[];
  revision: number;
  canWrite: boolean;
  canAdmin: boolean;
  currentMemberId: string;
  onShareToRoom?: (roomId: string, file: TeamFileRecord) => Promise<void>;
  onOpenSession?: (sessionId: string) => void;
}

type TtlPreset = "forever" | "24h" | "7d";

const TTL_OPTIONS: readonly { id: TtlPreset; label: string; secs?: number }[] = [
  { id: "forever", label: "永久" },
  { id: "24h", label: "24 小时", secs: 24 * 60 * 60 },
  { id: "7d", label: "7 天", secs: 7 * 24 * 60 * 60 },
];

const FILTER_TABS: readonly { id: FileCategory; label: string }[] = [
  { id: "all", label: "全部" },
  { id: "image", label: "图片" },
  { id: "text", label: "代码与文本" },
  { id: "other", label: "其他" },
];

const MAX_TEXT_PREVIEW_CHARS = 120_000;

interface UploadQueueItem {
  id: string;
  filename: string;
  size: number;
  progress: UploadProgress;
  status: "uploading" | "done" | "error" | "cancelled";
  error?: string;
  controller: AbortController;
}

interface PreviewState {
  file: TeamFileRecord;
  loading: boolean;
  error: string;
  imageUrl: string | null;
  text: string | null;
  clipped: boolean;
}

function errorMessage(err: unknown, fallback: string): string {
  return err instanceof Error && err.message ? err.message : fallback;
}

function makeClipboardFilename(blob: Blob, index: number): string {
  const extMap: Record<string, string> = {
    "image/png": "png",
    "image/jpeg": "jpg",
    "image/webp": "webp",
    "image/gif": "gif",
    "text/plain": "txt",
    "application/json": "json",
  };
  const ext = extMap[blob.type.toLowerCase()] ?? "bin";
  const now = new Date();
  const pad = (n: number) => String(n).padStart(2, "0");
  const stamp = [
    now.getFullYear(),
    pad(now.getMonth() + 1),
    pad(now.getDate()),
    "-",
    pad(now.getHours()),
    pad(now.getMinutes()),
    pad(now.getSeconds()),
  ].join("");
  return `clipboard-${stamp}${index > 0 ? `-${index + 1}` : ""}.${ext}`;
}

function sessionDisplayLabel(session: SessionSummary): string {
  const base = session.config.title?.trim() || `会话 ${session.id.slice(-8)}`;
  const statusLabels: Record<SessionSummary["status"], string> = {
    starting: "启动中",
    idle: "空闲",
    running: "运行中",
    waiting_approval: "待审批",
    failed: "已中止",
    closed: "已关闭",
  };
  return `${base} · ${statusLabels[session.status]}`;
}

function roomDisplayLabel(room: TeamRoom): string {
  if (room.kind === "channel") return `# ${room.title}`;
  if (room.kind === "mira") return "Mira Bot";
  return room.title;
}

function FileTypeBadge({
  contentType,
  filename,
}: {
  contentType: string;
  filename: string;
}) {
  const category = classifyFileCategory(contentType, filename);
  const lower = filename.toLowerCase();
  const isArchive =
    /\.(zip|tar|gz|tgz|7z|rar|bz2|xz)$/.test(lower) ||
    contentType.includes("zip") ||
    contentType.includes("compressed");
  const isCode = /\.(ts|tsx|js|jsx|rs|py|go|java|c|cpp|h|css|sql|sh|json|yaml|yml|toml)$/.test(
    lower
  );

  let Icon = File;
  let tone = "other";
  if (category === "image") {
    Icon = FileImage;
    tone = "image";
  } else if (category === "text") {
    Icon = isCode ? FileCode : FileText;
    tone = "text";
  } else if (isArchive) {
    Icon = FileArchive;
    tone = "archive";
  }

  return (
    <span className={`qft-file-badge qft-tone-${tone}`} aria-hidden="true">
      <Icon size={20} strokeWidth={1.75} />
    </span>
  );
}

export function QuickFileTransfer({
  client,
  members,
  sessions,
  rooms,
  revision,
  canWrite,
  canAdmin,
  currentMemberId,
  onShareToRoom,
  onOpenSession,
}: QuickFileTransferProps) {
  const [files, setFiles] = useState<TeamFileRecord[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [manualReload, setManualReload] = useState(0);

  const [category, setCategory] = useState<FileCategory>("all");
  const [searchInput, setSearchInput] = useState("");
  const [debouncedQuery, setDebouncedQuery] = useState("");

  const [note, setNote] = useState("");
  const [ttlPreset, setTtlPreset] = useState<TtlPreset>("forever");
  const [dragActive, setDragActive] = useState(false);
  const dragDepthRef = useRef(0);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const queueCounterRef = useRef(0);

  const [queue, setQueue] = useState<UploadQueueItem[]>([]);
  const [downloadingId, setDownloadingId] = useState<string | null>(null);
  const [copiedShaId, setCopiedShaId] = useState<string | null>(null);
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  const [deletingId, setDeletingId] = useState<string | null>(null);

  const [dropPickerFileId, setDropPickerFileId] = useState<string | null>(null);
  const [dropSessionId, setDropSessionId] = useState("");
  const [dropSubdir, setDropSubdir] = useState("");
  const [dropping, setDropping] = useState(false);
  const [dropResults, setDropResults] = useState<Record<string, DropToSessionResult>>({});

  const [sharePickerFileId, setSharePickerFileId] = useState<string | null>(null);
  const [shareRoomId, setShareRoomId] = useState("");
  const [sharing, setSharing] = useState(false);

  const [preview, setPreview] = useState<PreviewState | null>(null);
  const [copiedPreviewText, setCopiedPreviewText] = useState(false);

  const memberNameById = useMemo(() => {
    const map = new Map<string, string>();
    for (const member of members) {
      map.set(member.id, member.display_name);
    }
    return map;
  }, [members]);

  const sortedSessions = useMemo(() => {
    return [...sessions].sort((a, b) => {
      const aClosed = a.status === "closed" ? 1 : 0;
      const bClosed = b.status === "closed" ? 1 : 0;
      if (aClosed !== bClosed) return aClosed - bClosed;
      return b.updated_at - a.updated_at;
    });
  }, [sessions]);

  const sortedRooms = useMemo(() => {
    const rank = (kind: TeamRoom["kind"]) => (kind === "channel" ? 0 : kind === "direct" ? 1 : 2);
    return [...rooms].sort((a, b) => rank(a.kind) - rank(b.kind));
  }, [rooms]);

  // Debounce server-side search query.
  useEffect(() => {
    const timer = window.setTimeout(() => {
      setDebouncedQuery(searchInput.trim());
    }, 220);
    return () => window.clearTimeout(timer);
  }, [searchInput]);

  // Load files from server on mount, revision bump, search change, or manual refresh.
  useEffect(() => {
    const controller = new AbortController();
    setLoading(true);
    client
      .listFiles({
        query: debouncedQuery || undefined,
        signal: controller.signal,
      })
      .then((rows) => {
        if (controller.signal.aborted) return;
        setFiles(rows);
        setError("");
      })
      .catch((err) => {
        if (!controller.signal.aborted) {
          setError(errorMessage(err, "读取快传文件列表失败"));
        }
      })
      .finally(() => {
        if (!controller.signal.aborted) {
          setLoading(false);
        }
      });
    return () => controller.abort();
  }, [client, debouncedQuery, revision, manualReload]);

  // Keep default selected session/room valid as lists update.
  useEffect(() => {
    if (!dropSessionId && sortedSessions.length > 0) {
      const firstActive = sortedSessions.find((s) => s.status !== "closed") ?? sortedSessions[0];
      setDropSessionId(firstActive.id);
    }
  }, [dropSessionId, sortedSessions]);

  useEffect(() => {
    if (!shareRoomId && sortedRooms.length > 0) {
      setShareRoomId(sortedRooms[0].id);
    }
  }, [shareRoomId, sortedRooms]);

  // Enqueue one or more files for concurrent upload with live progress & cancel.
  const enqueueFiles = useCallback(
    (incoming: readonly { blob: File | Blob; filename: string }[]) => {
      if (!canWrite || incoming.length === 0) return;
      const ttlSecs = TTL_OPTIONS.find((item) => item.id === ttlPreset)?.secs;
      const trimmedNote = note.trim();

      for (const entry of incoming) {
        queueCounterRef.current += 1;
        const queueId = `qft-${Date.now()}-${queueCounterRef.current}`;
        const controller = new AbortController();

        if (entry.blob.size > MAX_TRANSFER_FILE_BYTES) {
          setQueue((prev) => [
            {
              id: queueId,
              filename: entry.filename,
              size: entry.blob.size,
              progress: { loaded: 0, total: entry.blob.size, percent: 0, bytesPerSec: 0 },
              status: "error",
              error: `超过单文件上限（最大 ${formatBytes(MAX_TRANSFER_FILE_BYTES)}）`,
              controller,
            },
            ...prev,
          ]);
          continue;
        }

        setQueue((prev) => [
          {
            id: queueId,
            filename: entry.filename,
            size: entry.blob.size,
            progress: { loaded: 0, total: entry.blob.size, percent: 0, bytesPerSec: 0 },
            status: "uploading",
            controller,
          },
          ...prev,
        ]);

        client
          .uploadFile(entry.blob, {
            filename: entry.filename,
            note: trimmedNote || undefined,
            ttlSecs,
            signal: controller.signal,
            onProgress: (progress) => {
              setQueue((prev) =>
                prev.map((item) => (item.id === queueId ? { ...item, progress } : item))
              );
            },
          })
          .then((record) => {
            setQueue((prev) =>
              prev.map((item) =>
                item.id === queueId
                  ? {
                      ...item,
                      status: "done",
                      progress: {
                        loaded: record.size_bytes,
                        total: record.size_bytes,
                        percent: 100,
                        bytesPerSec: item.progress.bytesPerSec,
                      },
                    }
                  : item
              )
            );
            setFiles((prev) => [record, ...prev.filter((f) => f.id !== record.id)]);
            setNotice(`已上传「${record.filename}」`);
            setError("");
            window.setTimeout(() => {
              setQueue((prev) => prev.filter((item) => item.id !== queueId));
            }, 4000);
          })
          .catch((err) => {
            const aborted = err instanceof DOMException && err.name === "AbortError";
            setQueue((prev) =>
              prev.map((item) =>
                item.id === queueId
                  ? {
                      ...item,
                      status: aborted ? "cancelled" : "error",
                      error: aborted ? "已取消上传" : errorMessage(err, "上传失败"),
                    }
                  : item
              )
            );
          });
      }
    },
    [canWrite, client, note, ttlPreset]
  );

  // Global Ctrl+V / Cmd+V clipboard paste support for screenshots & copied files.
  useEffect(() => {
    if (!canWrite) return;
    const handlePaste = (event: ClipboardEvent) => {
      const data = event.clipboardData;
      if (!data) return;

      const collected: { blob: File | Blob; filename: string }[] = [];
      if (data.files && data.files.length > 0) {
        Array.from(data.files).forEach((file, idx) => {
          const hasUsefulName =
            file.name && file.name !== "image.png" && file.name !== "blob";
          collected.push({
            blob: file,
            filename: hasUsefulName ? file.name : makeClipboardFilename(file, idx),
          });
        });
      } else if (data.items && data.items.length > 0) {
        let idx = 0;
        for (const item of Array.from(data.items)) {
          if (item.kind === "file") {
            const blob = item.getAsFile();
            if (blob) {
              collected.push({
                blob,
                filename: makeClipboardFilename(blob, idx),
              });
              idx += 1;
            }
          }
        }
      }

      if (collected.length > 0) {
        event.preventDefault();
        enqueueFiles(collected);
      }
    };
    window.addEventListener("paste", handlePaste);
    return () => window.removeEventListener("paste", handlePaste);
  }, [canWrite, enqueueFiles]);

  // Close preview modal with Escape and revoke any active object URL on close/unmount.
  useEffect(() => {
    if (!preview) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setPreview((current) => {
          if (current?.imageUrl) URL.revokeObjectURL(current.imageUrl);
          return null;
        });
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [preview]);

  const closePreview = useCallback(() => {
    setPreview((current) => {
      if (current?.imageUrl) URL.revokeObjectURL(current.imageUrl);
      return null;
    });
    setCopiedPreviewText(false);
  }, []);

  useAndroidBackStack(() => {
    if (preview) {
      closePreview();
      return true;
    }
    if (dropPickerFileId) {
      setDropPickerFileId(null);
      return true;
    }
    if (sharePickerFileId) {
      setSharePickerFileId(null);
      return true;
    }
    if (confirmDeleteId) {
      setConfirmDeleteId(null);
      return true;
    }
    return false;
  });

  // Load preview blob when opening preview modal.
  const previewAbortRef = useRef<AbortController | null>(null);
  const openPreview = useCallback(
    async (file: TeamFileRecord) => {
      previewAbortRef.current?.abort();
      const controller = new AbortController();
      previewAbortRef.current = controller;

      setPreview((prev) => {
        if (prev?.imageUrl) URL.revokeObjectURL(prev.imageUrl);
        return {
          file,
          loading: true,
          error: "",
          imageUrl: null,
          text: null,
          clipped: false,
        };
      });
      setCopiedPreviewText(false);

      try {
        const { blob, contentType } = await client.fetchPreviewBlob(file.id, controller.signal);
        if (controller.signal.aborted) return;

        if (isPreviewableImage(file.content_type, file.filename) && isPreviewableImage(contentType, file.filename)) {
          const objectUrl = URL.createObjectURL(blob);
          setPreview({
            file,
            loading: false,
            error: "",
            imageUrl: objectUrl,
            text: null,
            clipped: false,
          });
        } else if (isPreviewableText(file.content_type, file.filename)) {
          const fullText = await blob.text();
          if (controller.signal.aborted) return;
          setPreview({
            file,
            loading: false,
            error: "",
            imageUrl: null,
            text: fullText.slice(0, MAX_TEXT_PREVIEW_CHARS),
            clipped: fullText.length > MAX_TEXT_PREVIEW_CHARS,
          });
        } else {
          setPreview({
            file,
            loading: false,
            error: "该文件类型不支持在线预览，请下载后在本地查看。",
            imageUrl: null,
            text: null,
            clipped: false,
          });
        }
        setFiles((prev) =>
          prev.map((row) =>
            row.id === file.id ? { ...row, download_count: row.download_count + 1 } : row
          )
        );
      } catch (err) {
        if (controller.signal.aborted) return;
        setPreview({
          file,
          loading: false,
          error: errorMessage(err, "加载预览失败"),
          imageUrl: null,
          text: null,
          clipped: false,
        });
      }
    },
    [client]
  );

  useEffect(() => {
    return () => {
      previewAbortRef.current?.abort();
    };
  }, []);

  const handleFileInputChange = (event: ChangeEvent<HTMLInputElement>) => {
    const picked = event.target.files;
    if (picked && picked.length > 0) {
      enqueueFiles(
        Array.from(picked).map((file) => ({
          blob: file,
          filename: file.name || "upload.bin",
        }))
      );
    }
    event.target.value = "";
  };

  const handleDragEnter = (event: DragEvent<HTMLDivElement>) => {
    if (!canWrite) return;
    event.preventDefault();
    dragDepthRef.current += 1;
    setDragActive(true);
  };

  const handleDragOver = (event: DragEvent<HTMLDivElement>) => {
    if (!canWrite) return;
    event.preventDefault();
    event.dataTransfer.dropEffect = "copy";
  };

  const handleDragLeave = (event: DragEvent<HTMLDivElement>) => {
    if (!canWrite) return;
    event.preventDefault();
    dragDepthRef.current = Math.max(0, dragDepthRef.current - 1);
    if (dragDepthRef.current === 0) {
      setDragActive(false);
    }
  };

  const handleDrop = (event: DragEvent<HTMLDivElement>) => {
    if (!canWrite) return;
    event.preventDefault();
    dragDepthRef.current = 0;
    setDragActive(false);
    const dropped = event.dataTransfer.files;
    if (dropped && dropped.length > 0) {
      enqueueFiles(
        Array.from(dropped).map((file) => ({
          blob: file,
          filename: file.name || "upload.bin",
        }))
      );
    }
  };

  const handleDropzoneKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (!canWrite) return;
    if (event.target !== event.currentTarget) return;
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      fileInputRef.current?.click();
    }
  };

  const handleDownload = async (file: TeamFileRecord) => {
    setDownloadingId(file.id);
    setError("");
    try {
      const savedPath = await client.downloadFile(
        file.id,
        file.filename,
        undefined,
        file.content_type
      );
      setFiles((prev) =>
        prev.map((row) =>
          row.id === file.id ? { ...row, download_count: row.download_count + 1 } : row
        )
      );
      setNotice(
        savedPath
          ? `已保存到设备：${savedPath}`
          : `已开始下载「${file.filename}」`
      );
    } catch (err) {
      setError(errorMessage(err, `下载「${file.filename}」失败`));
    } finally {
      setDownloadingId((curr) => (curr === file.id ? null : curr));
    }
  };

  const handleCopySha = async (file: TeamFileRecord) => {
    if (await copyTextToClipboard(file.sha256)) {
      setCopiedShaId(file.id);
      window.setTimeout(() => {
        setCopiedShaId((curr) => (curr === file.id ? null : curr));
      }, 1800);
    }
  };

  const handleDropToSession = async (file: TeamFileRecord) => {
    if (!dropSessionId || dropping) return;
    setDropping(true);
    setError("");
    try {
      const result = await client.dropToSession(
        file.id,
        dropSessionId,
        dropSubdir.trim() || undefined
      );
      setDropResults((prev) => ({ ...prev, [file.id]: result }));
      setDropPickerFileId(null);
      setDropSubdir("");
      setNotice(`已投递「${file.filename}」至会话目录 ${result.relative_path}`);
    } catch (err) {
      setError(errorMessage(err, "投递到 Agent 会话失败"));
    } finally {
      setDropping(false);
    }
  };

  const handleShareToRoom = async (file: TeamFileRecord) => {
    if (!onShareToRoom || !shareRoomId || sharing) return;
    setSharing(true);
    setError("");
    try {
      await onShareToRoom(shareRoomId, file);
      const target = sortedRooms.find((r) => r.id === shareRoomId);
      setSharePickerFileId(null);
      setNotice(`已将「${file.filename}」分享到 ${target ? roomDisplayLabel(target) : "频道"}`);
    } catch (err) {
      setError(errorMessage(err, "发送到频道失败"));
    } finally {
      setSharing(false);
    }
  };

  const handleDelete = async (file: TeamFileRecord) => {
    setDeletingId(file.id);
    setError("");
    try {
      await client.deleteFile(file.id);
      setFiles((prev) => prev.filter((row) => row.id !== file.id));
      setConfirmDeleteId(null);
      setNotice(`已删除「${file.filename}」`);
    } catch (err) {
      setError(errorMessage(err, "删除文件失败"));
    } finally {
      setDeletingId((curr) => (curr === file.id ? null : curr));
    }
  };

  const categoryCounts = useMemo(() => {
    const counts: Record<FileCategory, number> = {
      all: files.length,
      image: 0,
      text: 0,
      other: 0,
    };
    for (const file of files) {
      counts[classifyFileCategory(file.content_type, file.filename)] += 1;
    }
    return counts;
  }, [files]);

  const visibleFiles = useMemo(() => {
    if (category === "all") return files;
    return files.filter((file) => classifyFileCategory(file.content_type, file.filename) === category);
  }, [files, category]);

  return (
    <section className="qft-hub" aria-label="空间快传">
      <header className="qft-hero-bar">
        <div className="qft-hero-title">
          <span className="qft-hero-icon" aria-hidden="true">
            <Smartphone size={18} />
          </span>
          <div>
            <h2>空间快传</h2>
            <p>电脑与手机实时秒传 · 单文件最大 {formatBytes(MAX_TRANSFER_FILE_BYTES)}</p>
          </div>
        </div>
        <div className="qft-hero-actions">
          <span className="qft-count-chip">{files.length} 个文件</span>
          <button
            type="button"
            className="qft-icon-btn"
            aria-label="刷新快传列表"
            onClick={() => setManualReload((n) => n + 1)}
          >
            <RefreshCw size={15} className={loading ? "qft-spin" : ""} />
          </button>
        </div>
      </header>

      {canWrite ? (
        <div
          className={`qft-dropzone ${dragActive ? "is-dragging" : ""}`}
          role="button"
          tabIndex={0}
          aria-label="上传文件到空间快传"
          onClick={(e) => {
            if ((e.target as HTMLElement).closest(".qft-dropzone-controls")) return;
            fileInputRef.current?.click();
          }}
          onKeyDown={handleDropzoneKeyDown}
          onDragEnter={handleDragEnter}
          onDragOver={handleDragOver}
          onDragLeave={handleDragLeave}
          onDrop={handleDrop}
        >
          <input
            ref={fileInputRef}
            type="file"
            multiple
            className="qft-file-input"
            aria-hidden="true"
            tabIndex={-1}
            onChange={handleFileInputChange}
          />
          <div className="qft-dropzone-main">
            <span className="qft-dropzone-glyph" aria-hidden="true">
              <UploadCloud size={26} strokeWidth={1.65} />
            </span>
            <div className="qft-dropzone-copy">
              <strong>拖拽文件到此处、点击选择，或按 Ctrl+V 粘贴截图 — 电脑与手机实时秒传</strong>
              <span>支持多文件并行上传、实时进度与一键投递到 Agent 会话工作区</span>
            </div>
            <button
              type="button"
              className="btn btn-primary qft-pick-btn"
              onClick={(e) => {
                e.stopPropagation();
                fileInputRef.current?.click();
              }}
            >
              <UploadCloud size={15} />
              选择文件
            </button>
          </div>

          <div
            className="qft-dropzone-controls"
            onClick={(e) => e.stopPropagation()}
          >
            <label className="qft-note-field">
              <span>备注</span>
              <input
                type="text"
                maxLength={500}
                placeholder="可选备注，例如：首页截图 / 报错日志"
                value={note}
                onChange={(e) => setNote(e.target.value)}
              />
            </label>
            <div className="qft-ttl-group" role="group" aria-label="保留时长">
              <span className="qft-ttl-label">
                <Clock size={13} />
                保留
              </span>
              <div className="qft-pill-track">
                {TTL_OPTIONS.map((opt) => (
                  <button
                    key={opt.id}
                    type="button"
                    className={`qft-pill-btn ${ttlPreset === opt.id ? "active" : ""}`}
                    aria-pressed={ttlPreset === opt.id}
                    onClick={() => setTtlPreset(opt.id)}
                  >
                    {opt.label}
                  </button>
                ))}
              </div>
            </div>
          </div>
        </div>
      ) : (
        <div className="qft-readonly-banner" role="note">
          当前角色为只读权限，可浏览、预览并下载空间内的快传文件。
        </div>
      )}

      {queue.length > 0 && (
        <div className="qft-queue" aria-label="上传队列">
          {queue.map((item) => (
            <div key={item.id} className={`qft-queue-row is-${item.status}`}>
              <div className="qft-queue-head">
                <span className="qft-queue-name" title={item.filename}>
                  {item.filename}
                </span>
                <span className="qft-queue-stats">
                  {item.status === "uploading" && (
                    <>
                      {item.progress.percent}%
                      {item.progress.bytesPerSec > 0 && (
                        <> · {formatBytes(item.progress.bytesPerSec)}/s</>
                      )}
                    </>
                  )}
                  {item.status === "done" && (
                    <span className="qft-queue-ok">
                      <Check size={13} />
                      已完成 · {formatBytes(item.size)}
                    </span>
                  )}
                  {(item.status === "error" || item.status === "cancelled") && (
                    <span className="qft-queue-err">{item.error}</span>
                  )}
                </span>
                {item.status === "uploading" ? (
                  <button
                    type="button"
                    className="qft-queue-cancel"
                    onClick={() => item.controller.abort()}
                  >
                    取消
                  </button>
                ) : (
                  <button
                    type="button"
                    className="qft-icon-btn qft-icon-sm"
                    aria-label="关闭上传记录"
                    onClick={() => setQueue((prev) => prev.filter((q) => q.id !== item.id))}
                  >
                    <X size={14} />
                  </button>
                )}
              </div>
              <div
                className="qft-progress-track"
                role="progressbar"
                aria-valuenow={item.progress.percent}
                aria-valuemin={0}
                aria-valuemax={100}
              >
                <div
                  className="qft-progress-fill"
                  style={{ width: `${item.progress.percent}%` }}
                />
              </div>
            </div>
          ))}
        </div>
      )}

      {notice && (
        <div className="qft-banner qft-banner-ok" role="status">
          <span>{notice}</span>
          <button
            type="button"
            className="qft-icon-btn qft-icon-sm"
            aria-label="关闭提示"
            onClick={() => setNotice("")}
          >
            <X size={14} />
          </button>
        </div>
      )}

      {error && (
        <div className="qft-banner qft-banner-err" role="alert">
          <span>{error}</span>
          <button
            type="button"
            className="qft-icon-btn qft-icon-sm"
            aria-label="关闭错误"
            onClick={() => setError("")}
          >
            <X size={14} />
          </button>
        </div>
      )}

      <div className="qft-toolbar">
        <div className="qft-pill-track qft-filter-pills" role="tablist" aria-label="文件分类筛选">
          {FILTER_TABS.map((tab) => (
            <button
              key={tab.id}
              type="button"
              role="tab"
              aria-selected={category === tab.id}
              className={`qft-pill-btn ${category === tab.id ? "active" : ""}`}
              onClick={() => setCategory(tab.id)}
            >
              <span>{tab.label}</span>
              <span className="qft-pill-count">{categoryCounts[tab.id]}</span>
            </button>
          ))}
        </div>
        <label className="qft-search-box">
          <Search size={15} aria-hidden="true" />
          <input
            type="search"
            aria-label="搜索文件名或备注"
            placeholder="搜索文件名或备注…"
            maxLength={120}
            value={searchInput}
            onChange={(e) => setSearchInput(e.target.value)}
          />
          {searchInput && (
            <button
              type="button"
              className="qft-search-clear"
              aria-label="清空搜索"
              onClick={() => setSearchInput("")}
            >
              <X size={13} />
            </button>
          )}
        </label>
      </div>

      {loading && files.length === 0 ? (
        <div className="qft-empty-state" role="status">
          <RefreshCw size={22} className="qft-spin" />
          <p>正在加载空间快传文件…</p>
        </div>
      ) : visibleFiles.length === 0 ? (
        <div className="qft-empty-state">
          <UploadCloud size={36} strokeWidth={1.35} />
          <h3>{debouncedQuery || category !== "all" ? "没有找到匹配的文件" : "空间快传区还是空的"}</h3>
          <p>
            {debouncedQuery || category !== "all"
              ? "尝试更换关键词或切换到「全部」分类。"
              : canWrite
                ? "在上方拖入文件、点击选择或直接 Ctrl+V 粘贴截图，手机和电脑立即可见。"
                : "团队成员上传文件后，将实时出现在这里。"}
          </p>
          {(debouncedQuery || category !== "all") && (
            <button
              type="button"
              className="btn"
              onClick={() => {
                setSearchInput("");
                setCategory("all");
              }}
            >
              重置筛选
            </button>
          )}
        </div>
      ) : (
        <div className="qft-grid" aria-label="快传文件列表">
          {visibleFiles.map((file) => {
            const uploaderName =
              memberNameById.get(file.uploaded_by) ?? file.uploaded_by.slice(0, 8);
            const expiryText = formatRemainingExpiry(file.expires_at);
            const canPreview =
              file.size_bytes <= MAX_INLINE_PREVIEW_BYTES &&
              (isPreviewableImage(file.content_type, file.filename) ||
                isPreviewableText(file.content_type, file.filename));
            const canDelete =
              canAdmin || (canWrite && file.uploaded_by === currentMemberId);
            const dropResult = dropResults[file.id];
            const isDropOpen = dropPickerFileId === file.id;
            const isShareOpen = sharePickerFileId === file.id;
            const isConfirmDelete = confirmDeleteId === file.id;

            return (
              <article key={file.id} className="qft-card">
                <div className="qft-card-head">
                  <FileTypeBadge contentType={file.content_type} filename={file.filename} />
                  <div className="qft-card-title-wrap">
                    <h3 className="qft-card-filename" title={file.filename}>
                      {file.filename}
                    </h3>
                    <div className="qft-card-subline">
                      <span>{formatBytes(file.size_bytes)}</span>
                      <span aria-hidden="true">·</span>
                      <button
                        type="button"
                        className="qft-sha-chip"
                        title={`点击复制完整 SHA-256: ${file.sha256}`}
                        onClick={() => void handleCopySha(file)}
                      >
                        <Hash size={11} />
                        {copiedShaId === file.id ? "已复制" : file.sha256.slice(0, 8)}
                      </button>
                      {expiryText && (
                        <>
                          <span aria-hidden="true">·</span>
                          <span className="qft-expiry-chip">
                            <Clock size={11} />
                            {expiryText}
                          </span>
                        </>
                      )}
                    </div>
                  </div>
                </div>

                {file.note && <p className="qft-card-note">{file.note}</p>}

                <div className="qft-card-meta">
                  <span>{uploaderName}</span>
                  <span aria-hidden="true">·</span>
                  <span>{formatRelativeTime(file.created_at)}</span>
                  <span aria-hidden="true">·</span>
                  <span>{file.download_count} 次下载</span>
                </div>

                {dropResult && (
                  <div className="qft-drop-receipt" role="status">
                    <span>
                      已投递至 <code>{dropResult.relative_path}</code>
                    </span>
                    {onOpenSession && (
                      <button
                        type="button"
                        className="qft-link-btn"
                        onClick={() => onOpenSession(dropResult.session_id)}
                      >
                        打开会话
                        <ArrowUpRight size={13} />
                      </button>
                    )}
                  </div>
                )}

                <div className="qft-card-actions">
                  {canPreview && (
                    <button
                      type="button"
                      className="qft-act-btn"
                      onClick={() => void openPreview(file)}
                    >
                      <Eye size={14} />
                      预览
                    </button>
                  )}
                  <button
                    type="button"
                    className="qft-act-btn qft-act-primary"
                    disabled={downloadingId === file.id}
                    onClick={() => void handleDownload(file)}
                  >
                    <Download size={14} />
                    {downloadingId === file.id ? "下载中…" : "下载"}
                  </button>
                  {canWrite && (
                    <button
                      type="button"
                      className={`qft-act-btn ${isDropOpen ? "active" : ""}`}
                      aria-expanded={isDropOpen}
                      onClick={() => {
                        setSharePickerFileId(null);
                        setConfirmDeleteId(null);
                        setDropPickerFileId(isDropOpen ? null : file.id);
                      }}
                    >
                      <FolderInput size={14} />
                      投递到 Agent 会话
                    </button>
                  )}
                  {onShareToRoom && sortedRooms.length > 0 && (
                    <button
                      type="button"
                      className={`qft-act-btn ${isShareOpen ? "active" : ""}`}
                      aria-expanded={isShareOpen}
                      onClick={() => {
                        setDropPickerFileId(null);
                        setConfirmDeleteId(null);
                        setSharePickerFileId(isShareOpen ? null : file.id);
                      }}
                    >
                      <MessageSquare size={14} />
                      发到频道
                    </button>
                  )}
                  {canDelete && !isConfirmDelete && (
                    <button
                      type="button"
                      className="qft-act-btn qft-act-danger"
                      aria-label={`删除 ${file.filename}`}
                      onClick={() => {
                        setDropPickerFileId(null);
                        setSharePickerFileId(null);
                        setConfirmDeleteId(file.id);
                      }}
                    >
                      <Trash2 size={14} />
                      删除
                    </button>
                  )}
                </div>

                {isDropOpen && (
                  <div className="qft-inline-tray" role="region" aria-label="投递到 Agent 会话">
                    <div className="qft-tray-row">
                      <select
                        aria-label="选择目标 Agent 会话"
                        value={dropSessionId}
                        onChange={(e) => setDropSessionId(e.target.value)}
                      >
                        {sortedSessions.length === 0 ? (
                          <option value="">暂无可用会话</option>
                        ) : (
                          sortedSessions.map((session) => (
                            <option key={session.id} value={session.id}>
                              {sessionDisplayLabel(session)}
                            </option>
                          ))
                        )}
                      </select>
                      <input
                        type="text"
                        aria-label="目标子目录（默认 .om-uploads）"
                        placeholder="子目录，默认 .om-uploads"
                        maxLength={120}
                        value={dropSubdir}
                        onChange={(e) => setDropSubdir(e.target.value)}
                      />
                    </div>
                    <div className="qft-tray-actions">
                      <button
                        type="button"
                        className="btn btn-primary btn-sm"
                        disabled={dropping || !dropSessionId}
                        onClick={() => void handleDropToSession(file)}
                      >
                        <FolderInput size={13} />
                        {dropping ? "投递中…" : "确认投递"}
                      </button>
                      <button
                        type="button"
                        className="btn btn-ghost btn-sm"
                        onClick={() => setDropPickerFileId(null)}
                      >
                        取消
                      </button>
                    </div>
                  </div>
                )}

                {isShareOpen && (
                  <div className="qft-inline-tray" role="region" aria-label="发送到频道">
                    <div className="qft-tray-row">
                      <select
                        aria-label="选择目标频道"
                        value={shareRoomId}
                        onChange={(e) => setShareRoomId(e.target.value)}
                      >
                        {sortedRooms.map((room) => (
                          <option key={room.id} value={room.id}>
                            {roomDisplayLabel(room)}
                          </option>
                        ))}
                      </select>
                    </div>
                    <div className="qft-tray-actions">
                      <button
                        type="button"
                        className="btn btn-primary btn-sm"
                        disabled={sharing || !shareRoomId}
                        onClick={() => void handleShareToRoom(file)}
                      >
                        <Send size={13} />
                        {sharing ? "发送中…" : "发送到频道"}
                      </button>
                      <button
                        type="button"
                        className="btn btn-ghost btn-sm"
                        onClick={() => setSharePickerFileId(null)}
                      >
                        取消
                      </button>
                    </div>
                  </div>
                )}

                {isConfirmDelete && (
                  <div className="qft-inline-tray qft-tray-danger" role="alertdialog" aria-label="确认删除文件">
                    <span>确认永久删除「{file.filename}」？磁盘文件将同步移除。</span>
                    <div className="qft-tray-actions">
                      <button
                        type="button"
                        className="btn btn-danger btn-sm"
                        disabled={deletingId === file.id}
                        onClick={() => void handleDelete(file)}
                      >
                        {deletingId === file.id ? "删除中…" : "确认删除"}
                      </button>
                      <button
                        type="button"
                        className="btn btn-ghost btn-sm"
                        onClick={() => setConfirmDeleteId(null)}
                      >
                        取消
                      </button>
                    </div>
                  </div>
                )}
              </article>
            );
          })}
        </div>
      )}

      {preview && (
        <div
          className="qft-modal-backdrop modal-backdrop"
          role="dialog"
          aria-modal="true"
          aria-label={`预览 ${preview.file.filename}`}
          onClick={(e) => {
            if (e.target === e.currentTarget) closePreview();
          }}
        >
          <div className="qft-preview-sheet">
            <div className="qft-sheet-handle" aria-hidden="true" />
            <header className="qft-preview-head">
              <div className="qft-preview-title">
                <FileTypeBadge
                  contentType={preview.file.content_type}
                  filename={preview.file.filename}
                />
                <div>
                  <h3>{preview.file.filename}</h3>
                  <small>
                    {formatBytes(preview.file.size_bytes)} · SHA {preview.file.sha256.slice(0, 12)}
                  </small>
                </div>
              </div>
              <div className="qft-preview-tools">
                {preview.text !== null && (
                  <button
                    type="button"
                    className="qft-act-btn"
                    onClick={() => {
                      if (preview.text === null) return;
                      void copyTextToClipboard(preview.text).then((ok) => {
                        if (!ok) return;
                        setCopiedPreviewText(true);
                        window.setTimeout(() => setCopiedPreviewText(false), 1800);
                      });
                    }}
                  >
                    {copiedPreviewText ? <Check size={14} /> : <Copy size={14} />}
                    {copiedPreviewText ? "已复制" : "复制文本"}
                  </button>
                )}
                <button
                  type="button"
                  className="qft-act-btn qft-act-primary"
                  onClick={() => void handleDownload(preview.file)}
                >
                  <Download size={14} />
                  下载
                </button>
                <button
                  type="button"
                  className="qft-icon-btn"
                  aria-label="关闭预览"
                  onClick={closePreview}
                >
                  <X size={16} />
                </button>
              </div>
            </header>

            <div className="qft-preview-body">
              {preview.loading ? (
                <div className="qft-preview-state" role="status">
                  <RefreshCw size={20} className="qft-spin" />
                  <span>正在加载预览内容…</span>
                </div>
              ) : preview.error ? (
                <div className="qft-preview-state qft-preview-err" role="alert">
                  <span>{preview.error}</span>
                </div>
              ) : preview.imageUrl ? (
                <div className="qft-preview-image-wrap">
                  <img src={preview.imageUrl} alt={preview.file.filename} />
                </div>
              ) : preview.text !== null ? (
                <>
                  <pre className="qft-preview-code">
                    {preview.text || "（空文件）"}
                  </pre>
                  {preview.clipped && (
                    <p className="qft-preview-clipped">
                      内容较长，仅预览前 {MAX_TEXT_PREVIEW_CHARS.toLocaleString()} 个字符；点击「下载」可查看完整文件。
                    </p>
                  )}
                </>
              ) : null}
            </div>
          </div>
        </div>
      )}
    </section>
  );
}

export default QuickFileTransfer;
