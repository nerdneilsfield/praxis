import type { DragEvent, PointerEvent } from "react";
import { toast } from "sonner";
import { mintArtifactDownloadUrl, rawWorkspaceFileUrl } from "../rpc/auth";
import { isDrivePath } from "./workspacePath";

export function resolveDesktopFilePath(workspace: string, filePath: string) {
  if (filePath.startsWith("/") || filePath === "~" || filePath.startsWith("~/") || isDrivePath(filePath)) {
    return filePath;
  }
  return workspace ? `${workspace.replace(/\/+$/, "")}/${filePath}` : filePath;
}

function downloadDrag(e: DragEvent, url: string, filename: string, mime = "application/octet-stream") {
  const name =
    filename
      .split(/[/\\]/)
      .pop()
      ?.replace(/[:\x00-\x1f]/g, "_") || "download";
  const transfer = e.dataTransfer;
  transfer.clearData();
  transfer.effectAllowed = "copy";
  transfer.setData("DownloadURL", `${mime}:${name}:${new URL(url, location.href).href}`);
  transfer.setData("text/plain", name);
}

export function fileDrag(workspace: string, path: string, name = path) {
  return {
    draggable: true,
    onDragStart(e: DragEvent) {
      const desktop = window.praxisDesktop;
      if (desktop?.profileKind === "local" && desktop.startFileDrag) {
        e.preventDefault();
        void desktop.startFileDrag(resolveDesktopFilePath(workspace, path)).catch(() => {
          toast.error("无法拖出文件，请检查它是否仍存在");
        });
      } else {
        downloadDrag(e, rawWorkspaceFileUrl(workspace, path, true), name);
      }
    },
  };
}

export function downloadDragProps(url: string, name: string) {
  if (url.startsWith("/api/files/raw?")) {
    const params = new URLSearchParams(url.slice(url.indexOf("?") + 1));
    const path = params.get("path");
    if (path) return fileDrag(params.get("workspace") ?? "", path, name);
  }
  if (!url.startsWith("/api/blobs/") && !url.startsWith("data:image/")) return {};
  return { draggable: true, onDragStart: (e: DragEvent) => downloadDrag(e, url, name) };
}

// The archive endpoint requires a one-use token. dragstart cannot await the network.
const tickets = new WeakMap<Element, { id: string; expires: number; url?: string }>();

export function artifactDrag(sessionId: string, id: string, name: string, mime?: string | null) {
  const key = `${sessionId}/${id}`;
  function prepare(e: PointerEvent) {
    if (e.pointerType !== "mouse") return;
    const el = e.currentTarget;
    const prev = tickets.get(el);
    if (prev?.id === key && prev.expires > Date.now()) return;
    const ticket = { id: key, expires: Date.now() + 55000, url: "" };
    tickets.set(el, ticket);
    void mintArtifactDownloadUrl(id, sessionId).then(
      (url) => {
        ticket.url = url;
      },
      () => {
        ticket.expires = 0;
      },
    );
  }
  return {
    draggable: true,
    onPointerEnter: prepare,
    onPointerDown: prepare,
    onDragStart(e: DragEvent) {
      const ticket = tickets.get(e.currentTarget);
      if (!ticket?.url || ticket.id !== key || ticket.expires <= Date.now()) {
        e.preventDefault();
        toast.info("附件还未准备好，请稍后再拖动，或点击下载");
        return;
      }
      tickets.delete(e.currentTarget);
      downloadDrag(e, ticket.url, name, mime || undefined);
    },
  };
}
