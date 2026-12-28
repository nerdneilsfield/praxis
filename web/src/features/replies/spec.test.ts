import { expect, test } from "bun:test";
import { calculate, parseReply } from "./spec";

test("arithmetic accepts only numeric expressions on known slider variables", () => {
  const inputs = new Map([
    ["qty", 3],
    ["cost", 8],
  ]);
  expect(calculate("-(qty + 1) * cost / 2 + 2 ** 3", inputs)).toBe(-8);
  for (const text of [
    "qty++",
    "qty + unknown",
    "qty()",
    "cost.constructor",
    "1;2",
    "qty +",
    "(cost, qty)",
    "qty = 10",
    "this",
    "[qty]",
    "1+2)",
  ])
    expect(() => calculate(text, inputs)).toThrow();
});
test("examples in the agent skill and invalid generated content", async () => {
  const skill = await Bun.file(
    new URL("../../../../src/skills/builtin/praxis-charts/SKILL.md", import.meta.url),
  ).text();
  const cards = Array.from(skill.matchAll(/```praxis\n(.+?)\n```/gs), (m) => parseReply(m[1])?.type);
  expect(cards).toEqual(["chart", "calculator", "choice", "quiz", "checklist"]);
  for (const spec of [
    { type: "chart", columns: ["label", "time"], rows: [["a", "bad"]] },
    { type: "table", columns: ["a"], rows: [[1, 2]] },
    { type: "choice", options: ["a", "b"], action: "send" },
    { type: "quiz", options: ["a", "b"], answer: 2 },
    { type: "calculator", inputs: [{ id: "x", label: "x", min: 0, max: 3, value: 1 }], formula: "fetch(x)" },
  ])
    expect(parseReply(JSON.stringify({ title: "test", ...spec }))).toBeNull();
  expect(parseReply('{"type":')).toBeNull();
});
