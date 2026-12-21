import { rpc, newClientMsgId } from "../../rpc/client";
import type { ControlOp } from "../../rpc/types.generated";
import { useAppStore } from "../../stores/app";

export interface SlashCommandDef {
  name: string;
  usage: string;
  desc: string;
  needsArg?: boolean;
}

export const SLASH_COMMANDS: SlashCommandDef[] = [
  { name: "/help", usage: "/help", desc: "打开快捷键与命令帮助" },
  { name: "/palette", usage: "/palette", desc: "打开命令面板 (Cmd+K)" },
  { name: "/board", usage: "/board", desc: "打开多会话对比看板" },
  { name: "/search", usage: "/search <关键词>", desc: "全文搜索会话历史 (FTS5)" },
  { name: "/outline", usage: "/outline", desc: "查看本会话回复大纲" },
  { name: "/status", usage: "/status", desc: "查看 Daemon、Bridge、MCP 与能力概览" },
  { name: "/doctor", usage: "/doctor", desc: "运行环境与配置诊断" },
  { name: "/model", usage: "/model <模型名>", desc: "切换当前会话模型", needsArg: true },
  { name: "/effort", usage: "/effort <low|medium|high|max>", desc: "切换推理强度", needsArg: true },
  { name: "/plan", usage: "/plan", desc: "在 build / plan 模式间切换" },
  { name: "/permissions", usage: "/permissions <read-only|default|auto|full-access>", desc: "切换权限预设", needsArg: true },
  { name: "/goal", usage: "/goal <目标 | clear>", desc: "设置或清除当前会话目标", needsArg: true },
  { name: "/auto", usage: "/auto [turns=20] [off]", desc: "开启或关闭自主运行模式" },
  { name: "/compact", usage: "/compact", desc: "压缩当前会话上下文" },
  { name: "/refine", usage: "/refine [global]", desc: "提炼本次经验到记忆" },
  { name: "/distill", usage: "/distill <目标>", desc: "围绕目标提炼技能或摘要", needsArg: true },
  { name: "/fold", usage: "/fold [seq]", desc: "折叠指定或最近一段上下文" },
  { name: "/unfold", usage: "/unfold", desc: "展开已折叠的上下文" },
  { name: "/pin", usage: "/pin <seq>", desc: "置顶某条用户消息不被折叠", needsArg: true },
  { name: "/unpin", usage: "/unpin <seq>", desc: "取消置顶消息", needsArg: true },
  { name: "/reload", usage: "/reload", desc: "重新加载项目配置、技能与 MCP" },
  { name: "/steer", usage: "/steer <补充内容>", desc: "向运行中的回合插入补充指令", needsArg: true },
  { name: "/redirect", usage: "/redirect <新方向>", desc: "打断当前回合并转向新目标", needsArg: true },
  { name: "/cancel", usage: "/cancel", desc: "取消当前运行中的回合" },
  { name: "/btw", usage: "/btw [问题]", desc: "打开旁路多轮对话抽屉（不入主历史）" },
  { name: "/fork", usage: "/fork [首条消息]", desc: "从当前会话派生新会话" },
  { name: "/revert", usage: "/revert", desc: "撤销最近一次文件改动（需确认）" },
  { name: "/name", usage: "/name <绰号>", desc: "设置当前会话绰号", needsArg: true },
  { name: "/agent", usage: "/agent [profile]", desc: "创建或选择外部 ACP Agent 会话" },
  { name: "/open", usage: "/open <相对路径[:行号]>", desc: "在右侧文件工作台打开文件", needsArg: true },
  { name: "/edit", usage: "/edit <相对路径[:行号]>", desc: "在右侧文件工作台以编辑模式打开文件", needsArg: true },
  { name: "/files", usage: "/files", desc: "打开右侧工作区文件工作台" },
  { name: "/diff", usage: "/diff", desc: "打开右侧 Git / Turn Diff 面板" },
  { name: "/jobs", usage: "/jobs", desc: "查看后台持久作业与实时日志" },
  { name: "/artifacts", usage: "/artifacts", desc: "查看会话产物并下载" },
  { name: "/handoff", usage: "/handoff [说明]", desc: "生成跨 Agent 交接摘要与纯 CLI 指针" },
  { name: "!sh", usage: "!sh <命令>", desc: "直接在会话持久 Bash 解释器中执行", needsArg: true },
  { name: "!py", usage: "!py <代码>", desc: "直接在会话持久 Python 解释器中执行", needsArg: true },
];

export interface SlashExecContext {
  sessionId: string;
  workspace: string;
  busy: boolean;
  turnId: string | null;
  currentMode?: string;
  onStartBtw: (question: string) => void;
  onRefreshSession: () => void;
}

export function permissionsPresetControl(preset: string): ControlOp | null {
  switch (preset.trim().toLowerCase()) {
    case "read-only":
      return {
        set_permissions: {
          sandbox: "read-only",
          approval: "on-request",
          network: null,
          gpu: null,
          writable_roots: null,
        },
      };
    case "default":
      return {
        set_permissions: {
          sandbox: "workspace-write",
          approval: "on-request",
          network: null,
          gpu: null,
          writable_roots: null,
        },
      };
    case "auto":
      return {
        set_permissions: {
          sandbox: "workspace-write",
          approval: "never",
          network: null,
          gpu: null,
          writable_roots: null,
        },
      };
    case "full-access":
      return {
        set_permissions: {
          sandbox: "off",
          approval: "on-request",
          network: null,
          gpu: null,
          writable_roots: null,
        },
      };
    default:
      return null;
  }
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

  const spaceIdx = trimmed.indexOf(" ");
  const cmd = (spaceIdx >= 0 ? trimmed.slice(0, spaceIdx) : trimmed).toLowerCase();
  const arg = spaceIdx >= 0 ? trimmed.slice(spaceIdx + 1).trim() : "";

  const applyControl = async (control: ControlOp) => {
    const res = await rpc.call("control/apply", {
      session_id: ctx.sessionId,
      workspace: ctx.workspace,
      control,
    });
    if (res.report) store.pushToast("ok", res.report);
    ctx.onRefreshSession();
  };

  switch (cmd) {
    case "/help":
      store.setActiveModal("help");
      return true;
    case "/palette":
      store.setActiveModal("palette");
      return true;
    case "/board":
      store.setViewMode("board");
      return true;
    case "/search":
      store.setActiveModal("search");
      return true;
    case "/outline":
      store.setActiveModal("outline");
      return true;
    case "/status":
    case "/doctor":
      store.setActiveModal("status");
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
    case "/handoff": {
      store.openRightTab("web");
      try {
        const res = await rpc.call("session/handoff", {
          session_id: ctx.sessionId,
          format: "prompt",
          note: arg || undefined,
        });
        await navigator.clipboard.writeText(res.prompt).catch(() => {});
        store.pushToast("ok", `已生成交接 ${res.handoff_id.slice(0, 8)}（提示词已复制）`);
      } catch (err) {
        store.pushToast("error", err instanceof Error ? err.message : String(err));
      }
      return true;
    }
    case "/open":
    case "/edit": {
      if (!arg) {
        store.openRightTab("files");
        return true;
      }
      const match = /^(.+?):(\d+)$/.exec(arg);
      const path = match ? match[1] : arg;
      const line = match ? Number(match[2]) : null;
      store.openWorkspaceFile({
        workspace: ctx.workspace,
        path,
        mode: cmd === "/edit" ? "source" : "preview",
        line,
      });
      return true;
    }
    case "/agent": {
      if (!arg) {
        store.setActiveModal("new-acp");
        return true;
      }
      const created = await rpc.call("session/create", {
        workspace: ctx.workspace,
        backend: "acp",
        profile: arg,
      });
      store.selectSession(created.session_id);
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
      const next = ctx.currentMode === "plan" ? "build" : "plan";
      await applyControl({ set_mode: next });
      return true;
    }
    case "/permissions": {
      if (!arg) {
        store.openRightTab("overview");
        return true;
      }
      const ctrl = permissionsPresetControl(arg);
      if (!ctrl) {
        store.pushToast("warn", "无效权限预设，可选: read-only, default, auto, full-access");
        return true;
      }
      await applyControl(ctrl);
      return true;
    }
    case "/goal":
      if (!arg) {
        store.openRightTab("overview");
        return true;
      }
      if (arg === "clear") {
        await applyControl({ clear_goal: {} });
      } else {
        await applyControl({ set_goal: { text: arg } });
      }
      return true;
    case "/auto":
      if (arg === "off") {
        await applyControl({ stop_auto: {} });
      } else {
        const turnsMatch = /turns=(\d+)/.exec(arg);
        await applyControl({
          start_auto: {
            turns: turnsMatch ? Number(turnsMatch[1]) : 20,
            unlimited: arg.includes("unlimited"),
          },
        });
      }
      return true;
    case "/compact":
      await rpc.call("turn/start", {
        workspace: ctx.workspace,
        session_id: ctx.sessionId,
        turn: { compact: {} },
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
    case "/distill":
      if (!arg) {
        store.pushToast("warn", "用法: /distill <目标>");
        return true;
      }
      await rpc.call("turn/start", {
        workspace: ctx.workspace,
        session_id: ctx.sessionId,
        turn: { distill: { goal: arg } },
        client_msg_id: newClientMsgId(),
      });
      return true;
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
      if (!arg) return true;
      await rpc.call("inbox/steer", {
        session_id: ctx.sessionId,
        text: arg,
        turn_id: ctx.turnId,
        client_msg_id: newClientMsgId(),
      });
      store.pushToast("ok", "已提交补充指令 (steer)");
      return true;
    case "/redirect":
      if (!arg) return true;
      await rpc.call("inbox/redirect", {
        session_id: ctx.sessionId,
        text: arg,
        turn_id: ctx.turnId,
        client_msg_id: newClientMsgId(),
      });
      store.pushToast("ok", "已提交改向指令 (redirect)");
      return true;
    case "/cancel":
      await rpc.call("turn/cancel", { session_id: ctx.sessionId, turn_id: ctx.turnId });
      store.pushToast("info", "已请求取消当前回合");
      return true;
    case "/btw":
      store.setBtwOpen(ctx.sessionId, true);
      if (arg) ctx.onStartBtw(arg);
      return true;
    case "/fork": {
      const forked = await rpc.call("session/fork", {
        session_id: ctx.sessionId,
        workspace: ctx.workspace,
        prompt: arg || undefined,
      });
      store.selectSession(forked.session_id);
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
    default:
      store.pushToast("warn", `未知命令 ${cmd}，输入 /help 查看可用命令`);
      return true;
  }
}
