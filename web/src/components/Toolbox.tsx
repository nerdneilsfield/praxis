import {
  Bot,
  Clock,
  Columns2,
  Fingerprint,
  Globe,
  ListChecks,
  MessageSquareText,
  PanelRight,
  Search,
  Sparkles,
  SquareTerminal,
  Terminal,
  X,
} from "lucide-react";
import { useState } from "react";
import { useAppStore, type RightDrawerTab } from "../stores/app";
import { FavoriteButton, useToolShelf, type ShelfItem } from "./ToolShelf";

export function Toolbox({
  openPanel,
  onTerminal,
  onPrompts,
  onArena,
  onPinned,
  onAutomations,
}: {
  openPanel: (tab: RightDrawerTab) => void;
  onTerminal: () => void;
  onPrompts: () => void;
  onArena: () => void;
  onPinned: () => void;
  onAutomations: () => void;
}) {
  const setModal = useAppStore((s) => s.setActiveModal);
  const shelf = useToolShelf<ShelfItem>("toolbox");
  const [search, setSearch] = useState("");
  const [filter, setFilter] = useState("全部");
  const tools = [
    {
      id: "ports",
      name: "端口转发",
      group: "开发工具",
      icon: Globe,
      hint: "转发、收藏与分屏预览",
      run: () => openPanel("ports"),
    },
    {
      id: "terminal",
      name: "新建终端",
      group: "开发工具",
      icon: Terminal,
      hint: "命令行与常用命令",
      run: onTerminal,
    },
    {
      id: "scripts",
      name: "工作区脚本",
      group: "开发工具",
      icon: SquareTerminal,
      hint: "常用脚本与 Agent 配置",
      run: () => openPanel("scripts"),
    },
    { id: "apps", name: "微应用中心", group: "开发工具", icon: Sparkles, hint: "固定的端口与 HTML", run: onPinned },
    {
      id: "browser",
      name: "原生浏览器",
      group: "开发工具",
      icon: PanelRight,
      hint: "页面预览与书签",
      run: () => openPanel("browser"),
    },
    {
      id: "fingerprint",
      name: "模型指纹",
      group: "模型工具",
      icon: Fingerprint,
      hint: "原生模型与 ACP 检测",
      run: () => setModal("fingerprint"),
    },
    {
      id: "arena",
      name: "Arena 双模型对比",
      group: "模型工具",
      icon: Columns2,
      hint: "复用模型组合和提示词",
      run: onArena,
    },
    {
      id: "prompts",
      name: "提示词库",
      group: "模型工具",
      icon: MessageSquareText,
      hint: "模板、收藏与最近使用",
      run: onPrompts,
    },
    {
      id: "automations",
      name: "自动化任务",
      group: "自动化",
      icon: Clock,
      hint: "定时和周期任务",
      run: onAutomations,
    },
    {
      id: "jobs",
      name: "后台作业",
      group: "自动化",
      icon: ListChecks,
      hint: "运行记录与归档",
      run: () => openPanel("jobs"),
    },
    {
      id: "bots",
      name: "Bot 管理",
      group: "自动化",
      icon: Bot,
      hint: "Bot 列表与动态",
      run: () => {
        window.location.hash = "/bots";
      },
    },
  ].filter(
    (t) =>
      (t.id !== "browser" || window.praxisDesktop?.supportsNativeBrowser) &&
      `${t.id} ${t.name} ${t.group} ${t.hint}`.toLowerCase().includes(search.trim().toLowerCase()),
  );
  const ordered = (items: ShelfItem[]) => items.flatMap((x) => tools.filter((t) => t.id === x.id));
  const groups =
    filter === "最近使用"
      ? [["最近使用", ordered(shelf.recent)] as const]
      : [
          ["我的收藏", ordered(shelf.favorites)] as const,
          ...["开发工具", "模型工具", "自动化"].map(
            (group) => [group, tools.filter((t) => t.group === group && !shelf.has(t.id))] as const,
          ),
        ].filter(([name]) => filter === "全部" || name === filter);
  return (
    <div
      className="fixed inset-0 z-[90] flex items-center justify-center bg-black/45 p-2"
      onClick={(e) => {
        if (e.target === e.currentTarget) setModal(null);
      }}
    >
      <section
        role="dialog"
        aria-modal="true"
        aria-label="工具箱"
        className="praxis-animate-in flex max-h-[90dvh] w-full max-w-2xl flex-col rounded-2xl border border-[var(--border-default)] bg-[var(--bg-surface)] text-sm text-[var(--text-primary)] shadow-xl"
      >
        <header className="space-y-3 border-b border-[var(--border-subtle)] p-4 pb-2">
          <div className="flex items-center justify-between">
            <h2 className="text-base font-semibold">工具箱</h2>
            <button
              className="rounded-md p-2 hover:bg-[var(--bg-hover)]"
              aria-label="关闭工具箱"
              onClick={() => setModal(null)}
            >
              <X size={16} />
            </button>
          </div>
          <label className="flex items-center gap-2 rounded-lg border border-[var(--border-default)] bg-[var(--bg-input)] px-3 focus-within:border-[var(--accent-border)]">
            <Search size={15} />
            <input
              type="search"
              autoFocus={matchMedia("(pointer:fine)").matches}
              placeholder="搜索工具"
              className="h-9 w-full bg-transparent outline-none"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
            />
          </label>
          <div className="flex gap-1">
            {["全部", "我的收藏", "最近使用"].map((name) => (
              <button
                key={name}
                aria-pressed={filter === name}
                onClick={() => setFilter(name)}
                className="min-h-8 rounded-md px-3 text-xs hover:bg-[var(--bg-hover)] aria-pressed:bg-[var(--accent-soft)] aria-pressed:text-[var(--accent)]"
              >
                {name}
              </button>
            ))}
          </div>
        </header>
        <div className="space-y-4 overflow-y-auto overscroll-contain p-4">
          {groups.map(
            ([group, items]) =>
              !!items.length && (
                <section key={group}>
                  <h3 className="mb-1.5 text-xs font-medium text-[var(--text-muted)]">{group}</h3>
                  <div className="grid gap-2 sm:grid-cols-2">
                    {items.map(({ id, name, icon: Icon, hint, run }) => (
                      <div
                        key={id}
                        className="flex items-center rounded-lg border border-[var(--border-subtle)] pr-1 hover:bg-[var(--bg-hover)]"
                      >
                        <button
                          className="flex min-w-0 flex-1 items-center gap-3 px-3 py-2.5 text-left"
                          aria-label={name}
                          onClick={() => {
                            shelf.remember({ id, name });
                            setModal(null);
                            run();
                          }}
                        >
                          <Icon size={19} className="shrink-0 text-[var(--accent)]" />
                          <span className="min-w-0">
                            <span className="block truncate font-medium">{name}</span>
                            <span className="block truncate text-xs text-[var(--text-muted)]">{hint}</span>
                          </span>
                        </button>
                        <FavoriteButton
                          name={name}
                          active={shelf.has(id)}
                          onToggle={() => shelf.favorite({ id, name }, !shelf.has(id))}
                        />
                      </div>
                    ))}
                  </div>
                </section>
              ),
          )}
          {!groups.some(([, items]) => items.length) && (
            <p className="py-8 text-center text-[var(--text-muted)]">
              {search ? "没有匹配的工具" : filter === "我的收藏" ? "点击工具旁的星标即可置顶" : "暂无使用记录"}
            </p>
          )}
        </div>
      </section>
    </div>
  );
}
