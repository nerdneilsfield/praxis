import { expect, test } from "bun:test";
import { enhancerTemplate, finishRewrite, missingVariables, writingRules } from "./enhancer";
import { inferFields } from "./library";

test("the optimizer template takes one multiline input and appends the original rules once", () => {
  expect(inferFields(enhancerTemplate)).toMatchObject([{ key: "原始提示词", type: "textarea" }]);
  const result = finishRewrite("  新提示词  ", true);
  expect(result).toBe(`新提示词\n\n${writingRules}`);
  expect(finishRewrite(result, true)).toBe(result);
  expect(finishRewrite("新提示词", false)).toBe("新提示词");
});

test("missing template variables are checked literally and reported once", () => {
  expect(missingVariables("{{项目}} {{读者}} {{项目}}", "{{读者}} {{ 项目 }}")).toEqual(["{{项目}}"]);
});
