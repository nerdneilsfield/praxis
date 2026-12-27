import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { useStore } from "zustand";
import { Plus, X } from "lucide-react";
import { workbenchConnections, type ConnectionList, useConnections, type Connection } from "../rpc/connection";
import { DecisionPanel } from "../features/decisions/DecisionPanel";
import { PairGuide } from "./PairGuide";
import { editHostName, forgetHost, getHost, listHosts } from "./hosts";
import type { Host } from "./transport";

type Bookmark = Pick<Host, "alias" | "name" | "relay">;
export interface HostFrame {
  directory: ConnectionList;
  present(): void;
  visible(): boolean;
  current(): boolean;
}

declare global {
  interface Window {
    praxisHostFrame?: (source: Window, alias: string) => HostFrame | undefined;
  }
}

function Activity({ conn, primary }: { conn: Connection; primary: boolean }) {
  const count = useStore(conn.store, s => Object.keys(s.decisions).length);
  const busy = useStore(conn.store, s => Object.values(s.sessions).filter(item => item.busy).length);
  return <span className="text-xs text-[var(--text-muted)]">
    {conn.client.getState() === "connected" ? busy ? `${busy} 运行中` : "在线" : "离线"}
    {primary && count > 0 && <b className="ml-1 text-[var(--warn)]">{count} 待办</b>}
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
  const tabs = useRef<HTMLDivElement>(null);
  const frames = useRef(new Map<string, HTMLIFrameElement>());
  const connections = useConnections();
  const [initialRoute] = useState(location.hash);
  const [ready, setReady] = useState(false);

  const [media] = useState(() => matchMedia("(min-width: 60rem)"));
  const [wide, setWide] = useState(media.matches);
  const [split, setSplit] = useState(false);
  const [managing, setManaging] = useState(false);
  const tiled = split && wide && opened.length > 1;
  useEffect(() => {
    const resize = () => setWide(media.matches);
    media.addEventListener("change", resize);
    return () => media.removeEventListener("change", resize);
  }, [media]);

  const attach = useCallback(({ alias, name, relay }: Bookmark) => {
    setOpened(prev => prev.some(h => h.alias === alias) ? prev : [...prev, { alias, name, relay }]);
    dialog.current?.close();
    setCurrent(alias);
  }, []);

  async function connectSaved(alias: string) {
    setError("");
    try {
      const host = await getHost(alias);
      if (!dialog.current?.open) return;
      if (host) return attach(host);
      setSaved(items => items.filter(h => h.alias !== alias));
      setError("此浏览器已忘记该书签，请在下方重新导入邀请。");
    } catch {
      setError("无法读取配对记录，请检查浏览器存储权限。");
    }
  }

  // A frame can finish opening after its bookmark was renamed.
  useLayoutEffect(() => {
    for (const host of opened) workbenchConnections.rename(host.alias, host.name);
  }, [opened, connections]);

  async function rename(host: Bookmark) {
    const name = await editHostName(host);
    if (!name) return;
    const update = (items: Bookmark[]) => items.map(h => h.alias === host.alias ? { ...h, name } : h);
    setSaved(update);
    setOpened(update);
  }

  function present(alias: string) {
    if (!frames.current.has(alias)) return;
    dialog.current?.close();
    setCurrent(alias);
    frames.current.get(alias)?.contentWindow?.focus();
  }

  useEffect(() => {
    window.praxisHostFrame = (source, alias) => {
      const frame = frames.current.get(alias);
      if (!frame || source !== frame.contentWindow) return;
      const select = () => {
        if (!frame.hidden && !dialog.current?.open) setCurrent(alias);
      };
      source.addEventListener("focus", select);
      source.addEventListener("pointerdown", select, true);
      return {
        directory: workbenchConnections, present: () => present(alias),
        visible: () => !frame.hidden,
        current: () => frame.dataset.current === "true" && !dialog.current?.open,
      };
    };
    setReady(true);
    return () => { delete window.praxisHostFrame; };
  }, []);

  useEffect(() => {
    const host = opened.find(h => h.alias === current)!;
    document.title = `${host.name} · Praxis Relay`;
    history.replaceState(null, "", `/d/${current}${current === initial.alias ? initialRoute : ""}`);
    const frame = frames.current.get(current);
    if (!dialog.current?.open && document.activeElement !== frame) frame?.contentWindow?.focus();
    tabs.current?.querySelector('[aria-pressed="true"]')?.scrollIntoView({ block: "nearest", inline: "nearest" });
    frame?.scrollIntoView({ block: "nearest", inline: "nearest" });
    frame?.contentDocument?.dispatchEvent(new Event("visibilitychange"));
  }, [current, opened, ready, tiled, managing]);

  async function manage() {
    dialog.current?.showModal();
    setManaging(true);
    setError("");
    setSaved([]);
    try {
      setSaved((await listHosts()).map(({ alias, name, relay }) => ({ alias, name, relay })));
    } catch {
      setError("无法读取配对记录，请检查浏览器存储权限。");
    }
  }

  async function forget(host: Bookmark) {
    if (!confirm(`忘记本机书签「${host.name}」？下次连接需要重新配对，不会撤销设备授权。`)) return;
    try {
      await forgetHost(host.alias);
      setSaved(items=>items.filter(h=>h.alias!==host.alias));
    } catch {setError("无法移除书签，请检查浏览器存储权限。");}
  }

  function close(host: Bookmark) {
    if (!confirm(`断开「${host.name}」并关闭该工作台？未发送的草稿会丢失。配对记录仍保留。`)) return;
    const next = opened.filter(h => h.alias !== host.alias);
    if (!next.length) { location.replace("/"); return; }
    if (host.alias === current) setCurrent(next[0].alias);
    setOpened(next);
  }

  return <>
    <nav aria-label="已打开的主机" className="workbench-nav flex shrink-0 items-center gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-shell)] px-2 py-1 text-xs">
      <div ref={tabs} className="flex min-w-0 flex-1 gap-1 overflow-x-auto">
        {opened.map(h => {
          const conn = connections.find(c => c.key === h.alias);
          const primary = !conn?.instanceKey || (connections.find(c => c.instanceKey === conn.instanceKey && c.canReply())
            ?? connections.find(c => c.instanceKey === conn.instanceKey)) === conn;
          return <button key={h.alias} aria-pressed={current === h.alias} title={`${h.name} · ${h.alias} · ${h.relay}`}
            className="flex min-h-8 shrink-0 items-center gap-2 rounded px-2 hover:bg-[var(--bg-hover)] aria-pressed:bg-[var(--signal-soft)] aria-pressed:text-[var(--signal)]"
            onClick={() => present(h.alias)}>
            <bdi className="max-w-36 truncate">{h.name}</bdi><code className="hidden sm:inline">{h.alias.slice(0, 8)}</code>
            {conn ? <Activity conn={conn} primary={primary}/> : "未连接"}
          </button>;
        })}
      </div>
      {wide && opened.length > 1 && <button className="min-h-8 shrink-0 px-2" aria-pressed={split}
        onClick={() => setSplit(value => !value)}>{split ? "单机" : "并排"}</button>}
      <button className="inline-flex min-h-8 shrink-0 items-center gap-1 rounded px-2 hover:bg-[var(--bg-hover)]" onClick={() => void manage()}><Plus size={14}/>主机与待办</button>
    </nav>
    <div className="flex min-h-0 min-w-0 flex-1 overflow-x-auto">
      {ready && opened.map(h => {
        const hidden = !tiled && current !== h.alias;
        return <section key={h.alias} hidden={hidden}
          className={`${hidden ? "hidden" : "flex"} flex-1 flex-col ${tiled ? "min-w-[28rem] border-r border-[var(--border-default)]" : "min-w-0"}`}>
          {tiled && <button aria-pressed={current === h.alias} onClick={() => present(h.alias)}
            className="truncate px-3 py-1 text-left text-xs aria-pressed:bg-[var(--accent-soft)] aria-pressed:text-[var(--accent)]">
            <bdi>{h.name}</bdi> · {h.alias.slice(0, 8)} · {h.relay}
          </button>}
          <iframe key={h.alias} title={`${h.name} · ${h.alias}`} hidden={hidden} data-current={current === h.alias}
            ref={node => { if (node) frames.current.set(h.alias, node); else frames.current.delete(h.alias); }}
            className="min-h-0 w-full flex-1 border-0" src={`/d/${h.alias}${h.alias === initial.alias ? initialRoute : ""}`} />
        </section>;
      })}
    </div>
    <dialog ref={dialog} onClose={() => setManaging(false)} className="m-auto max-h-[90dvh] w-[min(42rem,96vw)] overflow-auto rounded-xl border border-[var(--border-default)] bg-[var(--bg-canvas)] text-[var(--text-primary)] backdrop:bg-black/40">
      <header className="sticky top-0 z-10 flex items-center justify-between bg-[var(--bg-canvas)] px-4 py-3"><strong>主机与待办</strong><button aria-label="关闭" onClick={() => dialog.current?.close()}><X size={20}/></button></header>
      <div className="space-y-2 px-4 pb-3 text-sm">
        {opened.map(h => <div key={h.alias} className="flex items-center gap-2">
          <button className="min-w-0 flex-1 truncate text-left" onClick={() => present(h.alias)}><bdi>{h.name}</bdi> · {h.alias.slice(0,8)} · {h.relay}</button>
          <button onClick={() => void rename(h)}>改名</button>
          <button className="px-2 py-1 text-[var(--danger)]" onClick={() => close(h)}>断开</button>
        </div>)}
        {saved.filter(h => !opened.some(o => o.alias === h.alias)).map(h => <div key={h.alias} className="flex items-center gap-2">
          <button className="min-w-0 flex-1 truncate rounded border border-[var(--border-default)] px-2 py-2 text-left"
          onClick={() => void connectSaved(h.alias)}>
          连接 <bdi>{h.name}</bdi> · {h.alias.slice(0,8)} · {h.relay}</button>
          <button onClick={() => void rename(h)}>改名</button>
          <button onClick={() => void forget(h)} aria-label={`忘记书签 ${h.name}`} className="text-[var(--danger)]">忘记书签</button>
        </div>)}
        {error && <p role="alert">{error}</p>}
        <p>已连接的主机可先断开，再从列表中忘记书签。</p>
        <p>忘记书签只清除此浏览器的配对记录。要撤销设备访问权限，请在目标主机上操作。</p>
        {managing && <PairGuide onPaired={attach} />}
      </div>
      <DecisionPanel />
    </dialog>
  </>;
}
