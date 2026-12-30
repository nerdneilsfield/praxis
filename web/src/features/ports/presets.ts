import type { ViewportPresetId } from "../../components/PinnedAppsModal";
import { useToolShelf } from "../../components/ToolShelf";
import { rpc } from "../../rpc/connection";
import type { ForwardedPortInfo } from "../../rpc/types.generated";

export interface PortPreset {
  id: string;
  name: string;
  port: number;
  local?: number;
  path: string;
  viewport: ViewportPresetId;
}

export function portPreset(
  port: number,
  label?: string | null,
  local?: number,
  path = "/",
  viewport: ViewportPresetId = "desktop",
): PortPreset {
  const name = label?.trim() || `端口 ${port}`;
  const urlPath = path.startsWith("/") ? path : `/${path}`;
  return { id: JSON.stringify([port, local, urlPath]), name, port, local, path: urlPath, viewport };
}

export function usePortPresets(workspace: string) {
  return useToolShelf<PortPreset>("ports", workspace);
}

export function forwardPort(preset: PortPreset, workspace: string, sessionId?: string | null) {
  return rpc.call("ports/forward", {
    port: preset.port,
    label: preset.name,
    workspace: workspace || undefined,
    session_id: sessionId || undefined,
  });
}

export function proxyPath(id: string, path = "/") {
  return `/api/ports/${encodeURIComponent(id)}${path.startsWith("/") ? path : `/${path}`}`;
}

export type PinnedPort = PortPreset & { workspace: string; sessionId?: string | null };

export function pinTarget(item: ForwardedPortInfo, path: string, viewport: ViewportPresetId): PinnedPort {
  return {
    ...portPreset(item.port, item.label, undefined, path, viewport),
    workspace: item.workspace || "",
    sessionId: item.session_id,
  };
}
