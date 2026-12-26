import React, { useMemo, useState } from "react";
import {
  Activity,
  Check,
  Copy,
  Cpu,
  FileText,
  HardDrive,
  Server,
  Terminal as TerminalIcon,
} from "lucide-react";
import type {
  BridgeState,
  DaemonStatusResult,
  UsageWindow,
} from "../../rpc/types.generated";
import { copyText } from "@/utils/clipboard";

const USAGE_WINDOW_ORDER = ["1h", "2h", "5h", "24h", "7d", "31d", "all"];

function formatBytes(bytes: number | null | undefined): string {
  if (typeof bytes !== "number" || !Number.isFinite(bytes) || bytes < 0) return "-";
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  const units = ["KiB", "MiB", "GiB", "TiB"];
  let value = bytes / 1024;
  let unitIdx = 0;
  while (value >= 1024 && unitIdx < units.length - 1) {
    value /= 1024;
    unitIdx += 1;
  }
  return `${value >= 100 ? value.toFixed(0) : value >= 10 ? value.toFixed(1) : value.toFixed(2)} ${units[unitIdx]}`;
}

function formatDurationMs(ms: number | null | undefined): string {
  if (typeof ms !== "number" || !Number.isFinite(ms) || ms < 0) return "-";
  if (ms < 1000) return `${Math.round(ms)}ms`;
  const totalSecs = Math.floor(ms / 1000);
  const days = Math.floor(totalSecs / 86_400);
  const hours = Math.floor((totalSecs % 86_400) / 3600);
  const mins = Math.floor((totalSecs % 3600) / 60);
  const secs = totalSecs % 60;
  if (days > 0) return `${days}d ${hours}h`;
  if (hours > 0) return `${hours}h ${mins}m`;
  if (mins > 0) return `${mins}m ${secs}s`;
  return `${(ms / 1000).toFixed(1)}s`;
}

function formatDurationSecs(secs: number | null | undefined): string {
  if (typeof secs !== "number" || !Number.isFinite(secs) || secs < 0) return "-";
  return formatDurationMs(secs * 1000);
}

function formatTokens(n: number | null | undefined): string {
  if (typeof n !== "number" || !Number.isFinite(n) || n < 0) return "-";
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(2)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}K`;
  return String(Math.round(n));
}

function formatUsd(usd: number | null | undefined): string {
  if (typeof usd !== "number" || !Number.isFinite(usd)) return "-";
  return `$${usd.toFixed(4)}`;
}

function usageBarColor(pct: number): string {
  if (pct > 85) return "var(--danger)";
  if (pct > 70) return "var(--warn)";
  return "var(--accent)";
}

function loadColor(load: number, logicalCores: number): string {
  const cores = Math.max(1, logicalCores || 1);
  if (load >= cores) return "var(--danger)";
  if (load >= cores * 0.7) return "var(--warn)";
  return "var(--ok)";
}

const BRIDGE_STATE_META: Record<BridgeState, { label: string; color: string }> = {
  running: { label: "运行中", color: "var(--ok)" },
  exited: { label: "已退出", color: "var(--text-muted)" },
  failed: { label: "失败", color: "var(--danger)" },
};

const SectionHeader: React.FC<{
  icon: React.ReactNode;
  title: string;
  right?: React.ReactNode;
}> = ({ icon, title, right }) => (
  <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
    <div className="flex items-center gap-1.5 text-[11px] font-semibold tracking-wide" style={{ color: "var(--text-secondary)" }}>
      {icon}
      <span>{title}</span>
    </div>
    {right ? <div className="text-[11px]" style={{ color: "var(--text-muted)" }}>{right}</div> : null}
  </div>
);

const ResourceBar: React.FC<{
  label: string;
  usedBytes: number;
  totalBytes: number;
  summary: string;
}> = ({ label, usedBytes, totalBytes, summary }) => {
  const pct = totalBytes > 0 ? Math.min(100, Math.max(0, (usedBytes / totalBytes) * 100)) : 0;
  return (
    <div className="space-y-1">
      <div className="flex flex-wrap items-center justify-between gap-2 text-[11px]">
        <span className="font-medium" style={{ color: "var(--text-secondary)" }}>
          {label}
        </span>
        <span className="mono tabular" style={{ color: "var(--text-primary)" }}>
          {summary}{" "}
          <span style={{ color: usageBarColor(pct) }}>({pct.toFixed(1)}%)</span>
        </span>
      </div>
      <div
        className="h-1.5 w-full overflow-hidden rounded-full"
        style={{ background: "var(--bg-elevated)" }}
      >
        <div
          className="h-full rounded-full transition-all"
          style={{ width: `${pct}%`, background: usageBarColor(pct) }}
        />
      </div>
    </div>
  );
};

const MetricItem: React.FC<{ label: string; value: string; title?: string }> = ({
  label,
  value,
  title,
}) => (
  <div
    className="rounded border px-2.5 py-1.5"
    style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
    title={title}
  >
    <div className="text-[10px]" style={{ color: "var(--text-muted)" }}>
      {label}
    </div>
    <div className="mono tabular mt-0.5 truncate text-xs font-medium" style={{ color: "var(--text-primary)" }}>
      {value}
    </div>
  </div>
);

export const DaemonStatusView: React.FC<{
  ds: DaemonStatusResult;
  onNotify?: (kind: "ok" | "warn", msg: string) => void;
}> = ({ ds, onNotify }) => {
  const [copiedJson, setCopiedJson] = useState(false);

  const sys = ds.system;
  const rt = ds.runtime;
  const proc = ds.process;
  const counts = ds.counts;
  const logs = ds.logs;

  const sortedUsage = useMemo<UsageWindow[]>(() => {
    if (!Array.isArray(ds.usage) || ds.usage.length === 0) return [];
    return [...ds.usage].sort((a, b) => {
      const ia = USAGE_WINDOW_ORDER.indexOf(a.window);
      const ib = USAGE_WINDOW_ORDER.indexOf(b.window);
      return (ia === -1 ? 999 : ia) - (ib === -1 ? 999 : ib);
    });
  }, [ds.usage]);

  const rawJson = useMemo(() => JSON.stringify(ds, null, 2), [ds]);

  const handleCopyJson = (e: React.MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    void copyText(rawJson).then((ok) => {
      if (ok) {
        setCopiedJson(true);
        setTimeout(() => setCopiedJson(false), 1800);
        onNotify?.("ok", "已复制 Daemon 遥测 JSON");
      } else {
        onNotify?.("warn", "无法写入剪贴板");
      }
    });
  };

  const sessionsRunning = counts?.sessions_running ?? 0;
  const maxAgentsText = rt ? String(rt.max_running_agents ?? "不限") : "-";

  const hostTitle = sys
    ? sys.hostname || "未命名宿主机"
    : "宿主机信息不可用";
  const hostOsLine = sys
    ? [sys.os_name, sys.os_version].filter(Boolean).join(" ") || "OS"
    : "旧版 Daemon";
  const hostCoresLine = sys
    ? `${sys.physical_cores != null ? `${sys.physical_cores}P/` : ""}${sys.logical_cores}L 核`
    : "-";

  const hasDiskState =
    sys != null &&
    typeof sys.disk_state_total_bytes === "number" &&
    sys.disk_state_total_bytes > 0;
  const diskTotal = sys?.disk_state_total_bytes ?? 0;
  const diskAvail = sys?.disk_state_available_bytes ?? null;
  const diskUsed = diskAvail != null ? Math.max(0, diskTotal - diskAvail) : 0;

  return (
    <div className="space-y-3">
      {/* 1. 核心指标 4 卡片 */}
      <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2 lg:grid-cols-4">
        <div
          className="rounded-md border p-2.5"
          style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
        >
          <div className="text-[11px]" style={{ color: "var(--text-muted)" }}>
            Daemon PID / 运行时长
          </div>
          <div className="mono tabular mt-0.5 text-sm font-semibold" style={{ color: "var(--text-primary)" }}>
            #{ds.pid ?? "-"} · {formatDurationMs(ds.uptime_ms)}
          </div>
          <div className="mono tabular mt-1 text-[11px]" style={{ color: "var(--text-secondary)" }}>
            累计活跃 {formatDurationMs(ds.busy_ms)}
          </div>
        </div>

        <div
          className="rounded-md border p-2.5"
          style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
        >
          <div className="flex items-center justify-between gap-1 text-[11px]" style={{ color: "var(--text-muted)" }}>
            <span>版本与构建</span>
            <span
              className="rounded px-1.5 py-0.5 text-[10px] font-medium"
              style={{
                background: ds.build_match ? "var(--ok-soft)" : "var(--warn-soft)",
                color: ds.build_match ? "var(--ok)" : "var(--warn)",
              }}
            >
              {ds.build_match ? "构建一致" : "构建不一致"}
            </span>
          </div>
          <div className="mono tabular mt-0.5 truncate text-sm font-semibold" style={{ color: "var(--text-primary)" }}>
            v{ds.version ?? "-"}
          </div>
          <div
            className="mono mt-1 truncate text-[11px]"
            style={{ color: "var(--text-muted)" }}
            title={ds.build}
          >
            {ds.build || "-"}
          </div>
        </div>

        <div
          className="rounded-md border p-2.5"
          style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
        >
          <div className="text-[11px]" style={{ color: "var(--text-muted)" }}>
            宿主机概览
          </div>
          <div className="mono mt-0.5 truncate text-sm font-semibold" style={{ color: "var(--text-primary)" }} title={hostTitle}>
            {hostTitle}
          </div>
          <div className="mono tabular mt-1 truncate text-[11px]" style={{ color: "var(--text-secondary)" }}>
            {sys ? `${hostOsLine} · ${sys.arch} · ${hostCoresLine}` : hostOsLine}
          </div>
        </div>

        <div
          className="rounded-md border p-2.5"
          style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
        >
          <div className="text-[11px]" style={{ color: "var(--text-muted)" }}>
            运行会话 / 子代理并发
          </div>
          <div className="mono tabular mt-0.5 text-sm font-semibold">
            <span style={{ color: sessionsRunning > 0 ? "var(--signal)" : "var(--text-primary)" }}>
              {sessionsRunning}
            </span>
            <span style={{ color: "var(--text-muted)" }}> / {maxAgentsText}</span>
          </div>
          <div className="mono tabular mt-1 truncate text-[11px]" style={{ color: "var(--text-secondary)" }}>
            已加载 {counts?.sessions_loaded ?? 0} · 自动 {counts?.sessions_auto ?? 0} · 等待{" "}
            {counts?.sessions_waiting ?? 0} · 工作区 {counts?.workspaces ?? 0}
          </div>
        </div>
      </div>

      {/* 2. 宿主机系统资源区 */}
      {sys && sys.memory_total_bytes > 0 && (
        <div
          className="rounded-md border p-3"
          style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
        >
          <SectionHeader
            icon={<Server size={12} style={{ color: "var(--accent)" }} />}
            title="宿主机系统资源"
            right={
              <span className="mono tabular">
                宿主机开机 {formatDurationSecs(sys.host_uptime_secs)}
              </span>
            }
          />
          <div className="space-y-2.5">
            <ResourceBar
              label="内存"
              usedBytes={sys.memory_used_bytes}
              totalBytes={sys.memory_total_bytes}
              summary={`已用 ${formatBytes(sys.memory_used_bytes)} / ${formatBytes(sys.memory_total_bytes)} · 可用 ${formatBytes(sys.memory_available_bytes)}`}
            />
            {sys.swap_total_bytes > 0 && (
              <ResourceBar
                label="Swap"
                usedBytes={sys.swap_used_bytes}
                totalBytes={sys.swap_total_bytes}
                summary={`已用 ${formatBytes(sys.swap_used_bytes)} / ${formatBytes(sys.swap_total_bytes)}`}
              />
            )}
            {hasDiskState && (
              <ResourceBar
                label="State 分区磁盘"
                usedBytes={diskUsed}
                totalBytes={diskTotal}
                summary={
                  diskAvail != null
                    ? `可用 ${formatBytes(diskAvail)} / ${formatBytes(diskTotal)}`
                    : `总量 ${formatBytes(diskTotal)}`
                }
              />
            )}

            <div
              className="grid grid-cols-1 gap-2 border-t pt-2 text-[11px] sm:grid-cols-3"
              style={{ borderColor: "var(--border-subtle)" }}
            >
              <div>
                <span style={{ color: "var(--text-muted)" }}>Load Average (1m / 5m / 15m): </span>
                <span className="mono tabular font-medium">
                  <span style={{ color: loadColor(sys.load_avg_1m ?? 0, sys.logical_cores) }}>
                    {typeof sys.load_avg_1m === "number" ? sys.load_avg_1m.toFixed(2) : "-"}
                  </span>
                  <span style={{ color: "var(--text-muted)" }}> / </span>
                  <span style={{ color: loadColor(sys.load_avg_5m ?? 0, sys.logical_cores) }}>
                    {typeof sys.load_avg_5m === "number" ? sys.load_avg_5m.toFixed(2) : "-"}
                  </span>
                  <span style={{ color: "var(--text-muted)" }}> / </span>
                  <span style={{ color: loadColor(sys.load_avg_15m ?? 0, sys.logical_cores) }}>
                    {typeof sys.load_avg_15m === "number" ? sys.load_avg_15m.toFixed(2) : "-"}
                  </span>
                </span>
                <span className="mono ml-1 text-[10px]" style={{ color: "var(--text-muted)" }}>
                  ({sys.logical_cores}C)
                </span>
              </div>
              <div className="truncate" title={sys.cpu_brand ?? undefined}>
                <span style={{ color: "var(--text-muted)" }}>CPU: </span>
                <span className="mono" style={{ color: "var(--text-primary)" }}>
                  {sys.cpu_brand || "-"}
                </span>
              </div>
              <div className="truncate" title={sys.kernel_version ?? undefined}>
                <span style={{ color: "var(--text-muted)" }}>内核: </span>
                <span className="mono" style={{ color: "var(--text-primary)" }}>
                  {sys.kernel_version || "-"}
                </span>
              </div>
            </div>
          </div>
        </div>
      )}

      {/* 3. Daemon 进程与运行时明细区 */}
      <div
        className="rounded-md border p-3"
        style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
      >
        <SectionHeader
          icon={<Cpu size={12} style={{ color: "var(--accent)" }} />}
          title="Daemon 进程与运行时明细"
          right={
            rt?.state_dir ? (
              <span className="mono max-w-[320px] truncate" title={rt.state_dir}>
                {rt.state_dir}
              </span>
            ) : null
          }
        />

        <div className="grid grid-cols-2 gap-2 sm:grid-cols-4 lg:grid-cols-6">
          <MetricItem
            label="主进程 RSS / VSZ"
            value={`${formatBytes(proc?.resident_bytes)} / ${formatBytes(proc?.virtual_bytes)}`}
          />
          <MetricItem
            label="主进程平均 CPU"
            value={typeof proc?.cpu_percent === "number" ? `${proc.cpu_percent.toFixed(1)}%` : "-"}
            title={`CPU 累计时间 ${formatDurationMs(proc?.cpu_time_ms)}`}
          />
          <MetricItem
            label="子进程 (数 / RSS / CPU)"
            value={
              proc?.children
                ? `${proc.children.count} / ${formatBytes(proc.children.resident_bytes)} / ${formatDurationMs(proc.children.cpu_time_ms)}`
                : "-"
            }
          />
          <MetricItem
            label="订阅者 / 定时任务"
            value={`${counts?.subscribers ?? 0} / ${counts?.schedules_pending ?? 0}`}
          />
          <MetricItem
            label="打开 FD"
            value={rt?.open_fds != null ? String(rt.open_fds) : "-"}
          />
          <MetricItem
            label="SQLite DB"
            value={rt ? formatBytes(rt.db_bytes) : "-"}
          />
          <MetricItem
            label="PTY 终端 (活跃/总)"
            value={rt ? `${rt.terminals_active} / ${rt.terminals_total}` : "-"}
          />
          <MetricItem
            label="端口转发"
            value={rt ? String(rt.ports_active) : "-"}
          />
          <MetricItem
            label="外部 ACP 会话"
            value={rt ? String(rt.acp_sessions_active) : "-"}
          />
          <MetricItem
            label="Watcher / Worktree"
            value={rt ? `${rt.watchers_active} / ${rt.worktrees_count}` : "-"}
          />
          <MetricItem
            label="可信项目"
            value={String(counts?.trusted_projects ?? 0)}
          />
          <MetricItem
            label="唤醒深度 / 自动唤醒上限"
            value={rt ? `${rt.max_wake_depth ?? "不限"} / ${rt.max_unattended_wakes ?? "不限"}` : "-"}
          />
        </div>

        {logs && (
          <div
            className="mt-2.5 flex flex-wrap items-center justify-between gap-2 border-t pt-2.5 text-[11px]"
            style={{ borderColor: "var(--border-subtle)" }}
          >
            <div className="flex flex-wrap items-center gap-2">
              <span className="inline-flex items-center gap-1 font-medium" style={{ color: "var(--text-secondary)" }}>
                <FileText size={12} style={{ color: "var(--text-muted)" }} />
                日志概览
              </span>
              <span className="mono tabular" style={{ color: "var(--text-primary)" }}>
                {formatBytes(logs.total_bytes)} · {logs.files}/{logs.max_files} 文件
              </span>
              <span className="mono" style={{ color: "var(--text-muted)" }}>
                级别 file:{logs.file_level} stderr:{logs.stderr_level} ({logs.rotation})
              </span>
            </div>
            <div className="flex flex-wrap items-center gap-1.5">
              <span
                className="mono tabular rounded px-1.5 py-0.5 text-[10px] font-medium"
                style={{
                  background: (logs.counts?.error ?? 0) > 0 ? "var(--danger-soft)" : "var(--bg-elevated)",
                  color: (logs.counts?.error ?? 0) > 0 ? "var(--danger)" : "var(--text-muted)",
                }}
              >
                error {logs.counts?.error ?? 0}
              </span>
              <span
                className="mono tabular rounded px-1.5 py-0.5 text-[10px] font-medium"
                style={{
                  background: (logs.counts?.warn ?? 0) > 0 ? "var(--warn-soft)" : "var(--bg-elevated)",
                  color: (logs.counts?.warn ?? 0) > 0 ? "var(--warn)" : "var(--text-muted)",
                }}
              >
                warn {logs.counts?.warn ?? 0}
              </span>
              <span
                className="mono tabular rounded px-1.5 py-0.5 text-[10px] font-medium"
                style={{ background: "var(--accent-soft)", color: "var(--accent)" }}
              >
                info {logs.counts?.info ?? 0}
              </span>
            </div>
          </div>
        )}
      </div>

      {/* 4. Token 与费用窗口表 */}
      {sortedUsage.length > 0 && (
        <div
          className="rounded-md border p-3"
          style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
        >
          <SectionHeader
            icon={<Activity size={12} style={{ color: "var(--accent)" }} />}
            title="Token 与费用窗口"
          />
          <div className="overflow-x-auto">
            <table className="w-full border-collapse text-left text-[11px]">
              <thead>
                <tr className="border-b" style={{ borderColor: "var(--border-subtle)", color: "var(--text-muted)" }}>
                  <th className="py-1.5 pr-3 font-medium">窗口</th>
                  <th className="py-1.5 pr-3 text-right font-medium">请求数</th>
                  <th className="py-1.5 pr-3 text-right font-medium">输入 Token</th>
                  <th className="py-1.5 pr-3 text-right font-medium">缓存命中</th>
                  <th className="py-1.5 pr-3 text-right font-medium">输出 Token</th>
                  <th className="py-1.5 text-right font-medium">估算费用</th>
                </tr>
              </thead>
              <tbody>
                {sortedUsage.map((w) => (
                  <tr
                    key={w.window}
                    className="border-b last:border-b-0"
                    style={{ borderColor: "var(--border-subtle)" }}
                  >
                    <td className="mono py-1.5 pr-3 font-medium" style={{ color: "var(--text-primary)" }}>
                      {w.window}
                    </td>
                    <td className="mono tabular py-1.5 pr-3 text-right" style={{ color: "var(--text-secondary)" }}>
                      {(w.requests ?? 0).toLocaleString()}
                    </td>
                    <td
                      className="mono tabular py-1.5 pr-3 text-right"
                      title={(w.input_tokens ?? 0).toLocaleString()}
                      style={{ color: "var(--text-primary)" }}
                    >
                      {formatTokens(w.input_tokens)}
                    </td>
                    <td
                      className="mono tabular py-1.5 pr-3 text-right"
                      title={(w.cached_input_tokens ?? 0).toLocaleString()}
                      style={{ color: "var(--text-secondary)" }}
                    >
                      {formatTokens(w.cached_input_tokens)}
                    </td>
                    <td
                      className="mono tabular py-1.5 pr-3 text-right"
                      title={(w.output_tokens ?? 0).toLocaleString()}
                      style={{ color: "var(--text-primary)" }}
                    >
                      {formatTokens(w.output_tokens)}
                    </td>
                    <td className="mono tabular py-1.5 text-right font-medium" style={{ color: "var(--signal)" }}>
                      {formatUsd(w.cost_usd)}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </div>
      )}

      {/* 5. Bridge 服务列表 */}
      {Array.isArray(ds.bridges) && ds.bridges.length > 0 && (
        <div
          className="rounded-md border p-3"
          style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
        >
          <SectionHeader
            icon={<HardDrive size={12} style={{ color: "var(--accent)" }} />}
            title={`Bridge 服务 (${ds.bridges.length})`}
          />
          <div className="space-y-1.5">
            {ds.bridges.map((b) => {
              const meta = BRIDGE_STATE_META[b.state] ?? {
                label: String(b.state),
                color: "var(--text-muted)",
              };
              return (
                <div
                  key={b.name}
                  className="rounded border px-2.5 py-2"
                  style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex items-center gap-2">
                      <span
                        className="inline-block h-2 w-2 rounded-full"
                        style={{ background: meta.color }}
                      />
                      <span className="mono font-semibold" style={{ color: "var(--text-primary)" }}>
                        {b.name}
                      </span>
                      <span className="text-[11px]" style={{ color: meta.color }}>
                        {meta.label}
                      </span>
                    </div>
                    <div className="mono tabular flex items-center gap-3 text-[11px]" style={{ color: "var(--text-muted)" }}>
                      <span>PID {b.pid != null ? b.pid : "-"}</span>
                      <span>日志 {formatBytes(b.log_bytes)}</span>
                    </div>
                  </div>
                  <div className="mono mt-1 truncate text-[11px]" style={{ color: "var(--text-secondary)" }} title={b.command}>
                    {b.command}
                  </div>
                  {b.detail && (
                    <div className="mt-1 whitespace-pre-wrap break-words text-[11px]" style={{ color: "var(--text-muted)" }}>
                      {b.detail}
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        </div>
      )}

      {/* 6. 活跃会话列表 */}
      {Array.isArray(ds.sessions) && ds.sessions.length > 0 && (
        <div
          className="rounded-md border p-3"
          style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
        >
          <SectionHeader
            icon={<TerminalIcon size={12} style={{ color: "var(--accent)" }} />}
            title={`活跃会话 (${ds.sessions.length})`}
          />
          <div className="space-y-1">
            {ds.sessions.map((s) => (
              <div
                key={s.session_id}
                className="flex flex-wrap items-center justify-between gap-2 rounded border px-2.5 py-1.5"
                style={{ borderColor: "var(--border-subtle)", background: "var(--bg-surface)" }}
              >
                <div className="flex min-w-0 flex-1 items-center gap-2">
                  <span
                    className="shrink-0 rounded px-1.5 py-0.5 text-[10px] font-medium"
                    style={{
                      background: s.busy ? "var(--signal-soft)" : "var(--bg-elevated)",
                      color: s.busy ? "var(--signal)" : "var(--text-muted)",
                    }}
                  >
                    {s.busy ? "运行中" : "空闲"}
                  </span>
                  <span className="truncate font-medium" style={{ color: "var(--text-primary)" }}>
                    {s.name || s.session_id}
                  </span>
                  {s.name && (
                    <span className="mono truncate text-[10px]" style={{ color: "var(--text-muted)" }}>
                      {s.session_id}
                    </span>
                  )}
                </div>
                <div className="mono tabular shrink-0 text-[11px]" style={{ color: "var(--text-muted)" }}>
                  订阅 {s.subscribers}
                </div>
              </div>
            ))}
          </div>
        </div>
      )}

      {/* 7. 底部可折叠完整 Daemon 遥测 JSON */}
      <details className="rounded-md border p-2.5" style={{ borderColor: "var(--border-subtle)" }}>
        <summary
          className="flex cursor-pointer list-none items-center justify-between gap-2 font-medium [&::-webkit-details-marker]:hidden"
          style={{ color: "var(--text-secondary)" }}
        >
          <span>▸ 完整 Daemon 遥测 JSON</span>
          <button
            type="button"
            onClick={handleCopyJson}
            className="inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
            style={{ borderColor: "var(--border-default)", color: "var(--accent)" }}
          >
            {copiedJson ? <Check size={11} /> : <Copy size={11} />}
            {copiedJson ? "已复制" : "复制 JSON"}
          </button>
        </summary>
        <pre
          className="mono mt-2 max-h-72 overflow-auto whitespace-pre-wrap rounded p-2 text-[11px]"
          style={{ background: "var(--bg-code)" }}
        >
          {rawJson}
        </pre>
      </details>
    </div>
  );
};

const timeoutLabels = {
  acp_connect_ms: "ACP 连接与配置",
  acp_commands_ms: "ACP 命令目录",
  acp_idle_ms: "ACP 对话空闲",
  acp_compact_ms: "ACP 压缩空闲",
  hook_ms: "Hook",
  shell_ms: "Shell",
  goal_check_ms: "目标检查",
};

type ConfigFieldEntry = {
  value?: unknown;
  source?: string;
  file?: string | null;
  scope?: string;
  apply?: string;
};

const applyLabels: Record<string, string> = {
  hot: "热更新",
  next_turn: "下一回合",
  next_model_request: "下次模型请求",
  restart: "需重启",
};

const scopeLabels: Record<string, string> = {
  cli: "命令行",
  env: "环境变量",
  global: "全局配置",
  project: "项目配置",
  config: "配置文件",
  models: "模型目录",
  catalog: "内置目录",
  trust: "信任状态",
  default: "默认值",
  published: "已发布快照",
};

export function ConfigSettings({ config }: { config: unknown }) {
  const data = config as
    | {
        fields?: Record<string, ConfigFieldEntry>;
        version?: string;
        error?: string | null;
        stale?: boolean;
      }
    | undefined;
  const fields = data?.fields ?? {};
  const keys = Object.keys(fields).filter((key) => !key.startsWith("models."));
  return (
    <section className="mb-3 text-xs">
      <div className="mb-2 flex flex-wrap items-center gap-2">
        <h3 className="text-sm font-semibold">生效配置</h3>
        {data?.version ? (
          <span
            className="mono rounded px-1.5 py-0.5 text-[10px]"
            style={{ background: "var(--bg-elevated)", color: "var(--text-muted)" }}
          >
            版本 {data.version}
          </span>
        ) : null}
        {data?.stale ? (
          <span
            className="rounded px-1.5 py-0.5 text-[10px]"
            style={{ background: "var(--signal-soft)", color: "var(--signal)" }}
          >
            上次有效快照
          </span>
        ) : null}
      </div>
      {data?.error ? (
        <div
          className="mb-2 rounded border px-2.5 py-1.5 break-all"
          style={{
            borderColor: "var(--border-subtle)",
            background: "var(--signal-soft)",
            color: "var(--signal)",
          }}
        >
          配置读取失败：{data.error}
        </div>
      ) : null}
      <dl className="grid grid-cols-1 gap-x-6 sm:grid-cols-2">
        {keys.map((key) => {
          const entry = fields[key] ?? {};
          const value = String(entry.value ?? "");
          const file = entry.file == null ? null : String(entry.file);
          const pending = file !== null && file !== value;
          return (
            <div
              key={key}
              className="flex flex-col gap-0.5 border-b py-1"
              style={{ borderColor: "var(--border-subtle)" }}
            >
              <dt
                className="flex flex-wrap items-center gap-1.5"
                style={{ color: "var(--text-secondary)" }}
              >
                <span className="mono truncate">{key}</span>
                {entry.apply ? (
                  <span
                    className="rounded px-1 text-[10px]"
                    title="生效时机"
                    style={{
                      background: "var(--bg-elevated)",
                      color: entry.apply === "restart" ? "var(--signal)" : "var(--text-muted)",
                    }}
                  >
                    {applyLabels[entry.apply] ?? entry.apply}
                  </span>
                ) : null}
                {entry.scope ? (
                  <span className="text-[10px]" style={{ color: "var(--text-muted)" }}>
                    {scopeLabels[entry.scope] ?? entry.scope}
                  </span>
                ) : null}
              </dt>
              <dd className="mono m-0 break-all" style={{ color: "var(--text-primary)" }}>
                运行值：{value}
                {entry.source ? (
                  <span style={{ color: "var(--text-muted)" }}>（{entry.source}）</span>
                ) : null}
              </dd>
              {file !== null ? (
                <div
                  className="mono break-all text-[10px]"
                  style={{ color: pending ? "var(--signal)" : "var(--text-muted)" }}
                >
                  文件值：{file}
                </div>
              ) : null}
            </div>
          );
        })}
      </dl>
    </section>
  );
}

export function TimeoutSettings({ config }: { config: unknown }) {
  const fields = (config as { fields?: Record<string, { value: string }> })?.fields;
  const entries = Object.entries(timeoutLabels).flatMap(([key, label]) => {
    const value = fields?.[`timeouts.${key}`]?.value;
    if (value == null) return [];
    const ms = Number(value);
    return [
      <div key={key} className="flex items-center justify-between gap-3 py-1">
        <dt>{label}</dt>
        <dd className="mono m-0" title={`${ms} ms`}>{ms === 0 ? "不限" : `${ms / 1000} 秒`}</dd>
      </div>,
    ];
  });
  if (!entries.length) return null;
  return (
    <section className="mb-3 text-xs">
      <h3 className="mb-2 text-sm font-semibold">默认超时</h3>
      <dl className="grid grid-cols-1 gap-x-8 sm:grid-cols-2">{entries}</dl>
      <p className="mt-2" style={{ color: "var(--text-muted)" }}>
        在本机 TUI 的 <code>/settings</code> 中修改。ACP 收到进度时重新计时。
      </p>
    </section>
  );
}
