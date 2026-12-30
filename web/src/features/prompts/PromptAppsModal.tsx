import { FavoriteButton, useToolShelf, type ShelfItem } from "../../components/ToolShelf";
import { enhancerTemplate } from "./enhancer";
import { library, inferFields, recipeCategories, recipeSource, templateCategories, templateParts } from "./library";
import React, { useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { ArrowRight, Blocks, Plus, Send, Sparkles, Trash2, X } from "lucide-react";
import { copyText } from "../../utils/clipboard";
import { useAppStore } from "../../stores/app";

export type PromptFieldType = "text" | "textarea" | "select" | "multiselect";

export interface PromptAppField {
  key: string;
  label: string;
  type: PromptFieldType;
  placeholder?: string;
  required?: boolean;
  defaultValue?: string;
  options?: string[];
}

export interface PromptAppRecipe {
  id: string;
  name: string;
  description: string;
  category?: string;
  alsoIn?: string;
  author?: string;
  collection?: string;
  original?: string;
  sourceUrl?: string;
  followUp?: string;
  builtin?: boolean;
  skill?: string;
  mode?: string;
  template: string;
  fields: PromptAppField[];
}

export interface PromptAppsModalProps {
  sessionId: string | null;
  initialTemplate?: string;
  open: boolean;
  onClose: () => void;
  onRun: (prompt: string, opts?: { model?: string; mode?: string; autoSend?: boolean }) => void;
  onInsert?: (prompt: string) => void;
  availableSkills?: Array<{ name: string; description?: string }>;
}

const STORAGE_KEY = "praxis-prompt-apps-v1";

function loadCustomRecipes(): PromptAppRecipe[] {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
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

function saveCustomRecipes(items: PromptAppRecipe[]): string | null {
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(items));
    return null;
  } catch (err) {
    return err instanceof Error ? err.message : "本地存储写入失败";
  }
}

function initialValuesForRecipe(recipe: PromptAppRecipe): Record<string, string> {
  const vals: Record<string, string> = {};
  for (const f of recipe.fields) {
    vals[f.key] = f.defaultValue ?? (f.type === "select" && f.options?.[0] ? f.options[0] : "");
  }
  return vals;
}

// Build the preview and the inserted text from the same token sequence. A user's
// value may itself contain template syntax and must not be substituted twice.
function partsFor(recipe: PromptAppRecipe, values: Record<string, string>) {
  const skill = values.skill && values.skill !== "无" ? values.skill : recipe.skill;
  const prefix = skill ? `$${skill} ` : "";
  const body = recipe.template.includes("{{skill_prefix}}") ? recipe.template : prefix + recipe.template;
  return templateParts(body).map(({ key, text: part }) => {
    const field = key ? recipe.fields.find((f) => f.key === key) : undefined;
    const text = field ? values[key]?.trim() || "" : key === "skill_prefix" ? prefix : part;
    return { field, text };
  });
}

export const PromptAppsModal: React.FC<PromptAppsModalProps> = ({
  open,
  sessionId,
  initialTemplate,
  onClose,
  onRun,
  onInsert,
  availableSkills = [],
}) => {
  const pushToast = useAppStore((s) => s.pushToast);
  const fieldsContainerRef = useRef<HTMLDivElement | null>(null);
  const [customRecipes, setCustomRecipes] = useState<PromptAppRecipe[]>(() => loadCustomRecipes());
  const allRecipes = useMemo(() => [...library, ...customRecipes], [customRecipes]);

  const shelf = useToolShelf<ShelfItem>("prompts");
  const [list, setList] = useState("全部");
  const [query, setQuery] = useState("");
  const [collection, setCollection] = useState("");
  const [category, setCategory] = useState("");
  const [author, setAuthor] = useState("");
  const { visible, categories, authors, sources } = useMemo(() => {
    const sources = new Map<string, number>();
    const terms = query.trim().toLowerCase().split(/\s+/);
    const categories = new Map<string, number>();
    const authors = new Map<string, number>();
    const subset = list === "全部" ? allRecipes : (list === "收藏" ? shelf.favorites : shelf.recent)
      .flatMap(item => allRecipes.filter(r => r.id === item.id));
    const visible = subset.filter((r) => {
      const source = recipeSource(r);
      const topics = recipeCategories(r);
      const matchesAuthor = !author || author === r.author;
      const matchesTopic = !category || topics.includes(category);
      if (matchesAuthor && matchesTopic) sources.set(source, (sources.get(source) ?? 0) + 1);
      if (collection && source !== collection) return false;
      if (matchesAuthor) {
        for (const topic of topics) categories.set(topic, (categories.get(topic) ?? 0) + 1);
      }
      if (matchesTopic && r.author) authors.set(r.author, (authors.get(r.author) ?? 0) + 1);
      if (!matchesAuthor || !matchesTopic) return false;
      if (!terms[0]) return true;
      const text = [r.name, r.author, ...topics, source, r.description, r.template, r.original, r.sourceUrl, r.followUp]
        .join(" ")
        .toLowerCase();
      return terms.every((term) => text.includes(term));
    });
    return { visible, categories, authors, sources };
  }, [query, collection, category, author, allRecipes, list, shelf.favorites, shelf.recent]);
  const [selectedId, setSelectedId] = useState<string>(library[0].id);
  const [values, setValues] = useState<Record<string, string>>(() =>
    initialValuesForRecipe(library[0]),
  );

  const [creating, setCreating] = useState(Boolean(initialTemplate));
  const openEnhancer = (source?:string) => {
    if (!sessionId) return;
    const store=useAppStore.getState();
    store.setBtwOpen(sessionId,true,"optimize",source ?? (store.drafts[sessionId]?.text || undefined));
    onClose();
  };
  const [newName, setNewName] = useState("");
  const [newCategory, setNewCategory] = useState("");
  const [newDesc, setNewDesc] = useState("");
  const [newSkill, setNewSkill] = useState("");
  const [newMode, setNewMode] = useState("");
  const [newFieldsRaw, setNewFieldsRaw] = useState("");
  const [newTemplate, setNewTemplate] = useState<string>(initialTemplate ?? "请处理 {{目标对象}}。\n补充要求：{{补充说明}}");

  useEffect(() => {
    const reload = (e?: Event) => {
      const updated = loadCustomRecipes();
      setCustomRecipes(updated);
      const createdId = (e as CustomEvent<{ id?: string }> | undefined)?.detail?.id;
      if (createdId) {
        const found = updated.find((r) => r.id === createdId);
        if (found) {
          setCreating(false);
          resetFilters("我的模板");
          setSelectedId(found.id);
          setValues(initialValuesForRecipe(found));
        }
      }
    };
    window.addEventListener("praxis:prompt-apps-updated", reload);
    return () => window.removeEventListener("praxis:prompt-apps-updated", reload);
  }, []);

  useEffect(() => {
    if (open) {
      setCustomRecipes(loadCustomRecipes());
    }
  }, [open]);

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

  const activeRecipe = visible.find((r) => r.id === selectedId) ?? visible[0];
  useEffect(() => {
    if (activeRecipe && activeRecipe.id !== selectedId) {
      setSelectedId(activeRecipe.id);
      setValues(initialValuesForRecipe(activeRecipe));
    }
  }, [activeRecipe, selectedId]);

  const selectRecipe = (recipe: PromptAppRecipe) => {
    setCreating(false);
    setSelectedId(recipe.id);
    setValues(initialValuesForRecipe(recipe));
    requestAnimationFrame(() =>
      fieldsContainerRef.current
        ?.querySelector<HTMLElement>("[data-missing=true]")
        ?.focus({ preventScroll: true }),
    );
  };

  function resetFilters(nextCollection = "") {
    setList("全部");
    setCollection(nextCollection);
    setCategory("");
    setAuthor("");
    setQuery("");
    setCreating(false);
  }

  const copyExcerpt = async (text: string) => {
    if (await copyText(text)) pushToast("ok", "已复制到剪贴板");
    else pushToast("error", "复制失败，请手动选择文字复制");
  };

  const resolvedFields = useMemo(() => {
    if (!activeRecipe) return [];
    return activeRecipe.fields.map((f) => {
      if (f.key === "skill" && f.type === "select") {
        const opts = ["无", ...availableSkills.map((s) => s.name)];
        return { ...f, options: Array.from(new Set(opts)) };
      }
      return f;
    });
  }, [activeRecipe, availableSkills]);

  const parts = useMemo(() => activeRecipe ? partsFor(activeRecipe, values) : [], [activeRecipe, values]);
  const renderedPrompt = parts
    .map((part) => (part.field?.required && !part.text ? "（未填写）" : part.text))
    .join("")
    .trim();

  const missingFields = resolvedFields.filter((f) => f.required && !values[f.key]?.trim());
  const focusField = (key: string) => {
    const el = fieldsContainerRef.current?.querySelector<HTMLElement>(
      `[data-field-key="${CSS.escape(key)}"]`,
    );
    el?.focus();
    el?.scrollIntoView({ block: "nearest" });
  };
  const toggleMultiselectOption = (key: string, opt: string) => {
    const current = (values[key] ?? "")
      .split(/[,，]/)
      .map((s) => s.trim())
      .filter(Boolean);
    const exists = current.includes(opt);
    const next = exists ? current.filter((x) => x !== opt) : [...current, opt];
    setValues((prev) => ({ ...prev, [key]: next.join(", ") }));
  };

  const handleSaveCustom = (e: React.FormEvent) => {
    e.preventDefault();
    if (!newName.trim() || !newTemplate.trim()) return;
    const fields: PromptAppField[] = newFieldsRaw
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter(Boolean)
      .map((line) => {
        const [k, lbl, tp, rule] = line.split(":").map((s) => s.trim());
        const key = k || "input";
        const type: PromptFieldType = tp === "textarea" || tp === "select" ? tp : "text";
        return {
          key,
          label: lbl || key,
          type,
          required: rule !== "optional" && rule !== "可选",
        };
      });

    const detected = inferFields(newTemplate);
    const linked = detected.map((f) => ({
      ...f,
      ...fields.find((other) => other.key === f.key),
    }));
    const created: PromptAppRecipe = {
      id: `custom-${Date.now()}`,
      name: newName.trim(),
      category: newCategory || undefined,
      description: newDesc.trim() || "自定义工作流模板",
      skill: newSkill.trim() || undefined,
      mode: newMode.trim() || undefined,
      template: newTemplate.trim(),
      fields: linked,
    };

    const next = [...customRecipes, created];
    const saveErr = saveCustomRecipes(next);
    if (saveErr) {
      pushToast("error", `保存模板失败: ${saveErr}`);
      return;
    }
    setCustomRecipes(next);
    setCreating(false);
    setNewName("");
    setNewCategory("");
    setNewDesc("");
    setNewSkill("");
    setNewMode("");
    resetFilters("我的模板");
    selectRecipe(created);
    pushToast("ok", `已保存自定义模板「${created.name}」`);
  };

  const changeCategory = (id: string, value: string) => {
    const next = customRecipes.map((r) => r.id === id ? { ...r, category: value || undefined } : r);
    const error = saveCustomRecipes(next);
    if (error) return pushToast("error", `保存分类失败: ${error}`);
    setCustomRecipes(next);
    resetFilters("我的模板");
    pushToast("ok", "已更新模板分类");
  };

  const handleDeleteCustom = (id: string) => {
    const next = customRecipes.filter((r) => r.id !== id);
    const saveErr = saveCustomRecipes(next);
    if (saveErr) {
      pushToast("error", `删除模板失败: ${saveErr}`);
      return;
    }
    setCustomRecipes(next);
    if (selectedId === id) {
      resetFilters(next.length ? "我的模板" : "");
      selectRecipe(next[0] ?? library[0]);
    }
  };

  const runOpts = useMemo(() => {
    const mode = activeRecipe?.mode;
    return mode ? { mode } : undefined;
  }, [activeRecipe]);

  const validateRequiredFields = (): boolean => {
    const missing = missingFields;
    if (missing.length === 0) return true;
    pushToast("warn", `请填写必填项：${missing.map((f) => f.label).join("、")}`);
    focusField(missing[0].key);
    return false;
  };

  const handleInsertToComposer = () => {
    if (!renderedPrompt || !validateRequiredFields()) return;
    if (activeRecipe) shelf.remember({ id:activeRecipe.id, name:activeRecipe.name });
    if (onInsert) {
      onInsert(renderedPrompt);
    } else {
      onRun(renderedPrompt, { ...runOpts, autoSend: false });
    }
    onClose();
  };

  const handleSendDirectly = () => {
    if (!renderedPrompt || !validateRequiredFields()) return;
    if (activeRecipe) shelf.remember({ id:activeRecipe.id, name:activeRecipe.name });
    onRun(renderedPrompt, { ...runOpts, autoSend: true });
    onClose();
  };

  if (!open || typeof document === "undefined") {
    return null;
  }

  return createPortal(
    <div
      role="dialog"
      aria-modal="true"
      aria-label="提示词库"
      className="fixed inset-0 z-[105] flex items-center justify-center bg-black/70 p-3 backdrop-blur-xs sm:p-6"
      onClick={onClose}
    >
      <div
        className="praxis-animate-in flex h-[84dvh] max-h-[760px] w-full max-w-5xl flex-col overflow-hidden rounded-xl border shadow-2xl"
        style={{
          background: "var(--bg-surface)",
          borderColor: "var(--border-strong)",
          color: "var(--text-primary)",
        }}
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div
          className="flex shrink-0 items-center justify-between gap-1 border-b px-2 py-2 sm:px-4"
          style={{ borderColor: "var(--border-subtle)" }}
        >
          <div className="flex items-center gap-2">
            <button
              type="button"
              className="flex min-h-9 items-center gap-1 rounded-lg px-2 text-xs font-medium aria-pressed:bg-[var(--accent-soft)] aria-pressed:text-[var(--accent)] sm:text-sm"
              aria-pressed={!creating}
              onClick={() => setCreating(false)}
            >
              <Blocks size={15} />
              提示词库
            </button>
            {sessionId && (
              <button
                type="button"
                className="flex min-h-9 items-center gap-1 rounded-lg px-2 text-xs font-medium aria-pressed:bg-[var(--accent-soft)] aria-pressed:text-[var(--accent)] sm:text-sm"
                onClick={() => openEnhancer()}
              >
                <Sparkles size={15} />
                提示词优化器
              </button>
            )}
          </div>
          <button
            type="button"
            onClick={onClose}
            className="rounded border p-1 hover:bg-[var(--bg-hover)]"
            style={{ borderColor: "var(--border-default)" }}
            title="关闭 (Esc)"
            aria-label="关闭 Prompt Apps"
          >
            <X size={14} />
          </button>
        </div>

        <div className="grid min-h-0 flex-1 grid-cols-[minmax(0,1fr)] grid-rows-[auto_minmax(0,1fr)] md:grid-cols-[308px_minmax(0,1fr)] md:grid-rows-none">
          {/* Left recipe list */}
          <div
            className="flex max-h-[38dvh] min-h-0 min-w-0 flex-col border-b md:max-h-none md:border-r md:border-b-0"
            style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
          >
            <div className="flex items-center justify-between px-3 py-2 text-[11px]">
              <span className="font-semibold" style={{ color: "var(--text-secondary)" }}>
                模板 ({visible.length}/{allRecipes.length})
              </span>
              {(query || category || author || collection) && (
                <button type="button" className="text-[var(--accent)] hover:underline" onClick={() => resetFilters()}>
                  清空筛选
                </button>
              )}
              <button
                type="button"
                onClick={() => {
                  setNewCategory(category === "未分类" ? "" : category);
                  setCreating(true);
                }}
                className="inline-flex items-center gap-1 rounded px-2 py-0.5 font-medium hover:bg-[var(--bg-hover)]"
                style={{ color: "var(--accent)" }}
              >
                <Plus size={12} />
                <span>新建模板</span>
              </button>
            </div>

            <div className="mb-2 grid grid-cols-2 gap-1.5 px-2 text-xs">
              <div className="col-span-2 flex gap-1">
                {["全部", "收藏", "最近使用"].map(name => <button type="button" key={name} aria-pressed={list === name}
                  className="min-h-8 flex-1 rounded-md hover:bg-[var(--bg-hover)] aria-pressed:bg-[var(--accent-soft)] aria-pressed:text-[var(--accent)]"
                  onClick={() => {setList(name); setCreating(false);}}>{name}</button>)}
              </div>
              <input
                type="search"
                placeholder="搜索作者、分类、模板或原文"
                aria-label="搜索模板"
                value={query}
                onChange={(e) => { setQuery(e.target.value); setCreating(false); }}
                className="col-span-2 min-w-0 rounded-md border border-[var(--border-default)] bg-[var(--bg-input)] px-2 py-2"
              />
              <select
                value={category}
                aria-label="模板分类"
                className="col-span-2 min-w-0 rounded-md border border-[var(--border-default)] bg-[var(--bg-surface)] px-1.5 py-1.5"
                onChange={(e) => { setCategory(e.target.value); setCreating(false); }}
              >
                <option value="">全部分类 · 按用途查找</option>
                {[...categories].map(([name, count]) => (
                  <option key={name} value={name}>{name} ({count})</option>
                ))}
              </select>
              <select
                aria-label="模板来源"
                value={collection}
                className="min-w-0 rounded-md border border-[var(--border-default)] bg-[var(--bg-surface)] px-1.5 py-1.5"
                onChange={(e) => { setCollection(e.target.value); setCreating(false); }}
              >
                <option value="">全部来源</option>
                {[...sources].map(([name, count]) => (
                  <option key={name} value={name}>{name} ({count})</option>
                ))}
              </select>
              <select
                value={author}
                aria-label="模板作者"
                disabled={!authors.size}
                className="min-w-0 rounded-md border border-[var(--border-default)] bg-[var(--bg-surface)] px-1.5 py-1.5 disabled:opacity-60"
                onChange={(e) => { setAuthor(e.target.value); setCreating(false); }}
              >
                <option value="">{authors.size ? "全部作者" : "无个人署名"}</option>
                {[...authors.keys()].sort((a, b) => a.localeCompare(b, "en")).map((name) => (
                  <option key={name} value={name}>{name} ({authors.get(name)})</option>
                ))}
              </select>
            </div>
            <div className="flex-1 space-y-1 overflow-y-auto px-2 pb-2 text-xs">
              {!visible.length && <p className="p-2">没有匹配的模板</p>}
              {visible.map((r) => {
                const active = !creating && activeRecipe?.id === r.id;
                return (
                  <div
                    key={r.id}
                    className="group flex items-start justify-between gap-1 rounded-lg border p-2 transition-colors"
                    style={{
                      borderColor: active ? "var(--accent-border)" : "transparent",
                      background: active ? "var(--accent-soft)" : "transparent",
                    }}
                  >
                    <button
                      type="button"
                      onClick={() => selectRecipe(r)}
                      className="min-w-0 flex-1 text-left"
                    >
                      <div className="flex items-center gap-1.5">
                        <Sparkles
                          size={12}
                          className="shrink-0"
                          style={{ color: active ? "var(--accent)" : "var(--text-muted)" }}
                        />
                        <span
                          className="truncate font-medium"
                          style={{ color: active ? "var(--accent)" : "var(--text-primary)" }}
                        >
                          {r.name}
                        </span>
                      </div>
                      <div className="mt-1 flex items-center gap-2 text-[11px]">
                        <span className="shrink-0 rounded bg-[var(--accent-soft)] px-1.5 py-0.5 text-[var(--accent)]">
                          {category || r.category || "未分类"}
                        </span>
                        <span className="truncate text-[var(--text-secondary)]">
                          {r.author ?? recipeSource(r)}
                        </span>
                      </div>
                      {!r.author && <div className="mt-1 line-clamp-2 text-[11px] text-[var(--text-muted)]">{r.description}</div>}
                    </button>
                    <FavoriteButton name={r.name} active={shelf.has(r.id)} onToggle={()=>shelf.favorite({id:r.id,name:r.name}, !shelf.has(r.id))}/>
                    {!r.builtin && (
                      <button
                        type="button"
                        onClick={() => handleDeleteCustom(r.id)}
                        className="shrink-0 rounded p-1 opacity-60 hover:bg-[var(--bg-hover)] hover:opacity-100"
                        style={{ color: "var(--danger)" }}
                        title="删除自定义模板"
                      >
                        <Trash2 size={12} />
                      </button>
                    )}
                  </div>
                );
              })}
            </div>
          </div>

          {/* Right form or creator */}
          <div className="flex min-h-0 min-w-0 flex-col overflow-y-auto p-4 text-xs">
            {creating ? (
              <form onSubmit={handleSaveCustom} className="space-y-3">
                <div className="flex items-center justify-between">
                  <h3 className="text-sm font-semibold">新建自定义工作流模板</h3>
                  <button
                    type="button"
                    onClick={() => setCreating(false)}
                    className="rounded border px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
                    style={{ borderColor: "var(--border-default)" }}
                  >
                    返回
                  </button>
                </div>

                <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                  <div>
                    <label className="mb-1 block text-[11px]" style={{ color: "var(--text-secondary)" }}>
                      模板名称 *
                    </label>
                    <input
                      required
                      value={newName}
                      onChange={(e) => setNewName(e.target.value)}
                      placeholder="例如：API 接口重构审查"
                      className="w-full rounded border px-2.5 py-1.5"
                      style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
                    />
                  </div>
                  <div>
                    <label className="mb-1 block text-[11px]" style={{ color: "var(--text-secondary)" }}>
                      简介
                    </label>
                    <input
                      value={newDesc}
                      onChange={(e) => setNewDesc(e.target.value)}
                      placeholder="简短说明适用场景"
                      className="w-full rounded border px-2.5 py-1.5"
                      style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
                    />
                  </div>
                </div>

                <label className="block">
                  模板分类（可选）
                  <select value={newCategory} onChange={(e) => setNewCategory(e.target.value)}
                    className="mt-1 block w-full rounded border border-[var(--border-default)] bg-[var(--bg-input)] px-2.5 py-1.5">
                    <option value="">未分类</option>
                    {templateCategories.map((topic) => <option key={topic}>{topic}</option>)}
                  </select>
                </label>

                <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                  <div>
                    <label className="mb-1 block text-[11px]" style={{ color: "var(--text-secondary)" }}>
                      绑定 Skill（可选）
                    </label>
                    <input
                      value={newSkill}
                      onChange={(e) => setNewSkill(e.target.value)}
                      placeholder="例如：code-review（自动附加 $code-review）"
                      className="w-full rounded border px-2.5 py-1.5"
                      style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
                    />
                  </div>
                  <div>
                    <label className="mb-1 block text-[11px]" style={{ color: "var(--text-secondary)" }}>
                      默认模式（可选）
                    </label>
                    <select
                      value={newMode}
                      onChange={(e) => setNewMode(e.target.value)}
                      className="w-full rounded border px-2.5 py-1.5"
                      style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
                    >
                      <option value="">跟随当前会话</option>
                      <option value="plan">plan</option>
                      <option value="build">build</option>
                    </select>
                  </div>
                </div>

                <div>
                  <label className="mb-1 block text-[11px]" style={{ color: "var(--text-secondary)" }}>
                    高级选项 · 自定义字段标签（留空自动识别，每行一个{" "}
                    <code className="mono">key:显示名称:text|textarea</code>，可选字段在末尾加{" "}
                    <code>:optional</code>）
                  </label>
                  <textarea
                    rows={3}
                    value={newFieldsRaw}
                    onChange={(e) => setNewFieldsRaw(e.target.value)}
                    className="mono w-full rounded border px-2.5 py-1.5"
                    style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
                  />
                </div>

                <div>
                  <label className="mb-1 block text-[11px]" style={{ color: "var(--text-secondary)" }}>
                    提示词模板 *（使用 <code className="mono">{"{{key}}"}</code> 引用字段）
                  </label>
                  <div className="mb-2 flex flex-wrap gap-1 text-xs">
                    {inferFields(newTemplate).map((f) => (
                      <mark className="rounded bg-[var(--warn-soft)] p-1 text-[var(--warn)]" key={f.key}>
                        {f.key}
                      </mark>
                    ))}
                  </div>
                  <textarea
                    required
                    rows={5}
                    value={newTemplate}
                    onChange={(e) => setNewTemplate(e.target.value)}
                    className="mono w-full rounded border px-2.5 py-1.5"
                    style={{ borderColor: "var(--border-default)", background: "var(--bg-input)" }}
                  />
                </div>

                <div className="flex justify-end gap-2">
                  <button
                    type="submit"
                    className="inline-flex items-center gap-1 rounded px-3 py-1.5 font-medium"
                    style={{ background: "var(--accent)", color: "var(--text-inverse)" }}
                  >
                    <Plus size={13} />
                    <span>保存模板</span>
                  </button>
                </div>
              </form>
            ) : activeRecipe ? (
              <div key={activeRecipe.id} className="flex min-w-0 grow flex-col gap-3">
                <div>
                  <div className="flex flex-wrap items-center gap-2">
                    <h3 className="text-sm font-semibold">{activeRecipe.name}</h3>
                    {activeRecipe.mode && (
                      <span
                        className="mono rounded px-1.5 py-0.5 text-[10px]"
                        style={{ background: "var(--accent-soft)", color: "var(--accent)" }}
                      >
                        mode: {activeRecipe.mode}
                      </span>
                    )}
                    {activeRecipe.skill && (
                      <span
                        className="mono rounded px-1.5 py-0.5 text-[10px]"
                        style={{ background: "var(--signal-soft)", color: "var(--signal)" }}
                      >
                        ${activeRecipe.skill}
                      </span>
                    )}
                  </div>
                  <div className="mt-1.5 flex flex-wrap items-center gap-2 text-[12px]">
                    {activeRecipe.builtin ? recipeCategories(activeRecipe).map((topic) => (
                      <button key={topic} type="button" className="rounded bg-[var(--accent-soft)] px-2 py-0.5 text-[var(--accent)]"
                        title="筛选同类模板" onClick={() => setCategory(topic)}>
                        {topic}
                      </button>
                    )) : (
                      <select aria-label="修改模板分类" className="rounded border border-[var(--border-default)] bg-[var(--bg-surface)] p-1"
                        value={activeRecipe.category ?? ""} onChange={(e) => changeCategory(activeRecipe.id, e.target.value)}>
                        <option value="">未分类</option>
                        {templateCategories.map((topic) => <option key={topic}>{topic}</option>)}
                      </select>
                    )}
                    {activeRecipe.author ? (
                      <button type="button" className="font-medium hover:underline" title="筛选这位作者"
                        onClick={() => setAuthor(activeRecipe.author!)}>
                        {activeRecipe.author}
                      </button>
                    ) : activeRecipe.collection && <span>Praxis 整理</span>}
                  </div>
                  {missingFields.length > 0 && (
                    <div className="my-2 flex flex-wrap items-center gap-1 text-xs" aria-label="待填项">
                      还需填写 {missingFields.length} 项{" "}
                      {missingFields.map((f) => (
                        <button
                          key={f.key}
                          className="rounded bg-[var(--warn-soft)] px-2 py-1 text-[var(--warn)]"
                          onClick={() => focusField(f.key)}
                        >
                          {f.label}
                        </button>
                      ))}
                    </div>
                  )}
                  <p className="mt-0.5 text-[11px]" style={{ color: "var(--text-muted)" }}>
                    {activeRecipe.description}
                    {activeRecipe.original && " · 中文改写"}
                  </p>
                  {activeRecipe.original && (
                    <details className="mt-2 rounded-lg border border-[var(--border-subtle)] p-2">
                      <summary className="cursor-pointer font-medium text-[var(--accent)]">查看英文原文与出处</summary>
                      <div className="mt-2 flex items-center gap-4 text-[var(--accent)]">
                        <button type="button" onClick={() => void copyExcerpt(activeRecipe.original!)}>复制原文</button>
                        <a href={activeRecipe.sourceUrl} target="_blank" rel="noreferrer">打开来源 ↗</a>
                      </div>
                      <p className="mt-2 max-h-48 overflow-y-auto whitespace-pre-wrap break-words leading-relaxed" lang="en">
                        {activeRecipe.original}
                      </p>
                    </details>
                  )}
                </div>

                {/* Structured fields */}
                <div ref={fieldsContainerRef} className="space-y-3">
                  {resolvedFields.map((field) => {
                    const val = values[field.key] ?? "";
                    const requiredMark = field.required ? (
                      <span style={{ color: "var(--danger)" }}> *</span>
                    ) : null;
                    if (field.type === "multiselect" && field.options) {
                      const selectedSet = new Set(
                        val
                          .split(/[,，]/)
                          .map((s) => s.trim())
                          .filter(Boolean),
                      );
                      return (
                        <div key={field.key}>
                          <label
                            className="mb-1.5 block font-medium"
                            style={{ color: "var(--text-secondary)" }}
                          >
                            {field.label}
                            {requiredMark}
                          </label>
                          <div
                            data-field-key={field.key}
                            aria-label={field.label}
                            data-missing={!!field.required && !val.trim()}
                            tabIndex={-1}
                            className="flex flex-wrap gap-1.5"
                          >
                            {field.options.map((opt) => {
                              const checked = selectedSet.has(opt);
                              return (
                                <button
                                  key={opt}
                                  type="button"
                                  onClick={() => toggleMultiselectOption(field.key, opt)}
                                  className="rounded-md border px-2 py-1 text-[11px] transition-colors"
                                  style={
                                    checked
                                      ? {
                                          borderColor: "var(--accent-border)",
                                          background: "var(--accent-soft)",
                                          color: "var(--accent)",
                                        }
                                      : {
                                          borderColor: "var(--border-default)",
                                          background: "var(--bg-canvas)",
                                          color: "var(--text-secondary)",
                                        }
                                  }
                                >
                                  {checked ? "✓ " : ""}
                                  {opt}
                                </button>
                              );
                            })}
                          </div>
                        </div>
                      );
                    }

                    if (field.type === "select" && field.options) {
                      return (
                        <div key={field.key}>
                          <label
                            className="mb-1 block font-medium"
                            style={{ color: "var(--text-secondary)" }}
                          >
                            {field.label}
                            {requiredMark}
                          </label>
                          <select
                            data-field-key={field.key}
                            aria-label={field.label}
                            data-missing={!!field.required && !val.trim()}
                            required={field.required}
                            value={val}
                            onChange={(e) => setValues((prev) => ({ ...prev, [field.key]: e.target.value }))}
                            className="w-full rounded-md border px-2.5 py-1.5 text-xs"
                            style={{
                              borderColor: "var(--border-default)",
                              background: "var(--bg-input)",
                            }}
                          >
                            {field.options.map((opt) => (
                              <option key={opt} value={opt}>
                                {opt}
                              </option>
                            ))}
                          </select>
                        </div>
                      );
                    }

                    if (field.type === "textarea") {
                      return (
                        <div key={field.key}>
                          <label
                            className="mb-1 block font-medium"
                            style={{ color: "var(--text-secondary)" }}
                          >
                            {field.label}
                            {requiredMark}
                          </label>
                          <textarea
                            data-field-key={field.key}
                            aria-label={field.label}
                            data-missing={!!field.required && !val.trim()}
                            required={field.required}
                            rows={3}
                            value={val}
                            onChange={(e) => setValues((prev) => ({ ...prev, [field.key]: e.target.value }))}
                            placeholder={field.placeholder}
                            className="w-full rounded-md border px-2.5 py-1.5 text-xs"
                            style={{
                              borderColor: "var(--border-default)",
                              background: "var(--bg-input)",
                            }}
                          />
                        </div>
                      );
                    }

                    return (
                      <div key={field.key}>
                        <label className="mb-1 block font-medium" style={{ color: "var(--text-secondary)" }}>
                          {field.label}
                          {requiredMark}
                        </label>
                        <input
                          data-field-key={field.key}
                          aria-label={field.label}
                          data-missing={!!field.required && !val.trim()}
                          required={field.required}
                          value={val}
                          onChange={(e) => setValues((prev) => ({ ...prev, [field.key]: e.target.value }))}
                          placeholder={field.placeholder}
                          className="w-full rounded-md border px-2.5 py-1.5 text-xs"
                          style={{
                            borderColor: "var(--border-default)",
                            background: "var(--bg-input)",
                          }}
                        />
                      </div>
                    );
                  })}
                </div>

                {/* Live prompt preview */}
                <div className="mt-auto pt-2">
                  <div className="mb-1 text-[11px] font-medium" style={{ color: "var(--text-secondary)" }}>
                    生成提示词预览
                  </div>
                  <pre
                    className="mono max-h-36 overflow-y-auto whitespace-pre-wrap rounded-lg border p-2.5 text-[11px] leading-relaxed"
                    style={{
                      borderColor: "var(--border-subtle)",
                      background: "var(--bg-code)",
                      color: "var(--text-secondary)",
                    }}
                  >
                    {parts.map(({ field: f, text }, i) =>
                      f ? (
                        <button
                          type="button"
                          key={i}
                          onClick={() => focusField(f.key)}
                          className="rounded px-1 text-left"
                          style={{
                            color: text ? "var(--signal)" : "var(--warn)",
                            background: text ? "var(--signal-soft)" : "var(--warn-soft)",
                          }}
                        >
                          {text || `【${f.label}】`}
                        </button>
                      ) : (
                        text
                      ),
                    )}
                  </pre>
                </div>

                {activeRecipe.followUp && (
                  <div className="rounded-lg bg-[var(--accent-soft)] p-2.5 leading-relaxed">
                    <div className="mb-1 flex items-center justify-between font-medium text-[var(--accent)]">
                      再问一句
                      <button type="button" onClick={() => void copyExcerpt(activeRecipe.followUp!)}>复制追问</button>
                    </div>
                    {activeRecipe.followUp}
                  </div>
                )}

                {/* Footer actions */}
                <div className="flex flex-wrap items-center justify-end gap-2 pt-1">
                  {sessionId && (
                    <button
                      type="button"
                      className="inline-flex items-center gap-1 rounded-md border border-[var(--border-default)] px-3 py-1.5 text-[var(--accent)]"
                      onClick={() => {
                        if (!validateRequiredFields()) return;
                        openEnhancer(activeRecipe.template === enhancerTemplate ? values["原始提示词"] : renderedPrompt);
                      }}
                    >
                      <Sparkles size={13} />
                      用优化器打开
                    </button>
                  )}
                  <button
                    type="button"
                    onClick={onClose}
                    className="rounded-md border px-3 py-1.5 hover:bg-[var(--bg-hover)]"
                    style={{ borderColor: "var(--border-default)" }}
                  >
                    取消
                  </button>
                  <button
                    type="button"
                    onClick={handleInsertToComposer}
                    className="inline-flex items-center gap-1 rounded-md border px-3 py-1.5 font-medium hover:bg-[var(--bg-hover)]"
                    style={{
                      borderColor: "var(--accent-border)",
                      background: "var(--accent-soft)",
                      color: "var(--accent)",
                    }}
                  >
                    <ArrowRight size={13} />
                    <span>填入输入框</span>
                  </button>
                  <button
                    type="button"
                    onClick={handleSendDirectly}
                    className="inline-flex items-center gap-1 rounded-md px-3.5 py-1.5 font-medium"
                    style={{ background: "var(--accent)", color: "var(--text-inverse)" }}
                  >
                    <Send size={13} />
                    <span>{activeRecipe.template === enhancerTemplate ? "发送到当前会话" : "直接发送"}</span>
                  </button>
                </div>
              </div>
            ) : null}
          </div>
        </div>
      </div>
    </div>,
    document.body,
  );
};
