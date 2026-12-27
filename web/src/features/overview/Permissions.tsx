import { useMutation, useQuery } from "@tanstack/react-query";
import { Shield } from "lucide-react";
import { rpc, setWorkspaceTrust } from "../../rpc/connection";
import type { Approval, BotScope, ControlOp, SandboxMode } from "../../rpc/types.generated";
import { permissionsPresetControl } from "../chat/slashCommands";

export interface ShowPermissions {
  mode?: SandboxMode;
  approval?: Approval;
  network?: boolean | null;
  gpu?: boolean | null;
  writable_roots?: string[] | null;
}

function derivePermissionsPreset(p: ShowPermissions | null | undefined): string | null {
  if (!p?.mode || !p?.approval) return null;
  if (p.mode === "read-only") return "read-only";
  if (p.mode === "workspace-write" && p.approval === "on-request") return "low";
  if (p.mode === "workspace-write" && p.approval === "auto") return "auto";
  if (p.mode === "off") return "full-access";
  return null;
}

const presets = [
  { id: "read-only", label: "只读", hint: "工作区只读，仍可写入临时目录。" },
  { id: "low", label: "低权限模式", hint: "允许写入工作区，越过沙箱限制时可请求批准。" },
  { id: "auto", label: "自动", hint: "需要在沙箱外执行时自动放行。" },
  { id: "full-access", label: "完全访问", hint: "关闭执行沙箱，命令可使用主机账户的权限。" },
];

export function permissionPreset(current: ShowPermissions | undefined) {
  return presets.find(p => p.id === derivePermissionsPreset(current));
}

export function PermissionControls({ permissions, busy, applyControl }: {
  permissions: unknown;
  busy: boolean;
  applyControl: (control: ControlOp) => void;
}) {
  const current = permissions as ShowPermissions | undefined;
  const active = permissionPreset(current);
  return (
    <fieldset disabled={busy || !current?.mode || !current.approval} className="min-w-0 space-y-2 text-xs disabled:opacity-60">
      <legend className="mb-1 flex items-center gap-1 text-[var(--text-secondary)]">
        <Shield size={12} /> 权限预设
      </legend>
      <div className="grid grid-cols-4 gap-1">
        {presets.map((preset) => (
          <button
            key={preset.id}
            type="button"
            title={preset.hint}
            aria-pressed={active === preset}
            onClick={() => {
              const control = permissionsPresetControl(preset.id, current);
              if (control) applyControl(control);
            }}
            className="rounded border border-[var(--border-subtle)] py-1.5 text-[11px] aria-pressed:border-[var(--accent)] aria-pressed:bg-[var(--accent-soft)] aria-pressed:text-[var(--accent)]"
          >
            {preset.label}
          </button>
        ))}
      </div>
      {current && (
        <p className="text-[var(--text-secondary)]">{active?.hint ?? [current.mode, current.approval].join(" · ")}</p>
      )}
      {current?.mode !== "off" && <div className="flex gap-2">
        {(["network", "gpu"] as const).map((key) => (
          <button
            key={key}
            type="button"
            aria-pressed={Boolean(current?.[key])}
            className="rounded border border-[var(--border-subtle)] px-2 py-1 aria-pressed:border-[var(--ok)] aria-pressed:bg-[var(--ok-soft)] aria-pressed:text-[var(--ok)]"
            onClick={() => {
              if (!current?.mode || !current.approval) return;
              const { mode, approval, network, gpu, writable_roots } = current;
              applyControl({
                set_permissions: { sandbox: mode, approval, network, gpu, writable_roots, [key]: !current[key] },
              });
            }}
          >
            {key === "network" ? "网络" : "GPU"} {current?.[key] ? "开" : "关"}
          </button>
        ))}
      </div>}
    </fieldset>
  );
}

export function WorkspaceTrustDefault() {
  const current = useQuery({
    queryKey: ["trust-default"],
    queryFn: () => rpc.call("workspace/trustDefault", {}),
    retry: false,
  });
  const change = useMutation({
    mutationFn: (set: boolean) => setWorkspaceTrust(set),
  });
  return <div className="space-y-1 border-b border-[var(--border-subtle)] pb-2 text-xs">
    <label className="flex min-h-8 cursor-pointer items-center justify-between gap-2 font-medium">
      默认信任全部工作区
      <input type="checkbox" role="switch" checked={current.data?.trust_all ?? false}
        disabled={!current.data || change.isPending} onChange={e => change.mutate(e.target.checked)} />
    </label>
    <p className="leading-relaxed text-[var(--text-secondary)]">包含此主机以后新增的项目。单项设置优先。已连接的渠道可按其权限访问受信任项目。</p>
    {(current.error || change.error) && <p role="alert">{(current.error ?? change.error)?.message}</p>}
  </div>;
}

export function WorkspaceTrust({ workspace, scope }: { workspace: string; scope?: BotScope }) {
  const trust = useQuery({
    queryKey: ["trust", workspace],
    queryFn: () => rpc.call("workspace/trust", { workspace }),
    staleTime: 0,
  });
  const change = useMutation({
    mutationFn: (set: boolean) => setWorkspaceTrust(set, workspace),
  });
  const trusted = trust.data?.trust === "trusted";
  const labels = { trusted: "已信任", untrusted: "未信任", unset: "未设置", changed: "已变更" };
  return (
    <div className="space-y-2 text-xs">
      <div className="flex items-center justify-between gap-2">
        <span className="font-semibold">
          {scope === "global" ? "全局 Bot 共享目录信任" : "工作区信任"}
          {trust.data && <span className="ml-2 font-normal">{labels[trust.data.trust]}</span>}
        </span>
        {trust.data && (
          <button type="button" disabled={change.isPending} onClick={() => change.mutate(!trusted)}
            className="rounded border border-[var(--border-default)] px-2 py-1 disabled:opacity-50">
            {trusted ? "取消信任" : scope === "global" ? "信任共享目录" : "信任此项目"}
          </button>
        )}
      </div>
      <div className="mono break-all text-[11px] text-[var(--text-secondary)]">{trust.data?.root ?? workspace}</div>
      {scope && <p>{scope === "global"
        ? "所有全局 Bot 共用此目录。更改会影响它们在飞书和 Telegram 中的可见性。"
        : "信任设置影响整个项目，包括其他工作区 Bot 和普通 Chat。"}</p>}
      {(trust.error || change.error) && <p role="alert">{(trust.error ?? change.error)?.message}</p>}
    </div>
  );
}
