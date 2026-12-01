import { describe, expect, it } from "vitest";
import {
  buildDownloadUrl,
  buildUploadUrl,
  classifyFileCategory,
  encodeUploadFilename,
  formatBytes,
  formatRelativeTime,
  formatRemainingExpiry,
  isPreviewableImage,
  isPreviewableText,
} from "./filesClient";

describe("filesClient utilities", () => {
  it("formats byte sizes cleanly across B, KiB, MiB, and GiB", () => {
    expect(formatBytes(0)).toBe("0 B");
    expect(formatBytes(-42)).toBe("0 B");
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(1024)).toBe("1.0 KiB");
    expect(formatBytes(1536)).toBe("1.5 KiB");
    expect(formatBytes(120 * 1024)).toBe("120 KiB");
    expect(formatBytes(5 * 1024 * 1024)).toBe("5.0 MiB");
    expect(formatBytes(2 * 1024 * 1024 * 1024)).toBe("2.0 GiB");
  });

  it("identifies safe raster images while rejecting SVG", () => {
    expect(isPreviewableImage("image/png")).toBe(true);
    expect(isPreviewableImage("IMAGE/JPEG; charset=binary")).toBe(true);
    expect(isPreviewableImage("image/webp")).toBe(true);
    expect(isPreviewableImage("image/gif")).toBe(true);
    expect(isPreviewableImage("application/octet-stream", "shot.png")).toBe(true);

    // Stored XSS protection: SVG must never be treated as an inline raster image.
    expect(isPreviewableImage("image/svg+xml")).toBe(false);
    expect(isPreviewableImage("image/svg+xml", "vector.svg")).toBe(false);
    expect(isPreviewableImage("application/pdf", "doc.pdf")).toBe(false);
  });

  it("identifies previewable text, JSON, and source code files", () => {
    expect(isPreviewableText("text/plain")).toBe(true);
    expect(isPreviewableText("text/plain; charset=utf-8")).toBe(true);
    expect(isPreviewableText("application/json")).toBe(true);
    expect(isPreviewableText("text/markdown")).toBe(true);
    expect(isPreviewableText("application/octet-stream", "main.rs")).toBe(true);
    expect(isPreviewableText("application/octet-stream", "App.tsx")).toBe(true);
    expect(isPreviewableText("application/octet-stream", "server.log")).toBe(true);
    expect(isPreviewableText("application/octet-stream", "archive.zip")).toBe(false);
    expect(isPreviewableText("image/png", "photo.png")).toBe(false);
  });

  it("classifies files into image, text, and other categories", () => {
    expect(classifyFileCategory("image/png", "preview.png")).toBe("image");
    expect(classifyFileCategory("application/json", "config.json")).toBe("text");
    expect(classifyFileCategory("application/octet-stream", "notes.md")).toBe("text");
    expect(classifyFileCategory("application/zip", "release.zip")).toBe("other");
  });

  it("encodes filenames safely for X-File-Name header", () => {
    expect(encodeUploadFilename("report.pdf")).toBe("report.pdf");
    expect(encodeUploadFilename("需求文档 (终稿).pdf")).toBe(
      encodeURIComponent("需求文档 (终稿).pdf")
    );
    expect(encodeUploadFilename("../../etc/passwd")).toBe("passwd");
    expect(encodeUploadFilename("C:\\Users\\demo\\a b.png")).toBe("a%20b.png");
    expect(encodeUploadFilename("  \r\n  ")).toBe("upload.bin");
    expect(encodeUploadFilename(undefined)).toBe("upload.bin");
  });

  it("constructs upload and download URLs cleanly without leaking credentials", () => {
    expect(buildUploadUrl("https://space.example.com/")).toBe(
      "https://space.example.com/api/v1/team/files"
    );

    const url = buildUploadUrl("http://127.0.0.1:8080///", {
      roomId: "room-1",
      sessionId: "sess-2",
      note: "手机截图",
      ttlSecs: 86400,
    });
    const parsed = new URL(url);
    expect(parsed.origin).toBe("http://127.0.0.1:8080");
    expect(parsed.pathname).toBe("/api/v1/team/files");
    expect(parsed.searchParams.get("room_id")).toBe("room-1");
    expect(parsed.searchParams.get("session_id")).toBe("sess-2");
    expect(parsed.searchParams.get("note")).toBe("手机截图");
    expect(parsed.searchParams.get("ttl_secs")).toBe("86400");
    expect(parsed.searchParams.has("token")).toBe(false);

    expect(buildDownloadUrl("https://space.example.com/", "f/1")).toBe(
      "https://space.example.com/api/v1/team/files/f%2F1/download"
    );
    expect(buildDownloadUrl("https://space.example.com", "f1", true)).toBe(
      "https://space.example.com/api/v1/team/files/f1/download?inline=1"
    );
  });

  it("formats relative timestamps and remaining expiry labels", () => {
    const now = 1_763_865_900_000;
    expect(formatRelativeTime(now - 10_000, now)).toBe("刚刚");
    expect(formatRelativeTime(now - 5 * 60_000, now)).toBe("5 分钟前");
    expect(formatRelativeTime(now - 3 * 3_600_000, now)).toBe("3 小时前");
    expect(formatRelativeTime(now - 2 * 86_400_000, now)).toBe("2 天前");

    expect(formatRemainingExpiry(null, now)).toBeNull();
    expect(formatRemainingExpiry(now - 1000, now)).toBe("已过期");
    expect(formatRemainingExpiry(now + 25 * 60_000, now)).toBe("25 分钟后过期");
    expect(formatRemainingExpiry(now + 12 * 3_600_000, now)).toBe("12 小时后过期");
    expect(formatRemainingExpiry(now + 5 * 86_400_000, now)).toBe("5 天后过期");
  });
});
