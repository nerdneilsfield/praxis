import { expect, test } from "bun:test";
import { decisionRule, enhancerTemplate, finishRewrite, missingVariables, writingRules } from "./enhancer";
import { library, inferFields, recipeCategories, recipeSource } from "./library";

test("the optimizer template takes one multiline input and appends the original rules once", () => {
  expect(inferFields(enhancerTemplate)).toMatchObject([{ key: "原始提示词", type: "textarea" }]);
  const result = finishRewrite("  新提示词  ", true);
  expect(result).toBe(`新提示词\n\n${writingRules}`);
  expect(finishRewrite(result, true)).toBe(result);
  expect(finishRewrite("新提示词", false)).toBe("新提示词");
});

test("design notes can be pasted directly or added once alongside writing rules", () => {
  expect(library.find((item) => item.template === decisionRule)?.fields).toEqual([]);
  const text = finishRewrite("保留 {{主题}}", false, true);
  expect(text).toBe(`保留 {{主题}}\n\n${decisionRule}`);
  expect(finishRewrite(text, true, true)).toBe(text + "\n\n" + writingRules);
  expect(finishRewrite("", true, true)).toBe("");
  expect(enhancerTemplate).not.toContain(writingRules);
});

test("missing template variables are checked literally and reported once", () => {
  expect(missingVariables("{{项目}} {{读者}} {{项目}}", "{{读者}} {{ 项目 }}")).toEqual(["{{项目}}"]);
});

test("the prompt library exposes practitioner sources and separate guide follow-ups", () => {
  const authors = library.filter((r) => r.collection === "从业者提示词");
  const guide = library.filter((r) => r.collection === "提问与追问");
  expect(new Set(library.map((r) => r.id)).size).toBe(library.length);
  expect(authors).toHaveLength(75);
  expect(authors.every((r) => r.author && r.category)).toBe(true);
  expect(new Set(authors.map((r) => r.author)).size).toBe(20);
  expect(new Set(authors.map((r) => r.category)).size).toBe(10);
  expect(new Set(guide.map((r) => r.category)).size).toBe(6);
  expect(authors.every((r) => r.original && r.sourceUrl?.startsWith("https://"))).toBe(true);
  expect(authors.find((r) => r.name === "找出隐含状态机")?.fields[0].key).toBe("功能范围");
  expect(guide).toHaveLength(28);
  expect(guide.every((r) => r.followUp && !r.template.includes(r.followUp))).toBe(true);
});


test("one use case finds original, practitioner and guide templates", () => {
  expect(library.every((recipe) => recipe.category)).toBe(true);
  const common = library.filter((r) => recipeSource(r) === "常用模板");
  expect(common).toHaveLength(45);
  expect(common.find((r) => r.id === "builtin-code-audit")?.category).toBe("代码审查");
  const performance = library.filter((r) => recipeCategories(r).includes("性能优化"));
  expect(new Set(performance.map(recipeSource))).toEqual(new Set(["常用模板", "从业者提示词", "提问与追问"]));
  expect(performance.find((r) => r.name === "性能剖析")?.category).toBe("工程开发");
});
