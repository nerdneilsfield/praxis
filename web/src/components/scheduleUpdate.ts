import type { ScheduleInfo, ScheduleKind } from "../rpc/types.generated";

export function scheduleUpdateParams(
  item: Pick<ScheduleInfo, "id" | "version" | "kind" | "spec">,
  kind: ScheduleKind,
  spec: string,
  prompt: string,
) {
  const trimmedSpec = spec.trim();
  const trimmedPrompt = prompt.trim();
  const cadenceChanged = kind !== item.kind || trimmedSpec !== item.spec.trim();
  return {
    id: item.id,
    version: item.version,
    prompt: trimmedPrompt,
    ...(cadenceChanged ? { kind, spec: trimmedSpec } : {}),
  };
}
