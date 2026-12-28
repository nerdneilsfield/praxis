import { parser } from "@lezer/javascript";
import type { SyntaxNode } from "@lezer/common";
import { z } from "zod";

const label = z.string().trim().min(1).max(512);
const heading = { title: label, description: z.string().max(2048).optional() };
const options = z.array(label).min(2).max(32);
const cell = z.union([z.string(), z.number(), z.boolean(), z.null()]);
const slider = z.strictObject({
  id: z.string().regex(/^[a-zA-Z][a-zA-Z0-9_]*$/),
  label,
  min: z.number(),
  max: z.number(),
  step: z.number().positive().optional(),
  value: z.number(),
});
const schema = z.discriminatedUnion("type", [
  z.strictObject({
    ...heading,
    type: z.literal("quiz"),
    options,
    answer: z.number().int().nonnegative(),
    explanation: label.optional(),
  }),
  z.strictObject({ ...heading, type: z.literal("choice"), options, multiple: z.boolean().optional() }),
  z.strictObject({ ...heading, type: z.literal("checklist"), items: z.array(label).min(1).max(100) }),
  z.strictObject({
    ...heading,
    type: z.literal("calculator"),
    inputs: z.array(slider).min(1).max(8),
    formula: z.string().min(1).max(300),
    unit: label.optional(),
  }),
  z.strictObject({
    ...heading,
    type: z.literal("table"),
    columns: z.array(label).min(1).max(12),
    rows: z.array(z.array(cell)).max(500),
  }),
  z.strictObject({
    ...heading,
    type: z.literal("chart"),
    columns: z.array(label).min(2).max(12),
    rows: z
      .array(z.tuple([z.union([z.string(), z.number()])]).rest(z.number()))
      .min(1)
      .max(500),
    mark: z.enum(["line", "bar"]).default("bar"),
  }),
]);
export type ReplySpec = z.infer<typeof schema>;
export type DataCard = Extract<ReplySpec, { type: "chart" | "table" }>;
export type Row = z.infer<typeof cell>[];

// Parse grammar only. No identifiers outside the sliders and no JavaScript execution.
export function calculate(formula: string, vars: Map<string, number>): number {
  const tree = parser.parse(formula);
  const fail = (): never => {
    throw Error("Invalid formula");
  };
  function visit(n: SyntaxNode): number {
    const literal = formula.slice(n.from, n.to);
    const a = n.firstChild,
      op = a?.nextSibling,
      b = op?.nextSibling;
    switch (n.name) {
      case "Script":
      case "ExpressionStatement":
        if (a && !op) return visit(a);
        break;
      case "ParenthesizedExpression":
        if (a?.name === "(" && op && b?.name === ")" && !b.nextSibling) return visit(op);
        break;
      case "VariableName":
        return vars.get(literal) ?? fail();
      case "Number":
        if (Number.isFinite(Number(literal))) return Number(literal);
        break;
      case "UnaryExpression":
        if (a && op && !b) {
          const sign = formula.slice(a.from, a.to);
          if (sign === "-" || sign === "+") return sign === "-" ? -visit(op) : visit(op);
        }
        break;
      case "BinaryExpression":
        if (a && op && b && !b.nextSibling) {
          const left = visit(a),
            right = visit(b);
          switch (formula.slice(op.from, op.to)) {
            case "+":
              return left + right;
            case "-":
              return left - right;
            case "*":
              return left * right;
            case "/":
              return left / right;
            case "%":
              return left % right;
            case "**":
              return left ** right;
          }
        }
    }
    return fail();
  }
  return visit(tree.topNode);
}
export function parseReply(code: string): ReplySpec | null {
  try {
    const card = schema.parse(JSON.parse(code));
    if (card.type === "quiz" && card.answer >= card.options.length) return null;
    if (
      (card.type === "table" || card.type === "chart") &&
      card.rows.some((r) => r.length !== card.columns.length)
    )
      return null;
    if (card.type === "calculator") {
      const vars = new Map<string, number>();
      for (const s of card.inputs) {
        if (
          vars.has(s.id) ||
          s.min >= s.max ||
          !Number.isFinite(s.max - s.min) ||
          s.value < s.min ||
          s.value > s.max
        )
          return null;
        vars.set(s.id, s.value);
      }
      calculate(card.formula, vars);
    }
    return card;
  } catch {
    return null;
  }
}
