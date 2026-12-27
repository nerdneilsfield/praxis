import { useEffect, useRef, useState, lazy, Suspense } from "react";
import { Bot, ClipboardList, MessageSquare, QrCode, Server, X } from "lucide-react";
import { useSuspendNativeBrowser } from "../stores/app";
import { PairDevices } from "./PairDevices";

const Decisions = lazy(() => import("../features/decisions/DecisionPanel").then(m => ({ default: m.DecisionPanel })));

function Inbox({ close }: { close(): void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  useSuspendNativeBrowser(true);
  useEffect(() => { dialog.current?.showModal(); }, []);
  return <dialog ref={dialog} onCancel={close} aria-label="统一待办"
    className="m-auto max-h-[85dvh] w-[min(94vw,40rem)] overflow-auto rounded-xl bg-[var(--bg-surface)] text-[var(--text-primary)] shadow-xl backdrop:bg-black/35">
    <header className="flex items-center justify-between border-b border-[var(--border-subtle)] px-4 py-2">
      <h2 className="font-semibold">统一待办</h2>
      <button className="p-2" aria-label="关闭待办" onClick={close}><X size={16}/></button>
    </header>
    <Suspense fallback="正在加载…"><Decisions /></Suspense>
  </dialog>;
}

export function WorkbenchNav({ bots, host, count, gateway, openHub, onChat, chrome }: {
  bots: boolean; host: string; count: number; gateway: boolean; openHub?: () => void; onChat(): void; chrome: string;
}) {
  const [panel, setPanel] = useState<"devices" | "inbox" | null>(null);
  const close = () => setPanel(null);
  const action = "inline-flex shrink-0 items-center justify-center gap-1.5 rounded-md px-2 py-1.5 font-medium hover:bg-[var(--bg-hover)]";
  const tab = `${action} min-w-16 aria-[current=page]:bg-[var(--signal-soft)] aria-[current=page]:text-[var(--signal)]`;
  return <>
    <nav aria-label="工作台" className={`flex shrink-0 items-center gap-1 border-b border-[var(--border-subtle)] bg-[var(--bg-shell)] pb-1 pt-[calc(.25rem+env(safe-area-inset-top))] text-xs text-[var(--text-secondary)] ${chrome}`}>
      <a href="#" onClick={onChat} aria-current={!bots ? "page" : undefined} className={tab}><MessageSquare size={15}/>Chat</a>
      <a href="#/bots" aria-label="Bots" aria-current={bots ? "page" : undefined} className={tab}><Bot size={16}/>Bots</a>
      <div className="mx-1 flex min-w-0 flex-1 items-center gap-2 border-l border-[var(--border-default)] pl-2">
        {openHub ? <button className="flex min-w-0 items-center gap-1 hover:text-[var(--signal)]" title="连接中心" onClick={openHub}><Server size={14} className="shrink-0"/><bdi className="truncate">{host}</bdi></button>
          : <bdi className="truncate text-[var(--text-muted)]" title={host}>{host}</bdi>}
      </div>
      <button className={action} onClick={() => setPanel("inbox")} title="统一待办"><ClipboardList size={15}/><span className="hidden sm:inline">待办</span>{count > 0 && <b className="text-[var(--warn)]">{count}</b>}</button>
      <button className={action} onClick={() => setPanel("devices")}><QrCode size={15}/>配对</button>
    </nav>
    {panel === "devices" && <PairDevices host={host} gateway={gateway} onClose={close}/>}
    {panel === "inbox" && <Inbox close={close}/>}
  </>;
}
