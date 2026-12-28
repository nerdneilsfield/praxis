import { workspaceUrl } from "./workspaceUrl";
import type { ImageInput } from "./types.generated";

export interface AuthStatus {
  authenticated: boolean;
  no_auth: boolean;
  version: string;
  remote: string | null;
  default_workspace: string | null;
  allow_daemon_stop: boolean;
}

export async function fetchAuthStatus(): Promise<AuthStatus> {
  const res = await fetch("/api/auth/status", { credentials: "same-origin" });
  if (!res.ok) throw new Error(`Auth status failed (${res.status})`);
  return (await res.json()) as AuthStatus;
}

export async function pairWithCode(code: string): Promise<void> {
  const res = await fetch("/api/auth/pair", {
    method: "POST",
    credentials: "same-origin",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ code }),
  });
  if (!res.ok) {
    const text = await res.text();
    throw new Error(text || `Pairing failed (${res.status})`);
  }
}

export async function loginWithToken(token: string): Promise<void> {
  const res = await fetch("/api/auth/login", {
    method: "POST",
    credentials: "same-origin",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ token }),
  });
  if (!res.ok) {
    const text = await res.text();
    throw new Error(text || `Login failed (${res.status})`);
  }
}

export async function logout(): Promise<void> {
  const res = await fetch("/api/auth/logout", {
    method: "POST",
    credentials: "same-origin",
  });
  if (!res.ok) {
    const text = await res.text();
    throw new Error(text || `Logout failed (${res.status})`);
  }
}

export async function mintArtifactDownloadUrl(
  reference: string,
  sessionId?: string,
  inline = false,
): Promise<string> {
  const res = await fetch("/api/artifacts/token", {
    method: "POST",
    credentials: "same-origin",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ ref: reference, session_id: sessionId ?? null }),
  });
  if (!res.ok) {
    const text = await res.text();
    throw new Error(text || `Failed to mint download token (${res.status})`);
  }
  const data = (await res.json()) as { url: string };
  return workspaceUrl(inline ? `${data.url}?inline=1` : data.url);
}

export function blobImageUrl(sessionId: string, sha256: string): string {
  return workspaceUrl(`/api/blobs/${encodeURIComponent(sessionId)}/${encodeURIComponent(sha256)}`);
}

export function rawWorkspaceFileUrl(workspace: string, relPath: string, download = false): string {
  const q = new URLSearchParams({ workspace, path: relPath });
  if (download) q.set("download", "1");
  return workspaceUrl(`/api/files/raw?${q.toString()}`);
}

const ALLOWED_IMAGE_MIMES = new Set(["image/png", "image/jpeg", "image/gif", "image/webp"]);
const MAX_IMAGE_DIM = 2048;

export function isSupportedVisionImage(file: File): boolean {
  return ALLOWED_IMAGE_MIMES.has(file.type);
}

export interface UploadedFileInfo {
  path: string;
  name: string;
  size: number;
  mime: string;
}

export interface UploadStatusInfo {
  exists: boolean;
  path: string;
  name: string;
  size: number;
}

const UPLOAD_CHUNK_BYTES = 1024 * 1024; // 1 MiB

export function generateUploadId(): string {
  const bytes = new Uint8Array(8);
  if (typeof crypto !== "undefined" && typeof crypto.getRandomValues === "function") {
    crypto.getRandomValues(bytes);
  } else {
    for (let i = 0; i < bytes.length; i++) {
      bytes[i] = Math.floor(Math.random() * 256);
    }
  }
  return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
}

function makeAbortError(signal?: AbortSignal): DOMException {
  if (signal?.reason instanceof DOMException) return signal.reason;
  return new DOMException("Upload aborted", "AbortError");
}

interface UploadControllerEntry {
  sessionId: string;
  ctrl: AbortController;
}

/** In-flight uploads of one connection instance; a same-named file on another host is a different entry. */
export class UploadTable {
  private controllers = new Map<string, UploadControllerEntry>();

  register(sessionId: string, fileId: string, ctrl: AbortController): void {
    const prev = this.controllers.get(fileId);
    if (prev && prev.ctrl !== ctrl) {
      prev.ctrl.abort();
    }
    this.controllers.set(fileId, { sessionId, ctrl });
  }

  isCurrent(fileId: string, ctrl: AbortController): boolean {
    return this.controllers.get(fileId)?.ctrl === ctrl;
  }

  clear(fileId: string, ctrl?: AbortController): void {
    if (!ctrl || this.controllers.get(fileId)?.ctrl === ctrl) {
      this.controllers.delete(fileId);
    }
  }

  abort(fileId: string): void {
    const entry = this.controllers.get(fileId);
    if (!entry) return;
    this.controllers.delete(fileId);
    entry.ctrl.abort();
  }

  abortSession(sessionId: string): void {
    for (const [fileId, entry] of this.controllers.entries()) {
      if (entry.sessionId === sessionId) {
        this.controllers.delete(fileId);
        entry.ctrl.abort();
      }
    }
  }

  abortAll(): void {
    for (const fileId of Array.from(this.controllers.keys())) this.abort(fileId);
  }
}


export async function queryUploadStatus(
  sessionId: string,
  uploadId: string,
  name: string,
  signal?: AbortSignal,
): Promise<UploadStatusInfo> {
  const q = new URLSearchParams({
    session_id: sessionId,
    upload_id: uploadId,
    name: name || "upload.bin",
  });
  const res = await fetch(workspaceUrl(`/api/uploads/status?${q.toString()}`), {
    method: "GET",
    credentials: "same-origin",
    signal,
  });
  if (!res.ok) {
    const text = await res.text();
    throw new Error(text || `查询上传状态失败 (${res.status})`);
  }
  return (await res.json()) as UploadStatusInfo;
}

/**
 * Resumable chunked file upload to `POST /api/uploads` in 1 MiB chunks.
 */
export async function uploadSessionFileResumable(
  sessionId: string,
  file: File,
  opts?: {
    uploadId?: string;
    expectedLastModified?: number;
    signal?: AbortSignal;
    onProgress?: (p: { loaded: number; total: number; pct: number; uploadId: string }) => void;
  },
): Promise<UploadedFileInfo & { uploadId: string }> {
  if (opts?.signal?.aborted) {
    throw makeAbortError(opts.signal);
  }

  const fileName = file.name || "upload.bin";
  const contentType = file.type || "application/octet-stream";
  const modifiedChanged =
    opts?.expectedLastModified !== undefined &&
    file.lastModified !== opts.expectedLastModified;
  const canResume = Boolean(opts?.uploadId) && !modifiedChanged;
  const uploadId = canResume ? opts!.uploadId! : generateUploadId();

  let offset = 0;
  if (canResume) {
    const status = await queryUploadStatus(sessionId, uploadId, fileName, opts?.signal);
    if (opts?.signal?.aborted) {
      throw makeAbortError(opts.signal);
    }
    offset = status.exists && status.size <= file.size ? status.size : 0;
    if (status.exists && status.size === file.size) {
      opts?.onProgress?.({ loaded: file.size, total: file.size, pct: 100, uploadId });
      return {
        path: status.path,
        name: status.name || fileName,
        size: status.size,
        mime: contentType,
        uploadId,
      };
    }
  }

  const postChunk = async (chunkOffset: number, body: Blob): Promise<UploadedFileInfo> => {
    const q = new URLSearchParams({
      session_id: sessionId,
      upload_id: uploadId,
      name: fileName,
      offset: String(chunkOffset),
    });
    const res = await fetch(workspaceUrl(`/api/uploads?${q.toString()}`), {
      method: "POST",
      credentials: "same-origin",
      signal: opts?.signal,
      headers: {
        "Content-Type": contentType,
      },
      body,
    });
    if (!res.ok) {
      const text = await res.text();
      throw new Error(text || `文件上传失败 (${res.status})`);
    }
    return (await res.json()) as UploadedFileInfo;
  };

  if (file.size === 0) {
    const uploaded = await postChunk(0, file);
    opts?.onProgress?.({ loaded: 0, total: 0, pct: 100, uploadId });
    return { ...uploaded, uploadId };
  }

  let lastResult: UploadedFileInfo | null = null;
  while (offset < file.size) {
    if (opts?.signal?.aborted) {
      throw makeAbortError(opts.signal);
    }
    const end = Math.min(file.size, offset + UPLOAD_CHUNK_BYTES);
    const chunk = file.slice(offset, end);
    lastResult = await postChunk(offset, chunk);
    offset = end;
    const pct = Math.min(100, Math.round((offset / file.size) * 100));
    opts?.onProgress?.({ loaded: offset, total: file.size, pct, uploadId });
  }

  if (!lastResult) {
    throw new Error("文件上传未返回结果");
  }
  return { ...lastResult, uploadId };
}

/**
 * Stream any non-image file to the daemon host's temporary upload directory via `POST /api/uploads`.
 */
export async function uploadSessionFile(
  sessionId: string,
  file: File,
): Promise<UploadedFileInfo> {
  const res = await uploadSessionFileResumable(sessionId, file);
  return {
    path: res.path,
    name: res.name,
    size: res.size,
    mime: res.mime,
  };
}

/**
 * Downscale images larger than 2048px on their long edge in the browser before base64 upload
 * (matching Praxis Daemon's 2048px limit while saving upload bandwidth).
 */
export async function prepareImageAttachment(file: File): Promise<ImageInput> {
  const mime = ALLOWED_IMAGE_MIMES.has(file.type) ? file.type : "image/png";
  // Keep GIFs untouched so animations survive if supported.
  if (mime === "image/gif") {
    const data = await fileToBase64(file);
    return { mime, data, name: file.name || "image.gif" };
  }

  try {
    const bmp = await createImageBitmap(file);
    const { width, height } = bmp;
    if (width <= MAX_IMAGE_DIM && height <= MAX_IMAGE_DIM && ALLOWED_IMAGE_MIMES.has(file.type)) {
      bmp.close();
      const data = await fileToBase64(file);
      return { mime, data, name: file.name || "image.png" };
    }
    const scale = Math.min(1, MAX_IMAGE_DIM / Math.max(width, height));
    const targetW = Math.max(1, Math.round(width * scale));
    const targetH = Math.max(1, Math.round(height * scale));
    const canvas = document.createElement("canvas");
    canvas.width = targetW;
    canvas.height = targetH;
    const ctx = canvas.getContext("2d");
    if (!ctx) {
      bmp.close();
      const data = await fileToBase64(file);
      return { mime, data, name: file.name || "image.png" };
    }
    ctx.drawImage(bmp, 0, 0, targetW, targetH);
    bmp.close();
    const outMime = mime === "image/jpeg" ? "image/jpeg" : "image/png";
    const dataUrl = canvas.toDataURL(outMime, 0.9);
    const base64 = dataUrl.slice(dataUrl.indexOf(",") + 1);
    return { mime: outMime, data: base64, name: file.name || "image.png" };
  } catch {
    const data = await fileToBase64(file);
    return { mime, data, name: file.name || "image.png" };
  }
}

function fileToBase64(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onerror = () => reject(new Error("failed to read image file"));
    reader.onload = () => {
      const result = String(reader.result ?? "");
      const idx = result.indexOf(",");
      resolve(idx >= 0 ? result.slice(idx + 1) : result);
    };
    reader.readAsDataURL(file);
  });
}
