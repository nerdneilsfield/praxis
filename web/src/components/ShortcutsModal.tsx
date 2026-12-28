import React, { useEffect } from "react";
import { createPortal } from "react-dom";
import { Keyboard, Sparkles, Terminal, X } from "lucide-react";

export interface ShortcutsModalProps {
  open: boolean;
  onClose: () => void;
}

interface ShortcutRow {
  keys: string;
  desc: string;
}

interface ShortcutSection {
  title: string;
  items: ShortcutRow[];
}

const SHORTCUT_SECTIONS: ShortcutSection[] = [
  {
    title: "核心全局快捷键",
    items: [
      { keys: "Cmd/Ctrl + K", desc: "打开命令面板（会话 / 命令 / 和色主题）" },
      { keys: "Cmd/Ctrl + Shift + F", desc: "全局 FTS5 历史搜索" },
      { keys: "Cmd/Ctrl + F", desc: "在当前会话时间线内搜索" },
      { keys: "Cmd/Ctrl + B", desc: "收起 / 展开左侧会话栏" },
      { keys: "Cmd/Ctrl + \\", desc: "收起 / 展开右侧工作台抽屉" },
      { keys: "Cmd/Ctrl + Shift + M", desc: "切换全屏文件 / Git 控制中心" },
      { keys: "Ctrl + ` / Cmd/Ctrl + J", desc: "展开 / 收起底部集成终端" },
      { keys: "Ctrl + O", desc: "循环切换时间线详细层次（5 档预设）" },
      { keys: "Ctrl + G", desc: "切换多会话看板 (Board)" },
      { keys: "Cmd/Ctrl + Shift + E", desc: "打开全屏草稿编辑器" },
      { keys: "?", desc: "打开 / 关闭本快捷键速查表" },
      { keys: "Escape", desc: "关闭当前弹窗或浮层" },
    ],
  },
  {
    title: "主视图与标签切换",
    items: [
      { keys: "Alt + 1..6", desc: "直达工作台主视图：对话 / 论坛 / 文件 / Git / 终端 / 看板" },
      { keys: "Alt + 7..9", desc: "快速切换顶部第 7–9 个已打开标签页" },
      { keys: "Cmd/Ctrl + Shift + L", desc: "搜索已打开的标签，↑ / ↓ 选择，Enter 切换" },
      { keys: "Ctrl + Shift + [ / ]", desc: "按标签栏顺序向左 / 右循环切换" },
      { keys: "Alt + Shift + 方向键", desc: "移动聚焦的标签，用 Home / End 代替方向键移到组首或组尾" },
      { keys: "Shift + F10", desc: "打开聚焦标签的菜单，方向键选择，Enter 执行" },
      { keys: "Alt + /", desc: "按最近使用顺序 (MRU) 切换标签页" },
      { keys: "↑ / ↓ (空输入框)", desc: "翻阅历史发送记录" },
    ],
  },
  {
    title: "斜杠命令速查",
    items: [
      { keys: "/memory", desc: "打开 Markdown 记忆工作台抽屉" },
      { keys: "/digest", desc: "从当前会话一键提炼记忆" },
      { keys: "/ports", desc: "打开本地端口转发与代理预览" },
      { keys: "/trace", desc: "打开回合执行轨迹与耗时瀑布图" },
      { keys: "/prompts", desc: "打开 Prompt Apps 参数化工作流模板" },
      { keys: "/wide", desc: "切换对话宽体模式 / 标准宽度" },
    ],
  },
];

const SUPERPOWERS: Array<{ title: string; desc: string }> = [
  {
    title: "对话宽体模式 (Wide Mode)",
    desc: "顶栏切换或执行 /wide，在超宽屏下充分展示长代码块、表格与多列 Diff。",
  },
  {
    title: "图表 / 图片 / 代码全屏缩放与拖拽",
    desc: "点击 Mermaid 图表、Markdown 图片或代码块右上角放大按钮，支持滚轮缩放与画布平移。",
  },
  {
    title: "划词引用评论 (Inline Selection Comments)",
    desc: "在时间线或文件中选中任意片段，浮现悬浮条可一键引用到输入框或发起旁白追问 (BTW)。",
  },
  {
    title: "Prompt Apps 参数化工作流",
    desc: "内置深度审计、根因修复、架构对比与科研调研表单模板，支持自定义持久化配方。",
  },
  {
    title: "待办收件箱 (Needs-You Attention Inbox)",
    desc: "顶栏待办气泡跨工作区聚合所有待审批、报错阻塞与后台刚完成的未读会话，一点直达。",
  },
  {
    title: "工作台三抽屉与微应用中心",
    desc: "右侧抽屉集成「记忆 / 端口 / 轨迹」；可将 HTML/SVG 产物或转发端口固定为可调视口的微应用。",
  },
  {
    title: "双模型并排对比 (Arena) 与 Worktree 隔离",
    desc: "同一提示词并发运行两个模型并排对比并择优采纳；新建会话可勾选隔离 Git Worktree 分支。",
  },
  {
    title: "全舞台拖拽上传文件",
    desc: "直接将本地文件拖入对话主舞台任意位置，自动附加到当前会话发送队列。",
  },
];

export const ShortcutsModal: React.FC<ShortcutsModalProps> = ({ open, onClose }) => {
  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        e.stopImmediatePropagation();
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [open, onClose]);

  if (!open || typeof document === "undefined") {
    return null;
  }

  return createPortal(
    <div
      role="dialog"
      aria-modal="true"
      aria-label="快捷键与隐藏能力速查"
      className="fixed inset-0 z-[105] flex items-center justify-center bg-black/70 p-3 backdrop-blur-xs sm:p-6"
      onClick={onClose}
    >
      <div
        className="praxis-animate-in flex max-h-[88dvh] w-full max-w-4xl flex-col overflow-hidden rounded-xl border shadow-2xl"
        style={{
          background: "var(--bg-surface)",
          borderColor: "var(--border-strong)",
          color: "var(--text-primary)",
        }}
        onClick={(e) => e.stopPropagation()}
      >
        <div
          className="flex shrink-0 items-center justify-between border-b px-4 py-3"
          style={{ borderColor: "var(--border-subtle)" }}
        >
          <div className="flex items-center gap-2">
            <Keyboard size={16} style={{ color: "var(--signal)" }} />
            <span className="text-sm font-semibold">快捷键与隐藏能力速查</span>
            <kbd
              className="mono rounded border px-1.5 py-0.5 text-[10px]"
              style={{ borderColor: "var(--border-default)", color: "var(--text-muted)" }}
            >
              ?
            </kbd>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="rounded border p-1 hover:bg-[var(--bg-hover)]"
            style={{ borderColor: "var(--border-default)" }}
            title="关闭 (Esc)"
            aria-label="关闭快捷键速查"
          >
            <X size={14} />
          </button>
        </div>

        <div className="min-h-0 flex-1 space-y-5 overflow-y-auto p-4 text-xs">
          {SHORTCUT_SECTIONS.map((section) => (
            <section key={section.title}>
              <div className="mb-2 flex items-center gap-1.5 font-semibold" style={{ color: "var(--text-primary)" }}>
                <Terminal size={13} style={{ color: "var(--accent)" }} />
                <span>{section.title}</span>
              </div>
              <div className="grid grid-cols-1 gap-1.5 sm:grid-cols-2">
                {section.items.map((item) => (
                  <div
                    key={item.keys}
                    className="flex items-center justify-between gap-2 rounded-lg border px-2.5 py-1.5"
                    style={{
                      borderColor: "var(--border-subtle)",
                      background: "var(--bg-canvas)",
                    }}
                  >
                    <kbd
                      className="mono shrink-0 rounded border px-1.5 py-0.5 text-[11px] font-medium"
                      style={{
                        borderColor: "var(--border-default)",
                        background: "var(--bg-elevated)",
                        color: "var(--accent)",
                      }}
                    >
                      {item.keys}
                    </kbd>
                    <span className="text-right text-[11px]" style={{ color: "var(--text-secondary)" }}>
                      {item.desc}
                    </span>
                  </div>
                ))}
              </div>
            </section>
          ))}

          <section>
            <div className="mb-2 flex items-center gap-1.5 font-semibold" style={{ color: "var(--text-primary)" }}>
              <Sparkles size={13} style={{ color: "var(--signal)" }} />
              <span>工作台隐藏超能力</span>
            </div>
            <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
              {SUPERPOWERS.map((sp) => (
                <div
                  key={sp.title}
                  className="rounded-lg border p-2.5"
                  style={{
                    borderColor: "var(--border-subtle)",
                    background: "var(--bg-canvas)",
                  }}
                >
                  <div className="font-semibold" style={{ color: "var(--text-primary)" }}>
                    {sp.title}
                  </div>
                  <div className="mt-1 text-[11px] leading-relaxed" style={{ color: "var(--text-secondary)" }}>
                    {sp.desc}
                  </div>
                </div>
              ))}
            </div>
          </section>
        </div>
      </div>
    </div>,
    document.body,
  );
};
