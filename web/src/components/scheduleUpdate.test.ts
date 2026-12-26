import { expect, test } from "bun:test";
import { scheduleUpdateParams } from "./scheduleUpdate";

const item = { id: "task-a", version: 4, kind: "every", spec: "1h" } as const;

test("prompt-only edits keep the existing cadence and next trigger", () => {
  expect(scheduleUpdateParams(item, "every", " 1h ", " 新指令 ")).toEqual({
    id: "task-a",
    version: 4,
    prompt: "新指令",
  });
});

test("cadence edits send kind and trimmed spec together", () => {
  expect(scheduleUpdateParams(item, "every", " 2h ", " 新指令 ")).toEqual({
    id: "task-a",
    version: 4,
    prompt: "新指令",
    kind: "every",
    spec: "2h",
  });
  expect(scheduleUpdateParams(item, "cron", " 0 9 * * * ", " 新指令 ")).toEqual({
    id: "task-a",
    version: 4,
    prompt: "新指令",
    kind: "cron",
    spec: "0 9 * * *",
  });
});
