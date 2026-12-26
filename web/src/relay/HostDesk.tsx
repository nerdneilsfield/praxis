import { useEffect, useRef, useState } from "react";
import { useStore } from "zustand";
import { Plus, X } from "lucide-react";
import { workbenchConnections, type ConnectionList, useConnections, type Connection } from "../rpc/connection";
import { DecisionPanel } from "../features/decisions/DecisionPanel";
import { listHosts } from "./hosts";
import type { Host } from "./transport";

type Bookmark = Pick<Host, "alias" | "name" | "relay">;
export interface HostFrame {
  directory: ConnectionList;
  present(): void;
  visible(): boolean;
}

declare global {
  interface Window {
    praxisHostFrame?: (source: Window, alias: string) => HostFrame | undefined;
  }
}

function Activity({ conn }: { conn: Connection }) {
  const count = useStore(conn.store, s => Object.keys(s.decisions).length);
  const busy = useStore(conn.store, s => Object.values(s.sessions).filter(item => item.busy).length);
  return <span className="text-xs text-[var(--text-muted)]">
    {conn.client.getState() === "connected" ? busy ? `${busy} 运行中` : "在线" : "离线"}
    {count > 0 && <b className="ml-1 text-[var(--warn)]">{count} 待办</b>}
  </span>;
}

// The Worker identifies the requester by clientId. Keep a document per open
// host so in-flight uploads, previews, keyboard focus and drafts stay together.
export function HostDesk({ initial }: { initial: Bookmark }) {
  const [opened, setOpened] = useState<Bookmark[]>([initial]);
  const [current, setCurrent] = useState(initial.alias);
  const [saved, setSaved] = useState<Bookmark[]>([]);
  const [error, setError] = useState("");
  const dialog = useRef<HTMLDialogElement>(null);
  const frames = useRef(new Map<string, HTMLIFrameElement>());
  const connections = useConnections();
  const [initialRoute] = useState(location.hash);
  const [ready, setReady] = useState(false);

  function present(alias: string) {
    if (!frames.current.has(alias)) return;
    dialog.current?.close();
    setCurrent(alias);
  }

  useEffect(() => {
    window.praxisHostFrame = (source, alias) => {
      const frame = frames.current.get(alias);
      if (!frame || source !== frame.contentWindow) return;
      return { directory: workbenchConnections, present: () => present(alias), visible: () => !frame.hidden };
    };
    setReady(true);
    return () => { delete window.praxisHostFrame; };
  }, []);

  useEffect(() => {
    const host = opened.find(h => h.alias === current)!;
    document.title = `${host.name} · Praxis Relay`;
    history.replaceState(null, "", `/d/${current}${current === initial.alias ? initialRoute : ""}`);
    const frame = frames.current.get(current);
    if (!dialog.current?.open) frame?.contentWindow?.focus();
    frame?.contentDocument?.dispatchEvent(new Event("visibilitychange"));
  }, [current, opened, ready]);

  async function manage() {
    dialog.current?.showModal();
    setError("");
    setSaved([]);
    try {
      setSaved((await listHosts()).map(({ alias, name, relay }) => ({ alias, name, relay })));
    } catch {
      setError("无法读取配对记录，请检查浏览器存储权限。");
    }
  }

  function close(host: Bookmark) {
    if (!confirm(`断开「${host.name}」并关闭该工作台？未发送的草稿会丢失。配对记录仍保留。`)) return;
    const next = opened.filter(h => h.alias !== host.alias);
    if (!next.length) { location.replace("/"); return; }
    if (host.alias === current) setCurrent(next[0].alias);
    setOpened(next);
  }

  return <>
    <nav aria-label="已打开的主机" className="flex shrink-0 items-center gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-shell)] px-2 py-1 text-xs">
      <div className="flex min-w-0 flex-1 gap-1 overflow-x-auto">
        {opened.map(h => {
          const conn = connections.find(c => c.key === h.alias);
          return <button key={h.alias} aria-pressed={current === h.alias} title={`${h.name} · ${h.alias} · ${h.relay}`}
            className="flex min-h-8 shrink-0 items-center gap-2 rounded px-2 hover:bg-[var(--bg-hover)] aria-pressed:bg-[var(--accent-soft)] aria-pressed:text-[var(--accent)]"
            onClick={() => present(h.alias)}>
            <bdi className="max-w-36 truncate">{h.name}</bdi><code>{h.alias.slice(0, 6)}</code>
            {conn ? <Activity conn={conn}/> : "未连接"}
          </button>;
        })}
      </div>
      <button className="inline-flex min-h-8 shrink-0 items-center gap-1 rounded px-2 hover:bg-[var(--bg-hover)]" onClick={() => void manage()}><Plus size={14}/>主机与待办</button>
    </nav>
    {ready && opened.map(h => <iframe key={h.alias} title={`${h.name} · ${h.alias}`} hidden={current !== h.alias}
      ref={node => { if (node) frames.current.set(h.alias, node); else frames.current.delete(h.alias); }}
      className="min-h-0 w-full flex-1 border-0" src={`/d/${h.alias}${h.alias === initial.alias ? initialRoute : ""}`} />)}
    <dialog ref={dialog} className="m-auto max-h-[90dvh] w-[min(42rem,96vw)] overflow-auto rounded-xl border border-[var(--border-default)] bg-[var(--bg-canvas)] text-[var(--text-primary)] backdrop:bg-black/40">
      <header className="sticky top-0 z-10 flex items-center justify-between bg-[var(--bg-canvas)] px-4 py-3"><strong>主机与待办</strong><button aria-label="关闭" onClick={() => dialog.current?.close()}><X size={20}/></button></header>
      <div className="space-y-2 px-4 pb-3 text-sm">
        {opened.map(h => <div key={h.alias} className="flex items-center gap-2">
          <button className="min-w-0 flex-1 truncate text-left" onClick={() => present(h.alias)}><bdi>{h.name}</bdi> · {h.alias.slice(0,8)} · {h.relay}</button>
          <button className="px-2 py-1 text-[var(--danger)]" onClick={() => close(h)}>断开</button>
        </div>)}
        {saved.filter(h => !opened.some(o => o.alias === h.alias)).map(h => <button key={h.alias}
          className="block w-full truncate rounded border border-[var(--border-default)] px-2 py-2 text-left"
          onClick={() => setOpened(prev => prev.some(o => o.alias === h.alias) ? prev : [...prev,h])}>
          连接 <bdi>{h.name}</bdi> · {h.alias.slice(0,8)} · {h.relay}</button>)}
        {error && <p role="alert">{error}</p>}
        <a href="/" target="_blank" rel="noopener" className="text-[var(--accent)]">管理配对记录 ↗</a>
      </div>
      <DecisionPanel />
    </dialog>
  </>;
}
