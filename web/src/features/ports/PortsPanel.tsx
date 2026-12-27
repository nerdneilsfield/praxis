import { workspaceUrl } from "@/rpc/workspaceUrl";
import React, { useCallback, useEffect, useState } from "react";
import { createPortal } from "react-dom";
import {
  AppWindow,
  Check,
  Copy,
  ExternalLink,
  Eye,
  Globe,
  Link2,
  Loader2,
  Pin,
  Plus,
  RefreshCw,
  Trash2,
  Unlink,
  X,
} from "lucide-react";
import { rpc } from "../../rpc/connection";
import { useAppStore } from "../../stores/app";
import { copyText } from "@/utils/clipboard";
import {
  ResponsiveViewportBar,
  viewportContainerStyle,
  type ViewportPresetId,
} from "../../components/PinnedAppsModal";

export interface ForwardedPortInfo {
  id: string;
  port: number;
  label?: string | null;
  session_id?: string | null;
  workspace?: string | null;
  created_at?: number;
}

export interface LocalPortBindingInfo {
  port_id: string;
  remote_port: number;
  local_port: number;
  local_addr: string;
  label?: string | null;
  active_connections: number;
  total_connections: number;
}

async function fetchLocalPortBindings(): Promise<LocalPortBindingInfo[]> {
  const res = await fetch("/api/local-ports", { credentials: "same-origin" });
  if (!res.ok) {
    throw new Error((await res.text()) || `HTTP ${res.status}`);
  }
  const data = (await res.json()) as { bindings?: LocalPortBindingInfo[] };
  return Array.isArray(data.bindings) ? data.bindings : [];
}

async function bindLocalPortApi(params: {
  port_id: string;
  local_port?: number;
  fallback_ephemeral?: boolean;
}): Promise<LocalPortBindingInfo> {
  const res = await fetch("/api/local-ports", {
    method: "POST",
    credentials: "same-origin",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(params),
  });
  if (!res.ok) {
    throw new Error((await res.text()) || `HTTP ${res.status}`);
  }
  return (await res.json()) as LocalPortBindingInfo;
}

async function unbindLocalPortApi(portId: string): Promise<void> {
  const res = await fetch(`/api/local-ports/${encodeURIComponent(portId)}`, {
    method: "DELETE",
    credentials: "same-origin",
  });
  if (!res.ok && res.status !== 404) {
    throw new Error((await res.text()) || `HTTP ${res.status}`);
  }
}

export interface PortsPanelProps {
  sessionId: string | null;
  workspace: string;
}

type PortsRpcCaller = {
  call: (method: string, params?: Record<string, unknown>) => Promise<unknown>;
};

const portsRpc = rpc as unknown as PortsRpcCaller;

const PRESET_PORTS = [3000, 5173, 8000, 8080];

function unwrapPortsList(res: unknown): ForwardedPortInfo[] {
  if (Array.isArray(res)) {
    return res as ForwardedPortInfo[];
  }
  if (res && typeof res === "object" && Array.isArray((res as Record<string, unknown>).ports)) {
    return (res as Record<string, unknown>).ports as ForwardedPortInfo[];
  }
  return [];
}

function buildPortProxyPath(id: string, subPath = "/"): string {
  const cleanSub = subPath.startsWith("/") ? subPath : `/${subPath}`;
  return `/api/ports/${encodeURIComponent(id)}${cleanSub}`;
}

export const PortsPanel: React.FC<PortsPanelProps> = ({ sessionId, workspace }) => {
  const pushToast = useAppStore((s) => s.pushToast);
  const supportsNativeBrowser =
    typeof window !== "undefined" && Boolean(window.praxisDesktop?.supportsNativeBrowser);

  const [ports, setPorts] = useState<ForwardedPortInfo[]>([]);
  const [localBindings, setLocalBindings] = useState<Record<string, LocalPortBindingInfo>>({});
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const [portInput, setPortInput] = useState("3000");
  const [localPortInput, setLocalPortInput] = useState("");
  const [labelInput, setLabelInput] = useState("");
  const [forwarding, setForwarding] = useState(false);
  const [closingId, setClosingId] = useState<string | null>(null);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  const [bindingPortId, setBindingPortId] = useState<string | null>(null);
  const [bindingDraftPort, setBindingDraftPort] = useState("");
  const [localBusyId, setLocalBusyId] = useState<string | null>(null);

  const [previewPort, setPreviewPort] = useState<ForwardedPortInfo | null>(null);
  const [previewSubPath, setPreviewSubPath] = useState("/");
  const [previewAddressInput, setPreviewAddressInput] = useState("/");
  const [previewNonce, setPreviewNonce] = useState(1);
  const [previewViewport, setPreviewViewport] = useState<ViewportPresetId>("desktop");

  const fetchPorts = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const [res, bindings] = await Promise.all([
        portsRpc.call("ports/list", {}),
        fetchLocalPortBindings().catch(() => [] as LocalPortBindingInfo[]),
      ]);
      setPorts(unwrapPortsList(res));
      const map: Record<string, LocalPortBindingInfo> = {};
      for (const b of bindings) {
        map[b.port_id] = b;
      }
      setLocalBindings(map);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void fetchPorts();
  }, [fetchPorts]);

  useEffect(() => {
    if (!previewPort) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        setPreviewPort(null);
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [previewPort]);

  const handleForward = async (e?: React.FormEvent, overridePort?: number) => {
    e?.preventDefault();
    const num = overridePort ?? Number(portInput.trim());
    if (!Number.isInteger(num) || num < 1 || num > 65535) {
      pushToast("warn", "请输入有效远端端口号 (1–65535)");
      return;
    }
    const rawLocal = overridePort === undefined ? localPortInput.trim() : "";
    let parsedLocal: number | undefined;
    if (rawLocal !== "") {
      const lp = Number(rawLocal);
      if (!Number.isInteger(lp) || lp < 0 || lp > 65535) {
        pushToast("warn", "本机端口需为 0–65535（0 表示自动分配）");
        return;
      }
      parsedLocal = lp;
    }
    setForwarding(true);
    try {
      const created = (await portsRpc.call("ports/forward", {
        port: num,
        label: labelInput.trim() || undefined,
        session_id: sessionId || undefined,
        workspace: workspace || undefined,
      })) as ForwardedPortInfo;
      setLabelInput("");
      if (parsedLocal !== undefined && created?.id) {
        try {
          const bound = await bindLocalPortApi({
            port_id: created.id,
            local_port: parsedLocal,
            fallback_ephemeral: false,
          });
          setLocalPortInput("");
          pushToast("ok", `已映射本机 ${bound.local_addr} → 远端 :${num}`);
        } catch (bindErr) {
          pushToast(
            "warn",
            `已建立代理 :${num}，但本机端口绑定失败: ${bindErr instanceof Error ? bindErr.message : String(bindErr)}`,
          );
        }
      } else {
        pushToast("ok", `已转发端口 127.0.0.1:${num}`);
      }
      await fetchPorts();
    } catch (err) {
      pushToast("error", `转发失败: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      setForwarding(false);
    }
  };

  const handleBindLocal = async (
    item: ForwardedPortInfo,
    requestedPort: number,
    fallbackEphemeral = false,
  ) => {
    if (!Number.isInteger(requestedPort) || requestedPort < 0 || requestedPort > 65535) {
      pushToast("warn", "本机端口需为 0–65535（0 表示自动分配）");
      return;
    }
    setLocalBusyId(item.id);
    try {
      const bound = await bindLocalPortApi({
        port_id: item.id,
        local_port: requestedPort,
        fallback_ephemeral: fallbackEphemeral,
      });
      setLocalBindings((prev) => ({ ...prev, [item.id]: bound }));
      setBindingPortId(null);
      pushToast("ok", `本机 TCP 已监听 ${bound.local_addr} → 远端 :${item.port}`);
    } catch (err) {
      pushToast(
        "error",
        `本机映射失败: ${err instanceof Error ? err.message : String(err)}（可换端口或点「自动端口」）`,
      );
    } finally {
      setLocalBusyId(null);
    }
  };

  const handleUnbindLocal = async (item: ForwardedPortInfo) => {
    setLocalBusyId(item.id);
    try {
      await unbindLocalPortApi(item.id);
      setLocalBindings((prev) => {
        const next = { ...prev };
        delete next[item.id];
        return next;
      });
      pushToast("ok", `已停止端口 ${item.port} 的本机 TCP 映射`);
    } catch (err) {
      pushToast("error", `停止映射失败: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      setLocalBusyId(null);
    }
  };

  const handleClosePort = async (item: ForwardedPortInfo) => {
    setClosingId(item.id);
    try {
      if (localBindings[item.id]) {
        await unbindLocalPortApi(item.id).catch(() => {});
      }
      await portsRpc.call("ports/close", { id: item.id });
      if (previewPort?.id === item.id) {
        setPreviewPort(null);
      }
      setPorts((prev) => prev.filter((p) => p.id !== item.id));
      setLocalBindings((prev) => {
        if (!prev[item.id]) return prev;
        const next = { ...prev };
        delete next[item.id];
        return next;
      });
      pushToast("ok", `已关闭端口 ${item.port} 的转发`);
    } catch (err) {
      pushToast("error", `关闭失败: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      setClosingId(null);
    }
  };

  const copyWithFeedback = async (key: string, text: string) => {
    if (await copyText(text)) {
      setCopiedKey(key);
      setTimeout(() => {
        setCopiedKey((cur) => (cur === key ? null : cur));
      }, 1500);
    } else {
      pushToast("warn", "无法写入剪贴板");
    }
  };

  const handleCopyUrl = async (item: ForwardedPortInfo) => {
    const path = buildPortProxyPath(item.id, "/");
    const full =
      typeof window !== "undefined" ? `${window.location.origin}${path}` : path;
    await copyWithFeedback(`proxy:${item.id}`, full);
  };

  const openPreview = (item: ForwardedPortInfo) => {
    if (previewPort?.id === item.id) {
      setPreviewPort(null);
      return;
    }
    setPreviewPort(item);
    setPreviewSubPath("/");
    setPreviewAddressInput("/");
    setPreviewNonce((n) => n + 1);
  };

  const navigatePreview = (e: React.FormEvent) => {
    e.preventDefault();
    const raw = previewAddressInput.trim() || "/";
    const prefix = `/api/ports/${previewPort?.id ?? ""}`;
    const nextSub = raw.startsWith(prefix) ? raw.slice(prefix.length) || "/" : raw;
    const normalized = nextSub.startsWith("/") ? nextSub : `/${nextSub}`;
    setPreviewSubPath(normalized);
    setPreviewAddressInput(normalized);
    setPreviewNonce((n) => n + 1);
  };

  const pinPreviewPort = () => {
    if (!previewPort) return;
    useAppStore.getState().pinApp({
      title: previewPort.label || `端口 ${previewPort.port}`,
      kind: "port",
      url: buildPortProxyPath(previewPort.id, previewSubPath),
    });
    pushToast("ok", "已固定到微应用");
  };

  return (
    <div className="flex h-full flex-col gap-3 overflow-y-auto p-3 text-xs">
      {/* Quick-forward bar */}
      <form
        onSubmit={(e) => void handleForward(e)}
        className="space-y-2 rounded-lg border p-2.5"
        style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
      >
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-1.5 font-semibold" style={{ color: "var(--text-primary)" }}>
            <Globe size={14} style={{ color: "var(--accent)" }} />
            <span>本地端口转发与预览</span>
          </div>
          <button
            type="button"
            onClick={() => void fetchPorts()}
            className="rounded p-1 hover:bg-[var(--bg-hover)]"
            style={{ color: "var(--text-secondary)" }}
            title="刷新端口列表"
          >
            <RefreshCw size={13} className={loading ? "animate-spin" : ""} />
          </button>
        </div>

        <div className="flex flex-wrap items-center gap-1.5">
          <input
            type="number"
            min={1}
            max={65535}
            value={portInput}
            onChange={(e) => setPortInput(e.target.value)}
            placeholder="远端端口"
            title="远端服务监听的回环端口 (127.0.0.1:<端口>)"
            className="mono w-22 rounded-md border px-2 py-1.5 text-xs"
            style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
          />
          <input
            type="number"
            min={0}
            max={65535}
            value={localPortInput}
            onChange={(e) => setLocalPortInput(e.target.value)}
            placeholder="本机端口(可选)"
            title="可选：同时在本机 127.0.0.1:<端口> 开启独立 TCP 监听（填 0 自动分配端口，留空仅用 HTTP 代理）"
            className="mono w-28 rounded-md border px-2 py-1.5 text-xs"
            style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
          />
          <input
            value={labelInput}
            onChange={(e) => setLabelInput(e.target.value)}
            placeholder="标签（可选，如 Vite / DB）"
            className="min-w-28 flex-1 rounded-md border px-2 py-1.5 text-xs"
            style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
          />
          <button
            type="submit"
            disabled={forwarding}
            className="inline-flex shrink-0 items-center gap-1 rounded-md px-3 py-1.5 font-medium disabled:opacity-45"
            style={{ background: "var(--accent)", color: "var(--text-inverse)" }}
          >
            {forwarding ? <Loader2 size={12} className="animate-spin" /> : <Plus size={12} />}
            <span>转发</span>
          </button>
        </div>

        <div className="flex flex-wrap items-center gap-1">
          <span className="text-[11px]" style={{ color: "var(--text-muted)" }}>
            常用:
          </span>
          {PRESET_PORTS.map((p) => (
            <button
              key={p}
              type="button"
              onClick={() => {
                setPortInput(String(p));
                void handleForward(undefined, p);
              }}
              className="mono rounded border px-1.5 py-0.5 text-[10px] hover:bg-[var(--bg-hover)]"
              style={{
                borderColor: "var(--border-subtle)",
                background: "var(--bg-elevated)",
                color: "var(--text-secondary)",
              }}
            >
              :{p}
            </button>
          ))}
        </div>
      </form>

      {error && (
        <div
          className="rounded-md border px-2.5 py-2 text-[11px]"
          style={{
            borderColor: "var(--danger)",
            background: "var(--danger-soft)",
            color: "var(--danger)",
          }}
        >
          加载端口列表失败: {error}
        </div>
      )}

      {/* Active forwarded ports list */}
      {ports.length === 0 && !loading ? (
        <div
          className="rounded-lg border border-dashed py-8 text-center text-[11px]"
          style={{ borderColor: "var(--border-default)", color: "var(--text-muted)" }}
        >
          暂无已转发端口。输入本地开发服务端口（如 3000 / 5173），即可安全代理并内嵌预览。
        </div>
      ) : (
        <div className="space-y-2">
          {ports.map((item) => {
            const proxyPath = buildPortProxyPath(item.id, "/");
            const isPreviewOpen = previewPort?.id === item.id;
            const belongsToCurrentSession = Boolean(sessionId && item.session_id === sessionId);
            const localBinding = localBindings[item.id];
            const isBindingOpen = bindingPortId === item.id;
            const isLocalBusy = localBusyId === item.id;
            return (
              <div
                key={item.id}
                className="rounded-lg border p-2.5"
                style={{
                  borderColor: isPreviewOpen ? "var(--accent-border)" : "var(--border-subtle)",
                  background: "var(--bg-surface)",
                }}
              >
                <div className="flex items-start justify-between gap-2">
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span
                        className="h-2 w-2 rounded-full"
                        style={{ background: "var(--ok)" }}
                        aria-hidden="true"
                      />
                      <span
                        className="mono font-semibold"
                        style={{ color: "var(--text-primary)" }}
                      >
                        127.0.0.1:{item.port}
                      </span>
                      {item.label && (
                        <span
                          className="rounded px-1.5 py-0.5 text-[10px] font-medium"
                          style={{
                            background: "var(--bg-elevated)",
                            color: "var(--text-primary)",
                          }}
                        >
                          {item.label}
                        </span>
                      )}
                      {belongsToCurrentSession ? (
                        <span
                          className="rounded px-1.5 py-0.5 text-[10px]"
                          style={{ background: "var(--accent-soft)", color: "var(--accent)" }}
                        >
                          当前会话
                        </span>
                      ) : item.session_id ? (
                        <span
                          className="rounded px-1.5 py-0.5 text-[10px]"
                          style={{ background: "var(--bg-elevated)", color: "var(--text-muted)" }}
                        >
                          Agent 转发
                        </span>
                      ) : null}
                    </div>
                    <div className="mt-1 flex flex-wrap items-center gap-1.5">
                      <span
                        className="mono rounded px-1.5 py-0.5 text-[10px]"
                        style={{
                          background: "var(--bg-code)",
                          color: "var(--text-secondary)",
                        }}
                      >
                        {proxyPath}
                      </span>
                      {localBinding && (
                        <span
                          className="mono inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[10px] font-medium"
                          style={{
                            background: "var(--ok-soft, rgba(34,197,94,0.12))",
                            color: "var(--ok)",
                          }}
                          title={`本机 TCP 监听 ${localBinding.local_addr}，累计连接 ${localBinding.total_connections} 次`}
                        >
                          <Link2 size={10} />
                          <span>
                            本机 TCP {localBinding.local_addr}
                            {localBinding.active_connections > 0
                              ? ` · ${localBinding.active_connections} 连接`
                              : ""}
                          </span>
                        </span>
                      )}
                    </div>
                  </div>
                </div>

                {localBinding ? (
                  <div
                    className="mt-2 flex flex-wrap items-center gap-1.5 rounded-md border px-2 py-1.5"
                    style={{
                      borderColor: "var(--border-subtle)",
                      background: "var(--bg-elevated)",
                    }}
                  >
                    <span className="mono text-[11px]" style={{ color: "var(--text-primary)" }}>
                      {localBinding.local_addr}
                    </span>
                    <button
                      type="button"
                      onClick={() =>
                        void copyWithFeedback(`local:${item.id}`, localBinding.local_addr)
                      }
                      className="inline-flex items-center gap-1 rounded border px-1.5 py-0.5 text-[10px] hover:bg-[var(--bg-hover)]"
                      style={{
                        borderColor: "var(--border-default)",
                        color: "var(--text-secondary)",
                      }}
                      title="复制本机 TCP 地址（可直接用于数据库/终端客户端）"
                    >
                      {copiedKey === `local:${item.id}` ? <Check size={10} /> : <Copy size={10} />}
                      <span>{copiedKey === `local:${item.id}` ? "已复制" : "复制地址"}</span>
                    </button>
                    <button
                      type="button"
                      onClick={() => {
                        const localHttp = `http://${localBinding.local_addr}`;
                        if (supportsNativeBrowser) {
                          window.dispatchEvent(
                            new CustomEvent("praxis:open-native-browser", {
                              detail: {
                                url: localHttp,
                                label: item.label || `本机 :${localBinding.local_port}`,
                              },
                            }),
                          );
                        } else {
                          window.open(localHttp, "_blank", "noopener,noreferrer");
                        }
                      }}
                      className="inline-flex items-center gap-1 rounded border px-1.5 py-0.5 text-[10px] hover:bg-[var(--bg-hover)]"
                      style={{
                        borderColor: "var(--accent-border)",
                        background: "var(--accent-soft)",
                        color: "var(--accent)",
                      }}
                      title={`打开 http://${localBinding.local_addr}`}
                    >
                      <ExternalLink size={10} />
                      <span>本机打开</span>
                    </button>
                    <button
                      type="button"
                      disabled={isLocalBusy}
                      onClick={() => void handleUnbindLocal(item)}
                      className="ml-auto inline-flex items-center gap-1 rounded border px-1.5 py-0.5 text-[10px] hover:bg-[var(--bg-hover)] disabled:opacity-45"
                      style={{
                        borderColor: "var(--border-default)",
                        color: "var(--danger)",
                      }}
                      title="停止本机 TCP 端口监听"
                    >
                      {isLocalBusy ? (
                        <Loader2 size={10} className="animate-spin" />
                      ) : (
                        <Unlink size={10} />
                      )}
                      <span>停映射</span>
                    </button>
                  </div>
                ) : isBindingOpen ? (
                  <form
                    onSubmit={(e) => {
                      e.preventDefault();
                      const portNum =
                        bindingDraftPort.trim() === "" ? 0 : Number(bindingDraftPort.trim());
                      void handleBindLocal(item, portNum, false);
                    }}
                    className="mt-2 flex flex-wrap items-center gap-1.5 rounded-md border px-2 py-1.5"
                    style={{
                      borderColor: "var(--accent-border)",
                      background: "var(--bg-elevated)",
                    }}
                  >
                    <span className="mono text-[11px]" style={{ color: "var(--text-muted)" }}>
                      127.0.0.1:
                    </span>
                    <input
                      type="number"
                      min={0}
                      max={65535}
                      value={bindingDraftPort}
                      onChange={(e) => setBindingDraftPort(e.target.value)}
                      placeholder={String(item.port)}
                      className="mono w-20 rounded border px-1.5 py-0.5 text-[11px]"
                      style={{
                        borderColor: "var(--border-default)",
                        background: "var(--bg-input)",
                      }}
                      autoFocus
                    />
                    <button
                      type="submit"
                      disabled={isLocalBusy}
                      className="inline-flex items-center gap-1 rounded px-2 py-0.5 text-[10px] font-medium disabled:opacity-45"
                      style={{ background: "var(--accent)", color: "var(--text-inverse)" }}
                    >
                      {isLocalBusy ? <Loader2 size={10} className="animate-spin" /> : null}
                      <span>绑定</span>
                    </button>
                    <button
                      type="button"
                      disabled={isLocalBusy}
                      onClick={() => void handleBindLocal(item, 0, true)}
                      className="rounded border px-1.5 py-0.5 text-[10px] hover:bg-[var(--bg-hover)] disabled:opacity-45"
                      style={{
                        borderColor: "var(--border-default)",
                        color: "var(--text-secondary)",
                      }}
                      title="由系统自动分配空闲本机端口"
                    >
                      自动端口
                    </button>
                    <button
                      type="button"
                      onClick={() => setBindingPortId(null)}
                      className="ml-auto rounded p-0.5 hover:bg-[var(--bg-hover)]"
                      style={{ color: "var(--text-muted)" }}
                      title="取消"
                    >
                      <X size={12} />
                    </button>
                  </form>
                ) : null}

                <div className="mt-2 flex flex-wrap items-center gap-1.5">
                  {!localBinding && !isBindingOpen && (
                    <button
                      type="button"
                      onClick={() => {
                        setBindingPortId(item.id);
                        setBindingDraftPort(String(item.port));
                      }}
                      className="inline-flex items-center gap-1 rounded border px-2 py-1 text-[11px] font-medium hover:bg-[var(--bg-hover)]"
                      style={{
                        borderColor: "var(--accent-border)",
                        background: "var(--accent-soft)",
                        color: "var(--accent)",
                      }}
                      title="在本机 127.0.0.1 上开启独立 TCP 端口映射（类似 ssh -L）"
                    >
                      <Link2 size={12} />
                      <span>映射本机端口</span>
                    </button>
                  )}
                  <button
                    type="button"
                    onClick={() => openPreview(item)}
                    className="inline-flex items-center gap-1 rounded border px-2 py-1 text-[11px] font-medium hover:bg-[var(--bg-hover)]"
                    style={
                      isPreviewOpen
                        ? {
                            borderColor: "var(--accent-border)",
                            background: "var(--accent-soft)",
                            color: "var(--accent)",
                          }
                        : {
                            borderColor: "var(--border-default)",
                            color: "var(--text-primary)",
                          }
                    }
                  >
                    <Eye size={12} />
                    <span>{isPreviewOpen ? "收起预览" : "内置预览"}</span>
                  </button>
                  {supportsNativeBrowser && (
                    <button
                      type="button"
                      onClick={() => {
                        const fullUrl =
                          typeof window !== "undefined"
                            ? `${window.location.origin}${proxyPath}`
                            : proxyPath;
                        window.dispatchEvent(
                          new CustomEvent("praxis:open-native-browser", {
                            detail: {
                              url: fullUrl,
                              label: item.label || `端口 ${item.port}`,
                            },
                          }),
                        );
                      }}
                      className="inline-flex items-center gap-1 rounded border px-2 py-1 text-[11px] font-medium hover:bg-[var(--bg-hover)]"
                      style={{
                        borderColor: "var(--border-default)",
                        color: "var(--text-primary)",
                      }}
                      title="在桌面端原生浏览器面板中打开代理地址"
                    >
                      <AppWindow size={12} />
                      <span>原生浏览器</span>
                    </button>
                  )}
                  <button
                    type="button"
                    onClick={() => window.open(workspaceUrl(proxyPath), "_blank", "noopener,noreferrer")}
                    className="inline-flex items-center gap-1 rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                    style={{
                      borderColor: "var(--border-default)",
                      color: "var(--text-secondary)",
                    }}
                  >
                    <ExternalLink size={12} />
                    <span>新窗口打开</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => void handleCopyUrl(item)}
                    className="inline-flex items-center gap-1 rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                    style={{
                      borderColor: "var(--border-default)",
                      color: "var(--text-secondary)",
                    }}
                    title="复制完整代理 URL"
                  >
                    {copiedKey === `proxy:${item.id}` ? <Check size={12} /> : <Copy size={12} />}
                    <span>{copiedKey === `proxy:${item.id}` ? "已复制" : "复制链接"}</span>
                  </button>
                  <button
                    type="button"
                    disabled={closingId === item.id}
                    onClick={() => void handleClosePort(item)}
                    className="ml-auto inline-flex items-center gap-1 rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)] disabled:opacity-45"
                    style={{
                      borderColor: "var(--border-default)",
                      color: "var(--danger)",
                    }}
                  >
                    {closingId === item.id ? (
                      <Loader2 size={12} className="animate-spin" />
                    ) : (
                      <Trash2 size={12} />
                    )}
                    <span>关闭</span>
                  </button>
                </div>
              </div>
            );
          })}
        </div>
      )}

      {/* Built-in live preview modal */}
      {previewPort &&
        typeof document !== "undefined" &&
        createPortal(
          <div
            role="dialog"
            aria-modal="true"
            aria-label={`端口预览 127.0.0.1:${previewPort.port}`}
            className="fixed inset-0 z-[105] flex items-center justify-center bg-black/75 p-3 backdrop-blur-xs sm:p-5"
            onClick={() => setPreviewPort(null)}
          >
            <div
              className="flex h-[90dvh] w-full max-w-6xl flex-col overflow-hidden rounded-xl border shadow-2xl"
              style={{
                background: "var(--bg-surface)",
                borderColor: "var(--border-strong)",
                color: "var(--text-primary)",
              }}
              onClick={(e) => e.stopPropagation()}
            >
              <div
                className="flex shrink-0 flex-wrap items-center gap-2 border-b px-3 py-2 text-xs"
                style={{ borderColor: "var(--border-subtle)" }}
              >
                <div className="flex items-center gap-1.5 font-semibold">
                  <Globe size={14} style={{ color: "var(--accent)" }} />
                  <span className="mono">127.0.0.1:{previewPort.port}</span>
                  {previewPort.label && (
                    <span
                      className="rounded px-1.5 py-0.5 text-[10px]"
                      style={{ background: "var(--bg-elevated)", color: "var(--text-secondary)" }}
                    >
                      {previewPort.label}
                    </span>
                  )}
                </div>

                <form onSubmit={navigatePreview} className="flex min-w-0 flex-1 items-center gap-1">
                  <span
                    className="mono hidden shrink-0 text-[11px] sm:inline"
                    style={{ color: "var(--text-muted)" }}
                  >
                    /api/ports/{previewPort.id}
                  </span>
                  <input
                    value={previewAddressInput}
                    onChange={(e) => setPreviewAddressInput(e.target.value)}
                    className="mono min-w-0 flex-1 rounded border px-2 py-1 text-xs"
                    style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
                    aria-label="预览路径"
                  />
                  <button
                    type="submit"
                    className="rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                    style={{ borderColor: "var(--border-default)" }}
                  >
                    跳转
                  </button>
                </form>

                <div className="flex flex-wrap items-center gap-1">
                  <ResponsiveViewportBar
                    value={previewViewport}
                    onChange={setPreviewViewport}
                  />
                  <button
                    type="button"
                    onClick={pinPreviewPort}
                    className="inline-flex items-center gap-1 rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                    style={{ borderColor: "var(--border-default)" }}
                    title="固定为微应用"
                  >
                    <Pin size={12} />
                    <span>固定为微应用</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => setPreviewNonce((n) => n + 1)}
                    className="inline-flex items-center gap-1 rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                    style={{ borderColor: "var(--border-default)" }}
                    title="重新加载"
                  >
                    <RefreshCw size={12} />
                    <span>刷新</span>
                  </button>
                  <button
                    type="button"
                    onClick={() =>
                      window.open(
                        workspaceUrl(buildPortProxyPath(previewPort.id, previewSubPath)),
                        "_blank",
                        "noopener,noreferrer",
                      )
                    }
                    className="inline-flex items-center gap-1 rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                    style={{ borderColor: "var(--border-default)" }}
                  >
                    <ExternalLink size={12} />
                    <span>新窗口打开</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => setPreviewPort(null)}
                    className="rounded border p-1 hover:bg-[var(--bg-hover)]"
                    style={{ borderColor: "var(--border-default)" }}
                    title="关闭 (Esc)"
                    aria-label="关闭端口预览"
                  >
                    <X size={14} />
                  </button>
                </div>
              </div>

              <div
                className={`min-h-0 flex-1 overflow-auto ${previewViewport !== "desktop" ? "p-3" : ""}`}
                style={{
                  background: previewViewport === "desktop" ? "#ffffff" : "var(--bg-shell)",
                }}
              >
                <div
                  className="h-full overflow-hidden rounded bg-white transition-[width]"
                  style={{
                    ...viewportContainerStyle(previewViewport),
                    boxShadow:
                      previewViewport !== "desktop" ? "0 8px 28px rgba(0,0,0,0.28)" : undefined,
                  }}
                >
                  <iframe
                    key={`${previewPort.id}-${previewSubPath}-${previewNonce}`}
                    src={workspaceUrl(buildPortProxyPath(previewPort.id, previewSubPath))}
                    title={`Port ${previewPort.port} Preview`}
                    className="h-full w-full border-0"
                  />
                </div>
              </div>
            </div>
          </div>,
          document.body,
        )}
    </div>
  );
};
