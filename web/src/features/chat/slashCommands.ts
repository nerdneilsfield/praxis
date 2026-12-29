import { historyOf, topicOf } from "./discussion";
import { rpc, setWorkspaceTrust } from "../../rpc/connection";
import { newClientMsgId } from "../../rpc/client";
import type { ControlOp, ImageInput } from "../../rpc/types.generated";
import { activeChatTab, JAPANESE_PALETTES, useAppStore, type JapanesePaletteId } from "../../stores/app";
import { copyText } from "@/utils/clipboard";
import { parseWorkspaceLinkTarget } from "../../utils/workspacePath";

export interface SlashCommandDef {
  name: string;
  usage: string;
  desc: string;
  needsArg?: boolean;
  group?: "nav" | "session" | "model" | "context" | "tools" | "system";
}

export const SLASH_COMMANDS: SlashCommandDef[] = [
  { name: "/new", usage: "/new [工作区]", desc: "创建新原生会话", group: "session" },
  { name: "/close", usage: "/close", desc: "关闭当前会话标签页", group: "session" },
  { name: "/sessions", usage: "/sessions", desc: "展开左侧会话列表", group: "nav" },
  { name: "/help", usage: "/help", desc: "打开快捷键与命令帮助", group: "nav" },
  { name: "/palette", usage: "/palette", desc: "打开命令面板 (Cmd+K)", group: "nav" },
  { name: "/board", usage: "/board", desc: "打开多会话对比看板 (Ctrl+G)", group: "nav" },
  { name: "/forum", usage: "/forum", desc: "打开全局 Agent 论坛", group: "nav" },
  { name: "/terminal", usage: "/terminal [工作区]", desc: "新建独立终端标签页", group: "nav" },
  { name: "/search", usage: "/search <关键词>", desc: "全文搜索会话历史 (FTS5)", group: "nav" },
  { name: "/find", usage: "/find <关键词>", desc: "在当前会话历史中搜索", group: "nav" },
  { name: "/jump", usage: "/jump <seq>", desc: "跳转到指定事件序号", needsArg: true, group: "nav" },
  { name: "/outline", usage: "/outline", desc: "查看本会话回复大纲与分叉", group: "nav" },
  { name: "/rewind", usage: "/rewind", desc: "回溯到某回合前重新编辑提问", group: "session" },
  { name: "/copy", usage: "/copy", desc: "复制最新一条助手回复 (Markdown)", group: "session" },
  { name: "/recap", usage: "/recap [deep]", desc: "生成当前会话阶段性回顾摘要", group: "context" },
  { name: "/context", usage: "/context", desc: "查看当前上下文预算与占用明细", group: "context" },
  { name: "/usage", usage: "/usage", desc: "查看当前会话 Token 与费用统计", group: "context" },
  { name: "/watches", usage: "/watches", desc: "查看或管理会话持久回调 (watches)", group: "session" },
  { name: "/todo", usage: "/todo", desc: "打开右侧待办清单", group: "session" },
  { name: "/worktree", usage: "/worktree", desc: "查看或管理会话 Git Worktree", group: "session" },
  { name: "/trust", usage: "/trust [on|off|all on|all off]", desc: "查看或切换项目、主机默认信任", group: "system" },
  { name: "/status", usage: "/status", desc: "查看 Daemon、Bridge 与运行概览", group: "system" },
  { name: "/doctor", usage: "/doctor", desc: "运行环境与配置诊断", group: "system" },
  { name: "/config", usage: "/config", desc: "查看生效配置 (config/show)", group: "system" },
  { name: "/skills", usage: "/skills", desc: "查看当前可用 Skills 列表", group: "system" },
  { name: "/mcp", usage: "/mcp", desc: "查看 MCP 服务器与工具状态", group: "system" },
  { name: "/auth", usage: "/auth", desc: "管理 Provider 账户、配额与容灾模型", group: "system" },
  { name: "/settings", usage: "/settings", desc: "打开 Provider 与账户设置", group: "system" },
  { name: "/models", usage: "/models", desc: "查看或切换可用模型", group: "model" },
  { name: "/model", usage: "/model <模型名>", desc: "切换当前会话模型", needsArg: true, group: "model" },
  { name: "/effort", usage: "/effort <low|medium|high|max>", desc: "切换推理强度", needsArg: true, group: "model" },
  { name: "/plan", usage: "/plan", desc: "在 Build / Plan 模式间切换", group: "model" },
  {
    name: "/permissions",
    usage: "/permissions [read-only|low|auto|full-access] [--network] [--gpu]",
    desc: "查看或切换权限预设与网络/GPU授权",
    group: "model",
  },
  {
    name: "/goal",
    usage: '/goal [--check "<cmd>"] <目标 | clear>',
    desc: "设置或清除当前会话目标及验证命令",
    needsArg: true,
    group: "session",
  },
  {
    name: "/overnight",
    usage: "/overnight [time=8h] [turns=160] [cost=美元] [目标] | off",
    desc: "夜间持续迭代，完成一批 Todo 后继续推进总目标",
    group: "session",
  },
  {
    name: "/auto",
    usage: "/auto [turns=20] [time=10m] [cost=2] [unlimited] [off]",
    desc: "开启或关闭自主运行模式",
    group: "session",
  },
  { name: "/compact", usage: "/compact [保留说明]", desc: "压缩当前会话上下文", group: "context" },
  { name: "/refine", usage: "/refine [global]", desc: "提炼本次经验到记忆", group: "context" },
  { name: "/distill", usage: "/distill [global] <目标>", desc: "围绕目标提炼项目或全局技能", needsArg: true, group: "context" },
  { name: "/fold", usage: "/fold [seq]", desc: "折叠指定或最近一段上下文", group: "context" },
  { name: "/unfold", usage: "/unfold", desc: "展开已折叠的上下文", group: "context" },
  { name: "/pin", usage: "/pin <seq>", desc: "置顶某条用户消息不被折叠", needsArg: true, group: "context" },
  { name: "/unpin", usage: "/unpin <seq>", desc: "取消置顶消息", needsArg: true, group: "context" },
  { name: "/reload", usage: "/reload", desc: "重新加载项目配置、技能与 MCP", group: "system" },
  { name: "/steer", usage: "/steer [#seq] <补充内容>", desc: "向运行中的回合插入补充指令", needsArg: true, group: "session" },
  { name: "/redirect", usage: "/redirect [#seq] <新方向>", desc: "打断当前回合并转向新目标", needsArg: true, group: "session" },
  { name: "/cancel", usage: "/cancel", desc: "取消当前运行中的回合", group: "session" },
  { name: "/btw", usage: "/btw [grill|optimize|new|clear|fork|问题]", desc: "打开旁路多轮对话抽屉（不入主历史）", group: "session" },
  { name: "/fork", usage: "/fork [首条消息]", desc: "从当前会话派生新会话", group: "session" },
  { name: "/revert", usage: "/revert", desc: "撤销最近一次文件改动（需确认）", group: "session" },
  { name: "/name", usage: "/name <绰号>", desc: "设置当前会话绰号", needsArg: true, group: "session" },
  { name: "/archive", usage: "/archive", desc: "归档当前会话", group: "session" },
  { name: "/unarchive", usage: "/unarchive", desc: "取消归档当前会话", group: "session" },
  { name: "/agent", usage: "/agent [profile]", desc: "创建或选择外部 ACP Agent 会话", group: "session" },
  { name: "/open", usage: "/open <相对路径[:行号]>", desc: "在右侧文件工作台打开文件", needsArg: true, group: "tools" },
  { name: "/preview", usage: "/preview <相对路径>", desc: "在文件工作台以预览模式打开", needsArg: true, group: "tools" },
  { name: "/edit", usage: "/edit <相对路径[:行号]>", desc: "在文件工作台以源码编辑模式打开", needsArg: true, group: "tools" },
  { name: "/files", usage: "/files", desc: "打开右侧工作区文件工作台", group: "tools" },
  { name: "/diff", usage: "/diff [head|staged|unstaged]", desc: "打开右侧 Git / Turn Diff 面板", group: "tools" },
  { name: "/jobs", usage: "/jobs", desc: "查看后台持久作业与实时日志", group: "tools" },
  { name: "/artifacts", usage: "/artifacts", desc: "查看与预览会话归档产物", group: "tools" },
  { name: "/memory", usage: "/memory", desc: "打开右侧项目记忆与沉淀抽屉", group: "context" },
  { name: "/digest", usage: "/digest", desc: "打开记忆面板并触发会话摘要提炼", group: "context" },
  { name: "/ports", usage: "/ports", desc: "打开右侧本地端口转发与预览面板", group: "tools" },
  { name: "/trace", usage: "/trace", desc: "打开右侧调用链与执行追踪面板", group: "tools" },
  { name: "/prompts", usage: "/prompts", desc: "打开常用 Prompt 模板与微应用库", group: "tools" },
  { name: "/advisor", usage: "/advisor [主题]", desc: "请独立顾问提供 Second Opinion", group: "tools" },
  { name: "/committee", usage: "/committee [主题]", desc: "双专家会诊（根因分析与方案评审）", group: "tools" },
  { name: "/handoff-open", usage: "/handoff-open", desc: "打开交接弹窗并直开新会话", group: "tools" },
  { name: "/distill-wizard", usage: "/distill-wizard [目标]", desc: "打开创作沉淀向导（热创建 Skill / Prompt App）", group: "context" },
  { name: "/scripts", usage: "/scripts", desc: "打开右侧项目脚本与角色包面板", group: "tools" },
  { name: "/split", usage: "/split [session|terminal|files|port|off]", desc: "开启或切换双栏分屏工作台", group: "nav" },
  { name: "/wide", usage: "/wide", desc: "切换对话区宽屏 / 标准宽度", group: "nav" },
  { name: "/schedule", usage: "/schedule [every 30m 指令]", desc: "管理或添加会话定时任务", group: "tools" },
  { name: "/automations", usage: "/automations", desc: "打开定时与周期自动化中心", group: "tools" },
  { name: "/sources", usage: "/sources", desc: "查看本会话网络检索与引用来源", group: "tools" },
  {
    name: "/handoff",
    usage: "/handoff [--file a,b] [--through-seq N] [show ID] [说明]",
    desc: "生成或读取跨 Agent 交接摘要与纯 CLI 指针",
    group: "tools",
  },
  {
    name: "/theme",
    usage: "/theme <kinari|seiji|rikyu|sumi|kachi|kintsugi|yuki|sakura|kohaku|ruri|fuji|matsu>",
    desc: "切换日本传统色主题",
    needsArg: true,
    group: "system",
  },
  { name: "!sh", usage: "!sh <命令>", desc: "直接在会话持久 Bash 解释器中执行", needsArg: true, group: "tools" },
  { name: "!py", usage: "!py <代码>", desc: "直接在会话持久 Python 解释器中执行", needsArg: true, group: "tools" },
];

// The dispatcher also accepts these aliases without advertising them in the menu.
const hostAliases = new Set(["/resume", "/login", "/logout", "/interrupt"]);
const hostNames = new Set([...SLASH_COMMANDS.map((c) => c.name), ...hostAliases, "/acp"]);

export function slashMatchesForToken(commands: SlashCommandDef[], token: string) {
  // An unlisted host alias must still win on Enter over a longer ACP completion.
  if (hostAliases.has(token)) return [];
  return commands.filter((c) => c.name.toLowerCase().startsWith(token)).slice(0, 8);
}

export function acpSlashCommands(commands: { name: string; description: string; hint?: string }[]) {
  const direct: SlashCommandDef[] = [];
  const explicit: SlashCommandDef[] = [];
  const seen = new Set<string>();
  for (const command of commands) {
    const name = `/${command.name.replace(/^\//, "")}`;
    if (seen.has(name)) continue;
    seen.add(name);
    const usage = command.hint ? `${name} ${command.hint}` : name;
    const entry = { name, usage, desc: `ACP · ${command.description}` };
    explicit.push({ ...entry, name: `/acp ${name}`, usage: `/acp ${usage}` });
    if (!hostNames.has(name.toLowerCase())) direct.push(entry);
  }
  const menu: SlashCommandDef[] = [
    ...SLASH_COMMANDS,
    { name: "/acp", usage: "/acp /命令 [参数]", desc: "直接发送给外部 Agent", needsArg: true },
    ...direct,
  ];
  return { menu, explicit, direct };
}

export function acpCommandPrompt(text: string, commands: ReturnType<typeof acpSlashCommands>) {
  text = text.trimStart();
  const explicit = /^\/acp\s+(\/\S+[\s\S]*)$/i.exec(text);
  if (explicit) return explicit[1];
  const token = text.split(/\s/, 1)[0];
  return commands.direct.some((c) => c.name === token) ? text : null;
}

export interface SlashExecContext {
  sessionId: string;
  workspace: string;
  busy: boolean;
  turnId: string | null;
  isAcp?: boolean;
  currentMode?: string;
  images?: ImageInput[];
  onConsumeImages?: () => void;
  onKeepDraft?: () => void;
  onStartBtw: (question: string) => void;
  onRefreshSession: () => void | Promise<unknown>;
  onOpenPermissions?: () => void;
  onJumpToSeq?: (sessionId: string, seq: number) => void;
}

export function permissionsPresetControl(
  preset: string,
  extra?: { network?: boolean | null; gpu?: boolean | null; writable_roots?: string[] | null },
): ControlOp | null {
  const network = extra?.network ?? null;
  const gpu = extra?.gpu ?? null;
  const writable_roots = extra?.writable_roots ?? null;
  switch (preset.trim().toLowerCase()) {
    case "read-only":
      return {
        set_permissions: {
          sandbox: "read-only",
          approval: "on-request",
          network,
          gpu,
          writable_roots,
        },
      };
    case "低权限模式":
    case "low":
      return {
        set_permissions: {
          sandbox: "workspace-write",
          approval: "on-request",
          network,
          gpu,
          writable_roots,
        },
      };
    case "auto":
      return {
        set_permissions: {
          sandbox: "workspace-write",
          approval: "auto",
          network,
          gpu,
          writable_roots,
        },
      };
    case "full-access":
      return {
        set_permissions: {
          sandbox: "off",
          approval: "on-request",
          network,
          gpu,
          writable_roots,
        },
      };
    default:
      return null;
  }
}

function parseDurationMs(spec: string): number | null {
  const m = /^(\d+)(s|m|h)$/i.exec(spec.trim());
  if (!m) return null;
  const n = Number(m[1]);
  const unit = m[2].toLowerCase();
  if (unit === "s") return n * 1000;
  if (unit === "m") return n * 60_000;
  if (unit === "h") return n * 3_600_000;
  return null;
}

export async function executeSlashOrBang(
  rawInput: string,
  ctx: SlashExecContext,
): Promise<boolean> {
  const store = useAppStore.getState();
  const trimmed = rawInput.trim();
  if (!trimmed) return false;

  // `!sh` / `!py` direct interpreter execution
  if (trimmed.startsWith("!sh ") || trimmed.startsWith("!py ")) {
    const python = trimmed.startsWith("!py ");
    const command = trimmed.slice(4).trim();
    if (!command) return true;
    await rpc.call("turn/start", {
      workspace: ctx.workspace,
      session_id: ctx.sessionId,
      turn: { execute: { python, command } },
      client_msg_id: newClientMsgId(),
    });
    return true;
  }

  if (!trimmed.startsWith("/")) return false;

  const match = trimmed.match(/^(\S+)(?:\s+([\s\S]*))?$/);
  const firstToken = match ? match[1] : trimmed;
  // Absolute paths (e.g. `/Users/foo/bar.rs`, `/mnt/data/a.txt`) are normal messages, not slash commands.
  if (firstToken.slice(1).includes("/")) return false;
  const cmd = firstToken.toLowerCase();
  const arg = (match?.[2] ?? "").trim();

  const applyControl = async (control: ControlOp) => {
    const res = await rpc.call("control/apply", {
      session_id: ctx.sessionId,
      workspace: ctx.workspace,
      control,
    });
    if (res.report) store.pushToast("ok", res.report);
    ctx.onRefreshSession();
  };

  const isAcpSession = async (): Promise<boolean> => {
    if (ctx.isAcp !== undefined) return ctx.isAcp;
    if (!ctx.sessionId) return false;
    const show = await rpc
      .call("session/show", { session_id: ctx.sessionId })
      .catch(() => null);
    return (show as { backend?: string } | null)?.backend === "acp";
  };

  switch (cmd) {
    case "/new": {
      const ws = arg || ctx.workspace || store.selectedWorkspace || store.defaultWorkspace;
      if (!ws) {
        store.pushToast("warn", "没有可用工作区");
        return true;
      }
      const created = await rpc.call("session/create", { workspace: ws });
      store.selectSession(created.session_id, {
        workspace: created.workspace || ws,
      });
      ctx.onRefreshSession();
      store.pushToast("ok", "已创建新会话");
      return true;
    }
    case "/close":
      store.closeChatView(activeChatTab(store) ?? ctx.sessionId);
      return true;
    case "/sessions":
    case "/resume":
      store.setSidebarOpen(true);
      return true;
    case "/help":
      store.setActiveModal("help");
      return true;
    case "/palette":
      store.setActiveModal("palette");
      return true;
    case "/board":
      store.setViewMode("board");
      return true;
    case "/forum":
      store.setViewMode("forum");
      return true;
    case "/terminal": {
      const ws = arg || ctx.workspace || store.selectedWorkspace || store.defaultWorkspace;
      if (!ws) {
        store.pushToast("warn", "没有可用工作区，无法创建终端");
        return true;
      }
      const info = await rpc.call("terminal/create", {
        workspace: ws,
        cols: 120,
        rows: 32,
      });
      const cleanShell = info.shell.replace(/\/+$/, "").split("/").pop() || info.shell || "shell";
      store.openTerminalTab({
        id: info.terminal_id,
        title: info.title || cleanShell,
        workspace: info.workspace,
      });
      return true;
    }
    case "/search":
    case "/find":
      store.setActiveModal("search");
      return true;
    case "/jump": {
      const seq = Number(arg.replace(/^#/, ""));
      if (!seq || Number.isNaN(seq)) {
        store.pushToast("warn", "用法: /jump <seq>");
        return true;
      }
      ctx.onJumpToSeq?.(ctx.sessionId, seq);
      return true;
    }
    case "/outline":
    case "/rewind":
      store.setActiveModal("outline");
      return true;
    case "/copy": {
      const res = await rpc.call("session/reply", { session_id: ctx.sessionId });
      if (res.text) {
        if (await copyText(res.text)) {
          store.pushToast("ok", "已复制最新助手回复");
        } else {
          store.pushToast("warn", "无法写入剪贴板");
        }
      } else {
        store.pushToast("info", "本会话暂无可复制的助手回复");
      }
      return true;
    }
    case "/status":
      store.openStatusTab("daemon");
      return true;
    case "/doctor":
      store.openStatusTab("doctor");
      return true;
    case "/mcp":
      store.openStatusTab("mcp");
      return true;
    case "/skills":
      store.openStatusTab("skills");
      return true;
    case "/config":
      store.openStatusTab("config");
      return true;
    case "/auth":
    case "/login":
    case "/logout":
    case "/settings":
      store.openStatusTab("auth");
      return true;
    case "/files":
      store.openRightTab("files");
      return true;
    case "/diff":
      store.openRightTab("diff");
      return true;
    case "/jobs":
    case "/artifacts":
      store.openRightTab("jobs");
      return true;
    case "/automations":
    case "/schedule": {
      if (cmd === "/schedule" && arg) {
        const parts = arg.split(/\s+/);
        const kind = parts[0];
        if ((kind === "every" || kind === "at" || kind === "cron") && parts.length >= 3) {
          const spec = parts[1];
          const prompt = parts.slice(2).join(" ");
          await rpc.call("schedule/add", {
            session_id: ctx.sessionId,
            kind,
            spec,
            prompt,
          });
          store.pushToast("ok", `已添加定时任务 (${kind} ${spec})`);
          store.openRightTab("jobs");
          return true;
        }
        store.pushToast("warn", "用法: /schedule <at|every|cron> <规则> <指令>");
        return true;
      }
      if (typeof window !== "undefined") {
        window.dispatchEvent(new CustomEvent("praxis:open-automations"));
      }
      return true;
    }
    case "/sources":
      store.openRightTab("web");
      return true;
    case "/memory":
      store.openRightTab("memory");
      return true;
    case "/ports":
      store.openRightTab("ports");
      return true;
    case "/trace":
      store.openRightTab("trace");
      return true;
    case "/prompts":
      if (typeof window !== "undefined") {
        window.dispatchEvent(new CustomEvent("praxis:open-prompts", { detail: { sessionId: ctx.sessionId } }));
      }
      return true;
    case "/advisor":
      if (typeof window !== "undefined") {
        window.dispatchEvent(
          new CustomEvent("praxis:open-advisor", {
            detail: { mode: "advisor", prompt: arg || undefined },
          }),
        );
      }
      return true;
    case "/committee":
      if (typeof window !== "undefined") {
        window.dispatchEvent(
          new CustomEvent("praxis:open-advisor", {
            detail: { mode: "committee", prompt: arg || undefined },
          }),
        );
      }
      return true;
    case "/handoff-open":
      if (typeof window !== "undefined") {
        window.dispatchEvent(
          new CustomEvent("praxis:open-handoff", {
            detail: { sessionId: ctx.sessionId, workspace: ctx.workspace },
          }),
        );
      }
      return true;
    case "/distill-wizard":
      if (typeof window !== "undefined") {
        window.dispatchEvent(
          new CustomEvent("praxis:open-distill", {
            detail: { goal: arg || undefined },
          }),
        );
      }
      return true;
    case "/scripts":
      store.openRightTab("scripts");
      return true;
    case "/split": {
      const sub = arg.toLowerCase();
      if (sub === "off" || sub === "close") {
        store.setSplitSecondary(null);
      } else if (sub === "session" || sub === "terminal" || sub === "files" || sub === "port") {
        if (typeof window !== "undefined") {
          window.dispatchEvent(
            new CustomEvent("praxis:toggle-split", { detail: { kind: sub } }),
          );
        }
      } else if (typeof window !== "undefined") {
        window.dispatchEvent(new CustomEvent("praxis:toggle-split"));
      }
      return true;
    }
    case "/wide": {
      store.toggleChatWide();
      const wide = useAppStore.getState().chatWide;
      store.pushToast("info", wide ? "已切换为宽屏对话布局" : "已恢复标准对话宽度");
      return true;
    }
    case "/digest":
      store.openRightTab("memory");
      if (typeof window !== "undefined") {
        window.dispatchEvent(
          new CustomEvent("praxis:trigger-memory-digest", {
            detail: { sessionId: ctx.sessionId, workspace: ctx.workspace },
          }),
        );
      }
      return true;
    case "/context":
    case "/usage":
    case "/todo":
    case "/worktree":
    case "/watches":
    case "/models":
      store.openRightTab("overview");
      return true;
    case "/recap": {
      store.pushToast("info", "正在生成会话回顾...");
      const res = await rpc.call("session/recap", {
        session_id: ctx.sessionId,
      });
      const text =
        typeof (res as Record<string, unknown>).summary === "string"
          ? String((res as Record<string, unknown>).summary)
          : JSON.stringify(res, null, 2);
      if (await copyText(text)) {
        store.pushToast("ok", `回顾已生成并复制 (${text.slice(0, 80)}${text.length > 80 ? "…" : ""})`);
      } else {
        store.pushToast("warn", `回顾已生成，但无法写入剪贴板 (${text.slice(0, 80)}${text.length > 80 ? "…" : ""})`);
      }
      return true;
    }
    case "/trust": {
      if (arg === "all" || arg === "all on" || arg === "all off") {
        const enabled = arg === "all" ? (await rpc.call("workspace/trustDefault", {})).trust_all : arg === "all on";
        if (arg !== "all") await setWorkspaceTrust(enabled);
        store.pushToast("ok", `主机默认信任已${enabled ? "开启" : "关闭"}，单项设置优先`);
        ctx.onRefreshSession();
      } else if (arg === "on" || arg === "off") {
        await setWorkspaceTrust(arg === "on", ctx.workspace);
        store.pushToast("ok", arg === "on" ? "已信任工作区" : "已取消工作区信任");
        ctx.onRefreshSession();
      } else if (ctx.onOpenPermissions) {
        ctx.onOpenPermissions();
      } else {
        store.openRightTab("overview");
      }
      return true;
    }
    case "/theme": {
      const lower = arg.toLowerCase() as JapanesePaletteId;
      const found = JAPANESE_PALETTES.find((p) => p.id === lower);
      if (!found) {
        store.pushToast(
          "warn",
          `可选主题: ${JAPANESE_PALETTES.map((p) => `${p.id}(${p.name})`).join(" / ")}`,
        );
        return true;
      }
      store.setPalette(found.id);
      store.pushToast("ok", `已切换至「${found.name}」配色`);
      return true;
    }
    case "/handoff": {
      store.openRightTab("web");
      if (arg.startsWith("show ")) {
        const id = arg.slice(5).trim();
        const res = await rpc.call("session/handoffRead", { handoff_id: id });
        if (await copyText(res.prompt)) {
          store.pushToast("ok", `已读取交接 ${res.handoff_id.slice(0, 8)} 并复制 Prompt`);
        } else {
          store.pushToast("warn", `已读取交接 ${res.handoff_id.slice(0, 8)}，但无法写入剪贴板`);
        }
        return true;
      }
      const files: string[] = [];
      let throughSeq: number | undefined;
      const noteParts: string[] = [];
      const tokens = arg ? arg.split(/\s+/) : [];
      for (let i = 0; i < tokens.length; i++) {
        const t = tokens[i];
        if (t === "--file" && tokens[i + 1]) {
          files.push(...tokens[++i].split(",").filter(Boolean));
        } else if (t === "--through-seq" && tokens[i + 1]) {
          const n = Number(tokens[++i]);
          if (!Number.isNaN(n)) throughSeq = n;
        } else {
          noteParts.push(t);
        }
      }
      const res = await rpc.call("session/handoff", {
        session_id: ctx.sessionId,
        format: files.length > 0 ? "bundle" : "prompt",
        files: files.length > 0 ? files : undefined,
        through_seq: throughSeq,
        note: noteParts.join(" ") || undefined,
      });
      if (await copyText(res.prompt)) {
        store.pushToast("ok", `已生成交接 ${res.handoff_id.slice(0, 8)}（提示词已复制）`);
      } else {
        store.pushToast("warn", `已生成交接 ${res.handoff_id.slice(0, 8)}，但无法写入剪贴板`);
      }
      return true;
    }
    case "/open":
    case "/preview":
    case "/edit": {
      if (!arg) {
        store.openRightTab("files");
        return true;
      }
      const { path, line } = parseWorkspaceLinkTarget(arg, ctx.workspace);
      if (!path) {
        store.openRightTab("files");
        return true;
      }
      store.openWorkspaceFile({
        sessionId: ctx.sessionId,
        workspace: ctx.workspace,
        path,
        mode: cmd === "/edit" ? "source" : cmd === "/preview" ? "preview" : undefined,
        line,
      });
      return true;
    }
    case "/agent": {
      if (!arg) {
        store.setActiveModal("new-acp");
        return true;
      }
      const ws = ctx.workspace || store.selectedWorkspace || store.defaultWorkspace;
      if (!ws) {
        store.pushToast("warn", "没有可用工作区");
        return true;
      }
      const created = await rpc.call("session/create", {
        workspace: ws,
        backend: "acp",
        profile: arg,
      });
      store.selectSession(created.session_id, {
        workspace: created.workspace || ws,
      });
      ctx.onRefreshSession();
      store.pushToast("ok", `已启动 ACP 会话 [${arg}]`);
      return true;
    }
    case "/model":
      if (!arg) {
        store.openRightTab("overview");
        return true;
      }
      await applyControl({ set_model: arg });
      return true;
    case "/effort":
      if (!arg) {
        store.openRightTab("overview");
        return true;
      }
      await applyControl({ set_effort: arg });
      return true;
    case "/plan": {
      const normalizedMode = (ctx.currentMode ?? "").toLowerCase();
      const next =
        normalizedMode === "plan" || normalizedMode === "read-only" ? "build" : "plan";
      await applyControl({ set_mode: next });
      return true;
    }
    case "/permissions": {
      if (!arg) {
        if (ctx.onOpenPermissions) ctx.onOpenPermissions();
        else store.openRightTab("overview");
        return true;
      }
      const tokens = arg.split(/\s+/);
      const preset = tokens[0];
      const network = tokens.includes("--network")
        ? true
        : tokens.includes("--no-network")
          ? false
          : null;
      const gpu = tokens.includes("--gpu") ? true : tokens.includes("--no-gpu") ? false : null;
      const writable: string[] = [];
      for (let i = 1; i < tokens.length; i++) {
        if (tokens[i] === "--writable" && tokens[i + 1]) writable.push(tokens[++i]);
      }
      const ctrl = permissionsPresetControl(preset, {
        network,
        gpu,
        writable_roots: writable.length > 0 ? writable : null,
      });
      if (!ctrl) {
        store.pushToast("warn", "可选的权限预设有 read-only、low、auto 和 full-access");
        return true;
      }
      await applyControl(ctrl);
      return true;
    }
    case "/goal": {
      if (!arg) {
        store.openRightTab("overview");
        return true;
      }
      if (arg === "clear") {
        await applyControl({ clear_goal: {} });
        return true;
      }
      const checkMatch = /--check\s+(?:"([^"]+)"|'([^']+)'|(\S+))/.exec(arg);
      const check = checkMatch ? (checkMatch[1] ?? checkMatch[2] ?? checkMatch[3]) : null;
      const goalText = checkMatch
        ? (arg.slice(0, checkMatch.index) + arg.slice(checkMatch.index + checkMatch[0].length)).trim()
        : arg;
      await applyControl({ set_goal: { text: goalText || arg, check } });
      return true;
    }
    case "/auto":
    case "/overnight": {
      if (arg === "off") {
        await applyControl({ stop_auto: {} });
        return true;
      }
      const budget: { turns?: number; time_ms?: number; cost_usd?: number; unlimited?: boolean } = {};
      let goal = arg;
      while (goal) {
        const [token] = goal.split(/\s+/, 1);
        if (token === "unlimited") {
          budget.unlimited = true;
        } else {
          const option = /^(turns|time|cost)=(.*)$/.exec(token);
          if (!option) break;
          const [, key, raw] = option;
          const value = ["0", "none", "unlimited", "inf"].includes(raw) ? 0
            : key === "time" ? parseDurationMs(raw) : Number(raw);
          if (!raw || value == null || !Number.isFinite(value) || value < 0 ||
              (key !== "cost" && !Number.isSafeInteger(value))) {
            ctx.onKeepDraft?.();
            store.pushToast("warn", `无效预算 ${token}，示例 time=8h turns=160 cost=5`);
            return true;
          }
          budget[key === "time" ? "time_ms" : key === "cost" ? "cost_usd" : "turns"] = value;
        }
        goal = goal.slice(token.length).trimStart();
      }
      await applyControl({ start_auto: { overnight: cmd === "/overnight", ...budget, goal: goal || null } });
      return true;
    }
    case "/compact":
      await rpc.call("turn/start", {
        workspace: ctx.workspace,
        session_id: ctx.sessionId,
        turn: { compact: arg ? { instructions: arg } : {} },
        client_msg_id: newClientMsgId(),
      });
      return true;
    case "/refine":
      await rpc.call("turn/start", {
        workspace: ctx.workspace,
        session_id: ctx.sessionId,
        turn: { refine: { global: arg === "global" } },
        client_msg_id: newClientMsgId(),
      });
      return true;
    case "/distill": {
      const trimmed = arg.trim();
      const m = /^(?:--)?global(?:\s+([\s\S]*))?$/.exec(trimmed);
      const isGlobal = Boolean(m);
      const goal = m ? (m[1] ?? "").trim() : trimmed;
      if (!goal) {
        store.pushToast("warn", "用法: /distill [global] <目标>");
        return true;
      }
      await rpc.call("turn/start", {
        workspace: ctx.workspace,
        session_id: ctx.sessionId,
        turn: { distill: { goal, ...(isGlobal ? { global: true } : {}) } },
        client_msg_id: newClientMsgId(),
      });
      return true;
    }
    case "/fold":
      await applyControl({ fold: { through: arg ? Number(arg) : null } });
      return true;
    case "/unfold":
      await applyControl({ unfold: {} });
      return true;
    case "/pin":
      if (!arg || Number.isNaN(Number(arg))) {
        store.pushToast("warn", "用法: /pin <seq>");
        return true;
      }
      await applyControl({ pin: Number(arg) });
      return true;
    case "/unpin":
      if (!arg || Number.isNaN(Number(arg))) {
        store.pushToast("warn", "用法: /unpin <seq>");
        return true;
      }
      await applyControl({ unpin: Number(arg) });
      return true;
    case "/reload":
      await applyControl({ reload: {} });
      return true;
    case "/steer":
    case "/redirect": {
      const hasImages = Boolean(ctx.images?.length);
      if (!arg && !hasImages) return true;
      const m = /^#(\d+)(?:\s+([\s\S]+))?$/.exec(arg);
      const replaces = m ? Number(m[1]) : undefined;
      const text = m ? m[2]?.trim() || store.sessions[ctx.sessionId]?.pending.find(item => item.seq === replaces)?.text : arg;
      if (text === undefined) {
        store.pushToast("warn", `找不到待交付消息 #${replaces}`);
        ctx.onKeepDraft?.();
        return true;
      }
      const steering = cmd === "/steer";
      const result = await rpc.call(steering ? "inbox/steer" : "inbox/redirect", {
        session_id: ctx.sessionId, replaces, text,
        turn_id: ctx.turnId,
        images: hasImages ? ctx.images : undefined,
        client_msg_id: newClientMsgId(),
      });
      if (hasImages) ctx.onConsumeImages?.();
      if ("retained" in result && result.retained) store.pushToast("info", "回合已停止接收补充，消息已保留");
      else store.pushToast("ok", steering ? "已提交补充指令 (steer)" : "已提交改向指令 (redirect)");
      return true;
    }
    case "/cancel":
    case "/interrupt":
      await rpc.call("turn/cancel", { session_id: ctx.sessionId, turn_id: ctx.turnId });
      store.pushToast("info", "已请求取消当前回合");
      return true;
    case "/btw": {
      const sid = ctx.sessionId;
      store.setBtwOpen(sid, true);
      const state = useAppStore.getState().sessions[sid].btw;
      if (state.requestId) {
        if (arg) {
          store.pushToast("warn", "旁路讨论正在回答，请先停止或等待完成");
          ctx.onKeepDraft?.();
        }
        return true;
      }
      if (arg === "new") {
        store.switchTopic(sid);
        return true;
      }
      if (arg === "clear") {
        store.clearBtw(sid);
        return true;
      }
      if (arg === "grill" || arg === "optimize") {
        store.setBtwOpen(sid, true, arg);
        return true;
      }
      if (arg === "fork") {
        const turns = historyOf(topicOf(state)!);
        if (!turns.length || (await isAcpSession())) {
          store.pushToast("warn", "派生需要原生会话和已完成的旁路问答");
          return true;
        }
        const forked = await rpc.call("session/fork", {
          session_id: ctx.sessionId,
          workspace: ctx.workspace,
          btw_turns: turns,
        });
        const decisions = topicOf(state)?.decisions;
        if (decisions) store.setDraftText(forked.session_id, decisions);
        store.selectSession(forked.session_id, {
          workspace: forked.workspace || ctx.workspace,
        });
        ctx.onRefreshSession();
        store.pushToast("ok", "已将旁路讨论分叉为独立会话");
        return true;
      }
      store.setBtwOpen(sid, true, "btw");
      if (arg) ctx.onStartBtw(arg);
      return true;
    }

    case "/fork": {
      const forked = await rpc.call("session/fork", {
        session_id: ctx.sessionId,
        workspace: ctx.workspace,
        prompt: arg || undefined,
      });
      store.selectSession(forked.session_id, {
        workspace: forked.workspace || ctx.workspace,
      });
      ctx.onRefreshSession();
      store.pushToast("ok", "已派生新会话");
      return true;
    }
    case "/revert": {
      store.openRightTab("decisions");
      store.pushToast("info", "已发起撤销预览，请在审批中心确认");
      void rpc
        .call("session/revert", { session_id: ctx.sessionId, workspace: ctx.workspace })
        .then((res) => {
          store.pushToast("ok", res.text || "撤销完成");
          ctx.onRefreshSession();
        })
        .catch((err) => {
          store.pushToast("error", err instanceof Error ? err.message : String(err));
        });
      return true;
    }
    case "/name":
      if (!arg) return true;
      await rpc.call("session/name", { session_id: ctx.sessionId, name: arg });
      store.pushToast("ok", `会话已命名为 ${arg}`);
      ctx.onRefreshSession();
      return true;
    case "/archive":
      await rpc.call("session/archive", { session_id: ctx.sessionId, archived: true });
      await Promise.resolve(ctx.onRefreshSession());
      store.closeTab(ctx.sessionId);
      store.pushToast("ok", "已归档当前会话");
      return true;
    case "/unarchive":
      await rpc.call("session/archive", { session_id: ctx.sessionId, archived: false });
      await Promise.resolve(ctx.onRefreshSession());
      store.pushToast("ok", "已取消归档");
      return true;
    default:
      store.pushToast("warn", `未知命令 ${cmd}，输入 /help 查看可用命令`);
      ctx.onKeepDraft?.();
      return true;
  }
}
