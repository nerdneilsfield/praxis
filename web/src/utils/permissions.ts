import type { Approval, ControlOp, SandboxMode } from "../rpc/types.generated";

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

export const presets = [
  { id: "read-only", label: "只读", hint: "工作区只读，仍可写入临时目录。" },
  { id: "low", label: "低权限模式", hint: "允许写入工作区，越过沙箱限制时可请求批准。" },
  { id: "auto", label: "自动", hint: "需要在沙箱外执行时自动放行。" },
  { id: "full-access", label: "完全访问", hint: "关闭执行沙箱，命令可使用主机账户的权限。" },
];

export function permissionPreset(current: ShowPermissions | undefined) {
  return presets.find(p => p.id === derivePermissionsPreset(current));
}

export function describePermissions(p?: ShowPermissions): string {
  if (!p?.mode || !p.approval) return "尚未获取生效权限";
  const label = permissionPreset(p)?.label ?? "自定义";
  if (p.mode === "off") return `${label} · 按主机账户权限读写和执行命令，无沙箱审批，网络和 GPU 由主机控制，无额外目录限制`;
  const access = p.mode === "read-only" ? "工作区只读，可写临时目录" : "工作区可读写";
  const approval = { "on-request": "越界命令需申请批准", auto: "越界命令自动批准", never: "禁止命令提权" }[p.approval];
  const enabled = (value?: boolean | null) => value == null ? "随配置" : value ? "开" : "关";
  return `${label} · ${access}，${approval}，网络${enabled(p.network)}，GPU ${enabled(p.gpu)}，额外可写目录${p.writable_roots?.length ? ` ${p.writable_roots.join("、")}` : "无"}`;
}

export function permissionsPresetControl(
  preset: string,
  extra?: { network?: boolean | null; gpu?: boolean | null; writable_roots?: string[] | null },
): ControlOp | null {
  const network = extra?.network ?? null;
  const gpu = extra?.gpu ?? null;
  const writable_roots = extra?.writable_roots ?? null;
  switch (preset.trim().toLowerCase()) {
    case "read-only":
      return {
        set_permissions: {
          sandbox: "read-only",
          approval: "on-request",
          network,
          gpu,
          writable_roots,
        },
      };
    case "低权限模式":
    case "low":
      return {
        set_permissions: {
          sandbox: "workspace-write",
          approval: "on-request",
          network,
          gpu,
          writable_roots,
        },
      };
    case "auto":
      return {
        set_permissions: {
          sandbox: "workspace-write",
          approval: "auto",
          network,
          gpu,
          writable_roots,
        },
      };
    case "full-access":
      return {
        set_permissions: {
          sandbox: "off",
          approval: "on-request",
          network,
          gpu,
          writable_roots,
        },
      };
    default:
      return null;
  }
}
