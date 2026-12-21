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
  await fetch("/api/auth/logout", {
    method: "POST",
    credentials: "same-origin",
  });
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
  return inline ? `${data.url}?inline=1` : data.url;
}

export function blobImageUrl(sessionId: string, sha256: string): string {
  return `/api/blobs/${encodeURIComponent(sessionId)}/${encodeURIComponent(sha256)}`;
}

export function rawWorkspaceFileUrl(workspace: string, relPath: string): string {
  const q = new URLSearchParams({ workspace, path: relPath });
  return `/api/files/raw?${q.toString()}`;
}

const ALLOWED_IMAGE_MIMES = new Set(["image/png", "image/jpeg", "image/gif", "image/webp"]);
const MAX_IMAGE_DIM = 2048;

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
