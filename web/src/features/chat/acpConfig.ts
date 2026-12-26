import { rpc } from "../../rpc/connection";

export interface AcpConfigChoice {
  value: string;
  name: string;
  description?: string | null;
}

export interface AcpConfigOption {
  id: string;
  name?: string;
  category?: string | null;
  current_value: string;
  options: AcpConfigChoice[];
}

export interface ParsedAcpConfigOptions {
  all: AcpConfigOption[];
  modelOpt: AcpConfigOption | null;
  effortOpt: AcpConfigOption | null;
  modeOpt: AcpConfigOption | null;
  extraOpts: AcpConfigOption[];
}

function parseChoice(raw: unknown): AcpConfigChoice | null {
  if (!raw || typeof raw !== "object") return null;
  const obj = raw as Record<string, unknown>;
  if (typeof obj.value !== "string") return null;
  const name = typeof obj.name === "string" && obj.name ? obj.name : obj.value;
  const description = typeof obj.description === "string" ? obj.description : null;
  return { value: obj.value, name, description };
}

function parseOption(raw: unknown): AcpConfigOption | null {
  if (!raw || typeof raw !== "object") return null;
  const obj = raw as Record<string, unknown>;
  if (typeof obj.id !== "string" || !obj.id) return null;
  const currentValue = typeof obj.current_value === "string" ? obj.current_value : "";
  const name = typeof obj.name === "string" && obj.name ? obj.name : undefined;
  const category = typeof obj.category === "string" ? obj.category : null;
  const rawOptions = Array.isArray(obj.options) ? obj.options : [];
  const options: AcpConfigChoice[] = [];
  for (const item of rawOptions) {
    const choice = parseChoice(item);
    if (choice) options.push(choice);
  }
  return {
    id: obj.id,
    name,
    category,
    current_value: currentValue,
    options,
  };
}

export function parseAcpConfigOptions(
  show: Record<string, unknown> | null | undefined,
): ParsedAcpConfigOptions {
  const rawList = show?.acp_config_options;
  if (!Array.isArray(rawList)) {
    return {
      all: [],
      modelOpt: null,
      effortOpt: null,
      modeOpt: null,
      extraOpts: [],
    };
  }

  const all: AcpConfigOption[] = [];
  for (const entry of rawList) {
    const parsed = parseOption(entry);
    if (parsed) all.push(parsed);
  }

  let modelOpt: AcpConfigOption | null = null;
  let effortOpt: AcpConfigOption | null = null;
  let modeOpt: AcpConfigOption | null = null;
  const extraOpts: AcpConfigOption[] = [];

  for (const opt of all) {
    if (!modelOpt && (opt.category === "model" || opt.id === "model")) {
      modelOpt = opt;
    } else if (!effortOpt && (opt.category === "thought_level" || opt.id === "effort")) {
      effortOpt = opt;
    } else if (!modeOpt && (opt.category === "mode" || opt.id === "mode")) {
      modeOpt = opt;
    } else {
      extraOpts.push(opt);
    }
  }

  return { all, modelOpt, effortOpt, modeOpt, extraOpts };
}

export function findAcpChoiceName(opt: AcpConfigOption, value?: string): string {
  const target = value ?? opt.current_value;
  const found = opt.options.find((o) => o.value === target);
  return found?.name || target;
}

export function applyAcpConfigOption(
  sessionId: string,
  configId: string,
  value: string,
) {
  return rpc.call("control/apply", {
    session_id: sessionId,
    control: { set_acp_config: { config_id: configId, value } } as never,
  });
}
