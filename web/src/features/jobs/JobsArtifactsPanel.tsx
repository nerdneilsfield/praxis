import React, { useEffect, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Clock,
  Download,
  FileBox,
  Plus,
  RefreshCw,
  Square,
  Terminal,
  Trash2,
} from "lucide-react";
import { rpc } from "../../rpc/client";
import { mintArtifactDownloadUrl } from "../../rpc/auth";
import type { ScheduleKind } from "../../rpc/types.generated";
import { useAppStore } from "../../stores/app";

export const JobsArtifactsPanel: React.FC<{ sessionId: string }> = ({ sessionId }) => {
  const queryClient = useQueryClient();
  const pushToast = useAppStore((s) => s.pushToast);

  const [subTab, setSubTab] = useState<"jobs" | "artifacts" | "schedules">("jobs");
  const [selectedJobId, setSelectedJobId] = useState<string | null>(null);
  const [jobLog, setJobLog] = useState<string>("");

  const [schedKind, setSchedKind] = useState<ScheduleKind>("every");
  const [schedSpec, setSchedSpec] = useState("30m");
  const [schedPrompt, setSchedPrompt] = useState("");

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

  const removeSchedule = async (id: string) => {
    try {
      await rpc.call("schedule/remove", { id });
      void refetchSchedules();
      void queryClient.invalidateQueries({ queryKey: ["schedules"] });
      pushToast("ok", "已删除定时任务");
    } catch (err) {
      pushToast("error", err instanceof Error ? err.message : String(err));
    }
  };

  const jobs = jobsData?.jobs ?? [];
  const artifacts = artifactsData?.artifacts ?? [];
  const schedules = schedulesData?.schedules ?? [];

  return (
    <div className="flex h-full flex-col text-xs">
      <div
        className="flex items-center justify-between border-b px-3 py-2"
        style={{ borderColor: "var(--border-subtle)" }}
      >
        <div className="flex gap-1">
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
              className="rounded px-2 py-1"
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
          className="rounded p-1 hover:bg-[var(--bg-hover)]"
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
                  className="flex items-center justify-between gap-2 rounded-md border px-2.5 py-2"
                  style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
                >
                  <div className="min-w-0">
                    <div className="flex items-center gap-1.5 font-medium">
                      <FileBox size={13} style={{ color: "var(--accent)" }} />
                      <span className="truncate">{art.name || art.id.slice(0, 12)}</span>
                    </div>
                    <div className="mono tabular text-[11px]" style={{ color: "var(--text-muted)" }}>
                      {art.mime || "application/octet-stream"} · {(art.size / 1024).toFixed(1)} KiB
                    </div>
                  </div>
                  <button
                    type="button"
                    onClick={() => void downloadArtifact(art.id)}
                    className="inline-flex shrink-0 items-center gap-1 rounded border px-2 py-1 hover:bg-[var(--bg-hover)]"
                    style={{ borderColor: "var(--border-default)", color: "var(--accent)" }}
                  >
                    <Download size={12} />
                    <span>下载</span>
                  </button>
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
                  className="rounded border px-2 py-1 text-xs"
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
                  className="mono rounded border px-2 py-1 text-xs"
                  style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
                />
              </div>
              <div className="flex gap-1.5">
                <input
                  value={schedPrompt}
                  onChange={(e) => setSchedPrompt(e.target.value)}
                  placeholder="到期发送给会话的指令..."
                  className="flex-1 rounded border px-2 py-1 text-xs"
                  style={{ background: "var(--bg-input)", borderColor: "var(--border-default)" }}
                />
                <button
                  type="button"
                  disabled={!schedPrompt.trim()}
                  onClick={() => void addSchedule()}
                  className="inline-flex items-center gap-1 rounded px-2.5 py-1 font-medium disabled:opacity-40"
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
                className="flex items-start justify-between gap-2 rounded-md border p-2.5"
                style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
              >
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
                <button
                  type="button"
                  onClick={() => void removeSchedule(sc.id)}
                  className="rounded p-1 hover:bg-[var(--danger-soft)]"
                  style={{ color: "var(--danger)" }}
                >
                  <Trash2 size={12} />
                </button>
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );
};
