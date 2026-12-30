import React, { useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import {
  Blocks,
  FolderGit2,
  Globe,
  Loader2,
  Sparkles,
  Wand2,
  X,
} from "lucide-react";
import { rpc } from "../rpc/connection";
import { newClientMsgId } from "../rpc/client";
import { templateCategories } from "../features/prompts/library";
import { useAppStore } from "../stores/app";
import type {
  PromptAppField,
  PromptAppRecipe,
} from "../features/prompts/PromptAppsModal";

const PROMPT_APPS_STORAGE_KEY = "praxis-prompt-apps-v1";

const DEFAULT_APP_TEMPLATE =
  "请基于以下信息完成任务：\n- 目标对象：{{目标对象}}\n- 补充说明：{{补充说明}}";

type WizardMode = "skill" | "prompt_app";

export interface DistillWizardModalProps {
  open: boolean;
  onClose: () => void;
  sessionId: string | null;
  workspace: string;
  defaultGoal?: string;
}

function loadCustomPromptApps(): PromptAppRecipe[] {
  try {
    const raw = localStorage.getItem(PROMPT_APPS_STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed.filter(
      (r): r is PromptAppRecipe =>
        Boolean(r) &&
        typeof r === "object" &&
        typeof r.id === "string" &&
        typeof r.name === "string" &&
        typeof r.template === "string" &&
        Array.isArray(r.fields),
    );
  } catch {
    return [];
  }
}

function saveCustomPromptApps(items: PromptAppRecipe[]): void {
  localStorage.setItem(PROMPT_APPS_STORAGE_KEY, JSON.stringify(items));
}

function extractTemplateFields(template: string): PromptAppField[] {
  const seen = new Set<string>();
  const fields: PromptAppField[] = [];
  const regex = /\{\{([^{}]+)\}\}/g;
  let match: RegExpExecArray | null = regex.exec(template);
  while (match !== null) {
    const rawKey = match[1].trim();
    if (rawKey && rawKey !== "skill_prefix" && !seen.has(rawKey)) {
      seen.add(rawKey);
      const isLong =
        rawKey.length > 10 ||
        /正文|内容|描述|日志|代码|上下文|context|body|notes|symptom|detail/i.test(rawKey);
      fields.push({
        key: rawKey,
        label: rawKey,
        type: isLong ? "textarea" : "text",
        placeholder: `输入 ${rawKey}...`,
      });
    }
    match = regex.exec(template);
  }
  return fields;
}

export const DistillWizardModal: React.FC<DistillWizardModalProps> = ({
  open,
  onClose,
  sessionId,
  workspace,
  defaultGoal,
}) => {
  const pushToast = useAppStore((s) => s.pushToast);

  const [mode, setMode] = useState<WizardMode>("skill");
  const [goal, setGoal] = useState("");
  const [globalScope, setGlobalScope] = useState(false);
  const [distilling, setDistilling] = useState(false);

  const [appName, setAppName] = useState("");
  const [appCategory, setAppCategory] = useState("");
  const [appDesc, setAppDesc] = useState("");
  const [appTemplate, setAppTemplate] = useState(DEFAULT_APP_TEMPLATE);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const prevOpenRef = useRef(false);

  useEffect(() => {
    if (!open) {
      prevOpenRef.current = false;
      return;
    }
    if (prevOpenRef.current) return;
    prevOpenRef.current = true;
    setMode("skill");
    setGlobalScope(false);
    setErrorMsg(null);
    const seed = defaultGoal?.trim() ?? "";
    setGoal(seed);
    setAppName(seed ? seed.slice(0, 32) : "");
    setAppDesc("");
    setAppCategory("");
    setAppTemplate(
      seed
        ? `${seed}\n\n- 目标对象：{{目标对象}}\n- 补充说明：{{补充说明}}`
        : DEFAULT_APP_TEMPLATE,
    );
  }, [open, defaultGoal]);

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

  const detectedFields = useMemo(
    () => extractTemplateFields(appTemplate),
    [appTemplate],
  );

  const handleDistillSkill = async (e: React.FormEvent) => {
    e.preventDefault();
    const trimmedGoal = goal.trim();
    if (!trimmedGoal) {
      setErrorMsg("请输入要沉淀的技能目标或流程描述");
      return;
    }
    if (!sessionId) {
      const msg = "当前没有活跃会话，请先打开或启动一个会话后再提取技能";
      setErrorMsg(msg);
      pushToast("warn", msg);
      return;
    }
    if (!workspace?.trim()) {
      const msg = "当前会话缺少工作区路径，无法提取项目技能";
      setErrorMsg(msg);
      pushToast("error", msg);
      return;
    }
    setErrorMsg(null);
    setDistilling(true);
    try {
      await rpc.call("turn/start", {
        workspace,
        session_id: sessionId,
        turn: {
          distill: {
            goal: trimmedGoal,
            global: globalScope,
          },
        },
        client_msg_id: newClientMsgId(),
      });
      pushToast(
        "ok",
        globalScope
          ? "已启动全局技能提取与热加载"
          : "已启动项目技能提取与热加载",
      );
      onClose();
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setErrorMsg(msg);
      pushToast("error", `提取技能失败: ${msg}`);
    } finally {
      setDistilling(false);
    }
  };

  const persistPromptApp = (openPromptAppsAfter: boolean) => {
    const trimmedName = appName.trim();
    const trimmedTemplate = appTemplate.trim();
    if (!trimmedName) {
      setErrorMsg("请输入 Prompt App 模板名称");
      return;
    }
    if (!trimmedTemplate) {
      setErrorMsg("请输入提示词模板内容");
      return;
    }
    setErrorMsg(null);
    try {
      const existing = loadCustomPromptApps();
      const created: PromptAppRecipe = {
        id: `custom-${Date.now()}`,
        name: trimmedName,
        category: appCategory || undefined,
        description: appDesc.trim() || "由创作向导沉淀的 Prompt App 模板",
        template: trimmedTemplate,
        fields: detectedFields,
      };
      saveCustomPromptApps([...existing, created]);
      window.dispatchEvent(
        new CustomEvent("praxis:prompt-apps-updated", { detail: { id: created.id } }),
      );
      pushToast("ok", `已保存 Prompt App「${created.name}」`);
      onClose();
      if (openPromptAppsAfter) {
        window.dispatchEvent(new CustomEvent("praxis:open-prompts"));
      }
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setErrorMsg(`保存到本地存储失败: ${msg}`);
      pushToast("error", `保存失败: ${msg}`);
    }
  };

  if (!open || typeof document === "undefined") {
    return null;
  }

  return createPortal(
    <div
      role="dialog"
      aria-modal="true"
      aria-label="沉淀向导 · 热创建 Skill / Prompt App"
      className="fixed inset-0 z-[105] flex items-center justify-center bg-black/70 p-3 backdrop-blur-xs sm:p-6"
      onClick={onClose}
    >
      <div
        className="praxis-animate-in flex max-h-[88dvh] w-full max-w-2xl flex-col overflow-hidden rounded-xl border shadow-2xl"
        style={{
          background: "var(--bg-surface)",
          borderColor: "var(--border-strong)",
          color: "var(--text-primary)",
        }}
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div
          className="flex shrink-0 items-center justify-between border-b px-4 py-3"
          style={{ borderColor: "var(--border-subtle)" }}
        >
          <div className="flex items-center gap-2">
            <Wand2 size={16} style={{ color: "var(--accent)" }} />
            <span className="text-sm font-semibold">创作沉淀向导</span>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="rounded border p-1 hover:bg-[var(--bg-hover)]"
            style={{ borderColor: "var(--border-default)" }}
            title="关闭 (Esc)"
            aria-label="关闭沉淀向导"
          >
            <X size={14} />
          </button>
        </div>

        {/* Mode Switcher */}
        <div
          className="grid shrink-0 grid-cols-2 gap-2 border-b px-4 py-2.5 text-xs"
          style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
        >
          <button
            type="button"
            onClick={() => {
              setMode("skill");
              setErrorMsg(null);
            }}
            className="flex items-center justify-center gap-1.5 rounded-lg border px-3 py-2 font-medium transition-colors"
            style={
              mode === "skill"
                ? {
                    borderColor: "var(--accent-border)",
                    background: "var(--accent-soft)",
                    color: "var(--accent)",
                  }
                : {
                    borderColor: "var(--border-default)",
                    color: "var(--text-secondary)",
                  }
            }
          >
            <Sparkles size={14} />
            <span>沉淀为 Skill · 热加载</span>
          </button>
          <button
            type="button"
            onClick={() => {
              setMode("prompt_app");
              setErrorMsg(null);
            }}
            className="flex items-center justify-center gap-1.5 rounded-lg border px-3 py-2 font-medium transition-colors"
            style={
              mode === "prompt_app"
                ? {
                    borderColor: "var(--accent-border)",
                    background: "var(--accent-soft)",
                    color: "var(--accent)",
                  }
                : {
                    borderColor: "var(--border-default)",
                    color: "var(--text-secondary)",
                  }
            }
          >
            <Blocks size={14} />
            <span>保存为 Prompt App 模板</span>
          </button>
        </div>

        {/* Body */}
        <div className="min-h-0 flex-1 overflow-y-auto p-4 text-xs">
          {errorMsg && (
            <div
              className="mb-3 rounded-lg border px-3 py-2 text-[11px]"
              style={{
                borderColor: "var(--danger)",
                background: "rgba(239, 68, 68, 0.1)",
                color: "var(--danger)",
              }}
            >
              {errorMsg}
            </div>
          )}

          {mode === "skill" ? (
            <form onSubmit={handleDistillSkill} className="space-y-3.5">
              <div
                className="rounded-lg border px-3 py-2 text-[11px] leading-relaxed"
                style={{
                  borderColor: "var(--border-subtle)",
                  background: "var(--bg-canvas)",
                  color: "var(--text-secondary)",
                }}
              >
                基于当前会话的历史步骤，让 Agent 自动提炼可复用的 <code className="mono">SKILL.md</code>{" "}
                或脚本并立即热加载到技能目录中。
              </div>

              {!sessionId && (
                <div
                  className="rounded-lg border px-3 py-2 text-[11px]"
                  style={{
                    borderColor: "var(--warning, #f59e0b)",
                    color: "var(--warning, #f59e0b)",
                  }}
                >
                  当前未选中会话，无法执行会话蒸馏。你可以切换到「保存为 Prompt App 模板」直接沉淀提示词。
                </div>
              )}

              <div>
                <label
                  htmlFor="distill-goal-input"
                  className="mb-1.5 block text-[11px] font-medium"
                  style={{ color: "var(--text-secondary)" }}
                >
                  技能目标 / 沉淀说明 *
                </label>
                <textarea
                  id="distill-goal-input"
                  rows={4}
                  required
                  value={goal}
                  onChange={(e) => setGoal(e.target.value)}
                  placeholder="例如：将本次数据库迁移检查与回滚流程沉淀为可复用技能，包含前置校验与 dry-run 步骤"
                  className="w-full rounded-lg border px-3 py-2 leading-relaxed"
                  style={{
                    borderColor: "var(--border-default)",
                    background: "var(--bg-input)",
                  }}
                />
              </div>

              <div>
                <span
                  className="mb-1.5 block text-[11px] font-medium"
                  style={{ color: "var(--text-secondary)" }}
                >
                  安装作用域
                </span>
                <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                  <button
                    type="button"
                    onClick={() => setGlobalScope(false)}
                    className="flex items-start gap-2 rounded-lg border p-2.5 text-left transition-colors"
                    style={
                      !globalScope
                        ? {
                            borderColor: "var(--accent-border)",
                            background: "var(--accent-soft)",
                          }
                        : {
                            borderColor: "var(--border-default)",
                            background: "var(--bg-canvas)",
                          }
                    }
                  >
                    <FolderGit2
                      size={15}
                      className="mt-0.5 shrink-0"
                      style={{ color: !globalScope ? "var(--accent)" : "var(--text-muted)" }}
                    />
                    <div>
                      <div className="font-medium">项目技能</div>
                      <div className="mt-0.5 text-[10px]" style={{ color: "var(--text-muted)" }}>
                        写入当前工作区 <code className="mono">.agents/skills/</code>
                      </div>
                    </div>
                  </button>

                  <button
                    type="button"
                    onClick={() => setGlobalScope(true)}
                    className="flex items-start gap-2 rounded-lg border p-2.5 text-left transition-colors"
                    style={
                      globalScope
                        ? {
                            borderColor: "var(--accent-border)",
                            background: "var(--accent-soft)",
                          }
                        : {
                            borderColor: "var(--border-default)",
                            background: "var(--bg-canvas)",
                          }
                    }
                  >
                    <Globe
                      size={15}
                      className="mt-0.5 shrink-0"
                      style={{ color: globalScope ? "var(--accent)" : "var(--text-muted)" }}
                    />
                    <div>
                      <div className="font-medium">全局技能</div>
                      <div className="mt-0.5 text-[10px]" style={{ color: "var(--text-muted)" }}>
                        写入用户全局技能目录，所有项目可用
                      </div>
                    </div>
                  </button>
                </div>
              </div>

              <div
                className="flex items-center justify-end gap-2 border-t pt-3"
                style={{ borderColor: "var(--border-subtle)" }}
              >
                <button
                  type="button"
                  onClick={onClose}
                  className="rounded-lg border px-3 py-1.5 hover:bg-[var(--bg-hover)]"
                  style={{ borderColor: "var(--border-default)" }}
                >
                  取消
                </button>
                <button
                  type="submit"
                  disabled={distilling || !sessionId || !goal.trim()}
                  className="inline-flex items-center gap-1.5 rounded-lg px-3.5 py-1.5 font-medium text-white disabled:opacity-50"
                  style={{ background: "var(--accent)" }}
                >
                  {distilling ? (
                    <Loader2 size={13} className="animate-spin" />
                  ) : (
                    <Sparkles size={13} />
                  )}
                  <span>提取并热加载技能</span>
                </button>
              </div>
            </form>
          ) : (
            <form
              onSubmit={(e) => {
                e.preventDefault();
                persistPromptApp(false);
              }}
              className="space-y-3.5"
            >
              <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
                <div>
                  <label
                    htmlFor="prompt-app-name"
                    className="mb-1 block text-[11px] font-medium"
                    style={{ color: "var(--text-secondary)" }}
                  >
                    模板名称 *
                  </label>
                  <input
                    id="prompt-app-name"
                    required
                    value={appName}
                    onChange={(e) => setAppName(e.target.value)}
                    placeholder="例如：PR 变更摘要与风险检查"
                    className="w-full rounded-lg border px-2.5 py-1.5"
                    style={{
                      borderColor: "var(--border-default)",
                      background: "var(--bg-input)",
                    }}
                  />
                </div>
                <div>
                  <label
                    htmlFor="prompt-app-desc"
                    className="mb-1 block text-[11px] font-medium"
                    style={{ color: "var(--text-secondary)" }}
                  >
                    模板简介
                  </label>
                  <input
                    id="prompt-app-desc"
                    value={appDesc}
                    onChange={(e) => setAppDesc(e.target.value)}
                    placeholder="简短描述适用场景"
                    className="w-full rounded-lg border px-2.5 py-1.5"
                    style={{
                      borderColor: "var(--border-default)",
                      background: "var(--bg-input)",
                    }}
                  />
                </div>
              </div>

              <label className="block">
                模板分类（可选）
                <select value={appCategory} onChange={(e) => setAppCategory(e.target.value)}
                  className="mt-1 block w-full rounded-lg border border-[var(--border-default)] bg-[var(--bg-input)] px-2.5 py-1.5">
                  <option value="">未分类</option>
                  {templateCategories.map((topic) => <option key={topic}>{topic}</option>)}
                </select>
              </label>

              <div>
                <label
                  htmlFor="prompt-app-template"
                  className="mb-1 block text-[11px] font-medium"
                  style={{ color: "var(--text-secondary)" }}
                >
                  提示词模板 *（使用 <code className="mono">{"{{变量名}}"}</code> 定义表单参数）
                </label>
                <textarea
                  id="prompt-app-template"
                  rows={6}
                  required
                  value={appTemplate}
                  onChange={(e) => setAppTemplate(e.target.value)}
                  placeholder="例如：请审查 {{目标文件}} 的并发安全性，重点关注 {{关注点}}。"
                  className="mono w-full rounded-lg border px-3 py-2 text-[11px] leading-relaxed"
                  style={{
                    borderColor: "var(--border-default)",
                    background: "var(--bg-input)",
                  }}
                />
              </div>

              <div
                className="rounded-lg border px-3 py-2"
                style={{
                  borderColor: "var(--border-subtle)",
                  background: "var(--bg-canvas)",
                }}
              >
                <div
                  className="mb-1.5 text-[11px] font-medium"
                  style={{ color: "var(--text-secondary)" }}
                >
                  自动识别的表单字段 ({detectedFields.length})
                </div>
                {detectedFields.length === 0 ? (
                  <div className="text-[11px]" style={{ color: "var(--text-muted)" }}>
                    暂未检测到 <code className="mono">{"{{变量名}}"}</code> 占位符，将作为固定提示词模板保存。
                  </div>
                ) : (
                  <div className="flex flex-wrap gap-1.5">
                    {detectedFields.map((f) => (
                      <span
                        key={f.key}
                        className="mono inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px]"
                        style={{
                          borderColor: "var(--border-default)",
                          background: "var(--bg-surface)",
                        }}
                      >
                        <span>{f.label}</span>
                        <span style={{ color: "var(--text-muted)" }}>({f.type})</span>
                      </span>
                    ))}
                  </div>
                )}
              </div>

              <div
                className="flex flex-wrap items-center justify-end gap-2 border-t pt-3"
                style={{ borderColor: "var(--border-subtle)" }}
              >
                <button
                  type="button"
                  onClick={onClose}
                  className="rounded-lg border px-3 py-1.5 hover:bg-[var(--bg-hover)]"
                  style={{ borderColor: "var(--border-default)" }}
                >
                  取消
                </button>
                <button
                  type="button"
                  onClick={() => persistPromptApp(true)}
                  className="inline-flex items-center gap-1.5 rounded-lg border px-3 py-1.5 font-medium hover:bg-[var(--bg-hover)]"
                  style={{
                    borderColor: "var(--accent-border)",
                    color: "var(--accent)",
                  }}
                >
                  <Blocks size={13} />
                  <span>保存并打开 Prompt Apps</span>
                </button>
                <button
                  type="submit"
                  className="inline-flex items-center gap-1.5 rounded-lg px-3.5 py-1.5 font-medium text-white"
                  style={{ background: "var(--accent)" }}
                >
                  <span>保存模板</span>
                </button>
              </div>
            </form>
          )}
        </div>
      </div>
    </div>,
    document.body,
  );
};
