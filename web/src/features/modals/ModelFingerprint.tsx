import { PresetPicker, useToolShelf, type ShelfItem } from "../../components/ToolShelf";
import { useEffect, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Fingerprint, LoaderCircle, RefreshCw, Square } from "lucide-react";
import { useConnection } from "../../rpc/connection";
import type { ActiveSubscription } from "../../rpc/client";
import type { FingerprintAction, FingerprintEvent } from "../../rpc/types.generated";

type EventOf<T> = Extract<FingerprintEvent, {type: T}>;
type Catalog = { current?: string; models: { key: string; usable?: boolean }[] };
const field = "h-9 w-full min-w-0 rounded-lg border border-[var(--border-default)] bg-[var(--bg-input)] px-2 text-[13px]";
const tab = "min-h-9 flex-1 rounded-md px-2 hover:bg-[var(--bg-hover)] aria-pressed:bg-[var(--accent-soft)] aria-pressed:text-[var(--accent)]";
const link = "inline-flex min-h-8 items-center justify-center gap-1.5 rounded-md px-2 text-[var(--accent)] hover:bg-[var(--bg-hover)] disabled:opacity-50";
const muted = "text-xs leading-5 text-[var(--text-muted)]";

export function ModelFingerprint({workspace, initialProfile}: {workspace?: string; initialProfile?: string | null}) {
  const {client} = useConnection();
  const shelf = useToolShelf<ShelfItem & {profile?:string; model:string; quick:boolean; match?:string}>("fingerprint");
  const last = shelf.recent[0];
  const [acp, setAcp] = useState(!!(initialProfile || last?.profile));
  const [selected, setSelected] = useState(last && !last.profile ? last.model : "");
  const [profileId, setProfile] = useState(initialProfile || last?.profile || "");
  const [choices, setChoices] = useState<EventOf<"acp_models">>();
  const [acpModel, setAcpModel] = useState(last?.profile && (!initialProfile || initialProfile === last.profile) ? last.model : "");
  const [quick, setQuick] = useState(last?.quick ?? false);
  const [busy, setBusy] = useState<FingerprintAction["type"]>();
  const [version, setVersion] = useState("");
  const [samples, setSamples] = useState<EventOf<"sample">[]>([]);
  const [result, setResult] = useState<EventOf<"result">>();
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const active = useRef<Promise<ActiveSubscription> | null>(null);
  const native = useQuery({queryKey: ["models", workspace], queryFn: () => client.call("models/list", {workspace}), enabled: !acp});
  const profiles = useQuery({queryKey: ["profiles"], queryFn: () => client.call("agents/profiles", {}), enabled: acp});
  const catalog = native.data as Catalog | undefined;
  const models = catalog?.models?.filter(m => m.usable !== false) ?? [];
  const model = selected || models.find(m => m.key === catalog?.current)?.key || models[0]?.key || "";
  const agents = profiles.data?.profiles ?? [];
  const profile = profileId || agents[0]?.id || "";
  const source = acp ? profiles : native;
  const total = quick ? 1 : 3;
  const target = acp ? profile : model;
  const available = acp ? agents.some(a=>a.id === profile) : models.some(m=>m.key === model);
  const preset = {
    id:JSON.stringify([acp, target, acp ? acpModel : "", quick]),
    name:`${acp ? `ACP · ${profile} · ${acpModel || "默认"}` : model} · ${quick ? "初筛" : "标准"}`,
    model:acp ? acpModel : model, profile:acp ? profile : undefined, quick,
  };

  function clear() {
    setSamples([]); setResult(undefined); setError(""); setNotice("");
  }
  function stop() {
    const request = active.current;
    active.current = null;
    if (request) void request.then(sub => sub.unsubscribe(), () => {});
    setBusy(undefined);
  }
  useEffect(() => {
    const remove = client.onStateChange(state => {
      if (active.current && state !== "connected") {
        stop(); setError("连接已断开，检测已停止。不会自动重试。");
      }
    });
    return () => { remove(); stop(); };
  }, [client]);

  function start(action: FingerprintAction) {
    clear(); setBusy(action.type);
    const request = client.subscribe("models/fingerprint", {action}, event => {
      if (active.current !== request) return;
      switch (event.type) {
        case "library":
          setVersion(event.built_at);
          if (action.type !== "update") { setNotice("正在采样"); return; }
          setNotice("已更新指纹库");
          break;
        case "acp_models":
          setChoices(event); setAcpModel(event.current ?? "");
          break;
        case "sample": setSamples(prev => [...prev, event]); return;
        case "result":
          shelf.remember({...preset, match:event.matches[0]?.name || event.matches[0]?.model});
          setResult(event); setNotice(""); break;
        case "error": setError(event.message); setNotice(""); break;
      }
      stop();
    });
    active.current = request;
    void request.catch(err => {
      if (active.current === request) { stop(); setError(String(err)); }
    });
  }
  const status = busy === "acp_models" ? "正在读取 ACP 模型" : busy === "update" ? "正在更新指纹库"
    : busy ? (notice ? `采样 ${samples.length} / ${total}` : "正在加载指纹库") : notice;
  return <div className="space-y-4 p-4 text-[13px]">
    <fieldset disabled={!!busy} className="min-w-0 space-y-3">
      <PresetPicker shelf={shelf} item={available ? preset : null} label="检测预设" onPick={p=>{
        clear();setAcp(!!p.profile);setQuick(p.quick);setChoices(undefined);
        if (p.profile) {setProfile(p.profile);setAcpModel(p.model);} else setSelected(p.model);
        const lastMatch = shelf.recent.find(x => x.id === p.id)?.match;
        if (lastMatch) setNotice(`上次首位候选 ${lastMatch}`);
      }}/>
      <div className="flex gap-1 rounded-lg bg-[var(--bg-input)] p-1" role="group" aria-label="检测来源">
        <button className={tab} aria-pressed={!acp} onClick={() => {clear(); setAcp(false);}}>原生模型</button>
        <button className={tab} aria-pressed={acp} onClick={() => {clear(); setAcp(true);}}>临时 ACP 会话</button>
      </div>
      {acp ? <>
        <div className="flex min-w-0 items-center gap-2">
          <select className={field} aria-label="ACP Agent" value={profile} onChange={e => {
            clear(); setProfile(e.target.value); setChoices(undefined); setAcpModel("");
          }}>
            {!agents.length && <option value="">{profiles.isLoading ? "正在加载…" : "未找到 ACP Agent"}</option>}
            {agents.map(a => <option key={a.id} value={a.id}>{a.name || a.id}</option>)}
          </select>
          <button className={`${link} shrink-0`} disabled={!available} onClick={() => start({type:"acp_models",profile})}>读取模型</button>
        </div>
        <select className={field} aria-label="ACP 模型" disabled={!choices || !Object.keys(choices.models).length}
          value={acpModel} onChange={e => {clear(); setAcpModel(e.target.value);}}>
          <option value="">使用 Agent 默认模型</option>
          {acpModel && !choices?.models[acpModel] && <option value={acpModel}>{acpModel}</option>}
          {Object.entries(choices?.models ?? {}).map(([id,name]) => <option key={id} value={id}>{name === id ? id : `${name} · ${id}`}</option>)}
        </select>
        <p className={muted}>{choices && !Object.keys(choices.models).length && "该 Agent 未提供可切换的模型。"}读取模型会启动一次临时会话。每次采样都在新目录里新建会话，不注入 Praxis 工具。外部 Agent 可能保留自己的记录。</p>
      </> : <select aria-label="原生模型" className={field} value={model} onChange={e => {clear(); setSelected(e.target.value);}}>
        {!models.length && <option value="">{native.isLoading ? "正在读取模型…" : "暂无可用模型"}</option>}
        {models.map(m => <option key={m.key}>{m.key}</option>)}
      </select>}
      {target && !source.isLoading && !available && <p role="alert">预设目标 {target} 已不可用，请重新选择。</p>}
      {source.error && <p role="alert" className="text-[var(--danger)]">{source.error.message}</p>}
      <div className="flex items-center gap-4">
        {[false,true].map(one => <label key={String(one)} className="inline-flex min-h-8 cursor-pointer items-center gap-1.5">
          <input type="radio" className="accent-[var(--accent)]" name="samples" checked={quick === one} onChange={() => {clear(); setQuick(one);}}/>
          {one ? "初筛 · 1 次" : "标准 · 3 次"}
        </label>)}
      </div>
    </fieldset>
    <div className="flex flex-wrap items-center gap-2">
      {busy ? <button className={link} onClick={() => {stop(); setNotice("已停止");}}><Square size={13}/>停止</button>
        : <button disabled={!available} className="inline-flex h-9 items-center gap-1.5 rounded-lg bg-[var(--accent)] px-4 font-medium text-[var(--text-inverse)] disabled:opacity-50"
          onClick={() => start(acp ? {type:"acp",profile,model:acpModel || null,quick} : {type:"detect",model,quick})}>
          <Fingerprint size={16}/>开始检测
        </button>}
      <span role="status" className={`inline-flex items-center gap-1.5 ${muted}`}>
        {busy && <LoaderCircle size={14} className="animate-spin"/>}{status || (result ? `有效样本 ${result.used} / ${total}` : "仅发送数字题，可能产生模型费用。")}
      </span>
    </div>
    {error && <p role="alert" className="break-words text-[var(--danger)]">{error}</p>}
    {result && <div className="space-y-2 border-t border-[var(--border-subtle)] pt-3">
      <h3 className="font-medium">{result.decision === "partial" ? "初筛排名 · 样本不足 3 份" : result.decision === "not_model" ? "数字序列异常，无法排名" : !result.matches.length ? "有效数字不足，无法排名" : "库内相似度排名"}</h3>
      {result.matches.length > 0 && <ol className="space-y-1">
        {result.matches.map((m,i) => <li key={m.model} className={`flex min-h-9 items-center gap-2 rounded-md px-2 ${i === 0 ? "bg-[var(--accent-soft)] text-[var(--accent)]" : ""}`}>
          <span className="tabular text-xs">{i+1}</span>
          <span className="min-w-0 flex-1 break-all" title={`${m.family} · ${m.model}`}>{m.name || m.model}</span>
          <span className="tabular shrink-0 text-xs">{m.probability == null ? `排名分 ${m.score.toFixed(2)}` : `库内概率 ${(100*m.probability).toFixed(1)}%`}</span>
        </li>)}
      </ol>}
      <p className={muted}>只与库内已有模型比较。实际模型可能未收录，代理提示词和上游路由也会影响结果。排名不能证明模型身份。</p>
    </div>}
    {!!samples.length && <details open={!result}>
      <summary className="cursor-pointer">采样明细 · {samples.length} 次</summary>
      {samples.map((s,i) => <p key={i} className={`mt-1 break-all ${muted}`}>#{i+1} · {s.model || "Agent 默认"} · {s.received}/{s.expected} 个数字 · {(s.elapsed_ms/1000).toFixed(1)} 秒{s.tokens != null && ` · ${s.tokens} tokens`}{s.truncated && " · 输出截断"}</p>)}
    </details>}
    <div className="flex flex-wrap items-center justify-between gap-1 border-t border-[var(--border-subtle)] pt-2 text-xs">
      <span className={muted}>{version ? `参考库 · ${version.slice(0,10)}` : "参考库首次下载，之后按需更新"}</span>
      <button className={link} disabled={!!busy} onClick={() => start({type:"update"})}><RefreshCw size={13}/>更新指纹库</button>
    </div>
  </div>;
}
