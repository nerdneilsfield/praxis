import { execFileSync } from "node:child_process";
import { writeFileSync, existsSync } from "node:fs";
import path from "node:path";
import { compile } from "json-schema-to-typescript";

const webDir = path.resolve(import.meta.dirname, "..");
const repoRoot = path.resolve(webDir, "..");

const candidateBins = [
  process.env.PRAXIS_BIN,
  path.join(repoRoot, "target", "debug", "praxis"),
  path.join(repoRoot, "target", "release", "praxis"),
  "praxis",
].filter((p): p is string => Boolean(p));

const bin = candidateBins.find((p) => p === "praxis" || existsSync(p)) ?? "praxis";
const raw = execFileSync(bin, ["daemon", "schema"], {
  encoding: "utf8",
  maxBuffer: 32 * 1024 * 1024,
});
const jsonStart = raw.indexOf("{");
const schema = JSON.parse(raw.slice(jsonStart)) as {
  protocol: number;
  methods: Record<string, { params: { $ref?: string } | null; result: { $ref?: string } | null }>;
  subscriptions: Record<
    string,
    {
      unsubscribe: string;
      notification_method: string;
      params: { $ref?: string } | null;
      notification: { $ref?: string } | null;
    }
  >;
  $defs: Record<string, unknown>;
};

function refName(node: { $ref?: string } | null | undefined, isResult = false): string {
  if (node === null || node === undefined) {
    return isResult ? "unknown" : "Record<string, never> | undefined";
  }
  const prefix = "#/$defs/";
  if (node.$ref && node.$ref.startsWith(prefix)) return node.$ref.slice(prefix.length);
  return "unknown";
}

// Wrap $defs into one root object so json-schema-to-typescript emits every definition cleanly.
const syntheticSchema = {
  $schema: "http://json-schema.org/draft-07/schema#",
  title: "__PraxisSchemaDefs",
  type: "object",
  properties: Object.fromEntries(
    Object.keys(schema.$defs).map((k) => [k, { $ref: `#/$defs/${k}` }]),
  ),
  additionalProperties: false,
  $defs: schema.$defs,
};

let ts = await compile(syntheticSchema as never, "__PraxisSchemaDefs", {
  bannerComment:
    "/* eslint-disable */\n// AUTO-GENERATED from `praxis daemon schema`. Run `bun run gen:types` to refresh.",
  additionalProperties: false,
  enableConstEnums: false,
  strictIndexSignatures: false,
  unreachableDefinitions: true,
});

// Remove the synthetic wrapper interface.
ts = ts.replace(/export interface __PraxisSchemaDefs \{[\s\S]*?\n\}\n/, "");

const methodEntries = Object.entries(schema.methods)
  .map(([name, def]) => {
    const p = refName(def.params, false);
    const r = refName(def.result, true);
    return `  ${JSON.stringify(name)}: { params: ${p}; result: ${r} };`;
  })
  .join("\n");

const subEntries = Object.entries(schema.subscriptions)
  .map(([name, def]) => {
    const p = refName(def.params);
    const n = refName(def.notification);
    return `  ${JSON.stringify(name)}: { unsubscribe: ${JSON.stringify(def.unsubscribe)}; notificationMethod: ${JSON.stringify(def.notification_method)}; params: ${p}; notification: ${n} };`;
  })
  .join("\n");

const subMetaEntries = Object.entries(schema.subscriptions)
  .map(
    ([name, def]) =>
      `  ${JSON.stringify(name)}: { unsubscribe: ${JSON.stringify(def.unsubscribe)}, notificationMethod: ${JSON.stringify(def.notification_method)} },`,
  )
  .join("\n");

const extra = `
export const PRAXIS_PROTOCOL_VERSION = ${schema.protocol} as const;

export interface RpcMethodMap {
${methodEntries}
}

export interface RpcSubscriptionMap {
${subEntries}
}

export const RPC_SUBSCRIPTIONS = {
${subMetaEntries}
} as const;

export type RpcMethodName = keyof RpcMethodMap;
export type RpcSubscriptionName = keyof RpcSubscriptionMap;
`;

const outPath = path.join(webDir, "src", "rpc", "types.generated.ts");
writeFileSync(outPath, `${ts.trimEnd()}\n${extra}`, "utf8");
console.log(
  `Generated ${outPath} (${Object.keys(schema.methods).length} methods, ${Object.keys(schema.subscriptions).length} subscriptions, ${Object.keys(schema.$defs).length} defs)`,
);
