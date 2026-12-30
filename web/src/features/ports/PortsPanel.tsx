import { FavoriteButton } from "../../components/ToolShelf";
import { forwardPort, pinTarget, portPreset, proxyPath as buildPortProxyPath, usePortPresets, type PortPreset } from "./presets";
import type { ForwardedPortInfo } from "../../rpc/types.generated";
import { workspaceUrl } from "@/rpc/workspaceUrl";
import React, { useCallback, useEffect, useState } from "react";
import { createPortal } from "react-dom";
import {
  AppWindow,
  ArrowUp,
  ArrowDown,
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

const PRESET_PORTS = [3000, 5173, 8000, 8080];

export const PortsPanel: React.FC<PortsPanelProps> = ({ sessionId, workspace }) => {
  const pushToast = useAppStore((s) => s.pushToast);
  const supportsNativeBrowser =
    typeof window !== "undefined" && Boolean(window.praxisDesktop?.supportsNativeBrowser);

  const [ports, setPorts] = useState<ForwardedPortInfo[]>([]);
  const [localBindings, setLocalBindings] = useState<Record<string, LocalPortBindingInfo>>({});
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const shelf = usePortPresets(workspace);
  const last = shelf.recent[0];
  const [tab, setTab] = useState("全部");
  const [conflict, setConflict] = useState<PortPreset | null>(null);
  const [portInput, setPortInput] = useState(String(last?.port ?? 3000));
  const [portPath, setPortPath] = useState(last?.path ?? "/");
  const [saveOnForward, setSaveOnForward] = useState(false);
  const [viewport, setViewport] = useState<ViewportPresetId>(last?.viewport ?? "desktop");
  const [editing, setEditing] = useState<PortPreset | null>(null);
  const [localPortInput, setLocalPortInput] = useState(last?.local?.toString() ?? "");
  const [labelInput, setLabelInput] = useState(last?.name ?? "");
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
        rpc.call("ports/list", {}),
        fetchLocalPortBindings().catch(() => [] as LocalPortBindingInfo[]),
      ]);
      setPorts(res.ports);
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

  function split(item: ForwardedPortInfo, path = "/") {
    const state = useAppStore.getState();
    state.setSplitSecondary({kind:"port", url: buildPortProxyPath(item.id, path), title:item.label ?? `端口 ${item.port}`});
    state.setViewMode("chat");
    state.setRightDrawerOpen(false);
  }

  function fill(item: PortPreset, edit = false) {
    setPortInput(String(item.port));
    setLocalPortInput(item.local?.toString() ?? "");
    setLabelInput(item.name);
    setPortPath(item.path);
    setViewport(item.viewport);
    setEditing(edit ? item : null);
    setSaveOnForward(false);
  }

  async function launch(item: PortPreset, action: "forward" | "preview" | "split" = "forward") {
    setConflict(null);
    setForwarding(true);
    try {
      const created = await forwardPort(item, workspace, sessionId);
      if (item.local != null && !(item.local === 0 && localBindings[created.id])) {
        try {
          await bindLocalPortApi({ port_id:created.id, local_port:item.local });
        } catch (err) {
          if (item.local) setConflict(item);
          await fetchPorts();
          pushToast("warn", `已转发 :${item.port}，本机映射失败，可改用自动端口。${String(err)}`);
          return;
        }
      }
      if (action !== "preview") shelf.remember(item);
      fill(item);
      if (action === "split") { split(created, item.path); return; }
      if (action === "preview") openPreview(created, item);
      else pushToast("ok", `已转发 127.0.0.1:${item.port}`);
      setTab("全部");
      await fetchPorts();
    } catch (err) {
      pushToast("error", `转发失败 ${String(err)}`);
    } finally {
      setForwarding(false);
    }
  }

  function submit(e: React.FormEvent) {
    e.preventDefault();
    const saveOnly = editing || (e.nativeEvent as SubmitEvent).submitter?.getAttribute("value") === "save";
    const preset = portPreset(Number(portInput), labelInput, localPortInput === "" ? undefined : Number(localPortInput), portPath.trim(), viewport);
    if (saveOnly || saveOnForward) {
      shelf.favorite(preset, true, editing?.id);
      setSaveOnForward(false);
      if (saveOnly) { setEditing(null); setTab("收藏"); return; }
    }
    void launch(preset);
  }

  function currentPreset(item: ForwardedPortInfo, path?: string, viewport?: ViewportPresetId) {
    const binding = localBindings[item.id];
    const recent = (item.workspace ?? "") === workspace ? shelf.recent.find(v => v.port === item.port) : undefined;
    const local = binding && recent?.local === 0 ? 0 : binding?.local_port;
    return portPreset(item.port, item.label, local, path ?? recent?.path, viewport ?? recent?.viewport);
  }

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
      const preset = currentPreset(item);
      shelf.remember(portPreset(item.port, item.label, requestedPort, preset.path, preset.viewport));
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
    if (conflict?.port === item.port) setConflict(null);
    setClosingId(item.id);
    try {
      if (localBindings[item.id]) {
        await unbindLocalPortApi(item.id).catch(() => {});
      }
      await rpc.call("ports/close", { id: item.id });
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
    const path = buildPortProxyPath(item.id, currentPreset(item).path);
    const full =
      typeof window !== "undefined" ? `${window.location.origin}${path}` : path;
    await copyWithFeedback(`proxy:${item.id}`, full);
  };

  const openPreview = (item: ForwardedPortInfo, preset = currentPreset(item)) => {
    if (previewPort?.id === item.id) {
      setPreviewPort(null);
      return;
    }
    if (!item.workspace || item.workspace === workspace) shelf.remember(preset);
    setPreviewPort(item);
    setPreviewSubPath(preset.path);
    setPreviewAddressInput(preset.path);
    setPreviewViewport(preset.viewport);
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
      portTarget: pinTarget(previewPort, previewSubPath, previewViewport),
    });
    pushToast("ok", "已固定到微应用");
  };

  const entries = tab === "最近使用" ? shelf.recent : shelf.favorites;
  const previewPreset = previewPort && currentPreset(previewPort, previewSubPath, previewViewport);
  return (
    <div className="flex h-full flex-col gap-3 overflow-y-auto p-3 text-xs">
      {/* Quick-forward bar */}
      <form
        onSubmit={submit}
        className="space-y-2 rounded-lg border p-2.5"
        style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
      >
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-1.5 font-semibold" style={{ color: "var(--text-primary)" }}>
            <Globe size={14} style={{ color: "var(--accent)" }} />
            <span>{editing ? "编辑端口收藏" : "端口转发与预览"}</span>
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
            required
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
          <input aria-label="预览路径" placeholder="预览路径 /" value={portPath} onChange={e=>setPortPath(e.target.value)}
            className="mono w-full rounded-md border border-[var(--border-default)] bg-[var(--bg-input)] px-2 py-1.5" />
          <select aria-label="默认预览尺寸" value={viewport} onChange={e=>setViewport(e.target.value as ViewportPresetId)} className="min-h-8 rounded-md bg-[var(--bg-input)] px-1">
            <option value="desktop">桌面</option><option value="tablet">平板</option><option value="mobile">手机</option>
          </select>
          {editing ? <button type="button" onClick={()=>fill(last ?? portPreset(3000))}>取消编辑</button> :
            <label className="flex items-center gap-1.5"><input type="checkbox" checked={saveOnForward} onChange={e=>setSaveOnForward(e.target.checked)}/>同时收藏</label>}
          <button type="submit" disabled={forwarding} className="ml-auto inline-flex min-h-8 items-center gap-1 rounded-md bg-[var(--accent)] px-3 font-medium text-[var(--text-inverse)] disabled:opacity-45">
            {forwarding ? <Loader2 size={12} className="animate-spin" /> : <Plus size={12} />}
            {editing ? "保存修改" : "转发"}
          </button>
          {!editing && <button type="submit" value="save" className="min-h-8 px-1 text-[var(--accent)]">仅收藏</button>}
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
                if (editing) setPortInput(String(p));
                else { const item=portPreset(p); fill(item); void launch(item); }
              }}
              className="mono min-h-7 rounded border px-1.5 hover:bg-[var(--bg-hover)]"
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

      {conflict && <div className="rounded-lg bg-[var(--bg-hover)] p-2">
        本机端口 {conflict.local} 绑定失败，远端 :{conflict.port} 已转发。
        <button className="ml-2 min-h-8 text-[var(--accent)]" onClick={()=>void launch(portPreset(conflict.port,conflict.name,0,conflict.path,conflict.viewport))}>改用自动端口</button>
      </div>}
      <div className="flex flex-wrap items-center gap-1">
        {[["全部", null],["收藏",shelf.favorites.length],["运行中",ports.length],["最近使用",null]].map(([name,n])=><button key={name}
          aria-pressed={tab === name} onClick={()=>setTab(String(name))} className="min-h-8 rounded-md px-2 hover:bg-[var(--bg-hover)] aria-pressed:bg-[var(--accent-soft)] aria-pressed:text-[var(--accent)]">
          {name}{n != null && ` ${n}`}</button>)}
      </div>
      {tab !== "运行中" && entries.map((preset, index) => {
        const running = ports.find(p => p.port === preset.port && (p.session_id ?? null) === sessionId);
        const saved = shelf.has(preset.id);
        return <div key={preset.id} className="space-y-1 rounded-lg border border-[var(--border-subtle)] p-2">
          <div className="flex items-center gap-1">
            <FavoriteButton name={preset.name} active={saved} onToggle={()=>shelf.favorite(preset,!saved)} />
            <button className="min-w-0 flex-1 text-left" title="填入配置" onClick={()=>fill(preset)}>
              <strong className="block truncate font-medium">{preset.name}</strong>
              <span className="mono block truncate text-[var(--text-muted)]">:{preset.port}{preset.path}{preset.local != null && ` → 本机 ${preset.local || "自动"}`}</span>
            </button>
            {tab === "收藏" && entries.length > 1 && <>
              <button className="p-1.5 disabled:opacity-25" aria-label={`上移 ${preset.name}`} disabled={!index} onClick={()=>shelf.move(index,index-1)}><ArrowUp size={14}/></button>
              <button className="p-1.5 disabled:opacity-25" aria-label={`下移 ${preset.name}`} disabled={index === entries.length-1} onClick={()=>shelf.move(index,index+1)}><ArrowDown size={14}/></button>
            </>}
            {saved && <button className="min-h-8 px-2 text-[var(--text-secondary)]" onClick={()=>fill(preset,true)}>编辑</button>}
          </div>
          <div className="flex flex-wrap gap-1">
            <button disabled={forwarding} className="min-h-8 rounded-md bg-[var(--accent-soft)] px-2 text-[var(--accent)]" onClick={()=>void launch(preset, "preview")}>{running ? "打开" : "转发并打开"}</button>
            {sessionId && <button className="min-h-8 px-2" disabled={forwarding} onClick={()=>void launch(preset, "split")}>分屏</button>}
            <button className="min-h-8 px-2" disabled={forwarding} onClick={()=>void launch(preset)}>仅转发</button>
            {running && <button className="ml-auto px-1 text-[var(--danger)]" disabled={closingId===running.id} onClick={()=>void handleClosePort(running)}>停止</button>}
          </div>
        </div>;
      })}
      {!entries.length && (tab === "收藏" || tab === "最近使用") && <p className="py-3 text-center text-[var(--text-muted)]">{tab === "收藏" ? "勾选同时收藏，或点击运行中端口的星标" : "暂无使用记录"}</p>}
      {tab === "最近使用" && entries.length > 0 && <button className="self-end text-[var(--text-muted)]" onClick={()=>shelf.clearRecent()}>清空最近使用</button>}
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
      {(tab === "运行中" || tab === "全部") && (ports.length === 0 && !loading ? (
        <div
          className="rounded-lg border border-dashed py-8 text-center text-[11px]"
          style={{ borderColor: "var(--border-default)", color: "var(--text-muted)" }}
        >
          暂无已转发端口。输入本地开发服务端口（如 3000 / 5173），即可安全代理并内嵌预览。
        </div>
      ) : (
        <div className="space-y-2">
          {ports.map((item) => {
            const preset = currentPreset(item);
            const proxyPath = buildPortProxyPath(item.id, preset.path);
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
                      {(!item.workspace || item.workspace === workspace) && <FavoriteButton name={preset.name} active={shelf.has(preset.id)} onToggle={()=>shelf.favorite(preset,!shelf.has(preset.id))} />}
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
                  {sessionId && <button className="min-h-7 rounded border border-[var(--border-default)] px-2" onClick={()=>split(item,preset.path)}>分屏</button>}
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
      ))}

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
                  {previewPreset && (!previewPort.workspace || previewPort.workspace === workspace) && <FavoriteButton name="当前预览" active={shelf.has(previewPreset.id)} onToggle={()=>shelf.favorite(previewPreset,!shelf.has(previewPreset.id))}/>}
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
