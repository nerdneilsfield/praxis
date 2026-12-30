import { FavoriteButton, useToolShelf, type ShelfItem } from "../../components/ToolShelf";
import { forwardPort, portPreset, usePortPresets } from "../ports/presets";
import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Bot,
  Check,
  Globe,
  Loader2,
  Play,
  Plus,
  RefreshCw,
  Terminal as TerminalIcon,
  Trash2,
  UserCheck,
  X,
} from "lucide-react";
import { rpc } from "../../rpc/connection";
import { useAppStore } from "../../stores/app";

export interface SavedAgentProfile {
  id: string;
  name: string;
  notes: string;
  backend: "native" | "acp";
  model?: string;
  acpProfile?: string;
  mode?: string;
  effort?: string;
  systemHint?: string;
}

export interface WorkspaceScriptsPanelProps {
  workspace: string;
  sessionId: string | null;
  onOpenTerminalTab?: (terminalId: string) => void;
  onSpawnWithProfile?: (profile: SavedAgentProfile) => Promise<void> | void;
}

interface WorkspaceScriptItem {
  id: string;
  name: string;
  command: string;
  source: "package.json" | "Makefile" | ".praxis/scripts.json" | "custom";
  description?: string;
  port?: number;
}

interface CatalogModel {
  id?: string;
  key?: string;
  provider?: string;
  usable?: boolean;
}

const PROFILES_STORAGE_KEY = "praxis-agent-profiles-v1";

const DEFAULT_AGENT_PROFILES: SavedAgentProfile[] = [
  {
    id: "reviewer",
    name: "reviewer",
    notes: "只读代码审阅与回归检查，聚焦正确性与边界条件",
    backend: "native",
    mode: "plan",
    effort: "high",
    systemHint: "先追踪真实调用路径，只报告有具体失败场景的缺陷，不做顺手重构。",
  },
  {
    id: "coder-fast",
    name: "coder-fast",
    notes: "快速实现与修复，最小改动并跑窄范围验证",
    backend: "native",
    mode: "build",
    effort: "medium",
    systemHint: "直接做最小改动解决问题，改完立即运行对应检查确认。",
  },
  {
    id: "researcher",
    name: "researcher",
    notes: "深入调研源码、日志与文档，产出带引用的结构化结论",
    backend: "native",
    mode: "plan",
    effort: "high",
    systemHint: "保持结论基于实际读到的文件与行号，明确区分已验证事实与推断。",
  },
];

function customScriptsStorageKey(workspace: string): string {
  return `praxis-workspace-scripts::${workspace}`;
}

function decodeBase64Utf8(b64: string): string {
  const bin = atob(b64);
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i += 1) {
    bytes[i] = bin.charCodeAt(i);
  }
  return new TextDecoder().decode(bytes);
}

function encodeUtf8Base64(text: string): string {
  const bytes = new TextEncoder().encode(text);
  let bin = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    bin += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(bin);
}

function quoteShellArg(arg: string): string {
  if (/^[a-zA-Z0-9_./:@%+=,-]+$/.test(arg)) {
    return arg;
  }
  return `'${arg.replace(/'/g, "'\\''")}'`;
}

function parseMakefileTargets(raw: string): WorkspaceScriptItem[] {
  const out: WorkspaceScriptItem[] = [];
  const seen = new Set<string>();
  for (const line of raw.split(/\r?\n/)) {
    if (!line || line.startsWith("\t") || line.startsWith("#")) continue;
    const match = /^([a-zA-Z0-9_.-]+)\s*:(?![=])/.exec(line);
    if (!match) continue;
    const target = match[1];
    if (target.startsWith(".") || seen.has(target)) continue;
    seen.add(target);
    out.push({
      id: `make:${target}`,
      name: target,
      command: `make -- ${target}`,
      source: "Makefile",
    });
  }
  return out;
}

function parsePraxisScriptsJson(raw: string): WorkspaceScriptItem[] {
  const parsed = JSON.parse(raw) as unknown;
  const out: WorkspaceScriptItem[] = [];
  const pushEntry = (
    name: string,
    val: unknown,
    idx: number,
  ) => {
    if (typeof val === "string" && val.trim()) {
      out.push({
        id: `praxis:${name}:${idx}`,
        name,
        command: val.trim(),
        source: ".praxis/scripts.json",
      });
    } else if (val && typeof val === "object") {
      const o = val as Record<string, unknown>;
      const cmd = typeof o.command === "string" ? o.command.trim() : "";
      const nm = typeof o.name === "string" && o.name.trim() ? o.name.trim() : name;
      if (!cmd || !nm) return;
      const port = typeof o.port === "number" && Number.isInteger(o.port) ? o.port : undefined;
      const description = typeof o.description === "string" ? o.description : undefined;
      out.push({
        id: `praxis:${nm}:${idx}`,
        name: nm,
        command: cmd,
        source: ".praxis/scripts.json",
        port,
        description,
      });
    }
  };

  if (Array.isArray(parsed)) {
    parsed.forEach((item, idx) => pushEntry(`script-${idx + 1}`, item, idx));
  } else if (parsed && typeof parsed === "object") {
    const obj = parsed as Record<string, unknown>;
    if (Array.isArray(obj.scripts)) {
      obj.scripts.forEach((item, idx) => pushEntry(`script-${idx + 1}`, item, idx));
    } else {
      Object.entries(obj).forEach(([k, v], idx) => pushEntry(k, v, idx));
    }
  }
  return out;
}

function loadCustomScripts(workspace: string): WorkspaceScriptItem[] {
  if (!workspace || typeof window === "undefined") return [];
  try {
    const raw = window.localStorage.getItem(customScriptsStorageKey(workspace));
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed
      .filter((x): x is Record<string, unknown> => Boolean(x && typeof x === "object"))
      .map((x, idx) => ({
        id: typeof x.id === "string" && x.id ? x.id : `custom:${idx}`,
        name: String(x.name ?? "").trim(),
        command: String(x.command ?? "").trim(),
        source: "custom" as const,
        description: typeof x.description === "string" ? x.description : undefined,
        port: typeof x.port === "number" && Number.isInteger(x.port) ? x.port : undefined,
      }))
      .filter((x) => x.name && x.command);
  } catch {
    return [];
  }
}

function saveCustomScripts(workspace: string, items: WorkspaceScriptItem[]): string | null {
  if (!workspace || typeof window === "undefined") {
    return "当前没有可用工作区";
  }
  try {
    window.localStorage.setItem(customScriptsStorageKey(workspace), JSON.stringify(items));
    return null;
  } catch (err) {
    return err instanceof Error ? err.message : "本地存储写入失败";
  }
}

function loadAgentProfiles(): SavedAgentProfile[] {
  if (typeof window === "undefined") return DEFAULT_AGENT_PROFILES;
  try {
    const raw = window.localStorage.getItem(PROFILES_STORAGE_KEY);
    if (!raw) return DEFAULT_AGENT_PROFILES;
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return DEFAULT_AGENT_PROFILES;
    const valid = parsed.filter(
      (x): x is SavedAgentProfile =>
        Boolean(x && typeof x === "object" && typeof x.id === "string" && typeof x.name === "string"),
    );
    return valid.length > 0 ? valid : DEFAULT_AGENT_PROFILES;
  } catch {
    return DEFAULT_AGENT_PROFILES;
  }
}

function saveAgentProfiles(profiles: SavedAgentProfile[]): string | null {
  if (typeof window === "undefined") return "当前环境不支持本地存储";
  try {
    window.localStorage.setItem(PROFILES_STORAGE_KEY, JSON.stringify(profiles));
    return null;
  } catch (err) {
    return err instanceof Error ? err.message : "本地存储写入失败";
  }
}

export const WorkspaceScriptsPanel: React.FC<WorkspaceScriptsPanelProps> = ({
  workspace,
  sessionId,
  onOpenTerminalTab,
  onSpawnWithProfile,
}) => {
  const queryClient = useQueryClient();
  const openTerminalTab = useAppStore((s) => s.openTerminalTab);
  const selectSession = useAppStore((s) => s.selectSession);
  const pushToast = useAppStore((s) => s.pushToast);

  const shelf = useToolShelf<ShelfItem & {args?:string}>("scripts",workspace);
  const ports = usePortPresets(workspace);
  const [args, setArgs] = useState<Record<string,string>>({});
  const [expanded, setExpanded] = useState("");
  const [subTab, setSubTab] = useState<"scripts" | "profiles">("scripts");

  // Discovered workspace scripts
  const [discoveredScripts, setDiscoveredScripts] = useState<WorkspaceScriptItem[]>([]);
  const [loadingScripts, setLoadingScripts] = useState(false);
  const scanGenRef = useRef(0);
  const [customScripts, setCustomScripts] = useState<WorkspaceScriptItem[]>(() =>
    loadCustomScripts(workspace),
  );
  const [addingScript, setAddingScript] = useState(false);
  const [newScriptName, setNewScriptName] = useState("");
  const [newScriptCmd, setNewScriptCmd] = useState("");
  const [newScriptPort, setNewScriptPort] = useState("");

  const [runningScriptId, setRunningScriptId] = useState<string | null>(null);
  const [portPromptScriptId, setPortPromptScriptId] = useState<string | null>(null);
  const [portPromptValue, setPortPromptValue] = useState("3000");
  const [forwardingId, setForwardingId] = useState<string | null>(null);

  // Agent profiles state
  const [profiles, setProfiles] = useState<SavedAgentProfile[]>(() => loadAgentProfiles());
  const [addingProfile, setAddingProfile] = useState(false);
  const [profName, setProfName] = useState("");
  const [profNotes, setProfNotes] = useState("");
  const [profBackend, setProfBackend] = useState<"native" | "acp">("native");
  const [profModel, setProfModel] = useState("");
  const [profAcp, setProfAcp] = useState("");
  const [profMode, setProfMode] = useState("build");
  const [profEffort, setProfEffort] = useState("medium");
  const [profHint, setProfHint] = useState("");
  const [spawningProfileId, setSpawningProfileId] = useState<string | null>(null);

  useEffect(() => {
    setCustomScripts(loadCustomScripts(workspace));
    setDiscoveredScripts([]);
  }, [workspace]);

  useEffect(() => {
    return () => {
      scanGenRef.current += 1;
    };
  }, []);

  const readWorkspaceScripts = useCallback(async () => {
    const gen = ++scanGenRef.current;
    if (!workspace) {
      setDiscoveredScripts([]);
      setLoadingScripts(false);
      return;
    }
    setLoadingScripts(true);
    try {
      const readOptional = async (path: string): Promise<string | null> => {
        try {
          const res = await rpc.call("workspace/fileRead", { workspace, path });
          return res.bytes_base64 ? decodeBase64Utf8(res.bytes_base64) : null;
        } catch {
          return null;
        }
      };

      const [pkgRaw, makeRaw, praxisRaw] = await Promise.all([
        readOptional("package.json"),
        readOptional("Makefile"),
        readOptional(".praxis/scripts.json"),
      ]);

      if (scanGenRef.current !== gen) return;

      const next: WorkspaceScriptItem[] = [];

      if (pkgRaw) {
        try {
          const pkg = JSON.parse(pkgRaw) as {
            packageManager?: string;
            scripts?: Record<string, string>;
          };
          const runner =
            typeof pkg.packageManager === "string" && pkg.packageManager.startsWith("bun")
              ? "bun run"
              : "npm run";
          if (pkg.scripts && typeof pkg.scripts === "object") {
            for (const [name, rawCmd] of Object.entries(pkg.scripts)) {
              if (!name || typeof rawCmd !== "string") continue;
              next.push({
                id: `pkg:${name}`,
                name,
                command: `${runner} ${quoteShellArg(name)}`,
                source: "package.json",
                description: rawCmd,
              });
            }
          }
        } catch {
          // ignore malformed package.json
        }
      }

      if (makeRaw) {
        next.push(...parseMakefileTargets(makeRaw));
      }

      if (praxisRaw) {
        try {
          next.push(...parsePraxisScriptsJson(praxisRaw));
        } catch {
          // ignore malformed .praxis/scripts.json
        }
      }

      if (scanGenRef.current !== gen) return;
      setDiscoveredScripts(next);
    } finally {
      if (scanGenRef.current === gen) {
        setLoadingScripts(false);
      }
    }
  }, [workspace]);

  useEffect(() => {
    void readWorkspaceScripts();
  }, [readWorkspaceScripts]);

  const { data: modelsData } = useQuery({
    queryKey: ["models", workspace],
    queryFn: () => rpc.call("models/list", { workspace }),
    enabled: subTab === "profiles" && Boolean(workspace),
    staleTime: 60_000,
  });

  const { data: acpProfilesData } = useQuery({
    queryKey: ["profiles", workspace],
    queryFn: () => rpc.call("agents/profiles", { workspace: workspace || undefined }),
    enabled: subTab === "profiles",
    staleTime: 60_000,
  });

  const nativeModels = useMemo(() => {
    const raw = (modelsData as { models?: CatalogModel[] } | undefined)?.models ?? [];
    return raw
      .map((m) => m.key || m.id || "")
      .filter((k, idx, arr) => Boolean(k) && arr.indexOf(k) === idx);
  }, [modelsData]);

  const acpProfiles = useMemo(() => acpProfilesData?.profiles ?? [], [acpProfilesData]);

  const allScripts = [...customScripts, ...discoveredScripts].sort((a,b) => Number(shelf.has(b.id))-Number(shelf.has(a.id)));
  const argumentsFor = (script:WorkspaceScriptItem) => args[script.id] ?? shelf.favorites.find(x=>x.id===script.id)?.args ?? "";

  const handleRunScript = async (script: WorkspaceScriptItem) => {
    if (!workspace) {
      pushToast("warn", "没有可用工作区");
      return;
    }
    setRunningScriptId(script.id);
    try {
      const info = await rpc.call("terminal/create", {
        workspace,
        session_id: sessionId || undefined,
        title: script.name,
        cols: 120,
        rows: 32,
      });
      const extra = argumentsFor(script).trim();
      await rpc.call("terminal/write", {
        terminal_id: info.terminal_id,
        data_base64: encodeUtf8Base64(`${script.command}${extra ? ` ${extra}` : ""}\n`),
      });
      shelf.remember({id:script.id,name:script.name});
      openTerminalTab({
        id: info.terminal_id,
        title: info.title || script.name,
        workspace: info.workspace || workspace,
      });
      onOpenTerminalTab?.(info.terminal_id);
      pushToast("ok", `已在终端启动: ${script.name}`);
    } catch (err) {
      pushToast("error", `启动脚本失败: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      setRunningScriptId(null);
    }
  };

  const handleForwardPort = async (script: WorkspaceScriptItem, portNum: number) => {
    if (!Number.isInteger(portNum) || portNum < 1 || portNum > 65535) {
      pushToast("warn", "请输入有效端口号 (1–65535)");
      return;
    }
    setForwardingId(script.id);
    try {
      const preset = portPreset(portNum,script.name);
      await forwardPort(preset, workspace,sessionId);
      ports.remember(preset);
      setPortPromptScriptId(null);
      pushToast("ok", `已转发端口 127.0.0.1:${portNum} (${script.name})`);
    } catch (err) {
      pushToast("error", `端口转发失败: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      setForwardingId(null);
    }
  };

  const handleAddCustomScript = (e: React.FormEvent) => {
    e.preventDefault();
    const name = newScriptName.trim();
    const command = newScriptCmd.trim();
    if (!name || !command) return;
    const portNum = newScriptPort.trim() ? Number(newScriptPort.trim()) : undefined;
    const item: WorkspaceScriptItem = {
      id: `custom:${Date.now()}`,
      name,
      command,
      source: "custom",
      port:
        portNum && Number.isInteger(portNum) && portNum >= 1 && portNum <= 65535
          ? portNum
          : undefined,
    };
    const next = [item, ...customScripts];
    const saveErr = saveCustomScripts(workspace, next);
    if (saveErr) {
      pushToast("error", `保存自定义脚本失败: ${saveErr}`);
      return;
    }
    setCustomScripts(next);
    setNewScriptName("");
    setNewScriptCmd("");
    setNewScriptPort("");
    setAddingScript(false);
    pushToast("ok", `已添加自定义脚本「${name}」`);
  };

  const handleDeleteCustomScript = (id: string) => {
    const next = customScripts.filter((s) => s.id !== id);
    const saveErr = saveCustomScripts(workspace, next);
    if (saveErr) {
      pushToast("error", `删除自定义脚本失败: ${saveErr}`);
      return;
    }
    setCustomScripts(next);
  };

  const handleAddProfile = (e: React.FormEvent) => {
    e.preventDefault();
    const name = profName.trim();
    if (!name) return;
    if (profBackend === "acp" && !profAcp.trim()) {
      pushToast("warn", "请选择外部 ACP Profile");
      return;
    }
    const entry: SavedAgentProfile = {
      id: `${name.toLowerCase().replace(/[^a-z0-9_-]+/g, "-")}-${Date.now().toString(36)}`,
      name,
      notes: profNotes.trim() || "自定义角色包",
      backend: profBackend,
      model: profBackend === "native" ? profModel.trim() || undefined : undefined,
      acpProfile: profBackend === "acp" ? profAcp.trim() || undefined : undefined,
      mode: profMode || undefined,
      effort: profEffort || undefined,
      systemHint: profHint.trim() || undefined,
    };
    const next = [entry, ...profiles];
    const saveErr = saveAgentProfiles(next);
    if (saveErr) {
      pushToast("error", `保存角色包失败: ${saveErr}`);
      return;
    }
    setProfiles(next);
    setProfName("");
    setProfNotes("");
    setProfHint("");
    setAddingProfile(false);
    pushToast("ok", `已保存角色包「${name}」`);
  };

  const handleDeleteProfile = (id: string) => {
    const next = profiles.filter((p) => p.id !== id);
    const saveErr = saveAgentProfiles(next);
    if (saveErr) {
      pushToast("error", `删除角色包失败: ${saveErr}`);
      return;
    }
    setProfiles(next);
  };

  const handleSpawnProfile = async (profile: SavedAgentProfile) => {
    if (spawningProfileId) return;
    if (profile.backend === "acp" && !profile.acpProfile?.trim()) {
      pushToast("warn", `角色「${profile.name}」未配置 ACP Profile，请删除后重新选择`);
      return;
    }
    if (onSpawnWithProfile) {
      setSpawningProfileId(profile.id);
      try {
        await onSpawnWithProfile(profile);
      } finally {
        setSpawningProfileId(null);
      }
      return;
    }
    if (!workspace) {
      pushToast("warn", "没有可用工作区");
      return;
    }
    setSpawningProfileId(profile.id);
    try {
      const created = await rpc.call(
        "session/create",
        profile.backend === "acp" && profile.acpProfile
          ? {
              workspace,
              backend: "acp",
              profile: profile.acpProfile,
              effort: profile.effort,
            }
          : {
              workspace,
              model: profile.model,
              effort: profile.effort,
            },
      );
      selectSession(created.session_id, {
        workspace: created.workspace || workspace,
      });
      void queryClient.invalidateQueries({ queryKey: ["sessions"] });
      pushToast("ok", `已按角色「${profile.name}」创建新会话`);
    } catch (err) {
      pushToast("error", `创建失败: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      setSpawningProfileId(null);
    }
  };

  return (
    <div className="flex h-full flex-col text-xs">
      {/* Sub-tabs */}
      <div
        className="flex shrink-0 items-center justify-between gap-2 border-b px-3 py-2"
        style={{ borderColor: "var(--border-subtle)" }}
      >
        <div className="flex gap-1">
          <button
            type="button"
            onClick={() => setSubTab("scripts")}
            className="inline-flex items-center gap-1 rounded px-2.5 py-1 font-medium"
            style={{
              background: subTab === "scripts" ? "var(--accent-soft)" : "transparent",
              color: subTab === "scripts" ? "var(--accent)" : "var(--text-secondary)",
            }}
          >
            <TerminalIcon size={12} />
            <span>项目脚本 ({allScripts.length})</span>
          </button>
          <button
            type="button"
            onClick={() => setSubTab("profiles")}
            className="inline-flex items-center gap-1 rounded px-2.5 py-1 font-medium"
            style={{
              background: subTab === "profiles" ? "var(--accent-soft)" : "transparent",
              color: subTab === "profiles" ? "var(--accent)" : "var(--text-secondary)",
            }}
          >
            <UserCheck size={12} />
            <span>角色包 ({profiles.length})</span>
          </button>
        </div>

        {subTab === "scripts" && (
          <div className="flex items-center gap-1">
            <button
              type="button"
              onClick={() => void readWorkspaceScripts()}
              className="rounded p-1 hover:bg-[var(--bg-hover)]"
              style={{ color: "var(--text-secondary)" }}
              title="重新扫描项目脚本"
            >
              <RefreshCw size={12} className={loadingScripts ? "animate-spin" : ""} />
            </button>
            <button
              type="button"
              onClick={() => setAddingScript((v) => !v)}
              className="inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
              style={{ borderColor: "var(--border-default)", color: "var(--text-primary)" }}
            >
              <Plus size={11} />
              <span>新增</span>
            </button>
          </div>
        )}

        {subTab === "profiles" && (
          <button
            type="button"
            onClick={() => setAddingProfile((v) => !v)}
            className="inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
            style={{ borderColor: "var(--border-default)", color: "var(--text-primary)" }}
          >
            <Plus size={11} />
            <span>新建角色</span>
          </button>
        )}
      </div>

      {/* Content */}
      <div className="min-h-0 flex-1 space-y-2.5 overflow-y-auto p-3">
        {subTab === "scripts" && (
          <>
            {addingScript && (
              <form
                onSubmit={handleAddCustomScript}
                className="space-y-2 rounded-lg border p-2.5"
                style={{ borderColor: "var(--accent-border)", background: "var(--bg-surface)" }}
              >
                <div className="flex items-center justify-between">
                  <span className="font-semibold">添加自定义脚本</span>
                  <button
                    type="button"
                    onClick={() => setAddingScript(false)}
                    className="rounded p-0.5 hover:bg-[var(--bg-hover)]"
                  >
                    <X size={12} />
                  </button>
                </div>
                <div className="grid grid-cols-3 gap-1.5">
                  <input
                    required
                    value={newScriptName}
                    onChange={(e) => setNewScriptName(e.target.value)}
                    placeholder="名称（如 dev）"
                    className="col-span-2 rounded border px-2 py-1 text-xs"
                    style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
                  />
                  <input
                    type="number"
                    min={1}
                    max={65535}
                    value={newScriptPort}
                    onChange={(e) => setNewScriptPort(e.target.value)}
                    placeholder="端口(可选)"
                    className="mono rounded border px-2 py-1 text-xs"
                    style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
                  />
                </div>
                <input
                  required
                  value={newScriptCmd}
                  onChange={(e) => setNewScriptCmd(e.target.value)}
                  placeholder="命令（如 bun run dev --port 5173）"
                  className="mono w-full rounded border px-2 py-1 text-xs"
                  style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
                />
                <div className="flex justify-end">
                  <button
                    type="submit"
                    className="inline-flex items-center gap-1 rounded px-2.5 py-1 font-medium"
                    style={{ background: "var(--accent)", color: "var(--text-inverse)" }}
                  >
                    <Check size={12} />
                    <span>保存脚本</span>
                  </button>
                </div>
              </form>
            )}

            {shelf.recent.length > 0 && <div className="flex flex-wrap items-center gap-1">最近使用
              {shelf.recent.map(r => allScripts.some(s=>s.id===r.id) && <button key={r.id} className="max-w-full truncate rounded-md bg-[var(--bg-hover)] px-2 py-1.5" onClick={()=>{setExpanded(r.id);document.getElementById(`script-${r.id}`)?.scrollIntoView({block:"nearest"});}}>{r.name}</button>)}
            </div>}
            {allScripts.length === 0 && !loadingScripts ? (
              <div
                className="rounded-lg border border-dashed py-8 text-center text-[11px]"
                style={{ borderColor: "var(--border-default)", color: "var(--text-muted)" }}
              >
                未在当前工作区检测到 package.json / Makefile / .praxis/scripts.json 脚本，可点击右上角「新增」自定义命令。
              </div>
            ) : (
              <div className="space-y-2">
                {allScripts.map((script) => {
                  const isRunning = runningScriptId === script.id;
                  const favorite = shelf.favorites.find(x=>x.id===script.id);
                  const extra = argumentsFor(script);
                  const preset = script.port && portPreset(script.port,script.name);
                  const isPortPrompting = portPromptScriptId === script.id;
                  const isForwarding = forwardingId === script.id;
                  return (
                    <div
                      key={script.id} id={`script-${script.id}`}
                      className="space-y-1.5 rounded-lg border p-2.5"
                      style={{
                        borderColor: "var(--border-subtle)",
                        background: "var(--bg-surface)",
                      }}
                    >
                      <div className="flex items-start justify-between gap-2">
                        <div className="min-w-0 flex-1">
                          <div className="flex flex-wrap items-center gap-1.5">
                            <span className="font-semibold" style={{ color: "var(--text-primary)" }}>
                              {script.name}
                            </span>
                            <span
                              className="mono rounded px-1.5 py-0.5 text-[10px]"
                              style={{
                                background: "var(--bg-elevated)",
                                color: "var(--text-muted)",
                              }}
                            >
                              {script.source}
                            </span>
                            {script.port && (
                              <span
                                className="mono rounded px-1.5 py-0.5 text-[10px]"
                                style={{
                                  background: "var(--accent-soft)",
                                  color: "var(--accent)",
                                }}
                              >
                                :{script.port}
                              </span>
                            )}
                          </div>
                          <div
                            className="mono mt-1 truncate text-[11px]"
                            style={{ color: "var(--text-secondary)" }}
                            title={script.description || script.command}
                          >
                            {script.command} {extra}
                            {script.description && script.description !== script.command
                              ? ` — ${script.description}`
                              : ""}
                          </div>
                        </div>
                      </div>

                      {expanded === script.id && <div className="flex gap-1">
                        <input className="mono min-w-0 flex-1 rounded-md border border-[var(--border-default)] bg-[var(--bg-input)] p-2" placeholder="追加命令参数" value={extra} onChange={e=>setArgs({...args,[script.id]:e.target.value})}/>
                        {favorite && <button className="text-[var(--accent)]" onClick={()=>shelf.favorite({...favorite,args:extra})}>保存参数</button>}
                      </div>}
                      <div className="flex flex-wrap items-center gap-1.5 pt-0.5">
                        <FavoriteButton name={script.name} active={!!favorite} onToggle={()=>shelf.favorite({id:script.id,name:script.name,args:extra},!favorite)} />
                        <button onClick={()=>setExpanded(expanded === script.id ? "" : script.id)} className="min-h-8 px-1">参数</button>
                        {preset && <button className="min-h-8 px-1 text-[var(--accent)]" onClick={()=>ports.favorite(preset,!ports.has(preset.id))}>{ports.has(preset.id)?"取消端口收藏":"收藏端口"}</button>}
                        <button
                          type="button"
                          disabled={isRunning}
                          onClick={() => void handleRunScript(script)}
                          className="inline-flex items-center gap-1 rounded px-2.5 py-1 text-[11px] font-medium disabled:opacity-45"
                          style={{ background: "var(--accent)", color: "var(--text-inverse)" }}
                        >
                          {isRunning ? (
                            <Loader2 size={11} className="animate-spin" />
                          ) : (
                            <Play size={11} />
                          )}
                          <span>运行</span>
                        </button>

                        <button
                          type="button"
                          disabled={isForwarding}
                          onClick={() => {
                            if (script.port) {
                              void handleForwardPort(script, script.port);
                            } else {
                              setPortPromptScriptId(isPortPrompting ? null : script.id);
                              setPortPromptValue("3000");
                            }
                          }}
                          className="inline-flex items-center gap-1 rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)] disabled:opacity-45"
                          style={{
                            borderColor: "var(--border-default)",
                            color: "var(--text-primary)",
                          }}
                        >
                          {isForwarding ? (
                            <Loader2 size={11} className="animate-spin" />
                          ) : (
                            <Globe size={11} />
                          )}
                          <span>{script.port ? `转发 :${script.port}` : "转发端口"}</span>
                        </button>

                        {script.source === "custom" && (
                          <button
                            type="button"
                            onClick={() => handleDeleteCustomScript(script.id)}
                            className="ml-auto rounded border p-1 hover:bg-[var(--danger-soft)]"
                            style={{ borderColor: "var(--border-default)", color: "var(--danger)" }}
                            title="删除自定义脚本"
                          >
                            <Trash2 size={11} />
                          </button>
                        )}
                      </div>

                      {isPortPrompting && (
                        <form
                          onSubmit={(e) => {
                            e.preventDefault();
                            void handleForwardPort(script, Number(portPromptValue.trim()));
                          }}
                          className="flex items-center gap-1.5 pt-1"
                        >
                          <input
                            type="number"
                            min={1}
                            max={65535}
                            value={portPromptValue}
                            onChange={(e) => setPortPromptValue(e.target.value)}
                            className="mono w-24 rounded border px-2 py-0.5 text-[11px]"
                            style={{
                              borderColor: "var(--border-default)",
                              background: "var(--bg-input)",
                            }}
                            placeholder="端口号"
                          />
                          <FavoriteButton name="脚本端口" disabled={!Number.isInteger(Number(portPromptValue)) || Number(portPromptValue)<1 || Number(portPromptValue)>65535}
                            active={ports.has(portPreset(Number(portPromptValue)).id)} onToggle={()=>{
                              const item = portPreset(Number(portPromptValue),script.name);
                              ports.favorite(item, !ports.has(item.id));
                            }}/>

                          <button
                            type="submit"
                            className="rounded px-2 py-0.5 text-[11px] font-medium"
                            style={{ background: "var(--signal)", color: "var(--text-inverse)" }}
                          >
                            确认转发
                          </button>
                          <button
                            type="button"
                            onClick={() => setPortPromptScriptId(null)}
                            className="rounded px-1.5 py-0.5 text-[11px]"
                            style={{ color: "var(--text-muted)" }}
                          >
                            取消
                          </button>
                        </form>
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </>
        )}

        {subTab === "profiles" && (
          <>
            {addingProfile && (
              <form
                onSubmit={handleAddProfile}
                className="space-y-2 rounded-lg border p-2.5"
                style={{ borderColor: "var(--accent-border)", background: "var(--bg-surface)" }}
              >
                <div className="flex items-center justify-between">
                  <span className="font-semibold">新建 Agent 角色包</span>
                  <button
                    type="button"
                    onClick={() => setAddingProfile(false)}
                    className="rounded p-0.5 hover:bg-[var(--bg-hover)]"
                  >
                    <X size={12} />
                  </button>
                </div>

                <input
                  required
                  value={profName}
                  onChange={(e) => setProfName(e.target.value)}
                  placeholder="角色名称（如 security-auditor）"
                  className="w-full rounded border px-2 py-1 text-xs"
                  style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
                />

                <input
                  value={profNotes}
                  onChange={(e) => setProfNotes(e.target.value)}
                  placeholder="职责说明"
                  className="w-full rounded border px-2 py-1 text-xs"
                  style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
                />

                <div className="grid grid-cols-2 gap-1.5">
                  <select
                    value={profBackend}
                    onChange={(e) => setProfBackend(e.target.value as "native" | "acp")}
                    className="rounded border px-2 py-1 text-xs"
                    style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
                  >
                    <option value="native">原生引擎 (Native)</option>
                    <option value="acp">外部 ACP Agent</option>
                  </select>

                  {profBackend === "native" ? (
                    <select
                      value={profModel}
                      onChange={(e) => setProfModel(e.target.value)}
                      className="mono rounded border px-2 py-1 text-xs"
                      style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
                    >
                      <option value="">默认模型</option>
                      {nativeModels.map((m) => (
                        <option key={m} value={m}>
                          {m}
                        </option>
                      ))}
                    </select>
                  ) : (
                    <select
                      value={profAcp}
                      onChange={(e) => setProfAcp(e.target.value)}
                      className="mono rounded border px-2 py-1 text-xs"
                      style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
                    >
                      <option value="">选择 ACP Profile…</option>
                      {acpProfiles.map((p) => (
                        <option key={p.id} value={p.id}>
                          {p.name || p.id}
                        </option>
                      ))}
                    </select>
                  )}
                </div>

                <div className="grid grid-cols-2 gap-1.5">
                  <select
                    value={profMode}
                    onChange={(e) => setProfMode(e.target.value)}
                    className="rounded border px-2 py-1 text-xs"
                    style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
                  >
                    <option value="build">build 模式</option>
                    <option value="plan">plan 模式</option>
                  </select>
                  <select
                    value={profEffort}
                    onChange={(e) => setProfEffort(e.target.value)}
                    className="rounded border px-2 py-1 text-xs"
                    style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
                  >
                    <option value="low">effort: low</option>
                    <option value="medium">effort: medium</option>
                    <option value="high">effort: high</option>
                    <option value="xhigh">effort: xhigh</option>
                  </select>
                </div>

                <textarea
                  rows={2}
                  value={profHint}
                  onChange={(e) => setProfHint(e.target.value)}
                  placeholder="首轮附带角色提示（systemHint，可选）"
                  className="w-full rounded border px-2 py-1 text-xs"
                  style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
                />

                <div className="flex justify-end">
                  <button
                    type="submit"
                    className="inline-flex items-center gap-1 rounded px-2.5 py-1 font-medium"
                    style={{ background: "var(--accent)", color: "var(--text-inverse)" }}
                  >
                    <Check size={12} />
                    <span>保存角色包</span>
                  </button>
                </div>
              </form>
            )}

            <div className="space-y-2">
              {profiles.map((profile) => {
                const spawning = spawningProfileId === profile.id;
                return (
                  <div
                    key={profile.id}
                    className="space-y-1.5 rounded-lg border p-2.5"
                    style={{
                      borderColor: "var(--border-subtle)",
                      background: "var(--bg-surface)",
                    }}
                  >
                    <div className="flex items-start justify-between gap-2">
                      <div className="min-w-0 flex-1">
                        <div className="flex flex-wrap items-center gap-1.5">
                          <Bot size={13} style={{ color: "var(--accent)" }} />
                          <span className="font-semibold" style={{ color: "var(--text-primary)" }}>
                            {profile.name}
                          </span>
                          <span
                            className="mono rounded px-1.5 py-0.5 text-[10px]"
                            style={{
                              background: "var(--bg-elevated)",
                              color: "var(--text-secondary)",
                            }}
                          >
                            {profile.backend === "acp"
                              ? `acp:${profile.acpProfile || "default"}`
                              : profile.model || "native"}
                          </span>
                          {profile.mode && (
                            <span
                              className="mono rounded px-1.5 py-0.5 text-[10px]"
                              style={{ background: "var(--accent-soft)", color: "var(--accent)" }}
                            >
                              {profile.mode}
                            </span>
                          )}
                          {profile.effort && (
                            <span
                              className="mono rounded px-1.5 py-0.5 text-[10px]"
                              style={{ background: "var(--bg-elevated)", color: "var(--text-muted)" }}
                            >
                              {profile.effort}
                            </span>
                          )}
                        </div>
                        {profile.notes && (
                          <div className="mt-1 text-[11px]" style={{ color: "var(--text-secondary)" }}>
                            {profile.notes}
                          </div>
                        )}
                        {profile.systemHint && (
                          <div
                            className="mt-1 line-clamp-2 rounded px-1.5 py-1 text-[10px]"
                            style={{ background: "var(--bg-code)", color: "var(--text-muted)" }}
                          >
                            {profile.systemHint}
                          </div>
                        )}
                      </div>
                    </div>

                    <div className="flex items-center justify-between gap-2 pt-0.5">
                      <button
                        type="button"
                        disabled={spawning}
                        onClick={() => void handleSpawnProfile(profile)}
                        className="inline-flex items-center gap-1 rounded px-2.5 py-1 text-[11px] font-medium disabled:opacity-45"
                        style={{ background: "var(--signal)", color: "var(--text-inverse)" }}
                      >
                        {spawning ? (
                          <Loader2 size={11} className="animate-spin" />
                        ) : (
                          <Play size={11} />
                        )}
                        <span>按此角色新建会话</span>
                      </button>

                      <button
                        type="button"
                        onClick={() => handleDeleteProfile(profile.id)}
                        className="rounded border p-1 hover:bg-[var(--danger-soft)]"
                        style={{ borderColor: "var(--border-default)", color: "var(--danger)" }}
                        title="删除角色包"
                      >
                        <Trash2 size={11} />
                      </button>
                    </div>
                  </div>
                );
              })}
            </div>
          </>
        )}
      </div>
    </div>
  );
};

export default WorkspaceScriptsPanel;
