const phases: Record<string, string> = {
  waiting: "等待模型响应", thinking: "思考中", responding: "正在回复",
  tool_call: "正在生成工具参数", executing: "执行工具中", decision: "等待批复",
  retrying: "正在重试", finished: "已完成",
};

export function activityText(phase: string): string {
  return Object.hasOwn(phases, phase) ? phases[phase] : phase;
}
