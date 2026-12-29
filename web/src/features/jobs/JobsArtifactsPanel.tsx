import React, { useEffect, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Clock,
  Download,
  Eye,
  FileBox,
  History,
  Plus,
  RefreshCw,
  Square,
  Terminal,
  Trash2,
} from "lucide-react";
import { rpc } from "../../rpc/connection";
import { artifactDrag } from "../../utils/fileDrag";
import { mintArtifactDownloadUrl } from "../../rpc/auth";
import type { ScheduleKind } from "../../rpc/types.generated";
import { useAppStore } from "../../stores/app";

export const JobsArtifactsPanel: React.FC<{ sessionId: string }> = ({ sessionId }) => {
  const queryClient = useQueryClient();
  const pushToast = useAppStore((s) => s.pushToast);

  const [subTab, setSubTab] = useState<"jobs" | "artifacts" | "schedules">("jobs");
  const [selectedJobId, setSelectedJobId] = useState<string | null>(null);
  const [jobLog, setJobLog] = useState<string>("");
  const [previewArtifact, setPreviewArtifact] = useState<{
    id: string;
    name: string;
    mime: string;
    text?: string;
    imgUrl?: string;
  } | null>(null);
  const [scheduleRunsMap, setScheduleRunsMap] = useState<Record<string, unknown[]>>({});

  const [schedKind, setSchedKind] = useState<ScheduleKind>("every");
  const [schedSpec, setSchedSpec] = useState("30m");
  const [schedPrompt, setSchedPrompt] = useState("");
  const [confirmRemoveScheduleId, setConfirmRemoveScheduleId] = useState<string | null>(null);

  const { data: jobsData, refetch: refetchJobs } = useQuery({
    queryKey: ["jobs", sessionId],
    queryFn: () => rpc.call("jobs/list", { session_id: sessionId }),
    refetchInterval: subTab === "jobs" ? 3000 : false,
  });

  const { data: artifactsData, refetch: refetchArtifacts } = useQuery({
    queryKey: ["artifacts", sessionId],
    queryFn: () => rpc.call("artifacts/list", { session_id: sessionId }),
  });

  const { data: schedulesData, refetch: refetchSchedules } = useQuery({
    queryKey: ["schedules", sessionId],
    queryFn: () => rpc.call("schedule/list", { session_id: sessionId }),
  });

  // Tail job logs when a job is selected
  useEffect(() => {
    if (!selectedJobId || subTab !== "jobs") return;
    let cancelled = false;
    const poll = () => {
      void rpc
        .call("jobs/read", { job_id: selectedJobId, tail_bytes: 32768 })
        .then((res) => {
          if (!cancelled) setJobLog(res.text);
        })
        .catch(() => {});
    };
    poll();
    const t = setInterval(poll, 2000);
    return () => {
      cancelled = true;
      clearInterval(t);
    };
  }, [selectedJobId, subTab]);

  const stopJob = async (jobId: string) => {
    try {
      await rpc.call("jobs/stop", { job_id: jobId });
      void refetchJobs();
      pushToast("ok", "已停止后台作业");
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    }
  };

  const downloadArtifact = async (id: string) => {
    try {
      const url = await mintArtifactDownloadUrl(id, sessionId, false);
      const a = document.createElement("a");
      a.href = url;
      a.click();
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    }
  };

  const togglePreviewArtifact = async (art: { id: string; name?: string | null; mime?: string | null }) => {
    if (previewArtifact?.id === art.id) {
      setPreviewArtifact(null);
      return;
    }
    const mime = art.mime || "application/octet-stream";
    try {
      if (mime.startsWith("image/")) {
        const url = await mintArtifactDownloadUrl(art.id, sessionId, true);
        setPreviewArtifact({ id: art.id, name: art.name || art.id, mime, imgUrl: url });
        return;
      }
      const res = await rpc.call("artifacts/read", {
        session_id: sessionId,
        ref: art.id,
        offset: 0,
        limit: 32768,
      });
      const b64 = res.data ?? (res as { bytes_base64?: string }).bytes_base64 ?? "";
      let text = "";
      try {
        const bytes = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
        text = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
      } catch {
        text = "(二进制内容，请使用下载按钮获取)";
      }
      setPreviewArtifact({ id: art.id, name: art.name || art.id, mime, text });
    } catch (err) {
      pushToast("error", `预览产物失败: ${err instanceof Error ? err.message : String(err)}`);
    }
  };

  const loadScheduleRuns = async (id: string) => {
    if (scheduleRunsMap[id]) {
      setScheduleRunsMap((m) => {
        const next = { ...m };
        delete next[id];
        return next;
      });
      return;
    }
    try {
      const res = await rpc.call("schedule/runs", { schedule_id: id, limit: 10 });
      setScheduleRunsMap((m) => ({ ...m, [id]: res.items ?? [] }));
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    }
  };

  const addSchedule = async () => {
    if (!schedSpec.trim() || !schedPrompt.trim()) return;
    try {
      await rpc.call("schedule/add", {
        session_id: sessionId,
        kind: schedKind,
        spec: schedSpec.trim(),
        prompt: schedPrompt.trim(),
      });
      setSchedPrompt("");
      void refetchSchedules();
      pushToast("ok", "已添加定时任务");
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    }
  };

  const removeSchedule = async (row: { id: string; created_by?: string | null; purpose?: string; version?: number }) => {
    if (row.purpose === "quota_park" || row.created_by === "quota-park") {
      pushToast("warn", "限流恢复任务不能作为普通计划移除");
      return;
    }
    try {
      await rpc.call("schedule/remove", row.version === undefined ? { id: row.id } : { id: row.id, version: row.version });
      void refetchSchedules();
      void queryClient.invalidateQueries({ queryKey: ["schedules"] });
      pushToast("ok", "已删除定时任务");
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    }
  };

  const jobs = jobsData?.jobs ?? [];
  const artifacts = artifactsData?.artifacts ?? [];
  const schedules = (schedulesData?.schedules ?? []).filter(
    (row) =>
      (row as { purpose?: string }).purpose !== "quota_park" &&
      row.created_by !== "quota-park",
  );

  return (
    <div className="flex h-full flex-col text-xs">
      <div
        className="flex items-center justify-between gap-2 border-b px-3 py-2"
        style={{ borderColor: "var(--border-subtle)" }}
      >
        <div className="flex min-w-0 flex-1 gap-1 overflow-x-auto">
          {(
            [
              ["jobs", `作业 (${jobs.length})`],
              ["artifacts", `产物 (${artifacts.length})`],
              ["schedules", `定时 (${schedules.length})`],
            ] as const
          ).map(([id, label]) => (
            <button
              key={id}
              type="button"
              onClick={() => setSubTab(id)}
              className="shrink-0 whitespace-nowrap rounded px-2 py-1"
              style={{
                background: subTab === id ? "var(--accent-soft)" : "transparent",
                color: subTab === id ? "var(--accent)" : "var(--text-secondary)",
              }}
            >
              {label}
            </button>
          ))}
        </div>
        <button
          type="button"
          onClick={() => {
            void refetchJobs();
            void refetchArtifacts();
            void refetchSchedules();
          }}
          className="shrink-0 rounded p-1 hover:bg-[var(--bg-hover)]"
        >
          <RefreshCw size={12} />
        </button>
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto p-3">
        {subTab === "jobs" && (
          <div className="space-y-2">
            {jobs.length === 0 ? (
              <div className="p-4 text-center" style={{ color: "var(--text-muted)" }}>
                当前会话没有持久后台作业。
              </div>
            ) : (
              jobs.map((job) => (
                <div
                  key={job.id}
                  className="rounded-md border p-2.5"
                  style={{
                    borderColor:
                      selectedJobId === job.id ? "var(--accent)" : "var(--border-subtle)",
                    background: "var(--bg-canvas)",
                  }}
                >
                  <div className="flex items-center justify-between gap-2">
                    <button
                      type="button"
                      onClick={() =>
                        setSelectedJobId((cur) => (cur === job.id ? null : job.id))
                      }
                      className="flex min-w-0 flex-1 items-center gap-1.5 text-left font-medium"
                    >
                      <Terminal size={12} style={{ color: "var(--accent)" }} />
                      <span className="truncate">{job.name || job.id.slice(0, 8)}</span>
                      <span
                        className="rounded px-1 text-[10px]"
                        style={{
                          background: job.running ? "var(--accent-soft)" : "var(--bg-elevated)",
                          color: job.running ? "var(--accent)" : "var(--text-secondary)",
                        }}
                      >
                        {job.state}
                      </span>
                    </button>
                    {job.running && (
                      <button
                        type="button"
                        onClick={() => void stopJob(job.id)}
                        className="inline-flex items-center gap-1 rounded border px-1.5 py-0.5 text-[11px]"
                        style={{ borderColor: "var(--danger)", color: "var(--danger)" }}
                      >
                        <Square size={10} />
                        停止
                      </button>
                    )}
                  </div>
                  <div className="mono mt-1 truncate text-[11px]" style={{ color: "var(--text-muted)" }}>
                    {job.command}
                  </div>
                  {selectedJobId === job.id && (
                    <pre
                      className="mono mt-2 max-h-60 overflow-auto whitespace-pre-wrap rounded border p-2 text-[11px]"
                      style={{ background: "var(--bg-code)", borderColor: "var(--border-subtle)" }}
                    >
                      {jobLog || "(尚无日志输出)"}
                    </pre>
                  )}
                </div>
              ))
            )}
          </div>
        )}

        {subTab === "artifacts" && (
          <div className="space-y-1.5">
            {artifacts.length === 0 ? (
              <div className="p-4 text-center" style={{ color: "var(--text-muted)" }}>
                当前会话没有归档产物。
              </div>
            ) : (
              artifacts.map((art) => (
                <div
                  key={art.id}
                  className="space-y-2 rounded-md border px-2.5 py-2"
                  style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
                >
                  <div className="flex items-center justify-between gap-2">
                    <div className="min-w-0">
                      <div className="flex items-center gap-1.5 font-medium">
                        <FileBox size={13} style={{ color: "var(--accent)" }} />
                        <span className="truncate" title="拖出产物文件" {...artifactDrag(sessionId, art.id, art.name || art.id, art.mime)}>
                          {art.name || art.id.slice(0, 12)}
                        </span>
                      </div>
                      <div className="mono tabular truncate text-[11px]" style={{ color: "var(--text-muted)" }}>
                        {art.mime || "application/octet-stream"} · {(art.size / 1024).toFixed(1)} KiB
                      </div>
                    </div>
                    <div className="flex shrink-0 items-center gap-1">
                      <button
                        type="button"
                        onClick={() => void togglePreviewArtifact(art)}
                        className="inline-flex items-center gap-1 rounded border px-2 py-1 hover:bg-[var(--bg-hover)]"
                        style={{ borderColor: "var(--border-default)", color: "var(--text-secondary)" }}
                        title="只读预览产物"
                      >
                        <Eye size={12} />
                        <span>{previewArtifact?.id === art.id ? "收起" : "预览"}</span>
                      </button>
                      <button
                        type="button"
                        onClick={() => void downloadArtifact(art.id)}
                        {...artifactDrag(sessionId, art.id, art.name || art.id, art.mime)}
                        className="inline-flex items-center gap-1 rounded border px-2 py-1 hover:bg-[var(--bg-hover)]"
                        style={{ borderColor: "var(--border-default)", color: "var(--accent)" }}
                      >
                        <Download size={12} />
                        <span>下载</span>
                      </button>
                    </div>
                  </div>
                  {previewArtifact?.id === art.id && (
                    previewArtifact.imgUrl ? (
                      <img
                        src={previewArtifact.imgUrl}
                        alt={previewArtifact.name}
                        className="max-h-64 rounded border object-contain"
                        style={{ borderColor: "var(--border-subtle)" }}
                      />
                    ) : (
                      <pre
                        className="mono m-0 max-h-60 overflow-auto whitespace-pre-wrap rounded border p-2 text-[11px]"
                        style={{ background: "var(--bg-code)", borderColor: "var(--border-subtle)" }}
                      >
                        {previewArtifact.text || "(空内容)"}
                      </pre>
                    )
                  )}
                </div>
              ))
            )}
          </div>
        )}

        {subTab === "schedules" && (
          <div className="space-y-3">
            <div
              className="space-y-1.5 rounded-md border p-2.5"
              style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
            >
              <div className="font-semibold">新建定时任务</div>
              <div className="grid grid-cols-2 gap-1.5">
                <select
                  value={schedKind}
                  onChange={(e) => setSchedKind(e.target.value as ScheduleKind)}
                  className="min-w-0 rounded border px-2 py-1 text-xs"
                  style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
                >
                  <option value="every">every (间隔)</option>
                  <option value="at">at (单次)</option>
                  <option value="cron">cron (表达式)</option>
                </select>
                <input
                  value={schedSpec}
                  onChange={(e) => setSchedSpec(e.target.value)}
                  placeholder="30m / 0 9 * * *"
                  className="mono min-w-0 rounded border px-2 py-1 text-xs"
                  style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
                />
              </div>
              <div className="flex gap-1.5">
                <input
                  value={schedPrompt}
                  onChange={(e) => setSchedPrompt(e.target.value)}
                  placeholder="到期发送给会话的指令..."
                  className="min-w-0 flex-1 rounded border px-2 py-1 text-xs"
                  style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
                />
                <button
                  type="button"
                  disabled={!schedPrompt.trim()}
                  onClick={() => void addSchedule()}
                  className="inline-flex shrink-0 items-center gap-1 rounded px-2.5 py-1 font-medium disabled:opacity-40"
                  style={{ background: "var(--accent)", color: "var(--text-inverse)" }}
                >
                  <Plus size={12} />
                  添加
                </button>
              </div>
            </div>

            {schedules.map((sc) => (
              <div
                key={sc.id}
                className="space-y-1.5 rounded-md border p-2.5"
                style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
              >
                <div className="flex items-start justify-between gap-2">
                  <div className="min-w-0">
                    <div className="flex items-center gap-1.5 font-medium">
                      <Clock size={12} style={{ color: "var(--accent)" }} />
                      <span className="mono">
                        {sc.kind} {sc.spec}
                      </span>
                    </div>
                    <div className="mt-0.5 break-words">{sc.prompt}</div>
                    <div className="mono mt-0.5 text-[11px]" style={{ color: "var(--text-muted)" }}>
                      下次触发: {sc.next_at}
                    </div>
                  </div>
                  <div className="flex shrink-0 items-center gap-1">
                    <button
                      type="button"
                      onClick={() => void loadScheduleRuns(sc.id)}
                      className="rounded p-1 hover:bg-[var(--bg-hover)]"
                      title="查看历史运行记录"
                    >
                      <History size={12} />
                    </button>
                    {confirmRemoveScheduleId === sc.id ? (
                      <span className="inline-flex shrink-0 items-center gap-1">
                        <button
                          type="button"
                          onClick={() => {
                            setConfirmRemoveScheduleId(null);
                            void removeSchedule(sc);
                          }}
                          className="rounded px-1.5 py-0.5 text-[10px] font-medium"
                          style={{ background: "var(--danger)", color: "var(--text-inverse)" }}
                        >
                          确认删除
                        </button>
                        <button
                          type="button"
                          onClick={() => setConfirmRemoveScheduleId(null)}
                          className="rounded border px-1.5 py-0.5 text-[10px] hover:bg-[var(--bg-hover)]"
                          style={{ borderColor: "var(--border-subtle)", color: "var(--text-muted)" }}
                        >
                          取消
                        </button>
                      </span>
                    ) : (
                      <button
                        type="button"
                        onClick={() => setConfirmRemoveScheduleId(sc.id)}
                        className="rounded p-1.5 hover:bg-[var(--danger-soft)] sm:p-1"
                        style={{ color: "var(--danger)" }}
                        title="删除定时任务"
                      >
                        <Trash2 size={12} />
                      </button>
                    )}
                  </div>
                </div>
                {scheduleRunsMap[sc.id] && (
                  <pre
                    className="mono m-0 max-h-40 overflow-auto whitespace-pre-wrap rounded border p-2 text-[10px]"
                    style={{ background: "var(--bg-code)", borderColor: "var(--border-subtle)" }}
                  >
                    {scheduleRunsMap[sc.id].length === 0
                      ? "(尚无触发历史)"
                      : JSON.stringify(scheduleRunsMap[sc.id], null, 2)}
                  </pre>
                )}
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );
};
export default JobsArtifactsPanel;
