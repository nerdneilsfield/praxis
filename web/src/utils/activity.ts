import type { TurnProgress } from "../rpc/types.generated";

const phases: Record<string, string> = {
  connecting: "正在连接", reconnecting: "正在重连", disconnected: "连接已断开",
  waiting: "等待模型响应", thinking: "思考中", responding: "正在回复",
  tool_call: "正在准备工具", executing: "执行工具中", decision: "等待批准",
  retrying: "正在重试", finished: "已完成",
};

export function activityText(phase: string): string {
  return Object.hasOwn(phases, phase) ? phases[phase] : phase;
}

export function changePhase(progress: TurnProgress, phase: string, at = Date.now()): TurnProgress {
  if (progress.phase === phase) return progress;
  return { ...progress, phase, phase_started_at: at, retry: undefined };
}

export function elapsed(ms: number): string {
  const seconds = Math.max(0, ms) / 1000;
  return seconds < 60 ? `${seconds.toFixed(1)} 秒` : `${Math.floor(seconds / 60)} 分 ${Math.floor(seconds % 60)} 秒`;
}
