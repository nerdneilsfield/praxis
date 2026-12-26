import { expect, test } from "bun:test";
import { DETAIL_PRESETS } from "../../stores/app";
import { buildTimelineItems } from "./Timeline";

function event(seq: number, kind: string, payload: unknown) {
  return { seq, cursor: seq, turn_id: "turn", kind, payload };
}

const finished = event(8, "turn_finished", { acp: true, text: "AB" });
const tool = { execution_id: "shell" };
const start = event(2, "execution_started", tool);
const end = event(7, "execution_finished", { ...tool, output: "final" });

test("ACP timeline page without model_output retains the answer", () => {
  expect(buildTimelineItems([start, end, finished], DETAIL_PRESETS.compact)).toMatchObject([
    { kind: "exec" }, { kind: "assistant", text: "AB" },
  ]);
});

test("ACP progress replaces snapshots and replay keeps the plan between segments", () => {
  const segment = (seq: number, text: string) =>
    event(seq, "model_output", [{ type: "message", content: [{ text }] }]);
  const events = [segment(1, "A"), start,
    event(3, "execution_progress", { ...tool, output: "first" }),
    event(4, "execution_progress", { ...tool, output: "latest" }),
    event(5, "todo_updated", { items: [{ text: "check", status: "pending" }] }),
    segment(6, "B"),
  ];
  expect(buildTimelineItems(events, DETAIL_PRESETS.compact)[1]).toMatchObject({ running: true, output: "latest" });
  expect(buildTimelineItems([...events, end, finished], DETAIL_PRESETS.compact)).toMatchObject([
    { kind: "assistant", text: "A" }, { kind: "exec", running: false, output: "final" },
    { kind: "notice", text: expect.stringContaining("check") }, { kind: "assistant", text: "B" },
  ]);
});
