import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowDown, ArrowUp, Check, ChevronDown, RefreshCw, X } from "lucide-react";
import { rpc } from "../../rpc/connection";
import type { DefaultChange, WorkbenchDefaults } from "../../rpc/types.generated";
import { useAppStore } from "../../stores/app";

const timeoutLabels = {
  acp_connect_ms: "ACP 连接与配置",
  acp_commands_ms: "ACP 命令目录",
  acp_idle_ms: "ACP 对话空闲",
  acp_compact_ms: "ACP 压缩空闲",
  hook_ms: "Hook",
  shell_ms: "Shell",
  goal_check_ms: "目标检查",
};

const control = "flex h-9 min-w-0 items-center gap-2 rounded-lg border border-[var(--border-default)] bg-[var(--bg-input)] px-2.5 text-[13px] text-[var(--text-primary)] hover:border-[var(--accent-border)] focus-visible:outline-[var(--accent)] disabled:opacity-60";
const icon = "inline-flex size-8 shrink-0 items-center justify-center rounded-lg text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] disabled:opacity-30";
const labels = { model: "默认聊天模型", image: "默认生图模型", fallback: "添加备用模型" };
type Picker = keyof typeof labels;
type Catalog = { current?: string; models?: { key: string; fast: boolean; usable: boolean }[] };

export function GlobalDefaults({ workspace, defaults: d }: { workspace?: string; defaults: WorkbenchDefaults }) {
  const client = useQueryClient();
  const toast = useAppStore(s => s.pushToast);
  const [picker, setPicker] = useState<Picker | null>(null);
  const [search, setSearch] = useState("");
  const chat = useQuery({ queryKey: ["models", workspace], queryFn: () => rpc.call("models/list", { workspace }) });
  const images = useQuery({ queryKey: ["image-models"], queryFn: () => rpc.call("models/images", {}) as Promise<string[]>, enabled: picker === "image", retry: false });
  const { mutate: save, isPending, error } = useMutation({
    mutationFn: (change: DefaultChange) => rpc.call("config/setDefault", { change }),
    onSuccess(data, change) {
      client.setQueryData(["config-defaults"], data);
      void client.invalidateQueries({ queryKey: ["config-show"] });
      if ("model" in change || "fast" in change) void client.invalidateQueries({ queryKey: ["models"] });
      if ("fast" in change) void client.invalidateQueries({ queryKey: ["session-show"] });
      setPicker(null);
      toast("ok", "已保存全局配置");
    },
  });
  const catalog = chat.data as Catalog | undefined;
  const models = catalog?.models ?? [];
  const selected = models.find(m => m.key === (d.model || catalog?.current));
  const fast = selected && d.fast[selected.key];
  const chain = d.fallback;
  const choices = !picker ? [] : picker === "image" ? images.data ?? [] : models.flatMap(m =>
    m.usable !== false && (picker !== "fallback" || (!chain.includes(m.key) && m.key !== selected?.key)) ? [m.key] : []);
  const matches = choices.filter(key => key.toLowerCase().includes(search.trim().toLowerCase()));
  const source = picker === "image" ? images : chat;

  function choose(kind: Picker, key: string | null) {
    if (kind === "fallback") {
      if (key) save({ fallback: [...chain, key] });
    } else if (kind === "image") save({ image: key });
    else save({ model: key });
  }
  function modelPicker(kind: Picker, value?: string | null) {
    const open = picker === kind;
    return <div className="min-w-0 space-y-1.5">
      <div className="flex items-center gap-1">
        <button type="button" className={`${control} w-full justify-between`} aria-expanded={open}
          aria-label={labels[kind]} title={value || labels[kind]}
          onClick={() => { setSearch(""); setPicker(open ? null : kind); }}>
          <span className="truncate">{value || (kind === "model" ? "自动选择" : kind === "image" ? "每次选择" : labels[kind])}</span>
          <ChevronDown size={14} className="shrink-0 text-[var(--text-muted)]" />
        </button>
        {value && <button type="button" className={icon} aria-label={`清除${labels[kind]}`} title={`清除${labels[kind]}`} onClick={() => choose(kind, null)}><X size={14}/></button>}
      </div>
      {open && <div className="rounded-lg border border-[var(--border-default)] p-1.5" onKeyDown={e => {
        if (e.key === "Escape") { e.stopPropagation(); setPicker(null); }
      }}>
        <div className="flex items-center gap-1">
          <input type="search" autoFocus aria-label="搜索模型" placeholder="搜索模型或供应商" className={`${control} w-full`}
            value={search} onChange={e => setSearch(e.target.value)}
            onKeyDown={e => { if (e.key === "Enter" && !e.nativeEvent.isComposing && matches.length === 1) choose(kind, matches[0]); }} />
          <button type="button" className={icon} aria-label="刷新模型目录" disabled={source.isFetching} onClick={() => void source.refetch()}>
            <RefreshCw size={14} className={source.isFetching ? "animate-spin" : ""}/>
          </button>
        </div>
        <div className="mt-1 max-h-48 overflow-y-auto overscroll-contain">
          {source.error && <p role="alert" className="p-2 text-[var(--danger)]">{source.error.message}</p>}
          {!matches.length && !source.error && <p className="p-2 text-[var(--text-muted)]">
            {source.isFetching ? "正在读取目录…" : search ? "未找到匹配的模型" : kind === "image" ? "暂无生图模型。请在 models.json 中配置图片模型或连接 Magpie。" : "没有可选的模型"}
          </p>}
          {matches.map(key => <button key={key} type="button" onClick={() => choose(kind, key)}
            className="flex min-h-9 w-full items-center justify-between gap-1 rounded-md px-2 text-left break-all hover:bg-[var(--bg-hover)] aria-pressed:text-[var(--accent)]" aria-pressed={key === value}>
            {key}{key === value && <Check size={14} className="shrink-0"/>}
          </button>)}
        </div>
      </div>}
    </div>;
  }
  function move(index: number, by: number) {
    const next = [...chain];
    const other = index + by;
    [next[index], next[other]] = [next[other], next[index]];
    save({ fallback: next });
  }
  return <fieldset className="min-w-0 space-y-4 text-[13px]" disabled={isPending}>
    <div>
      <h3 className="text-sm font-semibold">全局默认值</h3>
      <p className="mt-1 text-xs text-[var(--text-muted)]">选择后自动保存。聊天模型、推理强度和备用顺序用于新建的原生会话。</p>
    </div>
    {error && <p role="alert" className="break-words text-[var(--danger)]">{error.message}</p>}
    <div className="grid grid-cols-1 items-start gap-3 sm:grid-cols-2">
      <div className="min-w-0 space-y-1.5">
        <div>默认聊天模型</div>
        {modelPicker("model", d.model)}
        {!d.model && catalog?.current && <p className="truncate text-xs text-[var(--text-muted)]" title={catalog.current}>当前自动选择 {catalog.current}</p>}
      </div>
      <div className="min-w-0 space-y-1.5">
        <div>默认生图模型</div>
        {modelPicker("image", d.image)}
        <p className="text-xs text-[var(--text-muted)]">下次生图生效。查看目录不会生成图片。</p>
      </div>
      <label className="space-y-1.5">默认推理强度
        <select className={`${control} mt-1.5 w-full`} value={d.effort ?? ""} onChange={e => save({ effort: e.target.value || null })}>
          <option value="">跟随模型</option>
          {["none", "minimal", "low", "medium", "high", "xhigh", "max", "persistent"].map(v => <option key={v} value={v}>{v === "persistent" ? "persistent（仅 Codex）" : v}</option>)}
        </select>
      </label>
      <label className="min-w-0">Fast · 按模型生效
        <select className={`${control} mt-1.5 w-full`} disabled={!selected} value={fast == null ? "" : String(fast)}
          onChange={e => selected && save({ fast: { model: selected.key, enabled: e.target.value ? e.target.value === "true" : null } })}>
          <option value="">跟随供应商{selected && fast == null ? (selected.fast ? "（开）" : "（关）") : ""}</option>
          <option value="true">开启</option><option value="false">关闭</option>
        </select>
        <span className="mt-1.5 block truncate text-xs text-[var(--text-muted)]" title={selected?.key}>{selected ? `${selected.key} · 可能额外计费` : "请选择目录中的聊天模型"}</span>
      </label>
    </div>
    <div className="space-y-2 border-t border-[var(--border-subtle)] pt-3">
      <h4 className="font-medium">备用模型 <span className="ml-1 text-xs font-normal text-[var(--text-muted)]">主模型不可用时按顺序尝试</span></h4>
      {chain.map((key, i) => <div className="flex items-center gap-1" key={key}>
        <span className="tabular mr-1 text-[var(--text-muted)]">{i+1}</span>
        <span title={key} className="min-w-0 flex-1 truncate">{key}</span>
        <button type="button" className={icon} aria-label={`上移 ${key}`} disabled={!i} onClick={() => move(i,-1)}><ArrowUp size={14}/></button>
        <button type="button" className={icon} aria-label={`下移 ${key}`} disabled={i === chain.length-1} onClick={() => move(i,1)}><ArrowDown size={14}/></button>
        <button type="button" className={icon} aria-label={`移除 ${key}`} onClick={() => save({ fallback: chain.filter((_, j) => i !== j) })}><X size={14}/></button>
      </div>)}
      {modelPicker("fallback")}
    </div>
    <details className="border-t border-[var(--border-subtle)] pt-3">
      <summary className="cursor-pointer font-medium">默认超时 <span className="ml-1 text-xs text-[var(--text-muted)]">单位为秒，0 表示不限</span></summary>
      <form className="mt-3 grid grid-cols-1 gap-2 sm:grid-cols-2" onSubmit={e => {
        e.preventDefault();
        const timeouts: Record<string, number> = {};
        new FormData(e.currentTarget).forEach((value, field) => {
          const ms = Math.round(Number(value) * 1000);
          if (ms !== d.timeouts[field]) timeouts[field] = ms;
        });
        if (Object.keys(timeouts).length) save({ timeouts });
      }}>
        {Object.entries(timeoutLabels).map(([k, label]) => <label key={k} className="flex items-center justify-between gap-1">
          {label}<input name={k} className={`${control} w-24 tabular`} type="number" min="0" step="0.001" required defaultValue={d.timeouts[k] / 1000}/>
        </label>)}
        <button type="submit" className="min-h-9 justify-self-end rounded-lg bg-[var(--accent)] px-3 text-[var(--text-inverse)] sm:col-span-2">保存超时</button>
      </form>
    </details>
  </fieldset>;
}
